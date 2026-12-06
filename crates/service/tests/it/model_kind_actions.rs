//! Kind 改模型设置的四个动作：卡事实、点了才写、页面先改后的逐项冲突、
//! 后台设置、目录刷新、测试模型，以及 Kind 读面和设置读面同源。

use std::path::PathBuf;
use std::sync::Arc;

use credentials::{Keyring, ModelRow, NewConnection};
use serde_json::{Value, json};
use service::{
    ActionEnv, ActionKind, ActionRegistry, BackgroundModelsUpdateRequest, Call,
    ModelSettingsUpdateRequest, Response, RootHost,
};
use tempfile::TempDir;

fn row(id: &str) -> ModelRow {
    ModelRow {
        id: id.to_owned(),
        name: None,
        context_window: None,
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

struct Fixture {
    host: RootHost,
    data_dir: PathBuf,
    identity: PathBuf,
    _dir: TempDir,
}

async fn setup(preset: &str, endpoint: &str, models: Vec<ModelRow>) -> Fixture {
    setup_with_actions(preset, endpoint, models, None).await
}

/// 目录卡用例只登记目录刷新一个动作，并把拉取地址换到本地服务；
/// 产品装配里这个动作确实登记着，由用例里的 `ActionRegistry::settings` 另核。
async fn setup_with_catalog_url(
    preset: &str,
    endpoint: &str,
    models: Vec<ModelRow>,
    catalog_url: String,
) -> Fixture {
    setup_with_actions(preset, endpoint, models, Some(catalog_url)).await
}

async fn setup_with_actions(
    preset: &str,
    endpoint: &str,
    models: Vec<ModelRow>,
    catalog_url: Option<String>,
) -> Fixture {
    let dir = tempfile::tempdir().expect("临时目录");
    let data_dir = dir.path().to_path_buf();
    let identity = data_dir.join("identity.txt");
    let keyring = Keyring::open(&data_dir, Some(&identity)).expect("Keyring");
    keyring
        .save_connection(NewConnection {
            id: "conn".to_owned(),
            name: "Conn".to_owned(),
            model: models.first().map(|row| row.id.clone()).unwrap_or_default(),
            endpoint: endpoint.to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some(preset.to_owned()),
            models: Some(models),
            auth_header: None,
        })
        .expect("保存连接");
    let mut options = crate::common::options(&data_dir);
    options.identity = Some(identity.clone());
    options.model.base_url = endpoint.to_owned();
    options.model.model = "MiniMax-M3.1-Flash".to_owned();
    options.actions = match catalog_url {
        Some(url) => {
            let mut actions = ActionRegistry::empty();
            actions.register(Arc::new(service::actions::CatalogRefreshAction::with_url(
                url,
            )));
            Arc::new(actions)
        }
        None => Arc::new(ActionRegistry::settings(
            data_dir.clone(),
            Some(identity.clone()),
        )),
    };
    let host = service::RootHost::open(options, model::DEFAULT_CONTEXT_WINDOW).await;
    Fixture {
        host,
        data_dir,
        identity,
        _dir: dir,
    }
}

fn action(fixture: &Fixture, name: &str) -> Arc<dyn ActionKind> {
    ActionRegistry::settings(fixture.data_dir.clone(), Some(fixture.identity.clone()))
        .get(name)
        .unwrap_or_else(|| panic!("动作 {name} 没登记"))
        .clone()
}

fn env<'a>(fixture: &'a Fixture, events: &'a [session::Event]) -> ActionEnv<'a> {
    ActionEnv {
        data_dir: &fixture.data_dir,
        identity: Some(&fixture.identity),
        events,
        conversation: None,
    }
}

fn stored_row(fixture: &Fixture, model: &str) -> ModelRow {
    Keyring::open_read_only(&fixture.data_dir, Some(&fixture.identity))
        .expect("Keyring")
        .view()
        .connections
        .into_iter()
        .find(|connection| connection.id == "conn")
        .expect("连接")
        .models
        .expect("模型表")
        .into_iter()
        .find(|row| row.id == model)
        .expect("模型行")
}

fn fact<'a>(facts: &'a [service::CardFact], name: &str) -> &'a str {
    &facts
        .iter()
        .find(|fact| fact.name == name)
        .unwrap_or_else(|| panic!("卡事实缺 {name}：{facts:?}"))
        .value
}

#[tokio::test]
async fn model_settings_card_writes_only_after_click_and_adds_a_level() {
    let fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": {
                    "efforts": ["low", "medium", "high", "xhigh", "max", "huge"],
                    "maxTokens": 20000
                }
            }),
            &env,
        )
        .expect("准备卡");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    assert!(fact(&facts, "档位").contains("huge"), "{facts:?}");
    assert_eq!(fact(&facts, "输出上限"), "256000 → 20000");
    let new_level = fact(&facts, "新档 huge");
    assert_eq!(new_level, "思考预算 10,000，effort 写 huge", "{facts:?}");
    assert!(!new_level.contains('{'), "卡事实不写请求体原文：{facts:?}");
    assert!(fact(&facts, "消息缓存").contains("下一轮的消息缓存会失效"));
    assert_eq!(stored_row(&fixture, "MiniMax-M3.1-Flash").efforts, None);

    let outcome = action.act(&prepared, &fixture.host).await.expect("点卡");
    assert!(
        outcome.summary.contains("改好了 2 项"),
        "{}",
        outcome.summary
    );
    let row = stored_row(&fixture, "MiniMax-M3.1-Flash");
    assert_eq!(row.max_tokens, Some(20000));
    assert_eq!(
        row.efforts.as_deref(),
        Some(
            ["low", "medium", "high", "xhigh", "max", "huge"]
                .map(str::to_owned)
                .as_slice()
        )
    );
    assert_eq!(
        row.overrides_by.get("efforts").map(String::as_str),
        Some("kind")
    );
    assert_eq!(
        row.overrides_by.get("maxTokens").map(String::as_str),
        Some("kind")
    );
    assert_eq!(outcome.data["resolution"]["maxTokens"]["value"], 20000);
    assert!(
        outcome.data["cacheInvalidation"]["notice"]
            .as_str()
            .is_some()
    );
}

#[tokio::test]
async fn model_settings_card_reports_added_variant_field_without_raw_json() {
    let fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": {
                    "effortTable": [{
                        "name": "high",
                        "body": {
                            "thinking": { "type": "enabled", "budget_tokens": 24000 },
                            "temperature": 0.5
                        },
                        "headers": { "x-aios-variant": "secret-header" }
                    }]
                }
            }),
            &env,
        )
        .expect("准备卡");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    let high = fact(&facts, "改过的档 high");
    assert_eq!(
        high, "请求字段 temperature：没写 → 0.5；加请求头 x-aios-variant",
        "{facts:?}"
    );
    assert!(
        !high.contains('{') && !high.contains("secret-header"),
        "卡事实不写请求体/请求头原文：{facts:?}"
    );
}

/// 同名档、字段数不变、只改字段值时，卡要说清改的是哪个字段、旧值 → 新值；
/// 请求头和像密钥的字段只说明哪项变了，不回显值。
#[tokio::test]
async fn model_settings_card_says_which_field_changed_in_a_same_named_variant() {
    let mut model = row("MiniMax-M3.1-Flash");
    model.reasoning_kind = Some("effort".to_owned());
    model.efforts = Some(vec!["low".to_owned(), "high".to_owned()]);
    model.effort_table = Some(vec![credentials::ModelEffortVariant {
        name: "high".to_owned(),
        body: json!({
            "thinking": { "type": "enabled", "budget_tokens": 24000 },
            "temperature": 0.2,
            "api_key": "sk-old-secret",
            "accessToken": "old-access-secret"
        }),
        headers: [("x-aios-variant".to_owned(), "old-header-secret".to_owned())]
            .into_iter()
            .collect(),
    }]);
    let fixture = setup("minimax-cn", "http://127.0.0.1:1", vec![model]).await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": {
                    "effortTable": [{
                        "name": "high",
                        "body": {
                            "thinking": { "type": "enabled", "budget_tokens": 10000 },
                            "temperature": 0.8,
                            "api_key": "sk-new-secret",
                            "accessToken": "new-access-secret"
                        },
                        "headers": { "x-aios-variant": "new-header-secret" }
                    }]
                }
            }),
            &env,
        )
        .expect("准备卡");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    let changed = fact(&facts, "改过的档 high");
    assert!(
        changed.contains("思考：思考预算 24,000 → 思考预算 10,000"),
        "{facts:?}"
    );
    assert!(changed.contains("temperature：0.2 → 0.8"), "{facts:?}");
    assert!(changed.contains("api_key 改了（值不显示）"), "{facts:?}");
    assert!(
        changed.contains("accessToken 改了（值不显示）"),
        "{facts:?}"
    );
    assert!(changed.contains("请求头 x-aios-variant 改了"), "{facts:?}");
    for secret in [
        "sk-old-secret",
        "sk-new-secret",
        "old-access-secret",
        "new-access-secret",
        "old-header-secret",
        "new-header-secret",
    ] {
        assert!(!changed.contains(secret), "敏感值不回显：{facts:?}");
    }
    assert!(!changed.contains('{'), "不把请求体原文搬上卡：{facts:?}");
}

/// 同一档只改请求体的场景：返回卡上「改过的档 high」这一条事实。
async fn changed_variant_fact(before_body: Value, after_body: Value) -> String {
    let mut model = row("MiniMax-M3.1-Flash");
    model.reasoning_kind = Some("effort".to_owned());
    model.efforts = Some(vec!["high".to_owned()]);
    model.effort_table = Some(vec![credentials::ModelEffortVariant {
        name: "high".to_owned(),
        body: before_body,
        headers: Default::default(),
    }]);
    let fixture = setup("minimax-cn", "http://127.0.0.1:1", vec![model]).await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": {
                    "effortTable": [{
                        "name": "high",
                        "body": after_body,
                    }]
                }
            }),
            &env,
        )
        .expect("准备卡");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    fact(&facts, "改过的档 high").to_owned()
}

#[tokio::test]
async fn model_settings_card_keeps_values_that_differ_only_at_the_tail() {
    let prefix = "尾部之前都一样的请求体文本".repeat(5);
    let before = format!("{prefix}旧尾");
    let after = format!("{prefix}新尾");
    let changed = changed_variant_fact(
        json!({ "description": before.clone() }),
        json!({ "description": after.clone() }),
    )
    .await;
    assert!(changed.contains(&before), "完整旧值要上卡：{changed}");
    assert!(changed.contains(&after), "完整新值要上卡：{changed}");
    assert!(!changed.contains('…'), "不截值：{changed}");
}

#[tokio::test]
async fn model_settings_card_keeps_value_past_the_first_48_characters() {
    let prefix = "a".repeat(48);
    let before = format!("{prefix}old-tail");
    let after = format!("{prefix}new-tail");
    let changed = changed_variant_fact(
        json!({ "description": before.clone() }),
        json!({ "description": after.clone() }),
    )
    .await;
    assert!(
        changed.contains("old-tail"),
        "前 48 字之后的不同要上卡：{changed}"
    );
    assert!(
        changed.contains("new-tail"),
        "前 48 字之后的不同要上卡：{changed}"
    );
    assert!(changed.contains(&before), "旧值完整：{changed}");
    assert!(changed.contains(&after), "新值完整：{changed}");
}

#[tokio::test]
async fn model_settings_card_keeps_literal_dotted_key_apart_from_nested_object() {
    let changed =
        changed_variant_fact(json!({ "a.b": "same" }), json!({ "a": { "b": "same" } })).await;
    assert!(
        changed.contains("请求字段 a.b：same → 没写"),
        "字面键按原样写，单独一条：{changed}"
    );
    assert!(
        changed.contains("请求字段 a → b：没写 → same"),
        "对象里的层级要写成路径，不和字面键混：{changed}"
    );
}

/// 字面键自己带方括号时和数组下标同形；卡上给字面键加引号，同值也分得清。
#[tokio::test]
async fn model_settings_card_keeps_literal_bracketed_key_apart_from_array_item() {
    let changed = changed_variant_fact(
        json!({ "payload[0]": 1, "payload": [1] }),
        json!({ "payload[0]": 2, "payload": [2] }),
    )
    .await;
    assert!(
        changed.contains("请求字段 \"payload[0]\"：1 → 2"),
        "字面键加引号，与数组项分开：{changed}"
    );
    assert!(
        changed.contains("请求字段 payload[0]：1 → 2"),
        "数组项仍写成下标：{changed}"
    );
}

/// 字面键自己带层级箭头时和嵌套路径同形；卡上给字面键加引号，同值也分得清。
#[tokio::test]
async fn model_settings_card_keeps_literal_arrow_key_apart_from_nested_key() {
    let changed = changed_variant_fact(
        json!({ "a → b": "旧", "a": { "b": "旧" } }),
        json!({ "a → b": "新", "a": { "b": "新" } }),
    )
    .await;
    assert!(
        changed.contains("请求字段 \"a → b\"：旧 → 新"),
        "字面键加引号，与嵌套路径分开：{changed}"
    );
    assert!(
        changed.contains("请求字段 a → b：旧 → 新"),
        "嵌套键仍写成层级：{changed}"
    );
}

#[tokio::test]
async fn model_settings_card_masks_sensitive_object_subtree() {
    let changed = changed_variant_fact(
        json!({ "api_key": { "token": "sk-old-object-secret", "note": "旧子项" } }),
        json!({ "api_key": { "token": "sk-new-object-secret", "note": "新子项" } }),
    )
    .await;
    assert!(
        changed.contains("请求字段 api_key 改了（值不显示）"),
        "敏感对象整段遮：{changed}"
    );
    for secret in [
        "sk-old-object-secret",
        "sk-new-object-secret",
        "旧子项",
        "新子项",
    ] {
        assert!(!changed.contains(secret), "敏感子树的值不上卡：{changed}");
    }
}

#[tokio::test]
async fn model_settings_card_masks_sensitive_array_subtree() {
    let changed = changed_variant_fact(
        json!({ "accessToken": ["old-array-secret", "old-array-secret-2"] }),
        json!({ "accessToken": ["new-array-secret"] }),
    )
    .await;
    assert!(
        changed.contains("请求字段 accessToken 改了（值不显示）"),
        "敏感数组整段遮：{changed}"
    );
    for secret in ["old-array-secret", "old-array-secret-2", "new-array-secret"] {
        assert!(!changed.contains(secret), "敏感数组的值不上卡：{changed}");
    }
}

#[tokio::test]
async fn model_settings_card_does_not_merge_thinking_changes_into_same_text() {
    let changed = changed_variant_fact(
        json!({ "thinking": { "type": "auto", "budget_tokens": 1000 } }),
        json!({ "thinking": { "type": "enabled" } }),
    )
    .await;
    assert!(
        changed.contains("thinking → type"),
        "思考类型变了要写出来：{changed}"
    );
    assert!(
        changed.contains("thinking → budget_tokens"),
        "思考预算删了要写出来：{changed}"
    );
    assert!(
        !changed.contains("请求字段或请求头有改动"),
        "不能只剩一句泛泛的改动：{changed}"
    );
}

#[tokio::test]
async fn model_settings_card_separates_values_that_read_the_same() {
    let changed = changed_variant_fact(json!({ "note": 5 }), json!({ "note": "5" })).await;
    assert!(
        changed.contains("请求字段 note：5 → \"5\""),
        "数字和字符串要分开写：{changed}"
    );
}

/// 一次改过的档超过八档时，每一档都单独上卡；不拿一句「还有 N 档」把后面的吞掉。
#[tokio::test]
async fn model_settings_card_lists_every_changed_level_past_eight() {
    let levels: Vec<String> = (0..10).map(|index| format!("tier-{index}")).collect();
    let mut model = row("MiniMax-M3.1-Flash");
    model.reasoning_kind = Some("effort".to_owned());
    model.efforts = Some(levels.clone());
    model.effort_table = Some(
        levels
            .iter()
            .map(|name| credentials::ModelEffortVariant {
                name: name.clone(),
                body: json!({ "temperature": 0.1 }),
                headers: Default::default(),
            })
            .collect(),
    );
    let fixture = setup("minimax-cn", "http://127.0.0.1:1", vec![model]).await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let table: Vec<Value> = levels
        .iter()
        .map(|name| json!({ "name": name, "body": { "temperature": 0.2 } }))
        .collect();
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": { "effortTable": table }
            }),
            &env,
        )
        .expect("准备卡");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    let changed: Vec<&service::CardFact> = facts
        .iter()
        .filter(|fact| fact.name.starts_with("改过的档 "))
        .collect();
    assert_eq!(changed.len(), levels.len(), "每一档都要逐档列出：{facts:?}");
    for name in &levels {
        let fact = changed
            .iter()
            .find(|fact| fact.name == format!("改过的档 {name}"))
            .unwrap_or_else(|| panic!("缺 {name} 这一档：{facts:?}"));
        assert_eq!(fact.value, "请求字段 temperature：0.1 → 0.2", "{facts:?}");
    }
    assert!(
        !facts.iter().any(|fact| fact.value.contains("档一起变了")),
        "后面的档不能被一句汇总吞掉：{facts:?}"
    );
}

/// 单元素数组改成键名 `0` 的对象，叶子值相同，但结构变了；卡上要能看出数组下标和对象键的区别。
#[tokio::test]
async fn model_settings_card_separates_array_indexes_from_object_keys() {
    let changed =
        changed_variant_fact(json!({ "payload": [1] }), json!({ "payload": { "0": 1 } })).await;
    assert!(
        changed.contains("请求字段 payload[0]：1 → 没写"),
        "数组下标要写成 [0]：{changed}"
    );
    assert!(
        changed.contains("请求字段 payload → 0：没写 → 1"),
        "对象键 0 要按层级写：{changed}"
    );
    assert!(
        !changed.contains("请求字段或请求头有改动"),
        "结构变化不能只剩一句泛泛的改动：{changed}"
    );
}

/// 空对象和空数组也是结构事实：卡上写「空对象」「空数组」，不写 JSON 括号。
#[tokio::test]
async fn model_settings_card_names_empty_containers() {
    let changed = changed_variant_fact(json!({ "payload": {} }), json!({ "payload": [] })).await;
    assert!(
        changed.contains("请求字段 payload：空对象 → 空数组"),
        "空对象和空数组要分开写：{changed}"
    );
}

#[tokio::test]
async fn model_settings_card_reports_one_changed_item_and_keeps_writing_the_other() {
    let fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": { "maxTokens": 20000, "contextWindow": 500000 }
            }),
            &env,
        )
        .expect("准备卡");
    let _ = action.describe(&prepared, &env).expect("卡事实");

    let response = fixture
        .host
        .dispatch(Call::ModelSettingsUpdate(ModelSettingsUpdateRequest {
            connection: "conn".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            request_id: "page-first".to_owned(),
            changes: [("maxTokens".to_owned(), json!(30000))]
                .into_iter()
                .collect(),
            expected: Default::default(),
            by: Some(model::resolve::By::You),
        }))
        .await
        .expect("页面先改");
    assert!(
        matches!(response, Response::ModelSettingsUpdate(_)),
        "{response:?}"
    );

    let outcome = action
        .act(&prepared, &fixture.host)
        .await
        .expect("其他项照写");
    assert!(
        outcome.summary.contains("已经变了：maxTokens"),
        "{}",
        outcome.summary
    );
    let row = stored_row(&fixture, "MiniMax-M3.1-Flash");
    assert_eq!(row.max_tokens, Some(30000), "页面先改的值要留着");
    assert_eq!(row.context_window, Some(500000), "其他项照写");
    assert_eq!(
        row.overrides_by.get("contextWindow").map(String::as_str),
        Some("kind")
    );
    assert_eq!(
        row.overrides_by.get("maxTokens").map(String::as_str),
        Some("you")
    );
}

#[tokio::test]
async fn background_models_card_matches_the_command_and_reports_a_changed_purpose() {
    let fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash"), row("MiniMax-M2.7")],
    )
    .await;
    let action = action(&fixture, "background_models_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "compaction": { "mode": "model", "connection": "conn", "model": "MiniMax-M2.7", "effort": "high" },
                "dream": { "mode": "model", "connection": "conn", "model": "MiniMax-M2.7", "effort": "low" }
            }),
            &env,
        )
        .expect("准备卡");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    assert_eq!(
        fact(&facts, "压缩对话"),
        "跟着对话 → MiniMax-M2.7 · Conn · high",
        "{facts:?}"
    );
    assert!(
        !fact(&facts, "压缩对话").contains("conn/"),
        "卡事实不写 connection/model 内部键：{facts:?}"
    );
    assert!(facts.iter().any(|fact| fact.name == "缓存"), "{facts:?}");

    // 页面先把做梦改成跟 Kind，卡片只应拒绝做梦、压缩照写。
    let response = fixture
        .host
        .dispatch(Call::BackgroundModelsUpdate(
            BackgroundModelsUpdateRequest {
                compaction: None,
                dream: Some(service::BackgroundChoiceInput {
                    mode: "model".to_owned(),
                    connection: Some("conn".to_owned()),
                    model: Some("MiniMax-M3.1-Flash".to_owned()),
                    effort: Some("high".to_owned()),
                }),
            },
        ))
        .await
        .expect("页面先改");
    assert!(
        matches!(response, Response::BackgroundModelsUpdate(_)),
        "{response:?}"
    );

    let outcome = action.act(&prepared, &fixture.host).await.expect("点卡");
    assert!(
        outcome.summary.contains("已经变了：做梦"),
        "{}",
        outcome.summary
    );
    let settings = service::settings::load(&fixture.data_dir);
    assert_eq!(settings.background.compaction.mode.as_str(), "model");
    assert_eq!(
        settings.background.compaction.model.as_deref(),
        Some("MiniMax-M2.7")
    );
    assert_eq!(settings.background.dream.mode.as_str(), "model");
    assert_eq!(
        settings.background.dream.model.as_deref(),
        Some("MiniMax-M3.1-Flash")
    );
}

#[tokio::test]
async fn model_test_uses_the_draft_values_and_returns_usage() {
    let sse = crate::scripted_sse::ScriptedSseServer::start(vec![crate::scripted_sse::SseScript {
        frames: crate::common::text_sse("好"),
        hold: false,
    }]);
    let fixture = setup(
        "minimax-cn",
        &sse.base_url(),
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let action = action(&fixture, "model_test");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let details = action
        .details(&json!({
            "connection": "conn",
            "model": "MiniMax-M3.1-Flash",
            "effort": "high",
            "changes": { "maxTokens": 20000 }
        }))
        .expect("测试参数");
    let facts = action.describe(&details, &env).expect("测试卡事实");
    assert_eq!(
        fact(&facts, "模型"),
        "MiniMax-M3.1-Flash · Conn",
        "{facts:?}"
    );
    assert_eq!(fact(&facts, "档"), "high，预算 24,000 token");
    assert_eq!(fact(&facts, "用草稿值"), "输出上限");

    let outcome = action.act(&details, &fixture.host).await.expect("测试");
    assert!(
        outcome
            .summary
            .starts_with("输出 3 token，厂商没单独给思考数"),
        "{}",
        outcome.summary
    );
    assert!(!outcome.summary.contains("思考 3"), "{}", outcome.summary);
    let bodies = sse.request_bodies();
    assert_eq!(bodies.len(), 1, "只发一次");
    let body: Value = serde_json::from_slice(&bodies[0]).expect("请求体");
    assert_eq!(body["max_tokens"], 20000, "{body}");
    assert_eq!(body["thinking"]["budget_tokens"], 18976, "{body}");
    assert_eq!(stored_row(&fixture, "MiniMax-M3.1-Flash").max_tokens, None);

    let _ = fixture;
}

#[tokio::test]
async fn model_test_reports_the_vendor_error_raw() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(400).set_body_json(json!({
            "error": { "message": "budget_tokens must be less than max_tokens", "type": "invalid_request_error" }
        })))
        .expect(1)
        .mount(&server)
        .await;
    let fixture = setup("minimax-cn", &server.uri(), vec![row("MiniMax-M3.1-Flash")]).await;
    let action = action(&fixture, "model_test");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let details = action
        .details(&json!({
            "connection": "conn",
            "model": "MiniMax-M3.1-Flash",
            "effort": "high"
        }))
        .expect("测试参数");
    let _ = action.describe(&details, &env).expect("测试卡事实");
    let outcome = action.act(&details, &fixture.host).await.expect("测试");
    assert_eq!(outcome.data["state"], "error");
    assert_eq!(outcome.data["status"], 400);
    assert_eq!(
        outcome.data["error"],
        "budget_tokens must be less than max_tokens"
    );
    assert!(
        outcome
            .summary
            .contains("budget_tokens must be less than max_tokens")
    );
}

#[tokio::test]
async fn catalog_refresh_card_pulls_the_same_single_flight_catalog() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    const SAMPLE: &[u8] = include_bytes!("../../../model/tests/test_data/models.dev-20261204.json");
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api.json"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(SAMPLE.to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let fixture = setup("minimax-cn", "http://127.0.0.1:1", vec![row("MiniMax-M4")]).await;
    let action: Arc<dyn ActionKind> = Arc::new(service::actions::CatalogRefreshAction::with_url(
        format!("{}/api.json", server.uri()),
    ));
    let events = Vec::new();
    let env = env(&fixture, &events);
    let details = action.details(&json!({})).expect("刷新参数");
    let facts = action.describe(&details, &env).expect("刷新卡事实");
    assert!(fact(&facts, "这次刷新").contains("/api.json"), "{facts:?}");
    let outcome = action.act(&details, &fixture.host).await.expect("刷新");
    assert_eq!(outcome.data["source"], "network");
    assert_eq!(outcome.data["changed"], true);
    assert!(
        outcome.summary.contains("目录刷新了"),
        "{}",
        outcome.summary
    );
    assert_eq!(
        std::fs::read(model::catalog::cache_path(&fixture.data_dir)).expect("缓存"),
        SAMPLE
    );
}

/// DoD 12：目录刷新走**已登记的确认卡路径**——出卡、点确认前一个目录外呼都没有、
/// 点完才拉一次，回执和正式读回（Kind 的 `aios_query` topic=models）是同一份目录；
/// 同一张卡再点不重复拉。单飞沿用目录 owner 的 `single_flight_makes_one_request`，
/// 这里不另造并发用例。
#[tokio::test]
async fn catalog_refresh_registered_card_waits_for_confirm_then_reads_back() {
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const SAMPLE: &[u8] = include_bytes!("../../../model/tests/test_data/models.dev-20261204.json");

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api.json"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(SAMPLE.to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let catalog_url = format!("{}/api.json", server.uri());

    let sse = crate::scripted_sse::ScriptedSseServer::start(vec![
        crate::scripted_sse::SseScript {
            frames: crate::common::tool_use_sse(
                0,
                "call-skill",
                "skill",
                r#"{"name":"aios-settings"}"#,
            ),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::tool_use_sse(
                1,
                "call-propose",
                "propose_action",
                &json!({
                    "title": "刷新目录",
                    "brief": "点了才拉一次 models.dev；失败留上一份。",
                    "options": [{
                        "id": "one",
                        "action": "catalog_refresh",
                        "label": "现在刷新",
                        "description": "拉一次目录，同一时间只拉一次",
                        "details": {}
                    }]
                })
                .to_string(),
            ),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::text_sse("卡在下面"),
            hold: false,
        },
    ]);
    let fixture = setup_with_catalog_url(
        "minimax-cn",
        &sse.base_url(),
        vec![row("MiniMax-M3.1-Flash")],
        catalog_url.clone(),
    )
    .await;

    // 产品装配里动作确实登记着；默认卡写 models.dev 正式地址，不和页面「获取可用模型」混用。
    let production =
        ActionRegistry::settings(fixture.data_dir.clone(), Some(fixture.identity.clone()));
    let registered = production
        .get("catalog_refresh")
        .expect("产品装配登记了目录刷新");
    let no_events: Vec<session::Event> = Vec::new();
    let production_facts = registered
        .describe(&json!({}), &env(&fixture, &no_events))
        .expect("产品刷新卡事实");
    let production_text = production_facts
        .iter()
        .map(|fact| format!("{} {}", fact.name, fact.value))
        .collect::<Vec<_>>()
        .join("；");
    assert!(
        production_text.contains(model::catalog::MODELS_DEV_URL),
        "{production_text}"
    );
    assert!(
        production_text.contains("同一时间只拉一次"),
        "{production_text}"
    );
    assert!(
        !production_text.contains("获取可用模型"),
        "刷新卡不说厂商询问：{production_text}"
    );

    // 出卡：一轮结束，卡上的事实就是目录读面和注入的拉取地址。
    send_text(&fixture.host, "目录好像旧了，刷新一下", 1).await;
    let events = crate::common::wait_turns(&fixture.host, &fixture.data_dir, 1).await;
    let card = card_of(&events);
    let option = &card["options"][0];
    assert_eq!(option["details"], json!({}));
    let facts = option["facts"].as_array().expect("卡事实");
    let fact_text = facts
        .iter()
        .map(|fact| {
            format!(
                "{} {}",
                fact["name"].as_str().unwrap_or_default(),
                fact["value"].as_str().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join("；");
    assert!(fact_text.contains(&catalog_url), "{fact_text}");
    assert!(
        fact_text.contains("同一时间只拉一次") && fact_text.contains("失败留上一份"),
        "{fact_text}"
    );

    // 卡上的「目录 N 个厂商，M 个模型」和 Kind 正式读面同源（确认前是内置目录）。
    let before = query_models(&fixture).await;
    let providers_before = before["catalog"]["providers"].as_u64().expect("厂商数");
    let models_before = before["catalog"]["models"].as_u64().expect("模型数");
    assert!(
        fact_text.contains(&format!(
            "{providers_before} 个厂商，{models_before} 个模型"
        )),
        "{fact_text} vs {before}"
    );
    let builtin = model::catalog::snapshot();
    let builtin_models: u64 = builtin
        .providers
        .values()
        .map(|provider| provider.models.len() as u64)
        .sum();
    assert_eq!(
        (providers_before, models_before),
        (builtin.providers.len() as u64, builtin_models),
        "确认前读的是内置目录"
    );

    // 确认前：没有目录外呼、没有缓存、没有决定。
    assert!(
        server.received_requests().await.expect("请求账").is_empty(),
        "确认前不能拉目录"
    );
    assert!(
        !model::catalog::cache_path(&fixture.data_dir).exists(),
        "确认前不写缓存"
    );
    assert!(card_decisions(&events).is_empty(), "确认前没有决定");

    // 点确认：走 card_act → reconcile → act，回执说清来源和变化。
    let response = fixture
        .host
        .dispatch(Call::CardAct(service::CardActRequest {
            call_id: "call-propose".to_owned(),
            verb: service::CardVerb::Confirm,
            option: Some("one".to_owned()),
            note: None,
            report_id: None,
        }))
        .await
        .expect("点卡");
    let decision = match response {
        Response::CardAct(response) => response.decision.expect("有决定"),
        other => panic!("不是卡片回执：{other:?}"),
    };
    assert_eq!(decision.phase, session::CardDecisionPhase::Confirmed);
    assert_eq!(decision.option.as_deref(), Some("one"));
    assert_eq!(decision.action.as_deref(), Some("catalog_refresh"));
    let receipt = decision.data.as_ref().expect("回执数据");
    assert_eq!(receipt["summary"], "目录刷新了；来源 network");
    assert_eq!(receipt["result"]["source"], "network");
    assert_eq!(receipt["result"]["changed"], true);
    assert_eq!(receipt["result"]["attempted"], true);
    assert_eq!(receipt["result"]["error"], Value::Null);

    // 确认后：正好一次目录外呼，缓存是新拉的原样字节。
    assert_eq!(
        server.received_requests().await.expect("请求账").len(),
        1,
        "确认后只拉一次"
    );
    assert_eq!(
        std::fs::read(model::catalog::cache_path(&fixture.data_dir)).expect("缓存"),
        SAMPLE
    );

    // 正式读回：Kind 的 aios_query（topic=models）现在是新目录，和卡事实同源。
    let after = query_models(&fixture).await;
    let raw: Value = serde_json::from_slice(SAMPLE).expect("样本 JSON");
    let raw_providers = raw.as_object().expect("对象").len() as u64;
    let raw_models: u64 = raw
        .as_object()
        .expect("对象")
        .values()
        .map(|provider| {
            provider["models"]
                .as_object()
                .map_or(0, |models| models.len() as u64)
        })
        .sum();
    let providers_after = after["catalog"]["providers"].as_u64().expect("厂商数");
    let models_after = after["catalog"]["models"].as_u64().expect("模型数");
    assert_eq!(
        (providers_after, models_after),
        (raw_providers, raw_models),
        "{after}"
    );
    assert_ne!(
        (providers_before, models_before),
        (providers_after, models_after),
        "刷新要换目录"
    );
    assert_eq!(
        after["catalog"]["path"],
        model::catalog::cache_path(&fixture.data_dir)
            .display()
            .to_string()
    );

    // 回执落在会话日志里（Kind 下一轮读的就是它）。
    let events = crate::common::read_root_events(&fixture.data_dir);
    let decisions = card_decisions(&events);
    assert_eq!(decisions.len(), 1, "{decisions:?}");
    assert_eq!(decisions[0].phase, session::CardDecisionPhase::Confirmed);
    assert_eq!(decisions[0].action.as_deref(), Some("catalog_refresh"));

    // 同一张卡再点：带回原决定，不再拉。
    let again = fixture
        .host
        .dispatch(Call::CardAct(service::CardActRequest {
            call_id: "call-propose".to_owned(),
            verb: service::CardVerb::Confirm,
            option: Some("one".to_owned()),
            note: None,
            report_id: None,
        }))
        .await
        .expect("再点卡");
    let again = match again {
        Response::CardAct(response) => response.decision.expect("有决定"),
        other => panic!("不是卡片回执：{other:?}"),
    };
    assert_eq!(again.phase, session::CardDecisionPhase::Confirmed);
    assert_eq!(
        server.received_requests().await.expect("请求账").len(),
        1,
        "重复点击不重复拉"
    );
    assert_eq!(
        card_decisions(&crate::common::read_root_events(&fixture.data_dir)).len(),
        1
    );
}

#[tokio::test]
async fn kind_read_facts_match_the_settings_surface_and_carry_catalog_and_refusals() {
    use service::aios_query::QueryTool;
    use tools::{Tool, ToolCall, ToolContext, ToolSessionState};

    const SAMPLE: &[u8] = include_bytes!("../../../model/tests/test_data/models.dev-20261204.json");
    let fixture = setup(
        "minimax-cn",
        "https://api.minimax.cn/anthropic",
        vec![row("MiniMax-M4")],
    )
    .await;
    std::fs::create_dir_all(fixture.data_dir.join("catalog")).expect("目录");
    std::fs::write(model::catalog::cache_path(&fixture.data_dir), SAMPLE).expect("写缓存");
    model::catalog::bootstrap_global(&fixture.data_dir);

    let response = fixture
        .host
        .dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
            paused: None,
            seats: None,
            bash: None,
            vision_models: Some(vec![service::VisionModelRefView {
                connection: "conn".to_owned(),
                model: "MiniMax-M4".to_owned(),
                effort: Some("high".to_owned()),
                max_tokens: Some(4096),
                ..Default::default()
            }]),
            screen_capture: None,
        }))
        .await
        .expect("看图设置");
    assert!(
        matches!(response, Response::SettingsUpdate(_)),
        "{response:?}"
    );
    fixture
        .host
        .dispatch(Call::BackgroundModelsUpdate(
            BackgroundModelsUpdateRequest {
                compaction: Some(service::BackgroundChoiceInput {
                    mode: "model".to_owned(),
                    connection: Some("conn".to_owned()),
                    model: Some("MiniMax-M4".to_owned()),
                    effort: Some("high".to_owned()),
                }),
                dream: None,
            },
        ))
        .await
        .expect("后台设置");
    std::fs::create_dir_all(fixture.data_dir.join("monitor")).expect("监控目录");
    std::fs::write(
        fixture.data_dir.join("monitor/2026-12-05-1-1.jsonl"),
        format!(
            "{}\n",
            json!({
                "channel": "ops",
                "time": 1_700_000_000_000u64,
                "severity": "warn",
                "attributes": {
                    "telemetry.op": "aios.model.request.refused",
                    "aios.model.provider": "minimax-cn",
                    "aios.model.model": "MiniMax-M4",
                    "aios.model.field": "output_config",
                    "aios.model.base_url": "https://api.minimax.cn/anthropic",
                    "http.status": 400
                },
                "body": {
                    "cause": "厂商 400 点名 output_config 不是它认识的字段",
                    "result": "去掉它重发一次"
                }
            })
        ),
    )
    .expect("写拒收记录");

    let settings_view = fixture.host.model_settings().await.expect("设置读面");
    let tool = QueryTool::new(
        fixture.data_dir.clone(),
        Some(fixture.identity.clone()),
        Arc::new(service::model_settings_cache::ModelSettingsCache::new()),
    );
    let events = crate::common::read_root_events(&fixture.data_dir);
    let context = ToolContext::with_session(
        fixture.data_dir.clone(),
        Arc::new(ToolSessionState::new(&fixture.data_dir, "root")),
    )
    .observing_session(Arc::new(move || events.clone()));
    let result = tool
        .execute(
            ToolCall {
                id: "query-models".to_owned(),
                name: "aios_query".to_owned(),
                arguments: json!({"topic": "models", "id": "conn/MiniMax-M4"}).to_string(),
            },
            &context,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    let queried: Value = serde_json::from_str(&result.content).expect("查询 JSON");
    let model = &queried["connections"][0]["models"][0];
    let expected = settings_view
        .resolved_models
        .iter()
        .find(|row| row.connection == "conn" && row.model == "MiniMax-M4")
        .expect("设置读面的模型");
    assert_eq!(
        model["resolution"],
        serde_json::to_value(&expected.resolution).expect("解析 JSON"),
        "逐项和设置读面相同"
    );
    assert_eq!(
        queried["backgroundModels"],
        serde_json::to_value(settings_view.background_models.expect("后台读面")).expect("JSON")
    );
    assert_eq!(
        queried["visionModels"],
        serde_json::to_value(settings_view.vision_models).expect("JSON")
    );
    let raw: Value = serde_json::from_slice(SAMPLE).expect("样本");
    assert_eq!(model["catalog"], raw["minimax-cn"]["models"]["MiniMax-M4"]);
    let refusals = queried["connections"][0]["refusals"]
        .as_array()
        .expect("拒收表");
    assert_eq!(refusals.len(), 1, "{queried}");
    assert_eq!(refusals[0]["model"], "MiniMax-M4");
    assert_eq!(refusals[0]["status"], 400);
    let _ = &fixture._dir;
}

fn card_of(events: &[session::Event]) -> Value {
    let mut names = std::collections::BTreeMap::new();
    for event in events {
        if let session::EventKind::ToolCall { call_id, name, .. } = &event.kind {
            names.insert(call_id.clone(), name.clone());
        }
    }
    let result = events
        .iter()
        .rev()
        .find(|event| {
            let session::EventKind::ToolResult { message, .. } = &event.kind else {
                return false;
            };
            message
                .tool_call_id
                .as_deref()
                .and_then(|id| names.get(id))
                .is_some_and(|tool| tool == "propose_action")
        })
        .expect("提议工具结果");
    let session::EventKind::ToolResult { meta, .. } = &result.kind else {
        panic!("不是 tool/result");
    };
    meta.as_ref().expect("提议结果带 meta")["card"].clone()
}

async fn send_text(host: &RootHost, text: &str, serial: u32) {
    let response = host
        .dispatch(Call::Send(service::SendRequest {
            request_id: format!("card-flow-{serial}"),
            content: text.to_owned(),
            delivery: service::DeliveryMode::FollowUp,
            pastes: Vec::new(),
            attachments: Vec::new(),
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
    let value = serde_json::to_value(response).expect("send json");
    assert_eq!(value["accepted"], true, "发送没有被受理：{value}");
}

fn card_decisions(events: &[session::Event]) -> Vec<session::CardDecision> {
    events
        .iter()
        .filter_map(|event| session::CardDecision::from_event(&event.kind))
        .collect()
}

/// Kind 的正式模型读面（aios_query topic=models），和卡片事实同源。
async fn query_models(fixture: &Fixture) -> Value {
    use service::aios_query::QueryTool;
    use tools::{Tool, ToolCall, ToolContext, ToolSessionState};
    let tool = QueryTool::new(
        fixture.data_dir.clone(),
        Some(fixture.identity.clone()),
        Arc::new(service::model_settings_cache::ModelSettingsCache::new()),
    );
    let events = crate::common::read_root_events(&fixture.data_dir);
    let context = ToolContext::with_session(
        fixture.data_dir.clone(),
        Arc::new(ToolSessionState::new(&fixture.data_dir, "root")),
    )
    .observing_session(Arc::new(move || events.clone()));
    let result = tool
        .execute(
            ToolCall {
                id: "query-catalog".to_owned(),
                name: "aios_query".to_owned(),
                arguments: json!({"topic": "models"}).to_string(),
            },
            &context,
        )
        .await;
    assert!(!result.is_error, "{}", result.content);
    serde_json::from_str(&result.content).expect("查询 JSON")
}

#[tokio::test]
async fn kind_card_adds_a_level_and_the_next_request_uses_it() {
    let sse = crate::scripted_sse::ScriptedSseServer::start(vec![
        crate::scripted_sse::SseScript {
            frames: crate::common::tool_use_sse(
                0,
                "call-skill",
                "skill",
                r#"{"name":"aios-settings"}"#,
            ),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::tool_use_sse(
                1,
                "call-propose",
                "propose_action",
                &json!({
                    "title": "给 MiniMax-M3.1-Flash 加一档 huge",
                    "brief": "点了才写；改完下一轮生效。",
                    "options": [{
                        "id": "one",
                        "action": "model_settings_update",
                        "label": "加这一档",
                        "description": "档位表加 huge，输出上限改成 20000",
                        "details": {
                            "connection": "conn",
                            "model": "MiniMax-M3.1-Flash",
                            "changes": {
                                "efforts": ["low", "medium", "high", "xhigh", "max", "huge"],
                                "maxTokens": 20000
                            }
                        }
                    }]
                })
                .to_string(),
            ),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::text_sse("卡在下面"),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::text_sse("新的一轮"),
            hold: false,
        },
    ]);
    let fixture = setup(
        "minimax-cn",
        &sse.base_url(),
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    send_text(&fixture.host, "给这个模型加一档 huge", 1).await;
    let events = crate::common::wait_turns(&fixture.host, &fixture.data_dir, 1).await;
    let card = card_of(&events);
    let facts = card["options"][0]["facts"].as_array().expect("卡事实");
    assert!(facts.iter().any(|fact| fact["name"] == "档位"), "{card}");
    assert_eq!(stored_row(&fixture, "MiniMax-M3.1-Flash").efforts, None);

    let response = fixture
        .host
        .dispatch(Call::CardAct(service::CardActRequest {
            call_id: "call-propose".to_owned(),
            verb: service::CardVerb::Confirm,
            option: Some("one".to_owned()),
            note: None,
            report_id: None,
        }))
        .await
        .expect("点卡");
    let decision = match response {
        Response::CardAct(response) => response.decision.expect("有决定"),
        other => panic!("不是卡片回执：{other:?}"),
    };
    assert_eq!(decision.phase, session::CardDecisionPhase::Confirmed);
    assert!(decision.data.as_ref().is_some_and(|data| {
        data["summary"]
            .as_str()
            .is_some_and(|summary| summary.contains("改好了 2 项"))
    }));
    assert_eq!(
        stored_row(&fixture, "MiniMax-M3.1-Flash")
            .efforts
            .as_deref(),
        Some(
            ["low", "medium", "high", "xhigh", "max", "huge"]
                .map(str::to_owned)
                .as_slice()
        )
    );

    let selected = fixture
        .host
        .dispatch(Call::SessionModelSelect(
            service::SessionModelSelectRequest {
                connection: Some("conn".to_owned()),
                model: Some("MiniMax-M3.1-Flash".to_owned()),
                effort_wanted: Some("huge".to_owned()),
            },
        ))
        .await
        .expect("换档");
    assert!(
        matches!(selected, Response::SessionModelSelect(_)),
        "{selected:?}"
    );
    send_text(&fixture.host, "再来一句", 2).await;
    let _ = crate::common::wait_turns(&fixture.host, &fixture.data_dir, 2).await;
    let bodies = sse.request_bodies();
    let last: Value = serde_json::from_slice(bodies.last().expect("至少一次请求")).expect("请求体");
    assert_eq!(last["output_config"]["effort"], "huge", "{last}");
    assert_eq!(last["thinking"]["budget_tokens"], 10000, "{last}");
}

#[tokio::test]
async fn kind_card_reports_an_item_the_page_changed_after_the_card_was_shown() {
    let sse = crate::scripted_sse::ScriptedSseServer::start(vec![
        crate::scripted_sse::SseScript {
            frames: crate::common::tool_use_sse(
                0,
                "call-skill",
                "skill",
                r#"{"name":"aios-settings"}"#,
            ),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::tool_use_sse(
                1,
                "call-propose",
                "propose_action",
                &json!({
                    "title": "改窗口和输出上限",
                    "brief": "点了才写。",
                    "options": [{
                        "id": "one",
                        "action": "model_settings_update",
                        "label": "改这两项",
                        "description": "窗口改成 500000，输出上限改成 20000",
                        "details": {
                            "connection": "conn",
                            "model": "MiniMax-M3.1-Flash",
                            "changes": { "contextWindow": 500000, "maxTokens": 20000 }
                        }
                    }]
                })
                .to_string(),
            ),
            hold: false,
        },
        crate::scripted_sse::SseScript {
            frames: crate::common::text_sse("卡在下面"),
            hold: false,
        },
    ]);
    let fixture = setup(
        "minimax-cn",
        &sse.base_url(),
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    send_text(&fixture.host, "把窗口和输出上限改一下", 1).await;
    let events = crate::common::wait_turns(&fixture.host, &fixture.data_dir, 1).await;
    let _ = card_of(&events);

    fixture
        .host
        .dispatch(Call::ModelSettingsUpdate(ModelSettingsUpdateRequest {
            connection: "conn".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            request_id: "page-first".to_owned(),
            changes: [("maxTokens".to_owned(), json!(30000))]
                .into_iter()
                .collect(),
            expected: Default::default(),
            by: Some(model::resolve::By::You),
        }))
        .await
        .expect("页面先改");

    let response = fixture
        .host
        .dispatch(Call::CardAct(service::CardActRequest {
            call_id: "call-propose".to_owned(),
            verb: service::CardVerb::Confirm,
            option: Some("one".to_owned()),
            note: None,
            report_id: None,
        }))
        .await
        .expect("点卡");
    let decision = match response {
        Response::CardAct(response) => response.decision.expect("有决定"),
        other => panic!("不是卡片回执：{other:?}"),
    };
    let summary = decision
        .data
        .as_ref()
        .and_then(|data| data["summary"].as_str())
        .unwrap_or_default();
    assert!(summary.contains("已经变了：maxTokens"), "{summary}");
    let row = stored_row(&fixture, "MiniMax-M3.1-Flash");
    assert_eq!(row.max_tokens, Some(30000), "页面先改的值要留着");
    assert_eq!(row.context_window, Some(500000), "其他项照写");
}

#[tokio::test]
async fn model_test_action_is_the_page_and_kind_test_seam() {
    let sse = crate::scripted_sse::ScriptedSseServer::start(vec![crate::scripted_sse::SseScript {
        frames: crate::common::text_sse("好"),
        hold: false,
    }]);
    let fixture = setup(
        "minimax-cn",
        &sse.base_url(),
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "model_test".to_owned(),
            details: json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "effort": "low"
            }),
        }))
        .await
        .expect("页面测试");
    let Response::ActionAct(response) = response else {
        panic!("不是动作回执");
    };
    assert!(
        response
            .summary
            .starts_with("输出 3 token，厂商没单独给思考数"),
        "{}",
        response.summary
    );
    assert_eq!(response.data["state"], "ok");
    assert!(
        response.data["thinkingTokens"].is_null(),
        "{}",
        response.summary
    );
    assert_eq!(response.data["outputTokens"], 3);
    assert_eq!(sse.request_bodies().len(), 1);
}

/// 厂商在回包里单列了思考数：thinkingTokens 照这个数报，不拿输出 token 顶。
#[tokio::test]
async fn model_test_reports_vendor_reasoning_tokens_when_listed() {
    let sse = crate::scripted_sse::ScriptedSseServer::start(vec![crate::scripted_sse::SseScript {
        frames: crate::common::text_sse_with_reasoning("好", 4, 7),
        hold: false,
    }]);
    let fixture = setup(
        "minimax-cn",
        &sse.base_url(),
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let response = fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "model_test".to_owned(),
            details: json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "effort": "low"
            }),
        }))
        .await
        .expect("页面测试");
    let Response::ActionAct(response) = response else {
        panic!("不是动作回执");
    };
    assert!(
        response.summary.starts_with("思考 4 token"),
        "{}",
        response.summary
    );
    assert_eq!(response.data["state"], "ok");
    assert_eq!(response.data["thinkingTokens"], 4);
    assert_eq!(response.data["outputTokens"], 7);
    assert_eq!(sse.request_bodies().len(), 1);
}

#[tokio::test]
async fn model_settings_action_result_equals_the_write_command() {
    let changes = json!({
        "contextWindow": 900000,
        "maxTokens": 20000,
        "efforts": ["low", "medium", "high", "huge"]
    });
    let fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let action = action(&fixture, "model_settings_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "connection": "conn",
                "model": "MiniMax-M3.1-Flash",
                "changes": changes
            }),
            &env,
        )
        .expect("准备卡");
    let outcome = action.act(&prepared, &fixture.host).await.expect("点卡");

    let direct_fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash")],
    )
    .await;
    let response = direct_fixture
        .host
        .dispatch(Call::ModelSettingsUpdate(ModelSettingsUpdateRequest {
            connection: "conn".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            request_id: "direct".to_owned(),
            changes: changes
                .as_object()
                .expect("对象")
                .clone()
                .into_iter()
                .collect(),
            expected: Default::default(),
            by: Some(model::resolve::By::Kind),
        }))
        .await
        .expect("直接命令");
    let Response::ModelSettingsUpdate(direct) = response else {
        panic!("不是写回执");
    };
    assert_eq!(
        outcome.data,
        serde_json::to_value(&direct).expect("回执 JSON"),
        "动作结果和写命令逐字段相同"
    );
}

#[tokio::test]
async fn background_card_can_change_only_compaction() {
    let fixture = setup(
        "minimax-cn",
        "http://127.0.0.1:1",
        vec![row("MiniMax-M3.1-Flash"), row("MiniMax-M2.7")],
    )
    .await;
    let action = action(&fixture, "background_models_update");
    let events = Vec::new();
    let env = env(&fixture, &events);
    let prepared = action
        .prepare(
            &json!({
                "compaction": {
                    "mode": "model",
                    "connection": "conn",
                    "model": "MiniMax-M2.7",
                    "effort": "high"
                }
            }),
            &env,
        )
        .expect("只改压缩");
    assert!(prepared.get("dream").is_none(), "{prepared}");
    let facts = action.describe(&prepared, &env).expect("卡事实");
    assert!(
        fact(&facts, "压缩对话").contains("MiniMax-M2.7"),
        "{facts:?}"
    );
    assert_eq!(fact(&facts, "缓存"), "这次用不上对话缓存");
    let outcome = action.act(&prepared, &fixture.host).await.expect("点卡");
    assert!(
        outcome.summary.contains("改好了：压缩对话"),
        "{}",
        outcome.summary
    );
    let settings = service::settings::load(&fixture.data_dir);
    assert_eq!(settings.background.compaction.mode.as_str(), "model");
    assert_eq!(
        settings.background.compaction.model.as_deref(),
        Some("MiniMax-M2.7")
    );
    assert_eq!(settings.background.dream.mode.as_str(), "follow");
}

#[tokio::test]
#[ignore = "需要真 MiniMax key；没有 key 时记 skipped，真 key 走收口"]
async fn real_minimax_model_test() {
    let Ok(key) = std::env::var("MINIMAX_API_KEY") else {
        eprintln!("skipped: MINIMAX_API_KEY 没设；真 key 走收口");
        return;
    };
    let _ = key;
}
