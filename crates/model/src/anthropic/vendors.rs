//! 厂商之间的差别集中在「档怎么变成请求字段」这一处。
//!
//! 类型（effort / budget_tokens / toggle）和档位由每轮解析按目录给出，这里不再按地址或
//! 模型名猜；适配器只做预算上限和字段形态。

use crate::resolve::{self, ModelOverrides, ReasoningKind, ReasoningValue};
use crate::{Effort, budget_of, fit_effort};

/// 这个连接的模型这一轮按目录（借来的、缺省值）是什么推理类型和档。
///
/// 解析器没有注入时的退路：直接调用同一个解析函数，结果和 begin_turn 一致。
pub(crate) fn reasoning_for(provider: &str, model: &str) -> ReasoningValue {
    let catalog = crate::catalog::global().unwrap_or_else(crate::catalog::snapshot);
    resolve::resolve(&catalog, provider, model, &ModelOverrides::default())
        .resolution
        .reasoning
}

/// 序列化时 thinking 的形态（构造请求体用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EffortWire {
    pub thinking: Option<ThinkingWire>,
    pub output_effort: Option<String>,
    pub max_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ThinkingWire {
    Disabled,
    Enabled { budget_tokens: u32 },
}

/// 把想要的档按这一轮的推理类型翻成请求参数。
///
/// `max_tokens` 是这一轮先定好的输出上限，预算不许超过它减 1024（Magpie
/// anthropic.go 的预算放在输出上限里）；没有预算的模型只发开关。
pub(crate) fn wire_effort(
    reasoning: &ReasoningValue,
    effort: &Effort,
    max_tokens: u32,
) -> EffortWire {
    let plain = EffortWire {
        thinking: None,
        output_effort: None,
        max_tokens,
    };
    if reasoning.kind == ReasoningKind::None {
        return plain;
    }
    if effort.is_off() {
        return EffortWire {
            thinking: Some(ThinkingWire::Disabled),
            output_effort: None,
            max_tokens,
        };
    }
    let effective = max_tokens;
    if effective <= 2048 {
        return plain;
    }
    let actual = fit_effort(effort.as_str(), &reasoning.efforts);
    let budget = budget_of(&actual).min(effective.saturating_sub(1024).max(1));
    EffortWire {
        thinking: Some(ThinkingWire::Enabled {
            budget_tokens: budget,
        }),
        output_effort: (reasoning.kind == ReasoningKind::Effort).then_some(actual),
        max_tokens: effective,
    }
}

/// 这一轮实际会发的档（用于日志；与 wire_effort 的选择一致）。
pub(crate) fn actual_effort_for(reasoning: &ReasoningValue, effort: &Effort) -> String {
    if effort.is_off() {
        return "none".to_owned();
    }
    fit_effort(effort.as_str(), &reasoning.efforts)
}

/// 厂商不接受关思考后，这一轮重发的最低非关档。
pub(crate) fn lowest_non_off_effort(reasoning: &ReasoningValue) -> String {
    fit_effort("low", &reasoning.efforts)
}

/// 按连接地址推断厂商，再用目录算实际档（服务读面/日志用；解析器不在这里）。
pub fn actual_effort(base_url: &str, model: &str, effort: &Effort) -> String {
    let provider = crate::catalog::provider_id_for_endpoint(base_url);
    actual_effort_for(&reasoning_for(&provider, model), effort)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reasoning(provider: &str, model: &str) -> ReasoningValue {
        reasoning_for(provider, model)
    }

    #[test]
    fn catalog_types_drive_the_wire_shape() {
        let deepseek = reasoning("deepseek", "deepseek-flash");
        assert_eq!(deepseek.kind, ReasoningKind::Effort);
        assert_eq!(deepseek.efforts, vec!["none", "low", "high", "max"]);
        let wire = wire_effort(&deepseek, &Effort::new("high"), 64_000);
        assert_eq!(
            wire.thinking,
            Some(ThinkingWire::Enabled {
                budget_tokens: 24_000
            })
        );
        assert_eq!(wire.output_effort.as_deref(), Some("high"));

        let m3 = reasoning("minimax", "MiniMax-M3");
        assert_eq!(m3.kind, ReasoningKind::Toggle);
        let wire = wire_effort(&m3, &Effort::new("high"), 64_000);
        assert_eq!(
            wire.thinking,
            Some(ThinkingWire::Enabled {
                budget_tokens: 24_000
            })
        );
        assert_eq!(
            wire.output_effort, None,
            "toggle 只开关，不发 output_config"
        );
    }

    #[test]
    fn off_stays_off_until_a_refusal_is_learned() {
        assert_eq!(
            actual_effort(
                "https://api.minimax.cn/anthropic",
                "MiniMax-M3.1-Flash",
                &Effort::new("none"),
            ),
            "none"
        );
        assert_eq!(
            actual_effort(
                "https://api.deepseek.com/anthropic",
                "deepseek-flash",
                &Effort::new("high"),
            ),
            "high"
        );
    }
}
