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

/// 任务跑到一半改了档位表里的预算：下一次请求用新解析（每轮读同一份设置缓存）。
#[tokio::test]
async fn a_settings_change_reaches_the_running_tasks_next_request() {
    use credentials::{Keyring, ModelEffortVariant, ModelRow, NewConnection};

    fn save_budget(dir: &std::path::Path, budget: u64) {
        let identity = dir.join("identity.txt");
        let keyring = Keyring::open(dir, Some(&identity)).expect("keyring");
        keyring
            .save_connection(NewConnection {
                id: "deepseek".to_owned(),
                name: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                endpoint: "http://127.0.0.1:1".to_owned(),
                api_key: "sk-test".to_owned(),
                preset: Some("deepseek".to_owned()),
                models: Some(vec![ModelRow {
                    id: "deepseek-flash".to_owned(),
                    name: None,
                    context_window: None,
                    max_tokens: None,
                    price_input: None,
                    price_output: None,
                    price_cache_read: None,
                    price_cache_write: None,
                    input: None,
                    reasoning_kind: Some("effort".to_owned()),
                    efforts: Some(vec!["low".to_owned(), "high".to_owned()]),
                    effort_table: Some(vec![ModelEffortVariant {
                        name: "high".to_owned(),
                        body: serde_json::json!({
                            "thinking": {"type": "enabled", "budget_tokens": budget}
                        }),
                        headers: Default::default(),
                    }]),
                    overrides_by: Default::default(),
                }]),
                auth_header: None,
            })
            .expect("保存 deepseek 连接");
    }

    let fixture = Fixture::new().await;
    let title = "改档任务";
    save_budget(fixture.data(), 2_000);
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
    // 第一次回复慢一点：在这段时间里改设置，下一次请求才读得到。
    fixture.router.set_thin_delay(Duration::from_secs(2));
    let task = dispatch_task(&fixture, title).await;
    wait_until("任务第一次请求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains(title))
    })
    .await;

    save_budget(fixture.data(), 4_000);
    say_in_task_dialog(&fixture.host, &task, "继续").await;
    wait_until("任务下一次请求带补充", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains(title) && body.contains("继续"))
    })
    .await;
    fixture.router.clear_thin_delay();

    let bodies = fixture.router.bodies(true);
    let budget_of = |body: &str| -> u64 {
        let request: Value = serde_json::from_str(body).expect("请求体 JSON");
        request["thinking"]["budget_tokens"]
            .as_u64()
            .expect("思考预算")
    };
    let first = bodies
        .iter()
        .find(|body| body.contains(title))
        .expect("第一次请求");
    assert_eq!(budget_of(first), 2_000, "第一次请求读的是改前的 2000");
    let second = bodies
        .iter()
        .find(|body| body.contains(title) && body.contains("继续"))
        .expect("改档后的下一次请求");
    assert_eq!(
        budget_of(second),
        4_000,
        "任务里改档后，下一次请求用新的预算：{second}"
    );
}
