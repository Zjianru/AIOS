//! 接缝 1：models.dev 目录的 status（已下线）过滤、发布日期排序，以及和厂商列表合并时的过滤。
//!
//! 样本从 models.dev 原样截取（来源和日期见 tests/test_data/README.md）。

use model::catalog::{
    CatalogSnapshot, LiveModel, ModelInfo, ReasoningOption, deserialize_snapshot, merge_live,
};

const SAMPLE: &str = include_str!("../test_data/models.dev-20261204.json");

fn snapshot() -> CatalogSnapshot {
    deserialize_snapshot(SAMPLE)
}

fn ids(models: &[ModelInfo]) -> Vec<&str> {
    models.iter().map(|model| model.id.as_str()).collect()
}

fn live(id: &str) -> LiveModel {
    LiveModel {
        id: id.to_owned(),
        display_name: None,
        context_window: None,
        max_tokens: None,
        tool_update: None,
    }
}

/// 目录标了 deprecated 的模型不出现在 models_for；其余按 release_date 从新到旧，
/// 同一天按 id。
#[test]
fn models_for_drops_deprecated_and_sorts_newest_first() {
    let snapshot = snapshot();
    assert_eq!(
        ids(&snapshot.models_for("minimax-cn")),
        vec!["MiniMax-M4", "MiniMax-M3.1-Flash", "MiniMax-M3"],
    );
    // deepseek-flash 和 deepseek-v4-pro 同日（2026-10-17），按 id 升序；
    // 两个 v4-flash 在 models.dev 标了 deprecated。
    assert_eq!(
        ids(&snapshot.models_for("deepseek")),
        vec!["deepseek-flash", "deepseek-v4-pro"],
    );
}

/// 快照带着 models.dev 的 status：MiniMax 国内站的 M2.x 全部 deprecated，
/// M3/M3.1-Flash/M4 没有。
#[test]
fn snapshot_keeps_models_dev_status() {
    let snapshot = snapshot();
    for id in [
        "MiniMax-M2",
        "MiniMax-M2.1",
        "MiniMax-M2.5",
        "MiniMax-M2.5-highspeed",
        "MiniMax-M2.7",
        "MiniMax-M2.7-highspeed",
    ] {
        assert_eq!(
            snapshot
                .model("minimax-cn", id)
                .and_then(|model| model.status.as_deref()),
            Some("deprecated"),
            "{id} 应标 deprecated",
        );
    }
    for id in ["MiniMax-M3", "MiniMax-M3.1-Flash", "MiniMax-M4"] {
        assert_eq!(
            snapshot
                .model("minimax-cn", id)
                .and_then(|model| model.status.as_deref()),
            None,
            "{id} 不应标 deprecated",
        );
    }
}

/// 目录保留推理类型：M4 是 effort 一档，而不是只剩一列档名。
#[test]
fn snapshot_keeps_the_reasoning_option_type() {
    let snapshot = snapshot();
    let m4 = snapshot
        .model("minimax-cn", "MiniMax-M4")
        .expect("MiniMax-M4");
    assert!(m4.reasoning);
    assert_eq!(
        m4.reasoning_options,
        vec![ReasoningOption::Effort {
            values: vec![
                "low".to_owned(),
                "medium".to_owned(),
                "high".to_owned(),
                "xhigh".to_owned(),
                "max".to_owned(),
            ],
        }]
    );
}

/// merge_live 去掉目录标了 deprecated 的 live id；目录没有的 id 保留；厂商列表自身的顺序不动。
#[test]
fn merge_live_drops_catalog_deprecated_and_keeps_unknown_ids() {
    let snapshot = snapshot();
    let merged = merge_live(
        &snapshot,
        "minimax-cn",
        vec![
            live("MiniMax-M3"),
            live("MiniMax-M2.7-highspeed"),
            live("MiniMax-M3.1-Flash"),
            live("MiniMax-M2"),
            live("vendor-future"),
        ],
    );
    assert_eq!(
        ids(&merged),
        vec![
            "MiniMax-M3",
            "MiniMax-M3.1-Flash",
            "vendor-future",
            "MiniMax-M4"
        ],
        "厂商顺序保留；目录 deprecated 的去掉；目录没有的保留；目录独有项排后面",
    );
    let m4 = merged
        .iter()
        .find(|model| model.id == "MiniMax-M4")
        .expect("目录独有的 M4 也列出来");
    assert_eq!(m4.efforts.len(), 5, "M4 的五档来自目录");
    let m3 = merged
        .iter()
        .find(|model| model.id == "MiniMax-M3")
        .expect("MiniMax-M3");
    assert!(m3.price_input.is_some(), "目录字段照常合并");
    let future = merged
        .iter()
        .find(|model| model.id == "vendor-future")
        .expect("vendor-future");
    assert_eq!(future.price_input, None, "目录没有的模型没有标价");
}

/// 目录快照保留 models.dev 的输入模态；MiniMax-M3.1-Flash 声明能看图。
#[test]
fn snapshot_keeps_models_dev_input_modalities() {
    let snapshot = deserialize_snapshot(SAMPLE);
    let flash = snapshot
        .model_for("minimax", "MiniMax-M3.1-Flash")
        .expect("目录里有 MiniMax-M3.1-Flash");
    assert!(
        flash.input.iter().any(|item| item == "image"),
        "输入模态要保留 image：{:?}",
        flash.input
    );
    let text_only = snapshot
        .model_for("deepseek", "deepseek-v4-pro")
        .expect("目录里有 deepseek-v4-pro");
    assert!(
        !text_only.input.iter().any(|item| item == "image"),
        "没声明图片的模型不能凭空有 image：{:?}",
        text_only.input
    );
}
