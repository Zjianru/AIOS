//! 原型两份样例：内容运营、写作与审校。Rust 算出的「能做成的事」要和原型逐字段相同。

use flows::{FlowGraph, checks, derive_values};

fn fixture(name: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(name),
    )
    .expect("读样例")
}

fn check(name: &str, flow_name: &str) {
    let graph: FlowGraph = serde_json::from_str(&fixture(name)).expect("解析样例");
    let expected: serde_json::Value =
        serde_json::from_str(&fixture(&name.replace("flow.json", "values.json")))
            .expect("解析期望值");
    let (_derived, values) = derive_values(&graph, flow_name).expect("算能做成的事");
    let actual = serde_json::to_value(&values).expect("序列化");
    assert_eq!(actual, expected, "{name} 的能做成的事和原型不一致");
    let found = checks(&graph);
    assert!(
        found.errors.is_empty(),
        "{name} 原型样例不该有检查错误：{:?}",
        found.errors
    );
    assert!(found.infos.is_empty(), "{name} 原型样例不该有提示");
}

#[test]
fn content_flow_matches_prototype() {
    check("content-flow.json", "内容运营");
}

#[test]
fn aios_flow_matches_prototype() {
    check("aios-flow.json", "写作与审校");
}
