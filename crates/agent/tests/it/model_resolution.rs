//! 每轮模型设置：begin_turn 把解析出的窗口接到本轮，压缩阈值跟着它走。

use std::sync::Arc;

use agent::{Agent, Delivery};
use model::{UserMessage, resolve::ModelResolution};
use tools::ToolSet;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

use crate::common::{
    FINAL_TEXT_SSE, isolated_config, model_config, sse, test_credential, wait_idle,
};

#[tokio::test]
async fn begin_turn_takes_the_window_from_resolution() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse(FINAL_TEXT_SSE.to_owned()))
        .mount(&server)
        .await;

    let data_dir = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let store = session::SessionStore::create(data_dir.path(), cwd.path()).unwrap();
    // 装配值是 1M；解析给缺省 200k，begin_turn 必须用后者。
    let mut model = model_config(&server.uri());
    model.context_window = 1_000_000;
    model.max_tokens = 2_048;
    let mut config = isolated_config(data_dir.path());
    config.model_resolver = Some(Arc::new(|_model: &str| ModelResolution::default()));
    let agent = Agent::create(
        config,
        agent::Deps {
            model: model::DeepSeek::with_catalog_resolution(model, test_credential()).unwrap(),
            tools: ToolSet::empty(),
            store,
        },
    )
    .await
    .unwrap();

    let before = agent.context_budget();
    assert_eq!(before.window, 1_000_000, "还没开始一轮时沿用装配值");
    assert_eq!(
        before.max_output, 2_048,
        "还没开始一轮时输出上限也沿用装配值"
    );

    agent
        .send(UserMessage::text("你好"), Delivery::FollowUp)
        .await
        .unwrap();
    wait_idle(&agent, 20).await;

    let budget = agent.context_budget();
    assert_eq!(budget.window, 200_000, "窗口来自 begin_turn 的解析");
    assert_eq!(
        budget.max_output, 32_000,
        "输出上限也来自本轮解析，不是装配的 2048"
    );
    // 缺省策略：阈值 = min(0.8 * 200000, (200000 - 32000) - 65536) = 102464。
    assert_eq!(
        budget.compact_at, 102_464,
        "压缩阈值跟着解析出的窗口和输出上限"
    );
}
