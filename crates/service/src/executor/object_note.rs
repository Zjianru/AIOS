//! D182：Kind 给内核对象写说明的唯一工具（按对象引用 `<类型>:<id>`，不按种类各做一个）。
//!
//! 写说明是 Kind 自己的事：不出确认卡、不改事实、不触外部效果。工具调用 id 就是写命令的
//! request id，重复发同一调用只生效一次；写完把读回的说明原文交回模型。
//! 现在支持 `task:<id>` 和 `project:<id>`——其它对象等各自的事实票接（资料类等 spec 裁定）。

use std::sync::Arc;

use serde_json::{Value, json};
use tasks::TaskId;
use tools::{Tool, ToolCall, ToolCondition, ToolContext, ToolFailure, ToolFuture, ToolResult};

use super::TaskRuntime;

pub(crate) struct ObjectNoteTool {
    runtime: Arc<TaskRuntime>,
}

impl ObjectNoteTool {
    pub(crate) fn new(runtime: Arc<TaskRuntime>) -> Self {
        Self { runtime }
    }

    fn parse(call: &ToolCall) -> Result<(String, String), ToolFailure> {
        let value: Value = serde_json::from_str(&call.arguments).map_err(|error| {
            ToolFailure::plain(format!("arguments must be a JSON object: {error}"))
        })?;
        let Some(object) = value.get("object").and_then(Value::as_str) else {
            return Err(ToolFailure::plain(
                "object 不能为空，写法是 \"task:<任务 id>\" 或 \"project:<项目 id>\"",
            ));
        };
        let Some((kind, id)) = object.trim().split_once(':') else {
            return Err(ToolFailure::plain(
                "object 要写成 <类型>:<id>，例如 task:<任务 id> 或 project:<项目 id>",
            ));
        };
        if id.trim().is_empty() {
            return Err(ToolFailure::plain("object 的 id 不能为空"));
        }
        Ok((kind.trim().to_owned(), id.trim().to_owned()))
    }

    fn text_of(call: &ToolCall) -> Result<String, ToolFailure> {
        let value: Value = serde_json::from_str(&call.arguments).map_err(|error| {
            ToolFailure::plain(format!("arguments must be a JSON object: {error}"))
        })?;
        let Some(text) = value.get("text").and_then(Value::as_str) else {
            return Err(ToolFailure::plain("text 必须是字符串；空字符串=清掉说明"));
        };
        Ok(text.trim().to_owned())
    }
}

impl Tool for ObjectNoteTool {
    fn name(&self) -> &str {
        "object_note"
    }

    fn description(&self) -> &str {
        "Write (or clear) the one-line note (description) that the user sees under an AIOS object. Use it when you know something about a task or a project that the user should see at a glance — why it stopped, who is using it, what happened, why a file cannot be opened — and no stable status word already says it. One short factual sentence in the user's language; no template phrasing, no labels, no restating the status word. Pass an empty text to clear the old note when the situation changed (for example the password arrived and it opens now). Today task:<task id> and project:<project id> are supported (other kinds are rejected). Writing a note is your own action: no confirmation card, no new fact, no external effect. Do not send the same note twice. A note on a project shows on its project page. Repeat calls with the same tool call id are applied once."
    }

    fn parameters(&self) -> &Value {
        static PARAMETERS: std::sync::OnceLock<Value> = std::sync::OnceLock::new();
        PARAMETERS.get_or_init(|| {
            json!({
                "type": "object",
                "properties": {
                    "object": {"type": "string", "description": "Object reference <kind>:<id>. Today task:<task id> and project:<project id>."},
                    "text": {"type": "string", "description": "One short factual sentence the user sees under the object, in the user's language. No template phrasing, no label, no status word. Pass an empty string to clear the old note. Omit the call when there is nothing worth saying."}
                },
                "required": ["object", "text"]
            })
        })
    }

    fn condition(&self) -> ToolCondition {
        ToolCondition::Always
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        _context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let (kind, id) = match Self::parse(&call) {
                Ok(parsed) => parsed,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            let text = match Self::text_of(&call) {
                Ok(text) => text,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            match kind.as_str() {
                "task" => match self.runtime.record_object_note(
                    &TaskId::from(id.as_str()),
                    &text,
                    &call.id,
                ) {
                    Ok((Some(note), true)) => ToolResult::success(
                        call.id,
                        format!("已记下任务 {} 的说明：{}", id, note.text),
                    ),
                    Ok((None, true)) => {
                        ToolResult::success(call.id, format!("已清掉任务 {} 的说明", id))
                    }
                    Ok((note, false)) => ToolResult::success(
                        call.id,
                        format!(
                            "这个调用已经处理过（同一个调用不重复写）；当前说明：{}",
                            note.map(|note| note.text)
                                .unwrap_or_else(|| "无".to_owned())
                        ),
                    ),
                    Err(failure) => ToolResult::error(call.id, failure),
                },
                "project" => match self.runtime.record_project_note(&id, &text, &call.id) {
                    Ok((Some(note), true, name)) => ToolResult::success(
                        call.id,
                        format!(
                            "已记下项目「{}」的说明（用户项目页可见）：{}",
                            name, note.text
                        ),
                    ),
                    Ok((None, true, name)) => {
                        ToolResult::success(call.id, format!("已清掉项目「{}」的说明", name))
                    }
                    Ok((note, false, name)) => ToolResult::success(
                        call.id,
                        format!(
                            "这个调用已经处理过（同一个调用不重复写）；项目「{}」当前说明：{}",
                            name,
                            note.map(|note| note.text)
                                .unwrap_or_else(|| "无".to_owned())
                        ),
                    ),
                    Err(failure) => ToolResult::error(call.id, failure),
                },
                other => ToolResult::error(
                    call.id,
                    ToolFailure::plain(format!(
                        "不支持的说明对象：{other}。这一版支持 task:<任务 id> 和 project:<项目 id>；其它对象等各自的事实票接。"
                    )),
                ),
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex, Weak};

    use super::*;
    use crate::root::RootSessionOptions;
    use model::{DEFAULT_CONTEXT_WINDOW, Effort};
    use tasks::{ConversationId, EffectKind, ModelChoice, NewProject, NewTask, ProjectStore};

    const T0: i64 = 1_700_000_000_000;

    fn runtime() -> (tempfile::TempDir, Arc<TaskRuntime>, Arc<ProjectStore>) {
        let directory = tempfile::tempdir().unwrap();
        let projects =
            Arc::new(ProjectStore::open(directory.path().join(tasks::PROJECTS_DB_FILE)).unwrap());
        let options = RootSessionOptions {
            projects: Some(Arc::clone(&projects)),
            data_dir: directory.path().to_path_buf(),
            cwd: directory.path().to_path_buf(),
            model: model::DeepSeekConfig {
                provider: "deepseek".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                model: "deepseek-flash".to_owned(),
                max_tokens: 2048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new("high"),
                tool_update: None,
                supports_images: false,
            },
            config: agent::AgentConfig::default(),
            credentials: None,
            identity: None,
            model_factory: None,
            append_hook_factory: None,
            keyring_changed: None,
            actions: Arc::new(crate::actions::ActionRegistry::empty()),
            exa_base_url: None,
            web_listen: None,
            task_runtime: None,
        };
        let runtime = TaskRuntime::new(
            &options,
            Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
            Arc::new(Mutex::new(None)),
            Weak::new(),
            None,
        )
        .unwrap();
        (directory, Arc::new(runtime), projects)
    }

    fn draft(cwd: PathBuf, title: &str) -> NewTask {
        NewTask {
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            project_id: None,
            cwd_source: None,
            title: title.to_owned(),
            requirement: "把事做完".to_owned(),
            dod: "有结果".to_owned(),
            cwd,
            conversation: ConversationId::new("kind-object-note"),
            model: ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: Vec::new(),
            flow: None,
        }
    }

    fn project(name: &str) -> NewProject {
        NewProject {
            name: name.to_owned(),
            goal: "做一件事".to_owned(),
            dir: None,
        }
    }

    fn context(dir: &std::path::Path) -> ToolContext {
        ToolContext::with_session(
            dir,
            Arc::new(tools::ToolSessionState::new(dir, "kind-object-note")),
        )
    }

    fn note_call(id: &str, object: &str, text: &str) -> ToolCall {
        ToolCall {
            id: id.to_owned(),
            name: "object_note".to_owned(),
            arguments: serde_json::json!({ "object": object, "text": text }).to_string(),
        }
    }

    #[tokio::test]
    async fn writes_task_note_and_reads_it_back_once_per_call() {
        let (directory, runtime, _projects) = runtime();
        let task = runtime
            .store
            .create_task(draft(directory.path().to_path_buf(), "写说明"), T0)
            .unwrap();
        let launch = runtime
            .store
            .claim_effect(EffectKind::Launch, T0)
            .unwrap()
            .unwrap();
        runtime.store.complete_effect(&launch).unwrap();
        let tool = ObjectNoteTool::new(Arc::clone(&runtime));
        let ctx = context(directory.path());
        let object = format!("task:{}", task.id.as_str());

        let written = tool
            .execute(
                note_call("call-note-1", &object, "  在等你确认目标目录  "),
                &ctx,
            )
            .await;
        assert!(!written.is_error, "{}", written.content);
        let saved = runtime.store.task(&task.id).unwrap().unwrap();
        assert_eq!(
            saved.note.as_ref().map(|note| note.text.as_str()),
            Some("在等你确认目标目录")
        );
        assert!(
            saved.note.as_ref().is_some_and(|note| note.written_at > T0),
            "写的时间是真实时刻，不是测试造的时间"
        );

        // 同一个工具调用 id 重复发：只生效一次，也不覆盖。
        let again = tool
            .execute(note_call("call-note-1", &object, "换一句"), &ctx)
            .await;
        assert!(!again.is_error, "{}", again.content);
        assert!(again.content.contains("已经处理过"), "{}", again.content);
        let saved = runtime.store.task(&task.id).unwrap().unwrap();
        assert_eq!(
            saved.note.as_ref().map(|note| note.text.as_str()),
            Some("在等你确认目标目录")
        );

        // 情况变了：空文字清掉旧说明（不算错误）。
        let cleared = tool
            .execute(note_call("call-note-2", &object, "   "), &ctx)
            .await;
        assert!(!cleared.is_error, "{}", cleared.content);
        assert!(cleared.content.contains("清掉"), "{}", cleared.content);
        let saved = runtime.store.task(&task.id).unwrap().unwrap();
        assert!(saved.note.is_none(), "空文字清掉说明");
    }

    #[tokio::test]
    async fn writes_project_note_and_reads_it_back_once_per_call() {
        let (directory, runtime, projects) = runtime();
        let created = projects.create(project("有说明的项目"), T0).unwrap();
        let tool = ObjectNoteTool::new(Arc::clone(&runtime));
        let ctx = context(directory.path());
        let object = format!("project:{}", created.id);

        let written = tool
            .execute(
                note_call("call-project-note-1", &object, "  等你确认授权范围  "),
                &ctx,
            )
            .await;
        assert!(!written.is_error, "{}", written.content);
        assert!(
            written.content.contains("项目「有说明的项目」"),
            "{}",
            written.content
        );
        let saved = projects.get(&created.id).unwrap().unwrap();
        assert_eq!(
            saved.note.as_ref().map(|note| note.text.as_str()),
            Some("等你确认授权范围")
        );

        // 同一个工具调用 id 重复发：只生效一次，也不覆盖。
        let again = tool
            .execute(note_call("call-project-note-1", &object, "换一句"), &ctx)
            .await;
        assert!(!again.is_error, "{}", again.content);
        assert!(again.content.contains("已经处理过"), "{}", again.content);
        let saved = projects.get(&created.id).unwrap().unwrap();
        assert_eq!(
            saved.note.as_ref().map(|note| note.text.as_str()),
            Some("等你确认授权范围")
        );

        // 空文字清掉说明。
        let cleared = tool
            .execute(note_call("call-project-note-2", &object, "   "), &ctx)
            .await;
        assert!(!cleared.is_error, "{}", cleared.content);
        assert!(cleared.content.contains("清掉"), "{}", cleared.content);
        assert!(projects.get(&created.id).unwrap().unwrap().note.is_none());
    }

    #[tokio::test]
    async fn rejects_bad_references_and_unknown_kinds() {
        let (directory, runtime, projects) = runtime();
        let created = projects.create(project("存在的项目"), T0).unwrap();
        let tool = ObjectNoteTool::new(Arc::clone(&runtime));
        let ctx = context(directory.path());
        for (call_id, object, text) in [
            ("c1", "没有冒号", "说明"),
            ("c2", "task:", "说明"),
            ("c3", "memory:m1", "说明"),
            ("c4", "project:不存在的项目", "说明"),
        ] {
            let result = tool.execute(note_call(call_id, object, text), &ctx).await;
            assert!(result.is_error, "{call_id} 应该被拒：{}", result.content);
        }
        // 项目引用是支持的：存在的项目能写。
        let ok = tool
            .execute(
                note_call("c5", &format!("project:{}", created.id), "说明"),
                &ctx,
            )
            .await;
        assert!(!ok.is_error, "{}", ok.content);
    }
}
