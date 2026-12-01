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
