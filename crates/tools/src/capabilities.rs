//! 任务能力的工具面：一项能力对应一组工具（D191）。
//!
//! 授权是任务记录上的名字；就绪由工具自己的条件（key、插件）求值。这里只做
//! 「授权 ∩ 任务基础工具表」这一步：没授权的能力所带的工具从这一步的工具表里拿掉。

use std::collections::BTreeSet;

/// 联网能力：搜索和读网页。
pub const WEB: &str = "web";

/// 所有能力名（任务记录校验和未授权时的收口都看这一份）。
pub const ALL: [&str; 1] = [WEB];

/// 一项能力带的工具；未知能力返回空。
pub fn tools_for(capability: &str) -> &'static [&'static str] {
    match capability {
        WEB => &["web_search_sources", "web_search", "web_fetch"],
        _ => &[],
    }
}

/// 任务这一步能用的工具名：基础名单去掉所有「没授权」的能力所带的工具。
///
/// `authorized` = None 表示旧任务/未指定，照旧全开（不拿新字段去收紧已有任务）。
pub fn authorized_tool_names(base: &[String], authorized: Option<&[String]>) -> BTreeSet<String> {
    let mut names: BTreeSet<String> = base.iter().cloned().collect();
    let Some(authorized) = authorized else {
        return names;
    };
    for capability in ALL {
        if authorized.iter().any(|name| name == capability) {
            continue;
        }
        for tool in tools_for(capability) {
            names.remove(*tool);
        }
    }
    names
}
