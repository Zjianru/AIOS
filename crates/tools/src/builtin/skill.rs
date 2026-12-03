//! 内置 skill 工具：按名字加载 skill 全文（照 DSH skill/tool-skill）。

use serde_json::{Value, json};

use crate::skills::{SkillContent, is_skill_name, load_skill_in_roots, render_skill_content};
use crate::{Tool, ToolCall, ToolContext, ToolFailure, ToolFuture, ToolResult};

/// skill 加载工具。
pub struct SkillTool {
    parameters: Value,
}

impl SkillTool {
    pub fn new() -> Self {
        Self {
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {"type": "string", "description": "The exact skill name from the available skills list."}
                },
                "required": ["name"]
            }),
        }
    }
}

impl Default for SkillTool {
    fn default() -> Self {
        Self::new()
    }
}

impl Tool for SkillTool {
    fn name(&self) -> &str {
        "skill"
    }

    fn description(&self) -> &str {
        "Load the full instructions for a skill. Call it before acting on a task that names or clearly matches a skill in the session skill catalog."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            match load(&call.arguments, context) {
                Ok(skill) => {
                    // 这条 meta 让服务的工具结果钩子能按实际读到的路径记用量
                    // （项目复制版/个人复制版/原件各自的版本），正文照旧给模型。
                    let meta = json!({
                        "skill": {
                            "name": skill.summary.name,
                            "path": skill.summary.path.display().to_string(),
                        }
                    });
                    ToolResult::success_with_meta(call.id, render_skill_content(&skill), meta)
                }
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

fn load(arguments: &str, context: &ToolContext) -> Result<SkillContent, ToolFailure> {
    let args: Value = serde_json::from_str(arguments)
        .map_err(|error| ToolFailure::plain(format!("arguments must be a JSON object: {error}")))?;
    let Some(object) = args.as_object() else {
        return Err(ToolFailure::plain("arguments must be a JSON object"));
    };
    let name = object
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolFailure::plain("invalid name: expected a non-empty string"))?;
    if !is_skill_name(name) {
        return Err(ToolFailure::plain(format!("invalid skill name \"{name}\"")));
    }
    if let Some(allowed) = context.session().skill_filter()
        && !allowed.iter().any(|item| item == name)
    {
        return Err(ToolFailure::plain(format!(
            "skill \"{name}\" is not in this role's skills"
        )));
    }
    let Some(data_dir) = context.session().data_dir() else {
        return Err(ToolFailure::plain(
            "skill loading requires a session data directory",
        ));
    };
    // 根由装配方按 place 算好（项目 = 项目根 + 项目复制版 + 原件；个人 = 个人复制版 + 原件）；
    // 这里只按这个顺序找，不再从 cwd 猜。没配根的旧调用方（工具单测）退回旧默认。
    let mut roots = context.session().skill_roots();
    if roots.is_empty() {
        roots = crate::skills::skill_roots(&context.cwd, data_dir, &[]);
    }
    let bundled = context.session().bundled_skills();
    load_skill_in_roots(&roots, &bundled, name)
}
