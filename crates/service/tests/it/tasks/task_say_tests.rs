//! Kind 对在跑任务补一句话：原话在前、Kind 的补充标来源，直接进这一轮，不出卡。

use super::*;

async fn dispatch_task(fixture: &Fixture, title: &str) -> Task {
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &serde_json::json!({
            "title": title,
            "quote": "查一下",
            "requirement": "查一下现状",
            "dod": "有结论",
        })
        .to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("已派出"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-accept", "查一下")))
        .await
        .expect("发送");
    let store = tasks_store(fixture.data());
    wait_until("任务出现", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == title))
    })
    .await;
    store
        .all_tasks()
        .expect("任务")
        .into_iter()
        .find(|task| task.title == title)
        .expect("刚受理的任务")
}

/// ⑤：task_say 带 Kind 的补充，任务下一次请求里用户原话在前、补充标来源；不出卡。
#[tokio::test]
async fn kind_supplement_reaches_the_running_turn_with_its_source() {
    let fixture = Fixture::new().await;
    let title = "查现状";
    let task = dispatch_task(&fixture, title).await;
    // 第一次请求后给个慢响应，任务停在当前这一轮；下一轮请求会带 Steer 进去的话。
    fixture.router.set_thin_delay(Duration::from_secs(2));
    fixture.router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "call-todo",
            "todo_write",
            &serde_json::json!({"todos": [{"content": "查", "status": "in_progress"}]}).to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title(title, report_sse(2, "call-report", "ready", "查好了", None));
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("done"));
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    wait_until("任务第一次请求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains(title))
    })
    .await;

    // 用户在 Kind 里说一句；Kind 调 task_say，把原话和它自己的补充一起送去。
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-say",
        "task_say",
        &serde_json::json!({
            "task_id": task.id.as_str(),
            "quote": "告诉它换办法",
            "kind_note": "先读本机缓存，再决定要不要联网",
        })
        .to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("说了"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-say", "告诉它换办法")))
        .await
        .expect("发送");

    wait_until("任务下一次请求带补充", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .filter(|body| body.contains(title))
            .any(|body| body.contains("Kind 的补充（不算用户要求）：先读本机缓存"))
    })
    .await;
    fixture.router.clear_thin_delay();

    let body = fixture
        .router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains(title))
        .find(|body| body.contains("Kind 的补充（不算用户要求）：先读本机缓存"))
        .expect("带补充的请求");
    let user_at = body.find("告诉它换办法").expect("用户原话在请求里");
    let note_at = body
        .find("Kind 的补充（不算用户要求）：先读本机缓存")
        .expect("补充标了来源");
    assert!(user_at < note_at, "用户原话在前、补充在后：{body}");
    assert!(
        !body.contains("这张卡") && !body.contains("确认卡"),
        "送话不出卡"
    );
}
