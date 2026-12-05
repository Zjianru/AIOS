//! 厂商之间的差别集中在「档怎么变成请求字段」这一处。
//!
//! 类型（effort / budget_tokens / toggle）和档位由每轮解析按目录给出，这里不再按地址或
//! 模型名猜；适配器只做预算上限和字段形态。

use crate::resolve::{ReasoningKind, ReasoningValue};
use crate::{Effort, budget_of, fit_effort};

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
    if effort.is_off() && table_has_off(reasoning) {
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

/// 这一轮的档位表里有没有「关」这一档。
///
/// 开关类只有开/关；预算类的档位表不是厂商给的档位名单，目录只标 budget_tokens 时
/// 表是空的，没列档不代表关不掉：要 none 就发 disabled，厂商真拒收再由 400 学重发。
/// 只有 effort 类模型，目录列出的档位才是「能不能关」的依据；没列 none 的按最近档发。
fn table_has_off(reasoning: &ReasoningValue) -> bool {
    match reasoning.kind {
        ReasoningKind::None | ReasoningKind::Toggle | ReasoningKind::BudgetTokens => true,
        ReasoningKind::Effort => reasoning.efforts.iter().any(|level| level == "none"),
    }
}

/// 这一轮实际会发的档（用于日志和读面；与 wire_effort 的选择一致）。
///
/// 表里没有 none 时，要 none 就是「不在表里」的档，按 fit_effort 落到最近的一档；
/// MiniMax-M3.1-Flash 的最近一档是 low。
pub fn actual_effort_for(reasoning: &ReasoningValue, effort: &Effort) -> String {
    if effort.is_off() && table_has_off(reasoning) {
        return "none".to_owned();
    }
    fit_effort(effort.as_str(), &reasoning.efforts)
}

/// 厂商不接受关思考后，这一轮重发的最低非关档。
pub(crate) fn lowest_non_off_effort(reasoning: &ReasoningValue) -> String {
    fit_effort("low", &reasoning.efforts)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reasoning(provider: &str, model: &str) -> ReasoningValue {
        let catalog = crate::catalog::global().unwrap_or_else(crate::catalog::snapshot);
        crate::resolve::resolve(&catalog, provider, model, &Default::default())
            .resolution
            .reasoning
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
    fn requested_none_without_none_in_the_table_lands_on_the_lowest_level() {
        // M3.1-Flash 的档位表没有 none；要 none 就按 fit_effort 落到最低一档（low），
        // 请求也按这一档发，日志和读面的 actual 跟着报 low。
        let minimax = reasoning("minimax", "MiniMax-M3.1-Flash");
        assert_eq!(minimax.kind, ReasoningKind::Effort);
        assert!(!minimax.efforts.iter().any(|level| level == "none"));
        assert_eq!(actual_effort_for(&minimax, &Effort::new("none")), "low");
        let wire = wire_effort(&minimax, &Effort::new("none"), 64_000);
        assert_eq!(
            wire.thinking,
            Some(ThinkingWire::Enabled {
                budget_tokens: 4096
            })
        );
        assert_eq!(wire.output_effort.as_deref(), Some("low"));
    }

    #[test]
    fn budget_tokens_without_a_named_list_turns_thinking_off_for_none() {
        // 预算型的档位表不是厂商的档位名单：目录没列档不代表关不掉。
        // 要 none 就发关闭，actual 与请求同口径；预算型仍然不发 output_config。
        let qwen = reasoning("modelis", "qwen/qwen3.7-plus");
        assert_eq!(qwen.kind, ReasoningKind::BudgetTokens);
        assert!(qwen.efforts.is_empty());
        assert_eq!(actual_effort_for(&qwen, &Effort::new("none")), "none");
        let wire = wire_effort(&qwen, &Effort::new("none"), 64_000);
        assert_eq!(wire.thinking, Some(ThinkingWire::Disabled));
        assert_eq!(wire.output_effort, None);
    }

    #[test]
    fn off_stays_off_until_a_refusal_is_learned() {
        // deepseek-flash 的档位表里有 none；关思考照发，actual 也报 none。
        let deepseek = reasoning("deepseek", "deepseek-flash");
        assert!(deepseek.efforts.iter().any(|level| level == "none"));
        assert_eq!(actual_effort_for(&deepseek, &Effort::new("none")), "none");
        assert_eq!(
            wire_effort(&deepseek, &Effort::new("none"), 64_000).thinking,
            Some(ThinkingWire::Disabled)
        );
        assert_eq!(actual_effort_for(&deepseek, &Effort::new("high")), "high");
    }

    #[test]
    fn the_closest_level_is_the_actual_one() {
        // 用户把档位改成 low/max 后，high 的实际档是 max（同一份解析）。
        let narrowed = ReasoningValue {
            kind: ReasoningKind::Effort,
            efforts: vec!["low".to_owned(), "max".to_owned()],
            source: crate::resolve::Source::User,
        };
        assert_eq!(actual_effort_for(&narrowed, &Effort::new("high")), "max");
    }
}
