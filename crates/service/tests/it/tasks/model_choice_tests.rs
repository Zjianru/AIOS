//! 派工时写明连接/模型/档——冻结、任务头、开跑请求、校验拒绝、
//! 指定模型后来用不了停下不换、改好后接着做、旧任务照旧。

use super::*;

use std::path::PathBuf;
use std::sync::Arc;

use credentials::{Keyring, ModelRow, NewConnection};
use model::{DEFAULT_CONTEXT_WINDOW, DeepSeekConfig, Effort};
use service::{ModelFactory, TaskContinueRequest};

fn row(id: &str) -> ModelRow {
    ModelRow {
        id: id.to_owned(),
        name: Some(id.to_owned()),
        context_window: Some(200_000),
        max_tokens: None,
        price_input: None,
        price_output: None,
        price_cache_read: None,
        price_cache_write: None,
        input: None,
        reasoning_kind: Some("effort".to_owned()),
        efforts: Some(vec![
            "low".to_owned(),
            "medium".to_owned(),
            "high".to_owned(),
        ]),
        effort_table: None,
        overrides_by: Default::default(),
    }
}

fn save_connection(data: &Path, models: &[&str]) {
    let identity = data.join("identity.txt");
    let keyring = Keyring::open(data, Some(&identity)).expect("keyring");
    keyring
        .save_connection(NewConnection {
            id: "custom".to_owned(),
            name: "custom".to_owned(),
            model: "MiniMax-M4".to_owned(),
            endpoint: "https://example.invalid".to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(models.iter().map(|id| row(id)).collect()),
            auth_header: None,
        })
        .expect("保存连接");
}

/// 严格按 Keyring 的连接/模型解析：连接或模型没了就报错，绝不回退到别的模型。
fn strict_factory(data: PathBuf, base_url: String) -> ModelFactory {
    Arc::new(move |wanted: Option<&session::ModelSelection>| {
        let identity = data.join("identity.txt");
        let keyring = Keyring::open(&data, Some(&identity)).map_err(|error| error.to_string())?;
        let view = keyring.view();
        if let Some(problem) = view.key_file.problem.as_deref() {
            return Err(problem.to_owned());
        }
        let connection_id = wanted
            .map(|selection| selection.connection.clone())
            .unwrap_or_else(|| "custom".to_owned());
        let connection = view
            .connections
            .iter()
            .find(|connection| connection.id == connection_id)
            .ok_or_else(|| format!("连接 {connection_id} 不存在"))?;
        let model = wanted
            .map(|selection| selection.model.clone())
            .unwrap_or_else(|| connection.model.clone());
        let rows = connection.models.as_deref().unwrap_or_default();
        if !rows.iter().any(|row| row.id == model) {
            return Err(format!("模型 {model} 不在连接 {connection_id} 里"));
        }
        let effort = wanted
            .map(|selection| selection.effort_wanted.clone())
            .unwrap_or_else(|| "medium".to_owned());
        Ok((
            connection.id.clone(),
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model,
                max_tokens: 2048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new(effort),
                tool_update: None,
                supports_images: false,
            },
            Some(crate::common::test_credential(&data)),
        ))
    })
}

async fn open_model_host(server: &MockServer, data: &Path, cwd: &Path) -> RootHost {
    let data_dir = data.to_path_buf();
    let identity = data_dir.join("identity.txt");
    open_host_with(server, data, cwd, |options| {
        options.identity = Some(identity);
        options.credentials = None;
        options.model_factory = Some(strict_factory(data_dir, server.uri()));
    })
    .await
}

fn model_args(connection: &str, model: &str, effort: &str, quote: &str) -> Value {
    serde_json::json!({
        "title": quote,
        "quote": quote,
        "requirement": quote,
        "dod": "有结果",
        "cwd": "/tmp",
        "connection": connection,
        "model": model,
        "effort": effort,
    })
}

#[tokio::test]
async fn a_written_model_is_frozen_shown_on_the_header_and_used_by_the_launch_request() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_connection(data.path(), &["MiniMax-M4", "MiniMax-M5"]);
    let host = open_model_host(&server, data.path(), cwd.path()).await;
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);

    let title = "用指定的模型跑";
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept-model",
        "task_accept",
        &model_args("custom", "MiniMax-M5", "high", title).to_string(),
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    host.dispatch(Call::Send(send(&host, "kind-model-1", title)))
        .await
        .expect("发送");
    let store = tasks_store(data.path());
    wait_until("任务出现在库里", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == title))
    })
    .await;
    let task = store
        .all_tasks()
        .unwrap()
        .into_iter()
        .find(|task| task.title == title)
        .unwrap();
    assert_eq!(task.model.connection, "custom");
    assert_eq!(task.model.model, "MiniMax-M5");
    assert_eq!(task.model.effort_wanted, "high");
    let sources = task.model_sources.expect("任务要有模型来源");
    assert_eq!(sources.connection, tasks::ModelSource::Specified);
    assert_eq!(sources.model, tasks::ModelSource::Specified);
    assert_eq!(sources.effort, tasks::ModelSource::Specified);

    // 任务头（task-read）显示同一份和三项来源。
    let Response::TaskRead(read) = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: None,
            task_id: task.id.as_str().to_owned(),
            before_seq: None,
        }))
        .await
        .expect("读任务")
    else {
        panic!("TaskRead 响应");
    };
    let choice = read.task.model_choice.expect("任务头要有模型选择");
    assert_eq!(choice.connection, "custom");
    assert_eq!(choice.model, "MiniMax-M5");
    assert_eq!(choice.effort, "high");
    assert_eq!(choice.connection_source, "specified");
    assert_eq!(choice.model_source, "specified");
    assert_eq!(choice.effort_source, "specified");

    router.push_thin_for_title(title, report_sse(1, "call-report", "ready", "做完了", None));
    router.push_thin_for_title(title, crate::common::text_sse("done"));
    runtime.set_pump_paused(false);
    wait_until("任务跑完", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.latest_report()
                .is_some_and(|report| report.state == ReportState::Ready)
        })
    })
    .await;

    let bodies = router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains(title))
        .collect::<Vec<_>>();
    assert!(!bodies.is_empty(), "ThinAgent 至少发一次请求");
    for body in &bodies {
        let request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["model"], "MiniMax-M5", "开跑请求用写明的模型");
        assert_eq!(
            request["output_config"]["effort"], "high",
            "开跑请求用写明的档：{request}"
        );
        assert_eq!(request["thinking"]["budget_tokens"], 24_000, "{request}");
    }
    host.shutdown().await;
}

#[tokio::test]
async fn written_model_errors_reject_the_call_and_create_nothing() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_connection(data.path(), &["MiniMax-M4"]);
    let host = open_model_host(&server, data.path(), cwd.path()).await;
    host.task_runtime().expect("runtime").set_pump_paused(true);

    let cases: [(&str, Value, &str); 2] = [
        (
            "不存在的模型",
            model_args("custom", "no-such-model", "high", "不存在的模型"),
            "可用列表里",
        ),
        (
            "档不在表里",
            model_args("custom", "MiniMax-M4", "max", "档不在表里"),
            "档位表里",
        ),
    ];
    for (index, (label, args, expected)) in cases.into_iter().enumerate() {
        router.push_kind(crate::common::tool_use_sse(
            index * 2,
            &format!("call-bad-{index}"),
            "task_accept",
            &args.to_string(),
        ));
        router.push_kind(crate::common::text_sse("没派"));
        let request_id = format!("kind-bad-{index}");
        host.dispatch(Call::Send(send(&host, &request_id, label)))
            .await
            .expect("发送");
        crate::common::wait_turns(&host, data.path(), index + 1).await;
        let results = crate::common::read_root_events(data.path());
        let last = results
            .iter()
            .rev()
            .find_map(|event| match &event.kind {
                session::EventKind::ToolResult { message, .. } => Some(
                    message
                        .content
                        .iter()
                        .filter_map(model::ContentBlock::as_text)
                        .collect::<String>(),
                ),
                _ => None,
            })
            .expect("有工具结果");
        assert!(last.contains(expected), "{label} 要回原因：{last}");
        assert!(
            tasks_store(data.path()).all_tasks().unwrap().is_empty(),
            "{label} 不建任务"
        );
    }

    // 被屏蔽的模型：当场拒，不建任务。
    std::fs::write(
        data.path().join(service::settings::SETTINGS_FILE),
        r#"{"disabledModels":["custom/MiniMax-M4"]}"#,
    )
    .unwrap();
    router.push_kind(crate::common::tool_use_sse(
        10,
        "call-bad-disabled",
        "task_accept",
        &model_args("custom", "MiniMax-M4", "high", "屏蔽").to_string(),
    ));
    router.push_kind(crate::common::text_sse("没派"));
    host.dispatch(Call::Send(send(&host, "kind-bad-disabled", "屏蔽")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 3).await;
    let results = crate::common::read_root_events(data.path());
    let last = results
        .iter()
        .rev()
        .find_map(|event| match &event.kind {
            session::EventKind::ToolResult { message, .. } => Some(
                message
                    .content
                    .iter()
                    .filter_map(model::ContentBlock::as_text)
                    .collect::<String>(),
            ),
            _ => None,
        })
        .expect("有工具结果");
    assert!(last.contains("现在用不了"), "屏蔽要回原因：{last}");
    assert!(tasks_store(data.path()).all_tasks().unwrap().is_empty());
    host.shutdown().await;
}

#[tokio::test]
async fn every_graph_subtask_freezes_its_own_written_model() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_connection(data.path(), &["MiniMax-M4", "MiniMax-M5"]);
    let host = open_model_host(&server, data.path(), cwd.path()).await;
    host.task_runtime().expect("runtime").set_pump_paused(true);

    let args = serde_json::json!({
        "title": "两步图",
        "quote": "先查再写",
        "requirement": "两步",
        "dod": "都有结果",
        "cwd": "/tmp",
        "subtasks": [
            {
                "title": "第一步",
                "requirement": "查",
                "dod": "有答案",
                "connection": "custom",
                "model": "MiniMax-M4",
                "effort": "low"
            },
            {
                "title": "第二步",
                "requirement": "写",
                "dod": "有文件",
                "connection": "custom",
                "model": "MiniMax-M5",
                "effort": "medium",
                "after": [0]
            }
        ]
    });
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-graph-model",
        "task_graph_propose",
        &args.to_string(),
    ));
    router.push_kind(crate::common::text_sse("已提图"));
    host.dispatch(Call::Send(send(&host, "kind-graph-model", "先查再写")))
        .await
        .expect("发送");
    let store = tasks_store(data.path());
    wait_until("图落库", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().filter(|task| task.title == "第一步").count() == 1)
    })
    .await;
    let tasks = store.all_tasks().unwrap();
    let first = tasks.iter().find(|task| task.title == "第一步").unwrap();
    let second = tasks.iter().find(|task| task.title == "第二步").unwrap();
    assert_eq!(first.model.model, "MiniMax-M4");
    assert_eq!(first.model.effort_wanted, "low");
    assert_eq!(
        first.model_sources.as_ref().unwrap().model,
        tasks::ModelSource::Specified
    );
    assert_eq!(second.model.model, "MiniMax-M5");
    assert_eq!(second.model.effort_wanted, "medium");
    assert_eq!(
        second.model_sources.as_ref().unwrap().effort,
        tasks::ModelSource::Specified
    );
    host.shutdown().await;
}

#[tokio::test]
async fn a_model_that_disappears_stops_the_task_and_does_not_fall_back() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_connection(data.path(), &["MiniMax-M4", "MiniMax-M5"]);
    let host = open_model_host(&server, data.path(), cwd.path()).await;
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);

    let title = "模型会被删";
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept-delete",
        "task_accept",
        &model_args("custom", "MiniMax-M5", "high", title).to_string(),
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    host.dispatch(Call::Send(send(&host, "kind-delete-1", title)))
        .await
        .expect("发送");
    let store = tasks_store(data.path());
    wait_until("任务出现", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == title))
    })
    .await;
    let task = store
        .all_tasks()
        .unwrap()
        .into_iter()
        .find(|task| task.title == title)
        .unwrap();

    // 先正常跑一轮拿到原会话。
    router.push_thin_for_title(
        title,
        report_sse(1, "call-report-1", "ready", "第一轮", None),
    );
    router.push_thin_for_title(title, crate::common::text_sse("done"));
    runtime.set_pump_paused(false);
    wait_until("第一轮 ready", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.reports
                .iter()
                .any(|report| report.state == ReportState::Ready)
        })
    })
    .await;
    let task = store.task(&task.id).unwrap().unwrap();
    let conversation = task
        .latest_attempt()
        .and_then(|attempt| attempt.conversation.clone())
        .expect("第一轮会话");

    // 模型 M5 被删（连接还在，Kind 仍在 M4）：再说一句开新 Attempt，只能停。
    save_connection(data.path(), &["MiniMax-M4"]);
    let said = match host
        .dispatch(Call::TaskSay(TaskSayRequest {
            task_id: task.id.as_str().to_owned(),
            text: "再做一点".to_owned(),
            pastes: Vec::new(),
            attachments: Vec::new(),
            object_refs: Vec::new(),
            quotes: Vec::new(),
        }))
        .await
        .expect("说一句")
    {
        Response::TaskSay(said) => said,
        other => panic!("TaskSay 响应：{other:?}"),
    };
    assert!(said.new_attempt.is_some(), "不在跑时说一句会开新 Attempt");
    wait_until("缺模型停下", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.latest_report().is_some_and(|report| {
                report.state == ReportState::Blocked && report.summary.contains("模型")
            })
        })
    })
    .await;
    let stopped = store.task(&task.id).unwrap().unwrap();
    assert_eq!(stopped.model.model, "MiniMax-M5", "不换模型");
    assert_eq!(
        stopped.model_sources.as_ref().unwrap().model,
        tasks::ModelSource::Specified
    );
    let blocked = stopped.latest_report().expect("卡住报告");
    assert!(
        blocked.summary.contains("模型") && blocked.summary.contains("M5"),
        "卡上写原因：{}",
        blocked.summary
    );
    assert!(
        stopped
            .missing
            .iter()
            .any(|item| item.as_str().contains("模型连接") && item.as_str().contains("M5")),
        "任务头的缺项也写原因：{:?}",
        stopped.missing
    );
    let attempted = router
        .bodies(true)
        .iter()
        .filter(|body| body.contains(title) && body.contains("MiniMax-M4"))
        .count();
    assert_eq!(attempted, 0, "没换成 Kind 的 M4 再跑");

    // 改好：把 M5 加回来，接着做回原会话，请求用 M5。
    save_connection(data.path(), &["MiniMax-M4", "MiniMax-M5"]);
    router.push_thin_for_title(
        title,
        report_sse(2, "call-report-2", "ready", "第二轮", None),
    );
    router.push_thin_for_title(title, crate::common::text_sse("done"));
    host.dispatch(Call::TaskContinue(TaskContinueRequest {
        task_id: task.id.as_str().to_owned(),
        note: None,
    }))
    .await
    .expect("改好后接着做");
    wait_until("第二轮 ready", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.reports
                .iter()
                .filter(|report| report.state == ReportState::Ready)
                .count()
                >= 2
        })
    })
    .await;
    let resumed = store.task(&task.id).unwrap().unwrap();
    let resumed_attempt = resumed.latest_attempt().expect("新 Attempt");
    assert_eq!(
        resumed_attempt.conversation.as_ref(),
        Some(&conversation),
        "接着做回到原会话"
    );
    let bodies = router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains(title))
        .collect::<Vec<_>>();
    let last: Value = serde_json::from_str(bodies.last().expect("至少一次请求")).unwrap();
    assert_eq!(last["model"], "MiniMax-M5", "续跑仍用指定模型");
    host.shutdown().await;
}

#[tokio::test]
async fn an_old_task_row_without_model_sources_still_runs_on_its_frozen_model() {
    let fixture = Fixture::new().await;
    let runtime = fixture.host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    let store = tasks_store(fixture.data());
    let title = "老任务没有来源";
    let task = store
        .create_task(
            NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: title.to_owned(),
                requirement: "照旧跑".to_owned(),
                dod: "有结果".to_owned(),
                cwd: fixture.cwd.path().to_path_buf(),
                conversation: ConversationId::new("kind-old-sources"),
                model: ModelChoice {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-old".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: service::THIN_TOOLS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                flow: None,
            },
            1_700_000_000_000,
        )
        .unwrap();
    assert!(task.model_sources.is_none(), "旧行没有来源");
    fixture.router.push_thin_for_title(
        title,
        report_sse(1, "call-old-report", "ready", "跑完了", None),
    );
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("done"));
    runtime.set_pump_paused(false);
    wait_until("旧任务跑完", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.latest_report()
                .is_some_and(|report| report.state == ReportState::Ready)
        })
    })
    .await;
    let bodies = fixture
        .router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains(title))
        .collect::<Vec<_>>();
    assert!(!bodies.is_empty(), "旧任务照常开跑");
    let request: Value = serde_json::from_str(bodies.last().unwrap()).unwrap();
    assert_eq!(request["model"], "deepseek-old", "旧任务照旧用冻结模型");
    fixture.host.shutdown().await;
}

/// 生产装配的样子：请求的连接不在 Keyring 里时按启动参数回到 deepseek。
///
/// 任务开跑不能接受这份回退——连接没了就停在任务包，卡上写原因。
fn falling_back_factory(data: PathBuf, base_url: String) -> ModelFactory {
    Arc::new(move |wanted: Option<&session::ModelSelection>| {
        let identity = data.join("identity.txt");
        let keyring = Keyring::open(&data, Some(&identity)).map_err(|error| error.to_string())?;
        let view = keyring.view();
        let connection = wanted
            .map(|selection| selection.connection.clone())
            .filter(|id| {
                view.connections
                    .iter()
                    .any(|connection| &connection.id == id)
            })
            .unwrap_or_else(|| "deepseek".to_owned());
        Ok((
            connection,
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model: "deepseek-flash".to_owned(),
                max_tokens: 2048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new("high"),
                tool_update: None,
                supports_images: false,
            },
            Some(crate::common::test_credential(&data)),
        ))
    })
}

#[tokio::test]
async fn a_task_does_not_accept_the_factorys_fallback_after_its_connection_is_deleted() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_connection(data.path(), &["MiniMax-M5"]);
    let data_dir = data.path().to_path_buf();
    let identity = data_dir.join("identity.txt");
    let base_url = server.uri();
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.identity = Some(identity);
        options.credentials = None;
        options.model_factory = Some(falling_back_factory(data_dir, base_url));
    })
    .await;
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);

    let title = "连接没了不能换模型";
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept-fallback",
        "task_accept",
        &model_args("custom", "MiniMax-M5", "high", title).to_string(),
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    host.dispatch(Call::Send(send(&host, "kind-fallback-1", title)))
        .await
        .expect("发送");
    let store = tasks_store(data.path());
    wait_until("任务出现", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == title))
    })
    .await;
    let task = store
        .all_tasks()
        .unwrap()
        .into_iter()
        .find(|task| task.title == title)
        .unwrap();

    host.dispatch(Call::ConnectionDelete(service::ConnectionDeleteRequest {
        id: "custom".to_owned(),
    }))
    .await
    .expect("删连接");
    // 若真按回退的模型开跑，这条脚本会让它跑成 ready；断言的期望值是 blocked。
    router.push_thin_for_title(
        title,
        report_sse(1, "call-fallback-report", "ready", "不该跑到这里", None),
    );
    router.push_thin_for_title(title, crate::common::text_sse("done"));
    runtime.set_pump_paused(false);
    wait_until("任务有了结果", || {
        store
            .task(&task.id)
            .ok()
            .flatten()
            .is_some_and(|task| task.latest_report().is_some())
    })
    .await;
    let stopped = store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        stopped.latest_report().expect("一份报告").state,
        ReportState::Blocked,
        "连接没了不能拿回退的模型跑成"
    );
    assert_eq!(stopped.model.model, "MiniMax-M5", "任务仍记指定模型");
    assert!(
        stopped
            .missing
            .iter()
            .any(|item| item.as_str().contains("连接 custom 不存在")),
        "缺项写实际原因：{:?}",
        stopped.missing
    );
    assert!(
        router.bodies(true).iter().all(|body| !body.contains(title)),
        "连接没了不能拿回退的模型出站"
    );
    host.shutdown().await;
}
