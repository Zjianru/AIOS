//! 把 provider 无关的消息序列化成 Messages 协议的请求体。

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use crate::resolve::{EffortVariant, ModelResolution, ReasoningKind, Source};
use crate::{ContentBlock, ErrorCode, Message, ModelError, Role, ToolRequest, ToolUpdate};

use super::config::DeepSeekConfig;

#[derive(Serialize)]
struct WireRequest {
    model: String,
    stream: bool,
    messages: Vec<WireMessage>,
    max_tokens: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    thinking: Option<WireThinking>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output_config: Option<WireOutputConfig>,
    #[serde(skip_serializing_if = "Option::is_none")]
    system: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    tools: Option<Vec<WireTool>>,
}

#[derive(Serialize)]
struct WireThinking {
    #[serde(rename = "type")]
    kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    budget_tokens: Option<u32>,
}

#[derive(Serialize)]
struct WireOutputConfig {
    effort: String,
}

#[derive(Serialize)]
struct WireTool {
    name: String,
    description: String,
    input_schema: Value,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    defer_loading: bool,
}

/// `tool_addition` 块里对工具定义的引用（DSH 的 `tool_reference`）。
#[derive(Serialize)]
struct WireToolReference {
    #[serde(rename = "type")]
    kind: &'static str,
    name: String,
}

#[derive(Serialize)]
struct WireMessage {
    role: &'static str,
    content: Vec<WireBlock>,
}

/// tool_result 里的内容块：文字，或工具给的图片（模型能看图时直接给原图）。
#[derive(Serialize)]
#[serde(tag = "type")]
enum WireToolContent {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "image")]
    Image { source: WireImageSource },
}

/// 文件块的模型可见文本（照 DSH \`llm/llm/src/content.ts\` 的 fileHandleText 原句）。
///
/// `path` 是只读副本的绝对路径；没有路径时用 DSH 的「环境不可读」分支。
pub fn file_handle_text(attachment_id: &str, name: &str, bytes: u64, path: Option<&str>) -> String {
    let digest: String = attachment_id
        .strip_prefix("sha256:")
        .unwrap_or(attachment_id)
        .chars()
        .take(8)
        .collect();
    let quoted = |value: &str| serde_json::to_string(value).unwrap_or_default();
    let identity = format!("File {} ({} bytes, sha256:{})", quoted(name), bytes, digest);
    match path {
        Some(path) => format!(
            "[{}: verbatim read-only copy saved at {}. Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]",
            identity,
            quoted(path)
        ),
        None => format!(
            "[{identity} was uploaded, but the current execution environment cannot access a readable path. Report that limitation if its contents are needed; do not claim to have read it.]"
        ),
    }
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum WireBlock {
    #[serde(rename = "text")]
    Text { text: String },
    #[serde(rename = "thinking")]
    Thinking {
        thinking: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    #[serde(rename = "tool_use")]
    ToolUse {
        id: String,
        name: String,
        input: Value,
    },
    #[serde(rename = "tool_result")]
    ToolResult {
        tool_use_id: String,
        content: Vec<WireToolContent>,
        #[serde(skip_serializing_if = "Option::is_none")]
        is_error: Option<bool>,
    },
    /// 历史里的一次工具加载：把带 `defer_loading` 的声明激活（DSH 的 tool_addition 块）。
    #[serde(rename = "tool_addition")]
    ToolAddition { tool: WireToolReference },
    /// user image (base64); omitted when the model cannot see images.
    #[serde(rename = "image")]
    Image { source: WireImageSource },
}

#[derive(Serialize)]
pub(super) struct WireImageSource {
    #[serde(rename = "type")]
    kind: &'static str,
    media_type: String,
    data: String,
}

fn base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            *chunk.get(1).unwrap_or(&0),
            *chunk.get(2).unwrap_or(&0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(TABLE[(n >> 18) as usize & 63] as char);
        out.push(TABLE[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 {
            TABLE[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

fn image_source(mime: Option<&str>, path: Option<&str>) -> Option<WireImageSource> {
    let mime = mime?;
    if !crate::IMAGE_MEDIA_TYPES.contains(&mime) {
        return None;
    }
    let bytes = std::fs::read(path?).ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(WireImageSource {
        kind: "base64",
        media_type: mime.to_owned(),
        data: base64(&bytes),
    })
}

/// 已学的连接事实决定这一次带不带 `output_config`。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum OutputConfigPolicy {
    Send,
    Omit,
}

/// 序列化一次请求。
///
/// 开头的静态 system 消息（第一个非 system 消息之前）合并成 system 字段；之后历史中段的
/// 动态 system（卡片状态回执等）按原位置落成 user 角色的文本消息——system 全程不变、
/// 对话前缀字节稳定，缓存不会因为一条回执整段重算（T045）。
/// tool_call / tool_result 分别走 wire 的 tool_use / tool_result 块；用户、助手、工具消息
/// 按 wire 角色合并相邻项（照 DSH 的 serialize）；空文本块和空消息跳过。
#[cfg(test)]
pub(super) fn request_body(
    config: &DeepSeekConfig,
    messages: &[Message],
    tools: &ToolRequest,
    tool_update: Option<ToolUpdate>,
    max_tokens: Option<u32>,
    validate_pairing: bool,
) -> Result<PreparedRequest, ModelError> {
    // 测试入口：按目录算一份解析，和之前「没注入解析器」的序列化结果对比；产品走注入。
    let catalog = crate::catalog::global().unwrap_or_else(crate::catalog::snapshot);
    let resolution = crate::resolve::resolve(
        &catalog,
        &config.provider,
        &config.model,
        &Default::default(),
    )
    .resolution;
    request_body_with(
        config,
        messages,
        tools,
        tool_update,
        RequestOptions {
            max_tokens,
            validate_pairing,
            resolution: &resolution,
            output_config: OutputConfigPolicy::Send,
        },
    )
}

/// 一次请求的可变部分：显式输出上限、防御校验、这一轮解析和拒收策略。
pub(super) struct RequestOptions<'a> {
    pub max_tokens: Option<u32>,
    pub validate_pairing: bool,
    pub resolution: &'a ModelResolution,
    pub output_config: OutputConfigPolicy,
}

/// 带这一轮解析和拒收策略的序列化；正常发送走这里。
pub(super) fn request_body_with(
    config: &DeepSeekConfig,
    messages: &[Message],
    tools: &ToolRequest,
    tool_update: Option<ToolUpdate>,
    options: RequestOptions<'_>,
) -> Result<PreparedRequest, ModelError> {
    let RequestOptions {
        max_tokens,
        validate_pairing,
        resolution,
        output_config,
    } = options;
    if validate_pairing {
        validate_tool_pairing(messages)?;
    }
    let projected = crate::tool_updates::project(messages, tools, tool_update);
    let mut system = String::new();
    let mut wire_messages: Vec<WireMessage> = Vec::new();
    // T045：第一个非 system 消息之后的 system 是动态回执，不再并进 top-level system。
    let mut seen_non_system = false;
    for (index, message) in messages.iter().enumerate() {
        if !matches!(message.role, Role::System) {
            seen_non_system = true;
        }
        match message.role {
            Role::System => {
                let mut text = String::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text: piece, .. } => text.push_str(piece),
                        ContentBlock::Reasoning { .. }
                        | ContentBlock::ToolCall { .. }
                        | ContentBlock::File { .. }
                        | ContentBlock::Image { .. }
                        | ContentBlock::ObjectRef { .. }
                        | ContentBlock::Quote { .. }
                        | ContentBlock::ResultCard { .. } => {
                            return Err(unsupported("system 消息只能包含文本块"));
                        }
                    }
                }
                if text.is_empty() {
                    continue;
                }
                if seen_non_system {
                    // 历史中段的动态 system（卡片状态回执）：按原位置换成 user 文本，
                    // 内容逐字保留；top-level system 不再增长。
                    push_or_merge(&mut wire_messages, "user", vec![WireBlock::Text { text }]);
                } else {
                    if !system.is_empty() {
                        system.push_str("\n\n");
                    }
                    system.push_str(&text);
                }
            }
            // DSH 的 developer 消息目前是 log-only（工具增删记录），AIOS 还没有生产者；
            // 真出现也不进请求，按不支持内容报错。
            Role::Developer => return Err(unsupported("developer 消息不进请求")),
            Role::User | Role::Assistant => {
                let role = match message.role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                    Role::System | Role::Tool | Role::Developer => {
                        unreachable!("上面已单独处理")
                    }
                };
                let omitted_ids: Vec<String> = if config.supports_images {
                    Vec::new()
                } else {
                    message
                        .content
                        .iter()
                        .filter_map(|block| match block {
                            ContentBlock::Image { attachment_id, .. } => {
                                Some(attachment_id.clone())
                            }
                            _ => None,
                        })
                        .collect()
                };
                let omitted_text = crate::image_omitted_text(&omitted_ids);
                let mut omitted_image = false;
                let content: Vec<WireBlock> = message
                    .content
                    .iter()
                    .map(|block| -> Result<Option<WireBlock>, ModelError> {
                        let mut reset_image = true;
                        let block = match block {
                            ContentBlock::Image { mime, path, .. }
                                if message.role == Role::User =>
                            {
                                reset_image = false;
                                if config.supports_images {
                                    if let Some(source) =
                                        image_source(mime.as_deref(), path.as_deref())
                                    {
                                        omitted_image = false;
                                        return Ok(Some(WireBlock::Image { source }));
                                    }
                                }
                                if omitted_image {
                                    return Ok(None);
                                }
                                omitted_image = true;
                                return Ok(Some(WireBlock::Text {
                                    text: omitted_text.clone(),
                                }));
                            }
                            other => other,
                        };
                        if reset_image {
                            omitted_image = false;
                        }
                        Ok(match block {
                            ContentBlock::Text { text, .. } if !text.is_empty() => {
                                Some(WireBlock::Text { text: text.clone() })
                            }
                            ContentBlock::Text { .. } => None,
                            // 选中引用投给模型：来源行 + 每行加引用前缀的原文。
                            ContentBlock::Quote { text, source } => Some(WireBlock::Text {
                                text: ContentBlock::quote_text(text, source.as_ref()),
                            }),
                            // 对象引用片投给模型时换成一行身份+版本（规则在 Kind 固定说明）。
                            ContentBlock::ObjectRef {
                                kind,
                                id,
                                title,
                                version,
                                task_id,
                            } => Some(WireBlock::Text {
                                text: ContentBlock::object_ref_text(
                                    kind,
                                    id,
                                    title,
                                    *version,
                                    task_id.as_deref(),
                                ),
                            }),
                            // 文件块投给模型时换成 fileHandleText（DSH 原句照抄）。
                            ContentBlock::File {
                                attachment_id,
                                name,
                                bytes,
                                path,
                                ..
                            } if message.role == Role::User => Some(WireBlock::Text {
                                text: file_handle_text(
                                    attachment_id,
                                    name,
                                    *bytes,
                                    path.as_deref(),
                                ),
                            }),
                            ContentBlock::File { .. } => None,
                            ContentBlock::Image { .. } => None,
                            // T054.2：结果卡块换成一行文字（排在用户文字前面）。
                            ContentBlock::ResultCard {
                                task_id,
                                title,
                                version,
                            } if message.role == Role::User => Some(WireBlock::Text {
                                text: ContentBlock::result_card_text(task_id, title, *version),
                            }),
                            ContentBlock::ResultCard { .. } => None,
                            ContentBlock::Reasoning { text, signature }
                                if message.role == Role::Assistant =>
                            {
                                Some(WireBlock::Thinking {
                                    thinking: text.clone(),
                                    signature: signature.clone(),
                                })
                            }
                            ContentBlock::Reasoning { .. } => None,
                            ContentBlock::ToolCall {
                                id,
                                name,
                                arguments,
                            } if message.role == Role::Assistant => Some(WireBlock::ToolUse {
                                id: id.clone(),
                                name: name.clone(),
                                input: tool_input(id, arguments)?,
                            }),
                            ContentBlock::ToolCall { .. } => None,
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .flatten()
                    .collect();
                if content.is_empty() {
                    continue;
                }
                push_or_merge(&mut wire_messages, role, content);
            }
            // DSH ToolResultMessage：toolCallId/isError 在消息级，content 是结果内容块；
            // wire 上是一条 user 消息里的 tool_result 块。
            Role::Tool => {
                let Some(tool_use_id) = message.tool_call_id.as_ref() else {
                    return Err(unsupported("tool 消息缺少 toolCallId"));
                };
                let mut content = Vec::new();
                let mut omitted_images = Vec::new();
                for block in &message.content {
                    match block {
                        ContentBlock::Text { text, .. } if !text.is_empty() => {
                            content.push(WireToolContent::Text { text: text.clone() });
                        }
                        ContentBlock::Text { .. } => {}
                        // 工具给的图（office_create 的「出图看过」）：能看图就挂原图，
                        // 看不了图就走 D120/D134 的文字说明，不悄悄丢。
                        ContentBlock::Image {
                            attachment_id,
                            mime,
                            path,
                            ..
                        } => {
                            if config.supports_images
                                && let Some(source) = image_source(mime.as_deref(), path.as_deref())
                            {
                                content.push(WireToolContent::Image { source });
                            } else {
                                omitted_images.push(attachment_id.clone());
                            }
                        }
                        ContentBlock::Reasoning { .. }
                        | ContentBlock::ToolCall { .. }
                        | ContentBlock::File { .. }
                        | ContentBlock::ObjectRef { .. }
                        | ContentBlock::Quote { .. }
                        | ContentBlock::ResultCard { .. } => {
                            return Err(unsupported("tool 消息只能包含文本和图片内容块"));
                        }
                    }
                }
                if !omitted_images.is_empty() {
                    content.push(WireToolContent::Text {
                        text: crate::image_omitted_text(&omitted_images),
                    });
                }
                push_or_merge(
                    &mut wire_messages,
                    "user",
                    vec![WireBlock::ToolResult {
                        tool_use_id: tool_use_id.clone(),
                        content,
                        is_error: if message.is_error.unwrap_or(false) {
                            Some(true)
                        } else {
                            None
                        },
                    }],
                );
            }
        }
        // 加载点插一条 system 角色的 tool_addition（只在声明了能力的路由上；空表 = 不插）。
        // 位置必须紧跟 user/tool-result 回合，和 DSH 的 flushSystemUpdates 形状一致。
        if let Some(names) = projected.insertions.get(&index) {
            if !matches!(message.role, Role::User | Role::Tool) {
                return Err(invalid_request(
                    "tool addition must follow a user or tool-result turn",
                ));
            }
            let content = names
                .iter()
                .map(|name| WireBlock::ToolAddition {
                    tool: WireToolReference {
                        kind: "tool_reference",
                        name: name.clone(),
                    },
                })
                .collect();
            wire_messages.push(WireMessage {
                role: "system",
                content,
            });
        }
    }

    let effort = &config.effort;
    let wire_tools = if projected.tools.is_empty() {
        None
    } else {
        Some(
            projected
                .tools
                .iter()
                .map(|tool| WireTool {
                    name: tool.name.clone(),
                    description: tool.description.clone(),
                    input_schema: tool.parameters.clone(),
                    defer_loading: tool.defer_loading,
                })
                .collect(),
        )
    };
    let reasoning = resolution.reasoning.clone();
    let limit = request_limit(config, resolution, max_tokens);
    let wire = super::vendors::wire_effort(&reasoning, effort, limit);
    let thinking = wire.thinking.as_ref().map(|thinking| match thinking {
        super::vendors::ThinkingWire::Disabled => WireThinking {
            kind: "disabled",
            budget_tokens: None,
        },
        super::vendors::ThinkingWire::Enabled { budget_tokens } => WireThinking {
            kind: "enabled",
            budget_tokens: Some(*budget_tokens),
        },
    });
    let base = WireRequest {
        model: config.model.clone(),
        stream: true,
        messages: wire_messages,
        max_tokens: wire.max_tokens,
        thinking,
        output_config: wire
            .output_effort
            .clone()
            .map(|effort| WireOutputConfig { effort }),
        system: if system.is_empty() {
            None
        } else {
            Some(system)
        },
        tools: wire_tools,
    };
    let mut body = serde_json::to_value(&base).map_err(|error| {
        ModelError::new(
            ErrorCode::InvalidRequest,
            format!("请求序列化失败: {error}"),
        )
    })?;
    let mut headers = BTreeMap::new();
    let keep_written_budget;
    if let Some(variant) = selected_variant(resolution, &reasoning, effort) {
        // 用户在档位表里写了预算（和生成值不同）：照写的发，厂商拒了照原文报（D211）。
        // 只改其它字段时预算仍是生成值，照旧由内核按「上限−1024」收。
        keep_written_budget = resolution.effort_table.source == Source::User
            && crate::resolve::variant_budget_is_written(
                &reasoning,
                &resolution.effort_table,
                &variant.name,
            );
        merge_value(&mut body, &variant.body);
        headers.extend(variant.headers.clone());
    } else {
        keep_written_budget = false;
    }
    enforce_kernel_fields(&mut body, &wire, output_config, keep_written_budget);
    let thinking_disabled =
        body.pointer("/thinking/type").and_then(Value::as_str) == Some("disabled");
    let has_output_config = body.get("output_config").is_some();
    let body = serde_json::to_vec(&body).map_err(|error| {
        ModelError::new(
            ErrorCode::InvalidRequest,
            format!("请求序列化失败: {error}"),
        )
    })?;
    Ok(PreparedRequest {
        body,
        tool_changes: !projected.insertions.is_empty(),
        headers,
        has_output_config,
        thinking_disabled,
    })
}

/// 这一轮先定输出上限：显式请求（摘要）> 调用方算好的上限 > 装配值；有解析时不超过
/// 解析出的模型上限，没有解析时按目录上限收（旧调用方）。
pub(crate) fn request_limit(
    config: &DeepSeekConfig,
    resolution: &ModelResolution,
    explicit: Option<u32>,
) -> u32 {
    let limit = explicit.unwrap_or(config.max_tokens);
    limit
        .min(u32::try_from(resolution.max_tokens.value).unwrap_or(u32::MAX))
        .max(1)
}

/// 选中那一档的请求体/请求头。档名先从解析的档位里取，档位表里删掉这一档时取最近的。
fn selected_variant<'a>(
    resolution: &'a ModelResolution,
    reasoning: &crate::resolve::ReasoningValue,
    effort: &crate::Effort,
) -> Option<&'a EffortVariant> {
    let variants = &resolution.effort_table.variants;
    if variants.is_empty() {
        return None;
    }
    let names: Vec<String> = variants
        .iter()
        .map(|variant| variant.name.clone())
        .collect();
    let wanted = match reasoning.kind {
        ReasoningKind::Effort | ReasoningKind::BudgetTokens => {
            let actual = crate::fit_effort(effort.as_str(), &reasoning.efforts);
            if names.iter().any(|name| name == &actual) {
                actual
            } else {
                crate::fit_effort(&actual, &names)
            }
        }
        ReasoningKind::Toggle => {
            if effort.is_off() {
                "none".to_owned()
            } else {
                "thinking".to_owned()
            }
        }
        ReasoningKind::None => return None,
    };
    variants.iter().find(|variant| variant.name == wanted)
}

/// 内核字段最后落：max_tokens、thinking 的开关与预算、output_config.effort 由这一轮
/// 解析决定。用户改过的档里自己写了预算时保留它；默认生成的档仍由内核收。其他字段保留。
fn enforce_kernel_fields(
    body: &mut Value,
    wire: &super::vendors::EffortWire,
    output_config: OutputConfigPolicy,
    keep_written_budget: bool,
) {
    let Some(object) = body.as_object_mut() else {
        return;
    };
    object.insert("max_tokens".to_owned(), serde_json::json!(wire.max_tokens));
    match &wire.thinking {
        None => {
            object.remove("thinking");
        }
        Some(super::vendors::ThinkingWire::Disabled) => {
            object.insert(
                "thinking".to_owned(),
                serde_json::json!({"type": "disabled"}),
            );
        }
        Some(super::vendors::ThinkingWire::Enabled { budget_tokens }) => {
            let entry = object
                .entry("thinking".to_owned())
                .or_insert_with(|| serde_json::json!({}));
            if !entry.is_object() {
                *entry = serde_json::json!({});
            }
            entry["type"] = serde_json::json!("enabled");
            if !keep_written_budget || entry.get("budget_tokens").and_then(Value::as_u64).is_none()
            {
                entry["budget_tokens"] = serde_json::json!(budget_tokens);
            }
        }
    }
    let keep_output_config =
        output_config == OutputConfigPolicy::Send && wire.output_effort.is_some();
    if !keep_output_config {
        object.remove("output_config");
    } else if let Some(effort) = &wire.output_effort {
        let entry = object
            .entry("output_config".to_owned())
            .or_insert_with(|| serde_json::json!({}));
        if !entry.is_object() {
            *entry = serde_json::json!({});
        }
        entry["effort"] = serde_json::json!(effort);
    }
}

/// 逐层合并请求体字段：同名的对象往下叠，数组和标量整个替换。
fn merge_value(base: &mut Value, overlay: &Value) {
    match (base, overlay) {
        (Value::Object(base), Value::Object(overlay)) => {
            for (name, value) in overlay {
                match base.get_mut(name) {
                    Some(current) if current.is_object() && value.is_object() => {
                        merge_value(current, value);
                    }
                    _ => {
                        base.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        (base, overlay) => *base = overlay.clone(),
    }
}

/// 序列化好的一次请求：请求体 + 是否需要工具变更 beta 头（照 DSH：有 tool_addition 块才加）。
pub(super) struct PreparedRequest {
    pub body: Vec<u8>,
    pub tool_changes: bool,
    /// 选中档位叠上来的请求头。
    pub headers: BTreeMap<String, String>,
    /// 这一次的请求体确实带了 `output_config`；拒收重发只在这种请求上做。
    pub has_output_config: bool,
    /// 这一次的请求体确实把 `thinking.type` 发成 `disabled`；
    /// 「关不掉思考」的重发只在这种请求上做，值错误照原文报。
    pub thinking_disabled: bool,
}

/// DSH DeepSeek 序列化的三类防御校验（照 llm-deepseek/src/serialize.ts:136-146）
/// 重复 tool call id、tool_result 没有匹配的调用、历史结束时仍有未决工具调用。
fn validate_tool_pairing(messages: &[Message]) -> Result<(), ModelError> {
    // 压缩 checkpoint 存在时，surface 的替换/重排语义会让配对检查不再可靠
    // （见 unmatched result 分支的说明）；只对没有 checkpoint 的普通历史做完整防御。
    let has_checkpoint = messages.iter().any(|message| {
        matches!(
            message.source,
            crate::MessageSource::CompactCheckpoint { .. }
        )
    });
    let mut pending: Vec<&str> = Vec::new();
    for message in messages {
        match message.role {
            Role::Assistant => {
                for block in &message.content {
                    let ContentBlock::ToolCall { id, .. } = block else {
                        continue;
                    };
                    if pending.contains(&id.as_str()) {
                        return Err(invalid_request("DeepSeek Messages duplicate tool call id"));
                    }
                    pending.push(id.as_str());
                }
            }
            Role::Tool => {
                let Some(tool_use_id) = message.tool_call_id.as_deref() else {
                    continue;
                };
                let Some(index) = pending.iter().position(|id| *id == tool_use_id) else {
                    // AIOS 的压缩 checkpoint 会把旧区间从 surface 隐藏，而 pruner 替换节点
                    // 按 append 顺序落在 surface 末尾；因此压缩过的历史里可能出现「结果还在、
                    // 对应调用已被 checkpoint 隐藏」的合法形状（适配）。
                    if has_checkpoint {
                        continue;
                    }
                    return Err(invalid_request(
                        "DeepSeek Messages tool result has no matching call",
                    ));
                };
                pending.remove(index);
            }
            Role::System | Role::User | Role::Developer => {}
        }
    }
    if !pending.is_empty() {
        if has_checkpoint {
            return Ok(());
        }
        return Err(invalid_request(
            "DeepSeek Messages history ends with unresolved tools",
        ));
    }
    Ok(())
}

fn invalid_request(message: &str) -> ModelError {
    ModelError::new(ErrorCode::InvalidRequest, message.to_owned())
}

/// 历史里的 tool_use 参数：必须是 JSON 对象。坏参数不能静默变成空参数——模型会以为工具
/// 当时没收到参数，重放出来的请求也就不是这条历史了。
fn tool_input(id: &str, arguments: &str) -> Result<Value, ModelError> {
    match serde_json::from_str::<Value>(arguments) {
        Ok(value) if value.is_object() => Ok(value),
        _ => Err(invalid_request(&format!(
            "工具调用 {id} 的 arguments 不是 JSON 对象，请求体不能忠实重建"
        ))),
    }
}

fn push_or_merge(messages: &mut Vec<WireMessage>, role: &'static str, content: Vec<WireBlock>) {
    if let Some(previous) = messages.last_mut()
        && previous.role == role
    {
        previous.content.extend(content);
        // T051.3：动态 system 回执（换成 user 文本）可能正好夹在 tool_use 和 tool_result 之间，
        // 合并后同一条 user 消息里 tool_result 块必须排在最前（Anthropic 的 tool use 文档要求）；
        // 其它块（回执文本等）保持各自原来的相对顺序。
        if role == "user" {
            let blocks = std::mem::take(&mut previous.content);
            let (results, rest): (Vec<WireBlock>, Vec<WireBlock>) = blocks
                .into_iter()
                .partition(|block| matches!(block, WireBlock::ToolResult { .. }));
            previous.content = results.into_iter().chain(rest).collect();
        }
        return;
    }
    messages.push(WireMessage { role, content });
}

fn unsupported(message: &str) -> ModelError {
    ModelError::new(ErrorCode::UnsupportedContent, message.to_owned())
}

/// 红测试：DSH DeepSeek 序列化的三类防御校验
/// （llm-deepseek/src/serialize.ts:136-146：重复 tool call id / tool_result 匹配 / 历史未决工具）。
#[cfg(test)]
mod serialize_defense_tests {
    use super::*;
    use crate::{ContentBlock, ErrorCode, Message};

    fn assistant(tool_call_ids: &[(&str, &str)]) -> Message {
        let content: Vec<ContentBlock> = tool_call_ids
            .iter()
            .map(|(id, name)| ContentBlock::ToolCall {
                id: (*id).to_owned(),
                name: (*name).to_owned(),
                arguments: "{}".to_owned(),
            })
            .collect();
        Message::assistant(content, "deepseek", "deepseek-flash")
    }

    fn tool_result(id: &str) -> Message {
        Message::tool_result(id, "ok", false)
    }

    #[test]
    fn duplicate_tool_call_ids_are_rejected() {
        let messages = vec![assistant(&[("call_dup", "bash"), ("call_dup", "read")])];
        let error = validate_tool_pairing(&messages).expect_err("重复 callId 必须被拒");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(
            error.message.contains("duplicate tool call id"),
            "文案照 DSH：{}",
            error.message
        );
    }

    #[test]
    fn tool_result_without_matching_call_is_rejected() {
        let messages = vec![assistant(&[("call_ok", "bash")]), tool_result("call_other")];
        let error = validate_tool_pairing(&messages).expect_err("孤儿 tool_result 必须被拒");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(
            error.message.contains("tool result has no matching call"),
            "文案照 DSH：{}",
            error.message
        );
    }

    #[test]
    fn history_with_unresolved_tools_is_rejected() {
        let messages = vec![assistant(&[("call_open", "bash")])];
        let error = validate_tool_pairing(&messages).expect_err("历史末尾未决工具必须被拒");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(
            error.message.contains("history ends with unresolved tools"),
            "文案照 DSH：{}",
            error.message
        );
    }

    #[test]
    fn well_formed_tool_pairs_pass() {
        let messages = vec![assistant(&[("call_ok", "bash")]), tool_result("call_ok")];
        assert!(
            validate_tool_pairing(&messages).is_ok(),
            "成对的 tool_use/tool_result 不能被误拒"
        );
    }

    /// 历史里的 tool_use 参数不是 JSON 时，请求体不能静默变成空参数：报错并指名是哪次调用。
    #[test]
    fn bad_json_signal() {
        let config = crate::DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "https://api.deepseek.com/anthropic".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 256_000,
            context_window: 1_000_000,
            effort: crate::Effort::new("low"),
            tool_update: None,
            supports_images: false,
        };
        let messages = vec![Message::assistant(
            vec![ContentBlock::ToolCall {
                id: "call_bad".to_owned(),
                name: "bash".to_owned(),
                arguments: "{not json".to_owned(),
            }],
            "deepseek",
            "deepseek-flash",
        )];
        let error = match request_body(
            &config,
            &messages,
            &crate::ToolRequest::default(),
            None,
            None,
            false,
        ) {
            Ok(prepared) => panic!(
                "坏参数必须报错，不能静默变成空参数：{}",
                String::from_utf8_lossy(&prepared.body)
            ),
            Err(error) => error,
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert!(
            error.message.contains("call_bad"),
            "报错要指名是哪次工具调用：{}",
            error.message
        );
    }
}

#[cfg(test)]
mod effort_wire_tests {
    use super::*;
    use crate::{DeepSeekConfig, Effort};
    use serde_json::Value;

    fn body(base_url: &str, model: &str, effort: &str, max_tokens: Option<u32>) -> Value {
        with_provider("deepseek", base_url, model, effort, max_tokens)
    }

    fn with_provider(
        provider: &str,
        base_url: &str,
        model: &str,
        effort: &str,
        max_tokens: Option<u32>,
    ) -> Value {
        let config = DeepSeekConfig {
            provider: provider.to_owned(),
            base_url: base_url.to_owned(),
            model: model.to_owned(),
            max_tokens: 256_000,
            context_window: 1_000_000,
            effort: Effort::new(effort),
            tool_update: None,
            supports_images: false,
        };
        let prepared = request_body(
            &config,
            &[],
            &crate::ToolRequest::default(),
            None,
            max_tokens,
            false,
        )
        .expect("序列化");
        serde_json::from_slice(&prepared.body).expect("JSON")
    }

    fn thinking(value: &Value) -> Option<(&str, Option<u64>)> {
        value.get("thinking").map(|thinking| {
            (
                thinking["type"].as_str().expect("thinking.type"),
                thinking.get("budget_tokens").and_then(Value::as_u64),
            )
        })
    }

    fn output_effort(value: &Value) -> Option<&str> {
        value
            .get("output_config")
            .and_then(|config| config.get("effort"))
            .and_then(Value::as_str)
    }

    #[test]
    fn deepseek_levels_serialize_thinking_budget_and_output_effort() {
        let table: &[(&str, &str, Option<u64>, Option<&str>)] = &[
            ("none", "disabled", None, None),
            ("low", "enabled", Some(4096), Some("low")),
            ("high", "enabled", Some(24_000), Some("high")),
            ("xhigh", "enabled", Some(32_000), Some("max")),
            ("max", "enabled", Some(32_000), Some("max")),
        ];
        for (effort, kind, budget, output) in table {
            let value = body(
                "https://api.deepseek.com/anthropic",
                "deepseek-flash",
                effort,
                Some(64_000),
            );
            assert_eq!(thinking(&value), Some((*kind, *budget)), "effort={effort}");
            assert_eq!(output_effort(&value), *output, "effort={effort}");
            assert_eq!(value["max_tokens"], 64_000);
        }
    }

    /// 换到输出上限更小的模型以后，请求的 max_tokens 不能超过目录给它的上限
    /// （MiniMax-M2.7 会 400：max tokens > 196608）；上限更大的模型保持装配时的值。
    #[test]
    fn request_max_tokens_never_exceed_the_model_output_limit() {
        let m27 = with_provider(
            "minimax-cn",
            "https://api.minimaxi.com/anthropic",
            "MiniMax-M2.7",
            "low",
            None,
        );
        assert_eq!(m27["max_tokens"], 131_072);
        let flash = with_provider(
            "minimax-cn",
            "https://api.minimaxi.com/anthropic",
            "MiniMax-M3.1-Flash",
            "low",
            None,
        );
        assert_eq!(flash["max_tokens"], 256_000);
    }

    /// 目录里没有这个模型（自定义连接）：按缺省输出上限 32k 收，不拿装配值当默认。
    #[test]
    fn unknown_model_uses_the_default_output_limit() {
        let custom = with_provider(
            "custom",
            "http://127.0.0.1:1",
            "private-model",
            "low",
            Some(64_000),
        );
        assert_eq!(custom["max_tokens"], 32_000, "目录没有该模型时按缺省 32k");
        let default_limit =
            with_provider("custom", "http://127.0.0.1:1", "private-model", "low", None);
        assert_eq!(default_limit["max_tokens"], 32_000);
    }

    #[test]
    fn effort_models_send_both_output_effort_and_a_budget() {
        let value = with_provider(
            "minimax",
            "https://api.minimax.cn/anthropic",
            "MiniMax-M3.1-Flash",
            "none",
            Some(64_000),
        );
        // 档位表没有 none：要 none 就按最近的一档（low）发，不发关思考。
        assert_eq!(thinking(&value), Some(("enabled", Some(4096))));
        assert_eq!(output_effort(&value), Some("low"));

        let value = with_provider(
            "minimax",
            "https://api.minimax.cn/anthropic",
            "MiniMax-M3.1-Flash",
            "xhigh",
            Some(64_000),
        );
        assert_eq!(thinking(&value), Some(("enabled", Some(32_000))));
        assert_eq!(output_effort(&value), Some("xhigh"));
    }

    #[test]
    fn budget_tokens_models_send_a_budget_but_no_output_effort() {
        // 目录把 qwen3.7-plus 标成 budget_tokens：请求只带 thinking 预算，
        // 不带 output_config；预算按档生成，和 effort 类型的字段形态分开。
        for (effort, budget) in [("high", 24_000), ("max", 32_000)] {
            let value = with_provider(
                "modelis",
                "https://modelishub.com/v1",
                "qwen/qwen3.7-plus",
                effort,
                Some(64_000),
            );
            assert_eq!(
                thinking(&value),
                Some(("enabled", Some(budget))),
                "effort={effort}"
            );
            assert_eq!(
                output_effort(&value),
                None,
                "budget_tokens 只发预算，不发 output_config：effort={effort}"
            );
        }
    }

    #[test]
    fn budget_tokens_models_turn_thinking_off_for_none() {
        // 预算型显式要 none：请求关思考、不带预算、不带 output_config，读面和日志同报 none。
        let value = with_provider(
            "modelis",
            "https://modelishub.com/v1",
            "qwen/qwen3.7-plus",
            "none",
            Some(64_000),
        );
        assert_eq!(thinking(&value), Some(("disabled", None)));
        assert_eq!(output_effort(&value), None);
    }

    #[test]
    fn toggle_models_do_not_get_output_effort() {
        let value = with_provider(
            "minimax",
            "https://api.minimax.cn/anthropic",
            "MiniMax-M3",
            "high",
            Some(64_000),
        );
        assert_eq!(thinking(&value), Some(("enabled", Some(24_000))));
        assert_eq!(output_effort(&value), None);
    }

    #[test]
    fn a_relay_uses_the_catalog_type_not_the_host_or_model_name() {
        let value = with_provider(
            "deepseek",
            "https://relay.example.com/anthropic",
            "deepseek-flash",
            "high",
            Some(64_000),
        );
        assert_eq!(thinking(&value), Some(("enabled", Some(24_000))));
        assert_eq!(
            output_effort(&value),
            Some("high"),
            "目录说 effort，换到哪个地址都按 effort 发"
        );
    }

    #[test]
    fn tiny_max_tokens_turns_thinking_off() {
        let value = body(
            "https://api.deepseek.com/anthropic",
            "deepseek-flash",
            "high",
            Some(2048),
        );
        assert_eq!(thinking(&value), None);
        assert_eq!(output_effort(&value), None);
        assert_eq!(value["max_tokens"], 2048);
    }

    #[test]
    fn no_caller_max_tokens_raises_it_above_the_budget() {
        let value = body(
            "https://api.deepseek.com/anthropic",
            "deepseek-flash",
            "max",
            None,
        );
        assert_eq!(value["max_tokens"], 256_000);
    }
}

#[cfg(test)]
mod file_block_serialize_tests {
    use super::*;

    /// fileHandleText 原句（DSH llm/llm/src/content.ts:151-158 照抄）。
    #[test]
    fn file_handle_text_matches_dsh_verbatim() {
        let path = "/tmp/data/attachments/v1/files/ab/abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567/notes.txt";
        let text = file_handle_text(
            "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567",
            "notes.txt",
            12,
            Some(path),
        );
        assert_eq!(
            text,
            format!(
                "[File \"notes.txt\" (12 bytes, sha256:abcdef01): verbatim read-only copy saved at \"{path}\". Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]"
            ),
            "fileHandleText 要和 DSH 一字不差"
        );
    }

    #[test]
    fn file_handle_text_without_a_path_uses_the_uploaded_branch() {
        let text = file_handle_text("sha256:abcdef0123456789", "a b.txt", 3, None);
        assert_eq!(
            text,
            "[File \"a b.txt\" (3 bytes, sha256:abcdef01) was uploaded, but the current execution environment cannot access a readable path. Report that limitation if its contents are needed; do not claim to have read it.]"
        );
    }

    /// 粘贴块照原文进请求体；文件块换成 fileHandleText。
    #[test]
    fn request_body_keeps_pastes_verbatim_and_replaces_files_with_handle_text() {
        let config = DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: 128_000,
            effort: crate::Effort::new("high"),
            tool_update: None,
            supports_images: false,
        };
        let message = Message::user_with_request_id(
            vec![
                ContentBlock::text("看这两个"),
                ContentBlock::paste("第一段\n粘贴原文  "),
                ContentBlock::paste("第二段"),
                ContentBlock::File {
                    attachment_id:
                        "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567"
                            .to_owned(),
                    name: "notes.txt".to_owned(),
                    bytes: 12,
                    path: Some("/tmp/data/attachments/v1/files/ab/x/notes.txt".to_owned()),
                    mime: None,
                },
            ],
            "req-1",
        );
        let prepared = super::request_body(
            &config,
            &[message],
            &crate::ToolRequest::default(),
            None,
            Some(2048),
            true,
        )
        .expect("序列化");
        let json: Value = serde_json::from_slice(&prepared.body).unwrap();
        let content = json["messages"][0]["content"].as_array().unwrap();
        assert_eq!(content[0]["text"], "看这两个");
        assert_eq!(
            content[1]["text"], "第一段\n粘贴原文  ",
            "粘贴原文不截断不改写"
        );
        assert_eq!(content[2]["text"], "第二段");
        let expected = "[File \"notes.txt\" (12 bytes, sha256:abcdef01): verbatim read-only copy saved at \"/tmp/data/attachments/v1/files/ab/x/notes.txt\". Read that path with your file tools when its contents are needed; copy it to a writable location before modifying it. When delegating file work, include this saved path in the delegation prompt; only subagents sharing this execution environment can read it.]";
        assert_eq!(content[3]["text"], expected, "文件块换成 fileHandleText");
    }
}

/// T045：卡片状态回执等「历史中段的动态 system」不能并进 top-level system（会让缓存前缀
/// 每轮平移）；它们按原历史位置序列化成 user 角色的文本消息，开头静态 system 仍进 system。
#[cfg(test)]
mod cache_safe_system_tests {
    use super::*;
    use crate::{
        ContentBlock, Message, ToolAddition, ToolHistory, ToolRequest, ToolSchema, ToolUpdate,
    };

    const PREAMBLE: &str = "Latest status of action cards from user actions and background work. These are status facts, not a request to start or retry work. Use these receipts instead of the earlier proposal when describing progress.";
    const CLOSING: &str = "Continue with the user's current request.";

    fn config() -> crate::DeepSeekConfig {
        crate::DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "https://api.deepseek.com/anthropic".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 256_000,
            context_window: 1_000_000,
            effort: crate::Effort::new("low"),
            tool_update: Some(ToolUpdate::AdditionOnly),
            supports_images: false,
        }
    }

    fn body(messages: &[Message], tools: &ToolRequest) -> Value {
        let prepared = request_body(
            &config(),
            messages,
            tools,
            Some(ToolUpdate::AdditionOnly),
            None,
            false,
        )
        .expect("序列化");
        serde_json::from_slice(&prepared.body).expect("请求体是 JSON")
    }

    /// 历史中段的 system（卡片回执）必须是 user 角色的文本消息，原文一字不改；
    /// 开头第一条仍只在 top-level system。
    #[test]
    fn tail_system_receipt_becomes_user_text() {
        let receipt = format!(
            "{PREAMBLE} {CLOSING}\n{{\"kind\":\"action_cards\",\"cards\":[{{\"id\":\"c1\",\"status\":\"accepted\"}}]}}"
        );
        let messages = vec![
            Message::system_prompt("静态系统提示"),
            Message::text(Role::User, "把卡片收据发给我"),
            Message::assistant(
                vec![ContentBlock::text("好的")],
                "deepseek",
                "deepseek-flash",
            ),
            Message::text(Role::System, receipt.clone()),
            Message::text(Role::User, "接着做"),
        ];
        let json = body(&messages, &ToolRequest::default());
        assert_eq!(
            json["system"].as_str(),
            Some("静态系统提示"),
            "top-level system 只该有开头的静态提示"
        );
        let wire = json["messages"].as_array().expect("messages");
        let found = wire.iter().find_map(|message| {
            if message["role"] != "user" {
                return None;
            }
            message["content"].as_array().and_then(|blocks| {
                blocks
                    .iter()
                    .find(|block| block["type"] == "text" && block["text"] == receipt.as_str())
            })
        });
        assert!(
            found.is_some(),
            "卡片回执要以 user 文本消息原样出现在历史里：{wire:?}"
        );
        assert_eq!(
            wire.last().unwrap()["role"],
            "user",
            "后面的用户消息还在末尾"
        );
    }

    /// 开头连续的多个 system（系统提示带额外静态段）仍合并进 top-level system。
    #[test]
    fn leading_system_messages_still_merge_into_system() {
        let messages = vec![
            Message::system_prompt("系统提示"),
            Message::text(Role::System, "额外的静态规则"),
            Message::text(Role::User, "你好"),
        ];
        let json = body(&messages, &ToolRequest::default());
        assert_eq!(json["system"].as_str(), Some("系统提示\n\n额外的静态规则"));
        assert!(
            json["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|message| message["role"] != "system"),
            "开头 system 不进 messages"
        );
    }

    /// tool_addition 的插入规则不变：仍紧跟 user/tool-result 回合，动态 system 回执不改变它。
    #[test]
    fn tool_addition_still_follows_user_or_tool_result() {
        let loaded = ToolSchema {
            name: "read".to_owned(),
            description: "读文件".to_owned(),
            parameters: serde_json::json!({"type": "object"}),
            defer_loading: true,
        };
        // after 用最后一条 user 消息的 id（构造后填真 id）。
        let user = Message::text(Role::User, "加载 read 工具");
        let after = user.id.clone();
        let history = ToolHistory {
            baseline: vec![],
            updates: vec![ToolAddition {
                after: Some(after),
                additions: vec![loaded.clone()],
            }],
        };
        let receipt = format!("{PREAMBLE} {CLOSING}\n卡片已接受");
        let messages = vec![
            Message::system_prompt("静态系统提示"),
            user,
            Message::assistant(
                vec![ContentBlock::text("好的")],
                "deepseek",
                "deepseek-flash",
            ),
            Message::text(Role::System, receipt.clone()),
            Message::text(Role::User, "继续"),
        ];
        let tools = ToolRequest {
            tools: vec![loaded],
            history: Some(history),
        };
        let json = body(&messages, &tools);
        let wire = json["messages"].as_array().expect("messages");
        // 插入点紧跟锚定的那条 user 消息；不能跑到动态 system 回执后面去。
        let anchor = wire
            .iter()
            .position(|message| {
                message["role"] == "user"
                    && message["content"]
                        .as_array()
                        .is_some_and(|blocks| blocks.iter().any(|b| b["text"] == "加载 read 工具"))
            })
            .expect("锚定 user 消息在 wire 里");
        let addition = &wire[anchor + 1];
        assert_eq!(addition["role"], "system", "tool_addition 还是 system 角色");
        assert_eq!(addition["content"][0]["type"], "tool_addition");
        assert_eq!(addition["content"][0]["tool"]["name"], "read");
        // 回执仍然在 user 消息里原文出现，没被 tool_addition 顶掉。
        let receipt_present = wire.iter().any(|message| {
            message["role"] == "user"
                && message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|block| block["text"] == receipt.as_str())
                })
        });
        assert!(receipt_present, "回执原文要保留：{wire:?}");
    }
}

/// T051.3：动态 system 回执夹在 tool_use 和 tool_result 之间时，合并后的 user 消息里
/// tool_result 块必须排在最前（Anthropic 的 tool use 文档要求），文本保持原来的相对顺序。
#[cfg(test)]
mod mid_system_receipt_tests {
    use super::*;
    use crate::{ContentBlock, DeepSeekConfig, Effort, Message, Role};
    use serde_json::Value;

    fn config() -> DeepSeekConfig {
        DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "https://api.deepseek.com/anthropic".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: 1_000_000,
            effort: Effort::new("high"),
            tool_update: None,
            supports_images: false,
        }
    }

    fn serialize(messages: &[Message]) -> Value {
        let prepared = request_body(
            &config(),
            messages,
            &crate::ToolRequest::default(),
            None,
            None,
            true,
        )
        .expect("序列化");
        serde_json::from_slice(&prepared.body).expect("JSON")
    }

    fn block_types(message: &Value) -> Vec<String> {
        message["content"]
            .as_array()
            .expect("content 数组")
            .iter()
            .map(|block| block["type"].as_str().unwrap_or_default().to_owned())
            .collect()
    }

    #[test]
    fn mid_system_receipt_keeps_tool_result_first_in_the_merged_user_message() {
        let messages = vec![
            Message::text(Role::User, "开始"),
            Message::assistant(
                vec![ContentBlock::ToolCall {
                    id: "call_1".to_owned(),
                    name: "bash".to_owned(),
                    arguments: "{}".to_owned(),
                }],
                "deepseek",
                "deepseek-flash",
            ),
            // 回执（卡片状态确认）落在工具调用和结果之间：序列化时按位置换成 user 文本。
            Message::text(Role::System, "回执：卡已确认"),
            Message::tool_result("call_1", "ok", false),
        ];
        let body = serialize(&messages);
        let wire_messages = body["messages"].as_array().expect("messages");
        // assistant 之后那条 user 消息同时装着回执文本和 tool_result。
        let merged = wire_messages
            .iter()
            .find(|message| {
                message["role"] == "user"
                    && message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| block["type"] == "tool_result")
                    })
            })
            .expect("合并后的 user 消息");
        assert_eq!(
            block_types(merged),
            vec!["tool_result".to_owned(), "text".to_owned()],
            "tool_result 块必须排在最前（Anthropic 要求）：{merged}"
        );
    }

    /// 多个回执与多个 tool_result 混在一起时：tool_result 全在前，文本相对顺序不变。
    #[test]
    fn multiple_receipts_and_results_keep_results_first_and_text_order() {
        let messages = vec![
            Message::text(Role::User, "开始"),
            Message::assistant(
                vec![
                    ContentBlock::ToolCall {
                        id: "call_1".to_owned(),
                        name: "bash".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                    ContentBlock::ToolCall {
                        id: "call_2".to_owned(),
                        name: "read".to_owned(),
                        arguments: "{}".to_owned(),
                    },
                ],
                "deepseek",
                "deepseek-flash",
            ),
            Message::text(Role::System, "第一张回执"),
            Message::tool_result("call_1", "ok-1", false),
            Message::text(Role::System, "第二张回执"),
            Message::tool_result("call_2", "ok-2", false),
        ];
        let body = serialize(&messages);
        let wire_messages = body["messages"].as_array().expect("messages");
        let merged = wire_messages
            .iter()
            .find(|message| {
                message["role"] == "user"
                    && message["content"].as_array().is_some_and(|blocks| {
                        blocks.iter().any(|block| block["type"] == "tool_result")
                    })
            })
            .expect("合并后的 user 消息");
        assert_eq!(
            block_types(merged),
            vec![
                "tool_result".to_owned(),
                "tool_result".to_owned(),
                "text".to_owned(),
                "text".to_owned()
            ],
            "所有 tool_result 在前，文本保持相对顺序：{merged}"
        );
        let texts: Vec<&str> = merged["content"]
            .as_array()
            .expect("content")
            .iter()
            .filter(|block| block["type"] == "text")
            .map(|block| block["text"].as_str().unwrap_or_default())
            .collect();
        assert_eq!(texts, vec!["第一张回执", "第二张回执"], "文本相对顺序不变");
    }
}

#[cfg(test)]
mod image_block_serialize_tests {
    use super::*;

    fn config(supports_images: bool) -> DeepSeekConfig {
        DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: 128_000,
            effort: crate::Effort::new("high"),
            tool_update: None,
            supports_images,
        }
    }

    fn image(path: &str) -> ContentBlock {
        ContentBlock::Image {
            attachment_id: "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567"
                .to_owned(),
            name: "shot.png".to_owned(),
            bytes: 4,
            mime: Some("image/png".to_owned()),
            path: Some(path.to_owned()),
            sent_as: None,
        }
    }

    fn body(config: &DeepSeekConfig, blocks: Vec<ContentBlock>) -> Value {
        let prepared = request_body(
            config,
            &[Message::user_with_request_id(blocks, "req-1".to_owned())],
            &crate::ToolRequest::default(),
            None,
            None,
            false,
        )
        .expect("序列化");
        serde_json::from_slice(&prepared.body).expect("JSON")
    }

    #[test]
    fn image_capable_model_sends_base64_image() {
        let path = std::env::temp_dir().join("aios-image.png");
        std::fs::write(&path, [0x89, b'P', b'N', b'G']).unwrap();
        let value = body(&config(true), vec![image(path.to_str().unwrap())]);
        let content = &value["messages"][0]["content"];
        assert_eq!(content[0]["type"], "image");
        assert_eq!(content[0]["source"]["type"], "base64");
        assert_eq!(content[0]["source"]["media_type"], "image/png");
        assert_eq!(content[0]["source"]["data"], "iVBORw==");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn file_quote_model_line_keeps_version() {
        let value = body(
            &config(false),
            vec![ContentBlock::Quote {
                text: "第一行\n第二行".to_owned(),
                source: Some(crate::ir::QuoteSource {
                    kind: "file".to_owned(),
                    id: "评测记录.md".to_owned(),
                    title: "评测记录.md".to_owned(),
                    version: Some(3),
                    task_id: None,
                }),
            }],
        );
        let content = &value["messages"][0]["content"][0];
        let text = content["text"].as_str().unwrap_or_default();
        assert!(text.contains("引用阅读页文件"), "来源行：{text}");
        assert!(text.contains("评测记录.md"), "身份：{text}");
        assert!(text.contains("版本 3"), "版本：{text}");
        assert!(text.contains("> 第一行"), "原文第一行：{text}");
        assert!(text.contains("> 第二行"), "原文第二行：{text}");
    }

    #[test]
    fn svg_is_not_sent_as_an_image_block() {
        let path = std::env::temp_dir().join("aios-image-svg.svg");
        std::fs::write(&path, b"<svg/>").unwrap();
        let value = body(
            &config(true),
            vec![ContentBlock::Image {
                attachment_id:
                    "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567"
                        .to_owned(),
                name: "pic.svg".to_owned(),
                bytes: 6,
                mime: Some("image/svg+xml".to_owned()),
                path: Some(path.to_str().unwrap().to_owned()),
                sent_as: None,
            }],
        );
        let content = &value["messages"][0]["content"];
        assert_eq!(content[0]["type"], "text", "svg 不进图片块：{content:?}");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn image_blind_model_gets_one_placeholder_for_consecutive_images() {
        let path = std::env::temp_dir().join("aios-image-blind.png");
        std::fs::write(&path, [0x89, b'P', b'N', b'G']).unwrap();
        let value = body(
            &config(false),
            vec![
                image(path.to_str().unwrap()),
                image(path.to_str().unwrap()),
                ContentBlock::text("看看"),
            ],
        );
        let content = value["messages"][0]["content"].as_array().unwrap();
        let placeholders: Vec<&Value> = content
            .iter()
            .filter(|block| {
                block["type"] == "text"
                    && block["text"].as_str().is_some_and(|text| {
                        text.starts_with("(image omitted: model does not support images")
                    })
            })
            .collect();
        assert_eq!(placeholders.len(), 1, "连续多张只留一条占位：{content:?}");
        assert!(content.iter().all(|block| block["type"] != "image"));
        std::fs::remove_file(path).ok();
    }
}

#[cfg(test)]
mod tool_image_tests {
    use super::*;
    use crate::{ContentBlock, Message};

    fn path() -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "aios-model-tool-image-{}-{}.png",
            std::process::id(),
            std::thread::current().name().unwrap_or("t").len()
        ));
        std::fs::write(&path, [0x89, b'P', b'N', b'G']).unwrap();
        path
    }

    fn config(supports_images: bool) -> crate::DeepSeekConfig {
        crate::DeepSeekConfig {
            provider: "deepseek".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
            model: "deepseek-flash".to_owned(),
            max_tokens: 2048,
            context_window: 128_000,
            effort: crate::Effort::new("low"),
            tool_update: None,
            supports_images,
        }
    }

    fn messages(path: &std::path::Path) -> Vec<Message> {
        let assistant = Message::assistant(
            vec![ContentBlock::ToolCall {
                id: "call_image".to_owned(),
                name: "office_create".to_owned(),
                arguments: "{}".to_owned(),
            }],
            "deepseek",
            "deepseek-flash",
        );
        let mut tool = Message::tool_result("call_image", "出图看过 1 页", false);
        tool.content.push(ContentBlock::Image {
            attachment_id: "sha256:abcdef0123456789abcdef0123456789abcdef0123456789abcdef01234567"
                .to_owned(),
            name: "page-0001.png".to_owned(),
            bytes: 4,
            mime: Some("image/png".to_owned()),
            path: Some(path.display().to_string()),
            sent_as: None,
        });
        vec![assistant, tool]
    }

    fn tool_content(supports_images: bool) -> (serde_json::Value, std::path::PathBuf) {
        let path = path();
        let prepared = request_body(
            &config(supports_images),
            &messages(&path),
            &crate::ToolRequest::default(),
            None,
            None,
            false,
        )
        .expect("序列化");
        let json: serde_json::Value = serde_json::from_slice(&prepared.body).unwrap();
        (json["messages"][1]["content"][0]["content"].clone(), path)
    }

    #[test]
    fn tool_result_image_is_sent_when_the_model_sees_images() {
        let (content, path) = tool_content(true);
        assert_eq!(content[0]["text"], "出图看过 1 页");
        assert_eq!(content[1]["type"], "image");
        assert_eq!(content[1]["source"]["media_type"], "image/png");
        std::fs::remove_file(path).ok();
    }

    #[test]
    fn tool_result_image_becomes_omitted_text_when_the_model_cannot_see() {
        let (content, path) = tool_content(false);
        assert_eq!(content[0]["text"], "出图看过 1 页");
        assert_eq!(content[1]["type"], "text");
        let text = content[1]["text"].as_str().unwrap();
        assert!(text.contains("sha256:abcdef01"), "{text}");
        std::fs::remove_file(path).ok();
    }
}
