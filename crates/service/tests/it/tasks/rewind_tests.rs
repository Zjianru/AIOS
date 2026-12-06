//! 任务对话的双 Esc：结束/停了的任务也能把文件退回快照；任务状态不变，没有新 Attempt。

use super::*;
use service::{RewindAction, RewindRequest, RewindResponse};

fn task_session_events(fixture: &Fixture, task: &Task) -> Vec<session::Event> {
    let conversation = task
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("任务有会话");
    let id = session::SessionId::parse(conversation.as_str()).expect("会话 id");
    session::SessionStore::open_read_only(fixture.data(), &id)
        .expect("打开会话")
        .events()
        .to_vec()
}

fn user_message_turn(events: &[session::Event], text: &str) -> u64 {
    events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::UserMessage { turn, message, .. }
                if message
                    .content
                    .iter()
                    .filter_map(model::ContentBlock::as_text)
                    .collect::<Vec<_>>()
                    .join("")
                    .contains(text) =>
            {
                Some(*turn)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("找不到用户消息：{text}"))
}

fn user_message_seq(events: &[session::Event], text: &str) -> u64 {
    events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::UserMessage { message, .. }
                if message
                    .content
                    .iter()
                    .filter_map(model::ContentBlock::as_text)
                    .collect::<Vec<_>>()
                    .join("")
                    .contains(text) =>
            {
                Some(event.seq)
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("找不到用户消息：{text}"))
}

async fn rewind_task(
    fixture: &Fixture,
    task_id: &str,
    action: RewindAction,
    from_seq: Option<u64>,
) -> Result<RewindResponse, service::ServiceError> {
    match fixture
        .host
        .dispatch(Call::Rewind(RewindRequest {
            action,
            from_seq,
            task_id: Some(task_id.to_owned()),
        }))
        .await
    {
        Ok(Response::Rewind(response)) => Ok(response),
        Ok(other) => panic!("不是 rewind 响应：{other:?}"),
        Err(error) => Err(error),
    }
}

fn attempt_count(task: &Task) -> usize {
    task.runs.iter().map(|run| run.attempts.len()).sum()
}

async fn say_to_task(fixture: &Fixture, task_id: &str, text: &str) {
    fixture
        .host
        .dispatch(Call::TaskSay(TaskSayRequest {
            task_id: task_id.to_owned(),
            text: text.to_owned(),
            pastes: Vec::new(),
            attachments: Vec::new(),
            object_refs: Vec::new(),
            quotes: Vec::new(),
        }))
        .await
        .expect("任务对话说一句");
}

async fn wait_task_idle(fixture: &Fixture, task_id: &str) {
    wait_until("任务结束、宿主撤掉", || {
        fixture
            .host
            .task_runtime()
            .expect("runtime")
            .running_host_for_task(task_id)
            .is_none()
    })
    .await;
}

/// 停了的任务：rm -rf 之后双 Esc 选恢复，文件逐字节回来；任务状态不变、没有新 Attempt。
#[tokio::test]
async fn a_finished_task_rewinds_files_without_a_new_attempt() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    let sub = fixture.cwd.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("a.txt"), b"one\n").unwrap();
    std::fs::write(sub.join("nested.bin"), [0u8, 1, 2, 255]).unwrap();

    // 第一轮：报 ready，任务结束、宿主撤掉。
    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(1, "call-r1", "ready", "第一轮好了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    let task = fixture.accept_args(false, scoped_write_args(), 1).await;
    wait_until("第一轮结束", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    wait_task_idle(&fixture, task.id.as_str()).await;

    // 用户在任务对话里说一句：同一任务、原会话开新 Attempt（D82），这一轮删掉 sub。
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-rm",
            "bash",
            &serde_json::json!({
                "description": "删掉 sub",
                "command": "rm -rf sub && echo gone",
                "run_in_background": false,
                "timeoutMs": 20000
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(2, "call-r2", "ready", "删了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    say_to_task(
        &fixture,
        task.id.as_str(),
        "把 sub 删掉，然后我退回这一步之前",
    )
    .await;
    wait_until("sub 删掉并报出第二份", || {
        !sub.exists()
            && tasks_store(fixture.data())
                .task(&task.id)
                .unwrap()
                .unwrap()
                .latest_report()
                .is_some_and(|report| report.state == ReportState::Ready)
    })
    .await;
    wait_task_idle(&fixture, task.id.as_str()).await;

    let before = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    let stage_before = tasks_store(fixture.data()).stage(&task.id).unwrap();
    let attempts_before = attempt_count(&before);
    let events = task_session_events(&fixture, &before);
    let seq = user_message_seq(&events, "把 sub 删掉");
    let last_before = events.last().expect("会话有事件").seq;

    let response = rewind_task(&fixture, task.id.as_str(), RewindAction::Restore, Some(seq))
        .await
        .expect("结束了也能退");
    let applied = response.applied.expect("有恢复回执");
    assert!(
        applied
            .files
            .as_deref()
            .is_some_and(|text| text.contains("文件退回到那一步之前")),
        "文件要真退：{:?}",
        applied.files
    );

    assert_eq!(std::fs::read(sub.join("a.txt")).unwrap(), b"one\n");
    assert_eq!(
        std::fs::read(sub.join("nested.bin")).unwrap(),
        [0u8, 1, 2, 255]
    );

    let after = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(
        tasks_store(fixture.data()).stage(&task.id).unwrap(),
        stage_before,
        "任务状态不变"
    );
    assert_eq!(attempt_count(&after), attempts_before, "没有新 Attempt");
    assert_eq!(
        after.latest_attempt().map(|attempt| attempt.id),
        before.latest_attempt().map(|attempt| attempt.id),
        "还是原来那次 Attempt"
    );

    // 对话收起：恢复区间盖住选中的那句；再看菜单，那句不再出现。
    let after_events = task_session_events(&fixture, &after);
    let ranges = session::rewound_ranges(&after_events);
    assert!(
        ranges
            .iter()
            .any(|(start, end)| *start == seq && *end >= last_before),
        "恢复区间要盖住这句到恢复前：{ranges:?}"
    );
    let listed = rewind_task(&fixture, task.id.as_str(), RewindAction::List, None)
        .await
        .expect("list");
    assert!(
        listed
            .messages
            .iter()
            .all(|message| !message.text.contains("把 sub 删掉")),
        "收起后菜单里不该再有这句：{:?}",
        listed.messages
    );
}

/// 有宿主（报告后后台命令还活着）时，taskId 恢复走宿主，文件退回来。
#[tokio::test]
async fn a_retained_host_rewinds_files_through_the_task_id() {
    let fixture = Fixture::new().await;
    set_bash(&fixture.host, true).await;
    let sub = fixture.cwd.path().join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    std::fs::write(sub.join("a.txt"), b"one\n").unwrap();

    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(1, "call-r1", "ready", "第一轮好了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    let task = fixture.accept_args(false, scoped_write_args(), 1).await;
    wait_until("第一轮结束", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    wait_task_idle(&fixture, task.id.as_str()).await;

    // 第二轮：后台命令删掉 sub 并留着，报告后宿主保留（后台命令还在跑）。
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            1,
            "call-bg",
            "bash",
            &serde_json::json!({
                "description": "删掉后等着",
                "command": "rm -rf sub; python3 -c 'import time; time.sleep(300)'",
                "run_in_background": true
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(2, "call-r2", "ready", "删了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    say_to_task(
        &fixture,
        task.id.as_str(),
        "把 sub 删掉，然后我退回这一步之前",
    )
    .await;
    wait_until("sub 删掉且宿主保留", || {
        !sub.exists()
            && fixture
                .host
                .task_runtime()
                .expect("runtime")
                .running_host_for_task(task.id.as_str())
                .is_some()
    })
    .await;
    // 报告之后这一轮还要收尾（模型最后一句）；等宿主真空闲再退。
    {
        let host = fixture
            .host
            .task_runtime()
            .expect("runtime")
            .running_host_for_task(task.id.as_str())
            .expect("宿主保留");
        host.agent().idle().await;
        assert!(!host.agent().is_running(), "这一轮已收尾");
    }

    let before = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    let attempts_before = attempt_count(&before);
    let events = task_session_events(&fixture, &before);
    let seq = user_message_seq(&events, "把 sub 删掉");
    let response = rewind_task(&fixture, task.id.as_str(), RewindAction::Restore, Some(seq))
        .await
        .expect("有宿主时任务恢复");
    let applied = response.applied.expect("有恢复回执");
    assert!(
        applied
            .files
            .as_deref()
            .is_some_and(|text| text.contains("文件退回到那一步之前")),
        "{:?}",
        applied.files
    );
    assert_eq!(std::fs::read(sub.join("a.txt")).unwrap(), b"one\n");
    let after = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(attempt_count(&after), attempts_before, "恢复不建新 Attempt");

    // 收尾：停掉保留的后台命令，别把 sleep 留给测试进程。
    drop(
        fixture
            .host
            .dispatch(Call::TaskStop(TaskStopRequest {
                task_id: task.id.as_str().to_owned(),
                mode: StopMode::Now,
            }))
            .await,
    );
    wait_task_idle(&fixture, task.id.as_str()).await;
}

const SUMMARY_MARKER: &str = "acting as a compaction engine for this AI coding assistant";

/// 结束任务的正式总结：用量落盘后按这次事务自己的区间叫醒任务头一次，同一日志读得回。
#[tokio::test]
async fn finished_task_summary_with_usage_notifies_the_task_head_once() {
    let fixture = Fixture::new().await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");
    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("task-changed 通道");

    fixture
        .router
        .push_thin(crate::common::text_sse("## 起点总结\n- 这一句之后压好了"));
    rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect("结束了也能从这里起总结");
    assert_eq!(
        changed.try_recv().expect("摘要用量要叫醒任务头"),
        task.id.as_str()
    );
    assert!(changed.try_recv().is_err(), "同一笔用量只叫醒一次");

    let after = task_session_events(&fixture, &task);
    assert!(
        after.iter().any(|event| matches!(
            &event.kind,
            session::EventKind::CompactionSummary {
                usage: Some(usage),
                ..
            } if !usage.is_empty()
        )),
        "这次摘要的用量在同一会话日志里读得回"
    );
}

/// 没有用量的成功总结不叫醒任务头：价格没有任何新事实。
#[tokio::test]
async fn finished_task_summary_without_usage_does_not_notify() {
    let fixture = Fixture::new().await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");
    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("task-changed 通道");

    fixture
        .router
        .push_thin(crate::common::text_sse_without_usage(
            "## 无量总结\n- 这一句之后压好了",
        ));
    rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect("没有用量也能成功总结");
    assert!(changed.try_recv().is_err(), "没有用量不改已显示的价格");

    let after = task_session_events(&fixture, &task);
    assert!(
        after.iter().any(|event| matches!(
            &event.kind,
            session::EventKind::CompactionSummary { usage: None, .. }
        )),
        "总结确实落盘了，只是没有用量"
    );
}

/// end 写失败（这条事务没有 end）：原错误照回，已落盘的用量读得回，正式通知一次、不双发。
/// 临时宿主没有监视循环，走的是和运行中同一条「本次固定区间」读法。
#[tokio::test]
async fn a_finished_task_summary_that_fails_to_end_keeps_the_error_usage_and_notifies_once() {
    let fixture = Fixture::with_log_failure(LogFailAfter::Replace).await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");
    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("task-changed 通道");

    fixture
        .router
        .push_thin(crate::common::text_sse("## 起点总结\n- end 会失败"));
    let error = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect_err("end 写失败要按原错误报回");
    assert!(
        error.to_string().contains("File too large"),
        "原错误照回：{error}"
    );
    assert_eq!(
        changed.try_recv().expect("已报用量要叫醒任务头"),
        task.id.as_str()
    );
    assert!(changed.try_recv().is_err(), "同一笔用量只叫醒一次，不双发");

    let after = task_session_events(&fixture, &task);
    let id = after
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::CompactionSummary {
                compaction_id,
                usage: Some(usage),
                ..
            } if !usage.is_empty() => Some(compaction_id.clone()),
            _ => None,
        })
        .expect("这次摘要的用量在同一会话日志里读得回");
    assert!(
        !after.iter().any(|event| matches!(
            &event.kind,
            session::EventKind::CompactionEnd { compaction_id: end, .. } if *end == id
        )),
        "end 写失败：这条事务没有 end"
    );
}

/// 同一条 end 写失败、但没有用量：价格没有新事实，不通知。
#[tokio::test]
async fn a_finished_task_summary_that_fails_to_end_without_usage_does_not_notify() {
    let fixture = Fixture::with_log_failure(LogFailAfter::Replace).await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");
    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("task-changed 通道");

    fixture
        .router
        .push_thin(crate::common::text_sse_without_usage("## 无量总结"));
    rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect_err("end 写失败照回原错误");
    assert!(changed.try_recv().is_err(), "没有用量不叫醒");
}

/// 同一句并发两发总结：一发成功写入、一发按正式校验被拒；只有写入的那一发按自己的
/// 区间叫醒一次，被拒的那发不能拿前一段的用量再叫醒。
#[tokio::test]
async fn interleaved_summaries_wake_only_for_the_transaction_that_wrote_usage() {
    let fixture = Fixture::new().await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");
    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("task-changed 通道");

    fixture
        .router
        .push_thin(crate::common::text_sse("## 起点总结\n- 这一句之后压好了"));
    let first = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    );
    let second = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    );
    let (first, second) = tokio::join!(first, second);
    let successes = [first.as_ref(), second.as_ref()]
        .iter()
        .filter(|result| result.is_ok())
        .count();
    assert_eq!(
        successes, 1,
        "同一句并发总结只能有一个成功：{first:?} / {second:?}"
    );
    let rejection = [first, second]
        .into_iter()
        .find_map(Result::err)
        .expect("一发被正式拒绝");
    assert!(
        rejection.to_string().contains("藏起来"),
        "被拒要能读：{rejection}"
    );
    let mut notifications = Vec::new();
    while let Ok(task_id) = changed.try_recv() {
        notifications.push(task_id);
    }
    assert_eq!(
        notifications,
        vec![task.id.as_str().to_owned()],
        "被拒的那发不能拿成功那发的用量再叫醒一次"
    );
}

/// 请求体里带摘要指令的那几次请求（任务会话的摘要）。
fn summary_requests(fixture: &Fixture) -> Vec<serde_json::Value> {
    fixture
        .router
        .bodies(true)
        .iter()
        .filter(|body| body.contains(SUMMARY_MARKER))
        .map(|body| serde_json::from_str(body).expect("请求体 JSON"))
        .collect()
}

/// 摘要请求跟着任务的冻结模型；档和这段对话的普通请求一致（不是空解析、不是目录兜底）。
fn assert_summary_request_follows_conversation(fixture: &Fixture, task: &Task) {
    let requests = summary_requests(fixture);
    assert_eq!(requests.len(), 1, "摘要只发一次请求");
    let summary = &requests[0];
    assert_eq!(summary["model"], serde_json::json!(task.model.model));
    let normal = fixture
        .router
        .bodies(true)
        .into_iter()
        .rev()
        .find(|body| !body.contains(SUMMARY_MARKER))
        .map(|body| serde_json::from_str::<serde_json::Value>(&body).expect("请求体 JSON"))
        .expect("普通请求");
    assert_eq!(
        summary["thinking"], normal["thinking"],
        "摘要的思考档跟普通请求一致"
    );
    assert_eq!(
        summary["output_config"], normal["output_config"],
        "摘要的档跟普通请求一致"
    );
}

/// 会话日志里这次 checkpoint 的实际模型/连接：跟任务冻结值一致，正常收尾。
fn assert_summary_logged_for_task(fixture: &Fixture, task: &Task) {
    let events = task_session_events(fixture, task);
    let (provider, summary_model, connection) = events
        .iter()
        .find_map(|event| match &event.kind {
            session::EventKind::CompactionSummary {
                llm_stream_call: true,
                provider,
                model,
                connection,
                ..
            } => Some((provider.clone(), model.clone(), connection.clone())),
            _ => None,
        })
        .expect("compaction/summary");
    assert_eq!(provider, "deepseek");
    assert_eq!(summary_model, task.model.model);
    assert_eq!(
        connection.as_deref(),
        Some(task.model.connection.as_str()),
        "摘要记任务冻结的连接"
    );
    assert!(
        events.iter().any(|event| matches!(
            &event.kind,
            session::EventKind::CompactionEnd { error: None, .. }
        )),
        "checkpoint 要收尾成功"
    );
}

/// 一个已结束的任务：第一轮里先跑一条等命令给用户说话留时间，用户的话都落在这同一轮里，
/// 然后 ThinAgent 报 ready 收尾。不另开 Attempt，结束后也没有迟到的模型请求。
async fn finished_task_with_lines(fixture: &Fixture, lines: &[&str]) -> Task {
    set_bash(&fixture.host, true).await;
    fixture.router.push_thin_for_title(
        "改一下判重",
        crate::common::tool_use_sse(
            0,
            "call-hold",
            "bash",
            &serde_json::json!({
                "description": "等用户说一句",
                "command": "python3 -c 'import time; time.sleep(6)'",
                "timeoutMs": 30000
            })
            .to_string(),
        ),
    );
    fixture.router.push_thin_for_title(
        "改一下判重",
        report_sse(1, "call-r1", "ready", "第一轮好了", None),
    );
    fixture
        .router
        .push_thin_for_title("改一下判重", crate::common::text_sse("done"));
    let task = fixture.accept_args(false, scoped_write_args(), 1).await;
    // 第一份请求（等命令）到了，说明这一轮在跑；用户的话现在说进去，落在同一轮。
    wait_until("任务第一轮开跑", || {
        !fixture.router.bodies(true).is_empty()
    })
    .await;
    for line in lines {
        say_to_task(fixture, task.id.as_str(), line).await;
    }
    wait_until("第一轮结束、宿主撤掉", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some_and(|attempt| attempt.ended_at.is_some())
            && fixture
                .host
                .task_runtime()
                .expect("runtime")
                .running_host_for_task(task.id.as_str())
                .is_none()
    })
    .await;
    tasks_store(fixture.data()).task(&task.id).unwrap().unwrap()
}

/// 任务页「从这里起总结」在任务结束后要真成功：临时宿主没有普通轮，也要有本轮解析。
#[tokio::test]
async fn a_finished_task_summarizes_from_with_the_frozen_task_model() {
    let fixture = Fixture::new().await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let attempts_before = attempt_count(&task);
    let stage_before = tasks_store(fixture.data()).stage(&task.id).unwrap();
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");

    fixture
        .router
        .push_thin(crate::common::text_sse("## 起点总结\n- 这一句之后压好了"));
    let applied = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect("结束了也能从这里起总结")
    .applied
    .expect("有总结回执");
    assert_eq!(applied.start_seq, seq, "从这里起：区间从选中这句开始");
    assert!(applied.checkpoint_seq.is_some(), "要真的落一份 checkpoint");

    assert_summary_request_follows_conversation(&fixture, &task);
    assert_summary_logged_for_task(&fixture, &task);

    let after = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(attempt_count(&after), attempts_before, "总结不建新 Attempt");
    assert_eq!(
        tasks_store(fixture.data()).stage(&task.id).unwrap(),
        stage_before,
        "任务状态不变"
    );
}

/// 任务页「总结到这里为止」同样走临时宿主；选中句之前的段压成 checkpoint。
#[tokio::test]
async fn a_finished_task_summarizes_up_to_with_the_frozen_task_model() {
    let fixture = Fixture::new().await;
    let task =
        finished_task_with_lines(&fixture, &["第一句：在跑时说的", "总结到这里为止的那句"]).await;
    let attempts_before = attempt_count(&task);
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "总结到这里为止的那句");

    fixture
        .router
        .push_thin(crate::common::text_sse("## 前半段总结\n- 这句之前的压好了"));
    let applied = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeUpTo,
        Some(seq),
    )
    .await
    .expect("结束了也能总结到这里为止")
    .applied
    .expect("有总结回执");
    assert!(applied.start_seq < seq, "区间在选中句之前");
    assert!(applied.end_seq < seq, "选中的那句留着：{applied:?}");
    assert!(applied.checkpoint_seq.is_some(), "要真的落一份 checkpoint");

    assert_summary_request_follows_conversation(&fixture, &task);
    assert_summary_logged_for_task(&fixture, &task);

    let after = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(attempt_count(&after), attempts_before, "总结不建新 Attempt");
}

/// 指定的压缩模型配置坏了：照实报配置原因，不把「没有解析器」给用户，也不换回对话模型。
#[tokio::test]
async fn a_refused_summary_reports_the_real_cause_not_the_missing_resolver() {
    let fixture = Fixture::new().await;
    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");

    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("task-changed 通道");

    // 真实配置拒绝：后台压缩指定了一个不存在的连接。
    std::fs::write(
        fixture.data().join("settings.json"),
        serde_json::json!({
            "background": {
                "compaction": {
                    "mode": "model",
                    "connection": "missing-connection",
                    "model": "missing-model"
                }
            }
        })
        .to_string(),
    )
    .unwrap();

    let error = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect_err("配置坏了总结要失败");
    let message = error.to_string();
    assert!(
        message.contains("压缩指定的模型用不了"),
        "报真实配置原因：{message}"
    );
    assert!(
        message.contains("missing-connection"),
        "原因里要指出哪条连接：{message}"
    );
    assert!(
        !message.contains("没有模型解析"),
        "不能把缺解析器的旧错给用户：{message}"
    );
    assert!(
        !message.contains("没有注入解析器"),
        "不能把缺解析器的旧错给用户：{message}"
    );

    assert!(
        summary_requests(&fixture).is_empty(),
        "配置拒绝时不该发摘要请求，更不能换回对话模型重发"
    );
    let after_events = task_session_events(&fixture, &task);
    assert!(
        after_events.iter().any(|event| matches!(
            &event.kind,
            session::EventKind::CompactionEnd {
                error: Some(text),
                ..
            } if text.contains("压缩指定的模型用不了")
        )),
        "失败原因要落日志"
    );
    assert!(
        !after_events
            .iter()
            .any(|event| matches!(&event.kind, session::EventKind::CompactionSummary { .. })),
        "失败不写摘要"
    );
    assert!(
        changed.try_recv().is_err(),
        "正式拒绝没有新用量，不叫醒任务头"
    );
    let after = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(
        attempt_count(&after),
        attempt_count(&task),
        "总结失败也不建新 Attempt"
    );
}

async fn task_usage(fixture: &Fixture, task_id: &str, header: bool) -> service::TaskUsageView {
    let response = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: header.then_some(service::TaskReadView::Header),
            task_id: task_id.to_owned(),
            before_seq: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = response else {
        panic!("task-read 响应");
    };
    read.task.usage.expect("任务带用量")
}

/// 任务结束后做的总结会把摘要请求的用量算进任务头；两种读形态同一份。
/// 被拒的总结没有写用量，价格不动；不建新 Attempt、不改任务状态。
#[tokio::test]
async fn finished_task_summary_adds_its_usage_to_the_task_head() {
    let fixture = Fixture::new().await;
    let keyring = credentials::Keyring::open(
        fixture.data().to_path_buf(),
        Some(&fixture.data().join("identity.txt")),
    )
    .expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "deepseek-flash".to_owned(),
            endpoint: fixture._server.uri(),
            api_key: "test-key".to_owned(),
            preset: Some("deepseek".to_owned()),
            models: None,
            auth_header: None,
        })
        .expect("存连接");

    let task = finished_task_with_lines(&fixture, &["这一句之后全部总结"]).await;
    let attempts_before = attempt_count(&task);
    let stage_before = tasks_store(fixture.data()).stage(&task.id).unwrap();
    let before = task_usage(&fixture, task.id.as_str(), false).await;
    assert!(
        before.cost_cents.is_some(),
        "测试起点要是已定价的请求：{before:?}"
    );

    let events = task_session_events(&fixture, &task);
    let seq = user_message_seq(&events, "这一句之后全部总结");
    // 摘要请求报一份足量用量，让头部金额增量在「分」这一级看得见。
    let summary = crate::common::text_sse("## 起点总结\n- 这一句之后压好了")
        .replace("\"input_tokens\":50", "\"input_tokens\":1000000");
    fixture.router.push_thin(summary);
    rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(seq),
    )
    .await
    .expect("结束了也能从这里起总结");

    let after_full = task_usage(&fixture, task.id.as_str(), false).await;
    let after_header = task_usage(&fixture, task.id.as_str(), true).await;
    assert_eq!(after_full, after_header, "两种形态的头部用量一致");
    assert!(
        after_full.cost_cents.unwrap_or_default() > before.cost_cents.unwrap_or_default(),
        "摘要用量要让价格非零增长：{before:?} -> {after_full:?}"
    );
    assert!(after_full.tokens > before.tokens);
    let after_task = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(
        attempt_count(&after_task),
        attempts_before,
        "总结不建新 Attempt"
    );
    assert_eq!(
        tasks_store(fixture.data()).stage(&task.id).unwrap(),
        stage_before,
        "任务状态不变"
    );

    // 被拒的总结在开始前就退：日志里没有新的摘要，价格不动。
    let rejected = rewind_task(
        &fixture,
        task.id.as_str(),
        RewindAction::SummarizeFrom,
        Some(9_999_999),
    )
    .await
    .expect_err("找不到的序号要拒绝");
    assert!(
        rejected.to_string().contains("找不到这句"),
        "拒绝原因要能读：{rejected}"
    );
    let after_reject = task_usage(&fixture, task.id.as_str(), false).await;
    assert_eq!(after_reject, after_full, "没有写用量就不改价");
}
