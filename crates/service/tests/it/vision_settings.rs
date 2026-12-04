//! 看图模型链的设置读写、校验、协议 36 与 G1 静态通知。

use std::time::Duration;

use service::{
    Call, ConnectionSaveRequest, ModelSettingsRequest, RootHost, SendAttachment, SendRequest,
    SettingsUpdateRequest, VisionModelRefView,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn sse(body: &str) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("content-type", "text/event-stream")
        .set_body_string(body.to_owned())
}

async fn open(data: &std::path::Path, cwd: &std::path::Path, server: &MockServer) -> RootHost {
    let mut options = crate::common::options(data);
    options.cwd = cwd.to_path_buf();
    options.model.base_url = server.uri();
    options.config = agent::AgentConfig {
        instruction_roots: vec![data.join("agents-home")],
        skill_roots: vec![data.join("skills-home")],
        ..agent::AgentConfig::default()
    };
    crate::common::open(options).await
}

async fn add_vision_connection(host: &RootHost, id: &str, model: &str, endpoint: &str) {
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: id.to_owned(),
        name: id.to_owned(),
        model: model.to_owned(),
        endpoint: endpoint.to_owned(),
        api_key: "test-key".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![credentials::ModelRow {
            id: model.to_owned(),
            name: Some(model.to_owned()),
            context_window: None,
            max_tokens: None,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            input: Some(vec!["text".to_owned(), "image".to_owned()]),
            reasoning_kind: None,
            efforts: None,
            effort_table: None,
            overrides_by: Default::default(),
        }]),
        auth_header: None,
    }))
    .await
    .expect("save vision connection");
}

async fn add_text_connection(host: &RootHost, id: &str, model: &str, endpoint: &str) {
    host.dispatch(Call::ConnectionSave(ConnectionSaveRequest {
        id: id.to_owned(),
        name: id.to_owned(),
        model: model.to_owned(),
        endpoint: endpoint.to_owned(),
        api_key: "test-key".to_owned(),
        preset: Some("custom".to_owned()),
        models: Some(vec![credentials::ModelRow {
            id: model.to_owned(),
            name: Some(model.to_owned()),
            context_window: None,
            max_tokens: None,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            input: Some(vec!["text".to_owned()]),
            reasoning_kind: None,
            efforts: None,
            effort_table: None,
            overrides_by: Default::default(),
        }]),
        auth_header: None,
    }))
    .await
    .expect("save text connection");
}

#[tokio::test]
async fn vision_chain_round_trips_order_and_rejects_unimage_models() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"data\":[]}"))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open(data.path(), cwd.path(), &server).await;
    add_vision_connection(&host, "v1", "vision-a", &server.uri()).await;
    add_vision_connection(&host, "v2", "vision-b", &server.uri()).await;
    let response = host
        .dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
            vision_models: Some(vec![
                VisionModelRefView {
                    connection: "v2".to_owned(),
                    model: "vision-b".to_owned(),
                    ..Default::default()
                },
                VisionModelRefView {
                    connection: "v1".to_owned(),
                    model: "vision-a".to_owned(),
                    ..Default::default()
                },
            ]),
            screen_capture: Some(true),
            ..Default::default()
        }))
        .await
        .expect("save chain");
    let service::Response::SettingsUpdate(response) = response else {
        panic!("不是 SettingsUpdate");
    };
    assert_eq!(response.vision_models[0].connection, "v2");
    assert!(response.screen_capture);
    let settings = host
        .dispatch(Call::ModelSettings(ModelSettingsRequest {}))
        .await
        .expect("settings");
    let service::Response::ModelSettings(settings) = settings else {
        panic!("不是 ModelSettings");
    };
    assert_eq!(settings.vision_models.len(), 2);
    assert_eq!(settings.vision_models[0].model, "vision-b");
    assert!(settings.screen_capture);
    // 纯非法 / 混合非法都拒；空表合法。
    add_text_connection(&host, "vtext", "text-only", &server.uri()).await;
    let pure_invalid = host
        .dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
            vision_models: Some(vec![VisionModelRefView {
                connection: "vtext".to_owned(),
                model: "text-only".to_owned(),
                ..Default::default()
            }]),
            screen_capture: None,
            ..Default::default()
        }))
        .await;
    assert!(pure_invalid.is_err(), "只认文字的模型不能进看图链");
    let mixed_invalid = host
        .dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
            vision_models: Some(vec![
                VisionModelRefView {
                    connection: "v1".to_owned(),
                    model: "vision-a".to_owned(),
                    ..Default::default()
                },
                VisionModelRefView {
                    connection: "vtext".to_owned(),
                    model: "text-only".to_owned(),
                    ..Default::default()
                },
            ]),
            screen_capture: None,
            ..Default::default()
        }))
        .await;
    assert!(mixed_invalid.is_err(), "混合里有非法项也整单拒");
    host.dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
        vision_models: Some(Vec::new()),
        screen_capture: None,
        ..Default::default()
    }))
    .await
    .expect("clear chain");
}

#[tokio::test]
async fn g1_filling_the_chain_appends_one_static_notice() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(crate::common::SequenceResponder::new(vec![sse(
            &crate::common::text_sse("好"),
        )]))
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"data\":[]}"))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open(data.path(), cwd.path(), &server).await;
    add_vision_connection(&host, "v1", "vision-a", &server.uri()).await;
    let put = host
        .dispatch(Call::AttachmentPut(service::AttachmentPutRequest {
            name: "shot.png".to_owned(),
            data: "cG5nLWJ5dGVz".to_owned(),
        }))
        .await
        .expect("put");
    let id = serde_json::to_value(&put).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    host.dispatch(Call::Send(SendRequest {
        request_id: "g1-1".to_owned(),
        content: "看一下".to_owned(),
        delivery: service::DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: vec![SendAttachment {
            id,
            name: "shot.png".to_owned(),
            bytes: 9,
            mime: Some("image/png".to_owned()),

            sent_as: None,
        }],
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    }))
    .await
    .expect("send");
    // 先等前一轮收尾，再填链（agent idle 是事件驱动）。
    host.wait_agent_idle().await;
    host.dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
        vision_models: Some(vec![VisionModelRefView {
            connection: "v1".to_owned(),
            model: "vision-a".to_owned(),
            ..Default::default()
        }]),
        screen_capture: None,
        ..Default::default()
    }))
    .await
    .expect("fill chain");
    let events = crate::common::read_root_events(data.path());
    let notices: Vec<String> = events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::SystemMessage { message, .. } => Some(
                message
                    .content
                    .iter()
                    .filter_map(|block| match block {
                        model::ContentBlock::Text { text, .. } => Some(text.clone()),
                        _ => None,
                    })
                    .collect::<String>(),
            ),
            _ => None,
        })
        .filter(|text| text.contains("看图模型已填"))
        .collect();
    assert_eq!(notices.len(), 1, "只在空→有补一次静态通知");
    host.shutdown().await;
}

async fn save_chain(
    host: &RootHost,
    rows: Vec<VisionModelRefView>,
) -> service::SettingsUpdateResponse {
    match host
        .dispatch(Call::SettingsUpdate(SettingsUpdateRequest {
            vision_models: Some(rows),
            ..Default::default()
        }))
        .await
        .expect("写看图链")
    {
        service::Response::SettingsUpdate(response) => response,
        other => panic!("不是设置回执：{other:?}"),
    }
}

fn chain_row(connection: &str, model: &str) -> VisionModelRefView {
    VisionModelRefView {
        connection: connection.to_owned(),
        model: model.to_owned(),
        ..Default::default()
    }
}

/// 请求没带 effort/maxTokens：按 (connection, model) 保留旧行的值，不当缺省冲掉。
#[tokio::test]
async fn omitting_effort_and_max_tokens_keeps_the_stored_vision_values() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"data\":[]}"))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open(data.path(), cwd.path(), &server).await;
    add_vision_connection(&host, "v1", "vision-a", &server.uri()).await;

    let mut first = chain_row("v1", "vision-a");
    first.effort = Some("high".to_owned());
    first.max_tokens = Some(4096);
    save_chain(&host, vec![first]).await;

    // 页面/Kind 只带连接和模型，这两项是「没带」。
    let response = save_chain(&host, vec![chain_row("v1", "vision-a")]).await;
    let row = &response.vision_models[0];
    assert_eq!(row.effort.as_deref(), Some("high"), "档保留旧值");
    assert_eq!(
        row.effort_source,
        Some(model::resolve::Source::User),
        "保留的档仍算你改的"
    );
    assert_eq!(row.max_tokens, Some(4096), "输出上限保留旧值");
    assert_eq!(
        row.max_tokens_source,
        Some(model::resolve::Source::User),
        "保留的上限仍算你改的"
    );
    let stored = service::settings::load(data.path());
    assert_eq!(stored.vision.models[0].effort.as_deref(), Some("high"));
    assert_eq!(stored.vision.models[0].max_tokens, Some(4096));

    host.shutdown().await;
}

/// 显式写 low/1024：这才是恢复缺省，存储里两项都清掉，来源回到 default。
#[tokio::test]
async fn explicitly_writing_the_vision_defaults_restores_them() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(ResponseTemplate::new(200).set_body_string("{\"data\":[]}"))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open(data.path(), cwd.path(), &server).await;
    add_vision_connection(&host, "v1", "vision-a", &server.uri()).await;

    let mut first = chain_row("v1", "vision-a");
    first.effort = Some("high".to_owned());
    first.max_tokens = Some(4096);
    save_chain(&host, vec![first]).await;

    let mut restored = chain_row("v1", "vision-a");
    restored.effort = Some("low".to_owned());
    restored.max_tokens = Some(1024);
    let response = save_chain(&host, vec![restored]).await;
    let row = &response.vision_models[0];
    assert_eq!(row.effort.as_deref(), Some("low"));
    assert_eq!(row.effort_source, Some(model::resolve::Source::Default));
    assert_eq!(row.max_tokens, Some(1024));
    assert_eq!(row.max_tokens_source, Some(model::resolve::Source::Default));
    let stored = service::settings::load(data.path());
    assert!(stored.vision.models[0].effort.is_none(), "存成没改");
    assert!(stored.vision.models[0].max_tokens.is_none(), "存成没改");

    host.shutdown().await;
}
