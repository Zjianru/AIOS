//! 接缝一：目录拉取/缓存/内置三种来源给同样字段；获取可用模型时厂商字段优先。
//!
//! 样本是从 models.dev 原样截取的（来源和日期见 tests/test_data/README.md）。

use std::time::{Duration, SystemTime};

use model::catalog::{
    CatalogSnapshot, CatalogSource, LiveModel, ModelInfo, cache_path, load_with, merge_live,
    snapshot,
};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

const SAMPLE: &[u8] = include_bytes!("../test_data/models.dev-20261204.json");

fn temp_dir(name: &str) -> std::path::PathBuf {
    let unique = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "aios-catalog-it-{name}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).expect("temp dir");
    dir
}

fn model(snapshot: &CatalogSnapshot, provider: &str, id: &str) -> ModelInfo {
    snapshot
        .models_for(provider)
        .into_iter()
        .find(|model| model.id == id)
        .unwrap_or_else(|| panic!("{provider}/{id} 在目录里"))
}

/// 真实截取的 models.dev 样本：MiniMax 国内站 M4 会思考，五档都在。
#[test]
fn real_sample_keeps_minimax_m4_five_efforts() {
    let catalog =
        model::catalog::deserialize_snapshot(std::str::from_utf8(SAMPLE).expect("样本是 UTF-8"));
    let m4 = model(&catalog, "minimax-cn", "MiniMax-M4");
    assert!(m4.thinks, "M4 会思考");
    assert_eq!(m4.efforts, vec!["low", "medium", "high", "xhigh", "max"]);
    assert!(m4.context_window.is_some());
    assert!(m4.max_tokens.is_some());
}

#[tokio::test]
async fn network_cache_and_bundled_give_the_same_fields() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/api.json"))
        .respond_with(ResponseTemplate::new(200).set_body_bytes(SAMPLE.to_vec()))
        .expect(1)
        .mount(&server)
        .await;
    let url = format!("{}/api.json", server.uri());
    let dir = temp_dir("network");
    let now = SystemTime::now();

    let (network, source) = load_with(&dir, &url, now).await;
    assert_eq!(source, CatalogSource::Network);
    assert_eq!(
        std::fs::read(cache_path(&dir)).expect("缓存写出来了"),
        SAMPLE,
        "缓存存服务端原始字节"
    );
    let expected = model(&network, "minimax-cn", "MiniMax-M4");
    assert_eq!(expected.efforts.len(), 5);

    let (cached, source) = load_with(&dir, "http://127.0.0.1:1/nope", now).await;
    assert_eq!(source, CatalogSource::Cache);
    assert_eq!(model(&cached, "minimax-cn", "MiniMax-M4"), expected);

    let stale = now + Duration::from_secs(48 * 60 * 60);
    let (fallback, source) = load_with(&dir, "http://127.0.0.1:1/nope", stale).await;
    assert_eq!(source, CatalogSource::Cache);
    assert_eq!(model(&fallback, "minimax-cn", "MiniMax-M4"), expected);

    // 没有缓存 + 网络失败：内置 gzip 的目录，MiniMax 的档位字段照常可用。
    let empty = temp_dir("bundled");
    let (bundled, source) = load_with(&empty, "http://127.0.0.1:1/nope", now).await;
    assert_eq!(source, CatalogSource::Snapshot);
    let flash = model(&bundled, "minimax-cn", "MiniMax-M3.1-Flash");
    assert!(flash.thinks);
    assert_eq!(flash.efforts.len(), 5);
    std::fs::remove_dir_all(dir).ok();
    std::fs::remove_dir_all(empty).ok();
}

#[test]
fn live_models_win_where_they_say_something() {
    let catalog = snapshot();
    let merged = merge_live(
        &catalog,
        "deepseek",
        vec![
            LiveModel {
                id: "deepseek-flash".to_owned(),
                display_name: Some("Vendor Name".to_owned()),
                context_window: Some(1234),
                max_tokens: Some(5678),
                tool_update: None,
            },
            LiveModel {
                id: "deepseek-new".to_owned(),
                display_name: Some("New".to_owned()),
                context_window: Some(9000),
                max_tokens: None,
                tool_update: None,
            },
        ],
    );
    let flash = merged
        .iter()
        .find(|model| model.id == "deepseek-flash")
        .expect("flash");
    assert_eq!(flash.name, "Vendor Name");
    assert_eq!(flash.context_window, Some(1234));
    assert_eq!(flash.max_tokens, Some(5678));
    assert!(flash.price_input.is_some(), "目录价格保留");
    assert!(flash.efforts.contains(&"none".to_owned()), "目录档保留");
    let new = merged
        .iter()
        .find(|model| model.id == "deepseek-new")
        .expect("new");
    assert_eq!(new.context_window, Some(9000));
}
