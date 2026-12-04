//! 任务的 ThinAgent 压缩：和根 Kind 读同一份 background.compaction，改了下一次生效。

use super::*;

use credentials::{Keyring, ModelRow, NewConnection};

const TITLE: &str = "压缩跟后台设置";

fn row(id: &str, context_window: u64) -> ModelRow {
    ModelRow {
        id: id.to_owned(),
        name: Some(id.to_owned()),
        context_window: Some(context_window),
        max_tokens: None,
        price_input: None,
        price_output: None,
        price_cache_read: None,
        price_cache_write: None,
        input: None,
        reasoning_kind: None,
        efforts: None,
        effort_table: None,
        overrides_by: Default::default(),
    }
}

fn save_connection(data: &Path, id: &str, model: &str, endpoint: &str, context_window: u64) {
    let identity = data.join("identity.txt");
    let keyring = Keyring::open(data, Some(&identity)).expect("keyring");
    keyring
        .save_connection(NewConnection {
            id: id.to_owned(),
            name: id.to_owned(),
            model: model.to_owned(),
            endpoint: endpoint.to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(vec![row(model, context_window)]),
            auth_header: None,
        })
        .expect("保存连接");
}

async fn set_compaction(host: &RootHost, connection: &str, model: &str, effort: &str) {
    let response = host
        .dispatch(Call::BackgroundModelsUpdate(
            service::BackgroundModelsUpdateRequest {
                compaction: Some(service::BackgroundChoiceInput {
                    mode: "model".to_owned(),
                    connection: Some(connection.to_owned()),
                    model: Some(model.to_owned()),
                    effort: Some(effort.to_owned()),
                }),
                dream: None,
            },
        ))
        .await
        .expect("改后台压缩模型");
    let Response::BackgroundModelsUpdate(view) = response else {
        panic!("不是后台设置回执");
    };
    assert_eq!(view.compaction.current_connection, connection);
    assert_eq!(view.compaction.current_model, model);
}

fn summaries(router: &Router) -> Vec<Value> {
    router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains("compaction engine"))
        .map(|body| serde_json::from_str(&body).expect("摘要请求是 JSON"))
        .collect()
}

async fn say(host: &RootHost, task: &Task, text: &str) {
    host.dispatch(Call::TaskSay(service::TaskSayRequest {
        task_id: task.id.as_str().to_owned(),
        text: text.to_owned(),
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
    }))
    .await
    .expect("任务里说一句");
}

#[tokio::test]
async fn a_task_compaction_uses_the_background_model_and_rereads_it_each_turn() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    // 任务自己的连接窗口调小，几百 KB 的历史就能越过压缩阈值；Kind 的短对话不会。
    save_connection(
        data.path(),
        "deepseek",
        "deepseek-flash",
        &server.uri(),
        60_000,
    );
    save_connection(
        data.path(),
        "other",
        "MiniMax-M2.7",
        &server.uri(),
        DEFAULT_CONTEXT_WINDOW,
    );
    save_connection(
        data.path(),
        "third",
        "MiniMax-M4",
        &server.uri(),
        DEFAULT_CONTEXT_WINDOW,
    );
    let host = open_host(&server, data.path(), cwd.path()).await;
    set_compaction(&host, "other", "MiniMax-M2.7", "high").await;

    let args = serde_json::json!({
        "title": TITLE,
        "quote": "查一下",
        "requirement": "查一下现状",
        "dod": "有结论",
        "cwd": cwd.path().to_string_lossy(),
    });
    router.push_thin_for_title(TITLE, crate::common::text_sse("先看"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("压缩摘要一"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("看过了"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("压缩摘要二"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("又看过了"));
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &args.to_string(),
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    host.dispatch(Call::Send(send(&host, "kind-1", "查一下")))
        .await
        .expect("发送");

    let store = tasks_store(data.path());
    wait_until("任务出现", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == TITLE))
    })
    .await;
    let task = store
        .all_tasks()
        .expect("任务")
        .into_iter()
        .find(|task| task.title == TITLE)
        .expect("刚受理的任务");
    wait_until("任务的第一个请求", || {
        router.bodies(true).iter().any(|body| body.contains(TITLE))
    })
    .await;

    // 第二轮：任务对话里塞一大段，越过窗口阈值后压缩。指定的是 other/M2.7/high。
    let huge = format!("再看看 {}", "x".repeat(400_000));
    let before = summaries(&router).len();
    say(&host, &task, &huge).await;
    wait_until("任务第二次请求前的压缩", || {
        summaries(&router).len() > before
    })
    .await;
    let first = summaries(&router).pop().expect("摘要请求");
    assert_eq!(first["model"], "MiniMax-M2.7", "压缩用后台指定的模型");
    assert_eq!(
        first["thinking"]["budget_tokens"], 24_000,
        "压缩用后台指定的 high 档"
    );

    // 改后台设置，不重开任务、不重新派；下一次压缩就用新的。
    set_compaction(&host, "third", "MiniMax-M4", "medium").await;
    let before = summaries(&router).len();
    let huge = format!("再查一遍 {}", "x".repeat(400_000));
    say(&host, &task, &huge).await;
    wait_until("改设置后的下一次压缩", || {
        summaries(&router).len() > before
    })
    .await;
    let second = summaries(&router).pop().expect("摘要请求");
    assert_eq!(second["model"], "MiniMax-M4", "改设置下一次生效");
    assert_eq!(
        second["thinking"]["budget_tokens"], 10_000,
        "档也跟着下一次生效"
    );

    // 任务的对话主请求仍然用它冻结的模型：后台只管压缩。
    let main = router
        .bodies(true)
        .into_iter()
        .rev()
        .find(|body| !body.contains("compaction engine"))
        .expect("任务主请求");
    assert!(
        main.contains("\"model\":\"deepseek-flash\""),
        "对话主请求不该被压缩设置换模型：{main}"
    );
    host.shutdown().await;
}
