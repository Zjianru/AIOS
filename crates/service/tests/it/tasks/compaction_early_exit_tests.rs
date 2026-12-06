//! 运行中压缩早退：摘要已经落盘、替换或结束写失败时，原失败照回、同一次用量从正式
//! 读口读得回、已有任务用量通知恰一次（通知由真实 executor::monitor 发，测试只观察）。

use super::*;

const TITLE: &str = "运行中压缩早退";
const SUMMARY: &str = "## 压缩摘要\n- 早退前的上下文";

/// 任务会话的只读快照；会话还没建出来时 None。
fn attempt_events(data_dir: &Path, store: &Store, task: &Task) -> Option<Vec<session::Event>> {
    let conversation = store
        .task(&task.id)
        .ok()
        .flatten()?
        .latest_attempt()?
        .conversation
        .clone()?;
    let id = session::SessionId::parse(conversation.as_str()).ok()?;
    let snapshot = session::SessionStore::open_read_only(data_dir, &id).ok()?;
    Some(snapshot.events().to_vec())
}

/// 等这一轮在会话日志里收尾。
async fn wait_turn_end(data_dir: &Path, store: &Store, task: &Task, turn: u64) {
    wait_until("任务这一轮收尾", || {
        attempt_events(data_dir, store, task).is_some_and(|events| {
            events.iter().any(|event| {
                matches!(&event.kind, session::EventKind::TurnEnd { turn: ended, .. } if *ended == turn)
            })
        })
    })
    .await;
}

/// 写连接：窗口压小，第二轮的大输入才会越过压缩阈值（第一轮不压）。
fn save_thin_connection(data_dir: &Path) {
    let keyring = credentials::Keyring::open(data_dir, Some(&data_dir.join("identity.txt")))
        .expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: "https://example.invalid".to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(vec![credentials::ModelRow {
                id: "deepseek-flash".to_owned(),
                name: None,
                context_window: Some(20_000),
                max_tokens: None,
                price_input: Some(1.0),
                price_output: Some(1.0),
                price_cache_read: None,
                price_cache_write: None,
                input: None,
                reasoning_kind: None,
                efforts: None,
                effort_table: None,
                overrides_by: Default::default(),
            }]),
            auth_header: None,
        })
        .expect("保存连接");
}

fn draft(cwd: &Path) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: TITLE.to_owned(),
        requirement: "接着做，别停".to_owned(),
        dod: "给出结果".to_owned(),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-running-early-exit"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: service::THIN_TOOLS
            .iter()
            .map(|name| (*name).to_owned())
            .collect(),
        flow: None,
    }
}

/// 一次运行中早退的观测：内部收尾通知（这次事务 id + 原失败）、这次压缩开始之后的
/// 同一任务通知条数、落盘事件、正式读口（task-read）的事件。
struct EarlyExit {
    ended: (String, Option<String>),
    usage_notices: usize,
    events: Vec<session::Event>,
    read_events: Vec<service::ServiceEvent>,
}

async fn running_early_exit(target: LogFailAfter, summary_reply: String) -> EarlyExit {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_thin_connection(data.path());
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.append_hook_factory = Some(fail_append_after(target, data.path()));
    })
    .await;
    let runtime = Arc::clone(host.task_runtime().expect("任务运行时"));
    runtime.set_pump_paused(true);
    let store = tasks_store(data.path());
    let task = store
        .create_task(draft(cwd.path()), 1_700_000_000_000)
        .expect("建任务");
    // 第一轮：先有可压的早段（压缩要求至少三段消息）。
    router.push_thin_for_title(TITLE, crate::common::text_sse("第一轮看过了"));
    runtime.set_pump_paused(false);
    wait_turn_end(data.path(), &store, &task, 1).await;
    let attempt = runtime
        .running_host_for_task(task.id.as_str())
        .expect("这一轮结束后宿主还开着");
    let mut agent_events = attempt.subscribe_agent_events();
    // 第二轮的一条大输入推过阈值：自动压缩在这个 PreStep 跑。摘要请求按任务书路由；
    // 摘要落盘后替换会把任务书藏掉，后面的请求答不了线就不带任务书，走公共脚本。
    router.push_thin_for_title(TITLE, summary_reply);
    router.push_thin(crate::common::text_sse("压缩后接着做"));
    // 直接投给这个 Attempt 的宿主（executor 投用户输入走的是同一个 send_with_request_id）：
    // 不新建 Attempt，任务库也没有额外变更，窗口里只剩这次压缩收尾的通知。
    attempt
        .send_message(
            "huge-1",
            model::UserMessage::text(format!("再看看 {}", "x".repeat(400_000))),
            DeliveryMode::FollowUp,
        )
        .await
        .expect("任务里说一句");

    let mut ended = None;
    let mut usage_notices = 0;
    // 通知通道在「这次压缩开始」时才订阅：这次压缩之前的任务库变更（派发起跑、说一句）
    // 不在窗口里。窗口里剩的是这次收尾的通知，加收轮那条普通 task-changed（正负对照里
    // 两边都有，被差掉）。
    let mut changed: Option<tokio::sync::broadcast::Receiver<String>> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        tokio::select! {
            event = agent_events.recv() => match event {
                Ok(agent::AgentEvent::CompactionStarted { .. }) => {
                    changed = Some(host.subscribe_task_changed().expect("task-changed 通道"));
                }
                Ok(agent::AgentEvent::CompactionEnded {
                    compaction_id, error, ..
                }) => ended = Some((compaction_id, error)),
                Ok(agent::AgentEvent::UsageReported { .. }) if ended.is_some() => break,
                Ok(agent::AgentEvent::TurnEnded { .. }) => break,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            notice = async {
                match changed.as_mut() {
                    Some(receiver) => receiver.recv().await,
                    None => std::future::pending().await,
                }
            } => match notice {
                Ok(id) if id == task.id.as_str() => usage_notices += 1,
                Ok(_) => {}
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => {}
                Err(tokio::sync::broadcast::error::RecvError::Closed) => break,
            },
            _ = tokio::time::sleep_until(deadline) => panic!("等不到这次压缩的收尾"),
        }
    }
    // 收轮那条普通 task-changed（等待报告 + 报告改动数）在 turn_ended 里写；等它们都落库，
    // 再把通道里剩下的同一任务通知收进来。正负两次都收同样的普通通知，差出来的就是用量那一条。
    wait_until("这一轮的等待报告写好", || {
        store
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().and_then(|report| report.changed_count))
            .is_some()
    })
    .await;
    if let Some(receiver) = changed.as_mut() {
        while let Ok(id) = receiver.try_recv() {
            if id == task.id.as_str() {
                usage_notices += 1;
            }
        }
    }
    let response = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: task.id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = response else {
        panic!("不是 task-read 响应");
    };
    let events = attempt_events(data.path(), &store, &task).expect("任务会话");
    host.shutdown().await;
    EarlyExit {
        ended: ended.expect("这次压缩要有内部收尾通知"),
        usage_notices,
        events,
        read_events: read.events,
    }
}

/// 这次早退的判据：原失败照回、同 id 的摘要与用量、有没有 end、正式读口读得回。
#[derive(Clone, Copy)]
struct Expect {
    /// 摘要带不带用量。
    usage: bool,
    /// 这次事务有没有落一条 end（end 写失败的那路没有）。
    end: bool,
}

#[track_caller]
fn check_early_exit(outcome: &EarlyExit, expected: Expect) {
    let (compaction_id, error) = &outcome.ended;
    let error = error
        .as_deref()
        .expect("写失败要作为原失败送出来，不能洗成成功");
    assert!(
        error.contains("File too large"),
        "原失败要是注入的那次写失败：{error}"
    );

    let summaries: Vec<_> = outcome
        .events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::CompactionSummary {
                compaction_id: id,
                usage,
                ..
            } if id == compaction_id => Some(usage.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(summaries.len(), 1, "这次事务只该有一条摘要");
    assert_eq!(
        summaries[0].is_some(),
        expected.usage,
        "摘要的用量就是这次事务落盘的那一份"
    );
    let ends = outcome.events.iter().filter(|event| {
        matches!(
            &event.kind,
            session::EventKind::CompactionEnd { compaction_id: id, .. } if id == compaction_id
        )
    });
    assert_eq!(
        ends.count() == 1,
        expected.end,
        "有没有 end 取决于哪一步写失败"
    );

    // 正式读口：同 id 的摘要、同一份用量读得回。
    let read = outcome
        .read_events
        .iter()
        .find(|event| {
            event.event_type == "compaction/summary"
                && event.data["compactionId"].as_str() == Some(compaction_id.as_str())
        })
        .expect("正式读口里要能按 id 找到这次摘要");
    assert_eq!(
        read.data["usage"].is_null(),
        !expected.usage,
        "正式读口读回的就是这次已报的用量"
    );
}

/// 同一装配、同一失败各跑一次「有量」和「无量」：普通 task-changed 两边都有，被差掉；
/// 差出来的一条就是这次压缩的用量通知，多一条少一条都算红。
#[track_caller]
fn check_usage_notice_once(with_usage: &EarlyExit, without_usage: &EarlyExit) {
    assert!(
        with_usage.usage_notices > without_usage.usage_notices,
        "有已报用量要叫醒：{} vs {}",
        with_usage.usage_notices,
        without_usage.usage_notices
    );
    assert_eq!(
        with_usage.usage_notices,
        without_usage.usage_notices + 1,
        "同一装配、同一失败：用量落盘恰好多叫醒一次（普通通知两边都有）"
    );
}

/// 摘要已落盘、替换写失败：原失败照回，已报用量读得回，用量通知恰一次。
#[tokio::test]
async fn a_running_task_replace_failure_keeps_recorded_usage_and_notifies_once() {
    let with_usage =
        running_early_exit(LogFailAfter::Summary, crate::common::text_sse(SUMMARY)).await;
    let without_usage = running_early_exit(
        LogFailAfter::Summary,
        crate::common::text_sse_without_usage(SUMMARY),
    )
    .await;
    check_early_exit(
        &with_usage,
        Expect {
            usage: true,
            end: true,
        },
    );
    check_early_exit(
        &without_usage,
        Expect {
            usage: false,
            end: true,
        },
    );
    check_usage_notice_once(&with_usage, &without_usage);
}

/// 替换已落盘、end 写失败（这条事务没有 end）：同样照回原失败、读得回用量、通知恰一次。
#[tokio::test]
async fn a_running_task_end_failure_without_end_keeps_recorded_usage_and_notifies_once() {
    let with_usage =
        running_early_exit(LogFailAfter::Replace, crate::common::text_sse(SUMMARY)).await;
    let without_usage = running_early_exit(
        LogFailAfter::Replace,
        crate::common::text_sse_without_usage(SUMMARY),
    )
    .await;
    check_early_exit(
        &with_usage,
        Expect {
            usage: true,
            end: false,
        },
    );
    check_early_exit(
        &without_usage,
        Expect {
            usage: false,
            end: false,
        },
    );
    check_usage_notice_once(&with_usage, &without_usage);
}
