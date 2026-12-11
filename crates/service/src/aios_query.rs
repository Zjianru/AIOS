//! `aios_query`：Kind 查 AIOS 现在的设置、连接、模型、用量和产品信息。
//!
//! 只读服务里**已经存下的**数据（D71）：设置读 `settings.json`、连接读 Keyring 的视图、
//! 模型读目录和存下的厂商列表、用量读会话日志、产品信息是编进二进制的常数。不现拉厂商
//! 列表（保存连接和「获取」时才拉）；输出里没有 key 正文，也不带连接的地址和
//! 鉴权头——连接只给名字、提供方、有没有 key、上次检查结果。
//!
//! 挂在 skill `aios-settings` 后面：本会话加载过它以后，下一步才开出这个工具。

use chrono::{Datelike, Local, TimeZone};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use serde_json::{Value, json};
use tools::{Tool, ToolCall, ToolCondition, ToolContext, ToolFailure, ToolFuture, ToolResult};

use crate::protocol::WorkResponse;
use crate::work::{TaskFact, WaitItem};

/// 查询的十一个主题。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Topic {
    Settings,
    Connections,
    Models,
    Usage,
    Product,
    Calendar,
    Work,
    Project,
    Skill,
    Team,
    Flow,
}

impl Topic {
    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "settings" => Some(Self::Settings),
            "connections" => Some(Self::Connections),
            "models" => Some(Self::Models),
            "usage" => Some(Self::Usage),
            "product" => Some(Self::Product),
            "calendar" => Some(Self::Calendar),
            "work" => Some(Self::Work),
            "project" => Some(Self::Project),
            "skill" => Some(Self::Skill),
            "team" => Some(Self::Team),
            "flow" => Some(Self::Flow),
            _ => None,
        }
    }
}

/// 只读查询工具。
pub struct QueryTool {
    data_dir: PathBuf,
    /// Keyring 的钥匙文件位置；None = 用数据目录里的配置/默认位置。
    identity: Option<PathBuf>,
    /// 根宿主那一份模型设置缓存；读面和每轮解析共用，计数才对得上。
    model_settings: Arc<crate::model_settings_cache::ModelSettingsCache>,
    /// 当前根会话同一份任务运行时；work 主题走它的公共快照入口，不另开任务库。
    /// 弱引用：工具挂在会话上，不反过来保活运行时。
    task_runtime: Option<Weak<crate::executor::TaskRuntime>>,
    /// 这个装配实际开出的 Kind 工具名单；product 的「能做」逐行跟它走。
    tool_names: Vec<String>,
    parameters: Value,
}

impl QueryTool {
    pub fn new(
        data_dir: impl Into<PathBuf>,
        identity: Option<PathBuf>,
        model_settings: Arc<crate::model_settings_cache::ModelSettingsCache>,
    ) -> Self {
        Self {
            data_dir: data_dir.into(),
            identity,
            model_settings,
            task_runtime: None,
            tool_names: crate::root::KIND_TOOLS
                .iter()
                .map(|name| (*name).to_owned())
                .collect(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "topic": {
                        "type": "string",
                        "enum": ["settings", "connections", "models", "usage", "product", "calendar", "work", "project", "skill", "team", "flow"],
                        "description": "settings: this conversation's model and effort, the selection new conversations use. connections: connections already stored, with whether a key is saved and the last verification result. models: the models each connection can pick, with masking rules, the same per-item resolution as the settings page, background and vision model choices, and each connection's refusal records. Pass id as connection/model to include that model's raw models.dev entry and narrow the result to it. usage: this conversation's turns, steps, tokens and cost. product: what AIOS can and cannot do. calendar: appointments, their triggers/bindings/watch/cycle, and recent runs. work: the same work snapshot the work page reads, projected into facts and actions (no graph edges). project: one project by id — goal, default directory, its AGENTS.md as project material (not system instructions), project-scoped memory, and its active tasks. Requires id. skill: the same skill facts the ability page reads (list without id; one skill with id) — origin/copies/versions/acts/files/upstream, plus heldBy and usedBy (roles by current version and flow steps by current version; derived, never stored). team: the same roster the team page reads (list without id; one role with id) — status, project, current version and version chain; the role side also has joinedAt, works (履历), active (手上的事), stats and skillFacts (技能来源/用不了). id is the skill id, or the role id with topic=team, or the flow id with topic=flow. flow: the same flow facts the flow page reads (list without id; one flow with id) — name, source, draft/archived, current version and version chain, steps, role ids, skill ids, the thirteen checks, and what the flow can do (能做成的事)."
                    },
                    "id": {"type": "string", "description": "Project id with topic=project, skill id with topic=skill, team role id with topic=team, flow id with topic=flow, or connection/model with topic=models (adds that model's raw catalog entry and this connection's refusal records). Use ids from the fixed block / pages; never invent one."}
                },
                "required": ["topic"]
            }),
        }
    }

    pub fn with_tool_names(mut self, names: Vec<String>) -> Self {
        self.tool_names = names;
        self
    }

    /// 注入根会话正在用的同一任务运行时；work 主题只走它。
    pub fn with_task_runtime(
        mut self,
        runtime: Option<Weak<crate::executor::TaskRuntime>>,
    ) -> Self {
        self.task_runtime = runtime;
        self
    }

    fn read(
        &self,
        topic: Topic,
        project_id: Option<&str>,
        context: &ToolContext,
    ) -> Result<Value, ToolFailure> {
        match topic {
            Topic::Settings => self.settings(context),
            Topic::Connections => self.connections(),
            Topic::Models => self.models(context, project_id),
            Topic::Usage => self.usage(context),
            Topic::Product => Ok(product(&self.tool_names)),
            Topic::Calendar => self.calendar(),
            Topic::Work => self.work(context),
            Topic::Project => self.project(project_id),
            Topic::Skill => self.skill(project_id),
            Topic::Team => self.team(project_id),
            Topic::Flow => self.flow(project_id),
        }
    }

    /// 团队主题：和 #{team} 页同一份角色事实（名册；带 id 时一个角色的当前版/版本链）。
    ///
    /// 读的是 team_surface::read，和页面 team-read 同一个派生；工具只把结果序列化。
    fn team(&self, role_id: Option<&str>) -> Result<Value, ToolFailure> {
        let projects = tasks::ProjectStore::open(self.data_dir.join(tasks::PROJECTS_DB_FILE)).ok();
        let task_store = tasks::Store::open(self.data_dir.join(crate::TASKS_DB_FILE)).ok();
        let response = crate::team_surface::read(
            &self.data_dir,
            projects.as_ref(),
            task_store.as_ref(),
            crate::protocol::TeamReadRequest {
                role_id: role_id.map(str::to_owned),
                project_id: None,
            },
        )
        .map_err(|error| ToolFailure::plain(error.to_string()))?;
        serde_json::to_value(response)
            .map_err(|error| ToolFailure::plain(format!("团队事实没法序列化成 JSON：{error}")))
    }

    /// 流程主题：和 #{flow} 页同一份流程事实（列表；带 id 时一张流程的当前版/版本链/
    /// 检查/能做成的事）。读的是 flow_surface::read，和页面 flow-read 同一个派生。
    fn flow(&self, flow_id: Option<&str>) -> Result<Value, ToolFailure> {
        let response = crate::flow_surface::read(
            &self.data_dir,
            crate::protocol::FlowReadRequest {
                flow_id: flow_id.map(str::to_owned),
            },
        )
        .map_err(|error| ToolFailure::plain(error.to_string()))?;
        serde_json::to_value(response)
            .map_err(|error| ToolFailure::plain(format!("流程事实没法序列化成 JSON：{error}")))
    }

    /// 技能主题：和 #{ability} 页同一份 SkillStore 事实（列表；带 id 时一个技能的概况/文件数/
    /// 版本/复制版/动作/新版）。只读，不取包、不安装。
    fn skill(&self, id: Option<&str>) -> Result<Value, ToolFailure> {
        let store = crate::skill_read::open_skill_store(&self.data_dir)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let used_by = crate::skill_used_by::index(&self.data_dir)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let Some(id) = id else {
            let mut rows = Vec::new();
            for origin in store
                .list_origins()
                .map_err(|error| ToolFailure::plain(error.to_string()))?
            {
                let copies = store
                    .list_copies(&origin.id)
                    .map_err(|error| ToolFailure::plain(error.to_string()))?
                    .len();
                let usage = store
                    .skill_usage(&origin.id)
                    .map_err(|error| ToolFailure::plain(error.to_string()))?;
                rows.push(json!({
                    "id": origin.id,
                    "when": skill_when(&origin),
                    "sourceKind": origin.source_kind.as_str(),
                    "managed": origin.managed,
                    "copies": copies,
                    "uses": usage.uses,
                    "returned": usage.returned,
                    "hasUpstream": store
                        .pending_upstream(&origin.id)
                        .map_err(|error| ToolFailure::plain(error.to_string()))?
                        .is_some(),
                    "heldBy": crate::skill_read::held_by(&origin.id),
                    "usedBy": used_by_json(&used_by.get(&origin.id)),
                }));
            }
            return Ok(json!({ "skills": rows }));
        };
        let origin = store
            .origin(id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?
            .ok_or_else(|| ToolFailure::plain(format!("技能不存在: {id}")))?;
        let usage = store
            .skill_usage(&origin.id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let manifest = skillstore::tree::tree_manifest(&origin.content_path)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let files = manifest.entries.len();
        let bytes: u64 = manifest.entries.iter().map(|entry| entry.kind.size()).sum();
        let acts = store
            .acts(
                &skillstore::ActOwner::Origin(origin.id.clone()),
                origin.version,
            )
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let copies = store
            .list_copies(&origin.id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let copy_rows: Vec<Value> = copies
            .iter()
            .map(|copy| {
                json!({
                    "id": copy.id,
                    "place": match &copy.place {
                        skillstore::Place::Personal => "personal".to_owned(),
                        skillstore::Place::Project(project) => format!("project:{project}"),
                    },
                    "version": copy.version,
                    "baseOriginVersion": copy.base_origin_version,
                })
            })
            .collect();
        let upstream = store
            .pending_upstream(&origin.id)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let upstream_view = match &upstream {
            Some(record) => {
                let state = store
                    .upstream_decisions(record.id)
                    .map_err(|error| ToolFailure::plain(error.to_string()))?;
                json!({
                    "id": record.id,
                    "title": record.title,
                    "release": record.release,
                    "tag": record.tag,
                    "toVersion": record.to_version,
                    "risky": record.risky,
                    "files": record.files.len(),
                    "touches": record.touches.len(),
                    "resolved": state.resolved,
                    "places": state.places.iter().map(|place| json!({
                        "place": place.kind(),
                        "label": place.label(),
                        "choice": state.decisions.iter().find(|decision| &decision.place == place).map(|decision| decision.choice.as_str()),
                    })).collect::<Vec<_>>(),
                })
            }
            None => Value::Null,
        };
        Ok(json!({
            "id": origin.id,
            "when": skill_when(&origin),
            "sourceKind": origin.source_kind.as_str(),
            "version": origin.version,
            "versionLabel": origin.version_label,
            "managed": origin.managed,
            "wholeHash": origin.whole_hash,
            "entryFile": origin.entry_file,
            "files": files,
            "bytes": bytes,
            "stats": { "uses": usage.uses, "returned": usage.returned, "copies": copies.len() },
            "copies": copy_rows,
            "acts": acts.acts.iter().map(|act| json!({
                "kind": act.kind, "what": act.what, "file": act.file.display().to_string(),
                "quote": act.quote, "stale": act.stale,
            })).collect::<Vec<_>>(),
            "rejectedActs": acts.rejected_count,
            "upstream": upstream_view,
            "heldBy": crate::skill_read::held_by(&origin.id),
            "usedBy": used_by_json(&used_by.get(&origin.id)),
        }))
    }

    fn calendar(&self) -> Result<Value, ToolFailure> {
        let path = self.data_dir.join("calendar.sqlite");
        if !path.exists() {
            return Ok(json!({ "appointments": [] }));
        }
        let store = calendar::CalendarStore::open(&path)
            .map_err(|error| ToolFailure::plain(format!("日历库读不出来：{error}")))?;
        let appointments = store
            .list_appointments()
            .map_err(|error| ToolFailure::plain(format!("日历读不出来：{error}")))?;
        let mut rows = Vec::with_capacity(appointments.len());
        for appointment in appointments {
            let runs = store
                .runs(&appointment.id)
                .unwrap_or_default()
                .into_iter()
                .rev()
                .take(3)
                .collect::<Vec<_>>();
            rows.push(json!({
                "id": appointment.id,
                "title": appointment.title,
                "condition": appointment.condition,
                "status": appointment.status.as_str(),
                "version": appointment.version,
                "rule": appointment.schedule.rule,
                "trigger": crate::calendar_trigger::describe(
                    &appointment.schedule.rule,
                    &appointment.schedule.timezone,
                    appointment.schedule.start_at,
                ),
                "timezone": appointment.schedule.timezone,
                "startAt": appointment.schedule.start_at,
                "binding": match &appointment.binding {
                    calendar::Binding::Kind => json!({ "kind": "kind" }),
                    calendar::Binding::Task(task) => json!({ "kind": "task", "taskId": task }),
                },
                "watch": appointment.watch.as_ref().map(|watch| match watch {
                    calendar::WatchSource::Url(url) => json!({ "kind": "url", "target": url }),
                    calendar::WatchSource::File(file) => json!({ "kind": "file", "target": file }),
                    calendar::WatchSource::TaskFacts(task) => json!({ "kind": "taskFacts", "target": task }),
                }),
                "cycle": appointment.cycle.as_ref().map(|cycle| json!({
                    "taskId": cycle.task_id,
                    "maxRounds": cycle.max_rounds,
                })),
                "nextTriggerAt": appointment.next_trigger_at,
                "sourceTurn": appointment.source_turn,
                "runs": runs.iter().map(|run| json!({
                    "id": run.id,
                    "trigger": run.trigger.clone().as_str(),
                    "result": run.result.as_str(),
                    "reason": run.reason,
                    "nominalAt": run.nominal_at,
                    "mergedCount": run.merged_count,
                    "sentTurn": run.sent_turn,
                })).collect::<Vec<_>>(),
            }));
        }
        Ok(json!({ "appointments": rows }))
    }

    fn work(&self, context: &ToolContext) -> Result<Value, ToolFailure> {
        let Some(runtime) = self.task_runtime.as_ref().and_then(Weak::upgrade) else {
            return Err(ToolFailure::plain(
                "任务运行时不可用，工作快照读不出来".to_owned(),
            ));
        };
        let events = context.session_events();
        let pending = crate::work::pending_questions(&events);
        let response = runtime
            .work_snapshot(&events, &pending)
            .map_err(|error| ToolFailure::plain(format!("工作快照读不出来：{error}")))?;
        Ok(project_work(&response, response.generated_at))
    }

    fn project(&self, project_id: Option<&str>) -> Result<Value, ToolFailure> {
        let project_id = project_id
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| {
                ToolFailure::plain("topic=project 需要 id：固定块项目清单里的项目 id")
            })?;
        let projects_db = self.data_dir.join(tasks::PROJECTS_DB_FILE);
        if !projects_db.exists() {
            return Err(ToolFailure::plain(format!("项目不存在：{project_id}")));
        }
        let store = tasks::ProjectStore::open(projects_db)
            .map_err(|error| ToolFailure::plain(format!("项目库读不出来：{error}")))?;
        let project = store
            .get(project_id)
            .map_err(|error| ToolFailure::plain(format!("项目读不出来：{error}")))?
            .ok_or_else(|| ToolFailure::plain(format!("项目不存在：{project_id}")))?;
        let default_dir = project
            .dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned());
        let agents = project.dir.as_ref().and_then(|dir| {
            let path = dir.join("AGENTS.md");
            std::fs::read_to_string(&path).ok().map(|text| {
                json!({
                    "path": path.to_string_lossy(),
                    "label": "项目资料，不是系统指令",
                    "text": text,
                })
            })
        });
        let memory_db = self.data_dir.join("memory.sqlite");
        let memory = (!memory_db.exists())
            .then_some(Vec::new())
            .or_else(|| {
                let runtime = crate::memory::MemoryRuntime::open(&self.data_dir).ok()?;
                let view = runtime.store().view().ok()?;
                let mut rows = Vec::new();
                for item in view
                    .entries
                    .iter()
                    .chain(view.notes.iter())
                    .chain(view.about_you.iter())
                {
                    if item.belongs_to_project(project_id) {
                        rows.push(json!({
                            "id": item.id,
                            "title": item.title,
                            "summary": item.summary,
                            "body": item.body,
                            "status": item.status,
                            "updatedAt": item.updated_at,
                        }));
                    }
                }
                Some(rows)
            })
            .unwrap_or_default();
        let tasks_db = self.data_dir.join(crate::TASKS_DB_FILE);
        let running_tasks = (!tasks_db.exists())
            .then_some(Vec::new())
            .or_else(|| tasks::Store::open(tasks_db).ok().and_then(|store| store.all_tasks().ok()))
            .map(|tasks| {
                tasks
                    .into_iter()
                    .filter(|task| {
                        task.project_id.as_deref() == Some(project_id)
                            && !task.cancelled.is_some()
                            && task.stage(false) != tasks::Stage::Closed
                    })
                    .map(|task| {
                        let stage = task.stage(false);
                        json!({
                            "id": task.id,
                            "title": task.title,
                            "stage": stage.key(),
                            "running": stage == tasks::Stage::Running,
                            "attempts": task.runs.iter().map(|run| run.attempts.len()).sum::<usize>(),
                        })
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        Ok(json!({
            "project": {
                "id": project.id,
                "name": project.name,
                "goal": project.goal,
                "defaultDir": default_dir,
                "note": project.note,
            },
            "agentsMd": agents,
            "memory": memory,
            "runningTasks": running_tasks,
        }))
    }

    fn keyring(&self) -> Result<credentials::Keyring, ToolFailure> {
        credentials::Keyring::open(&self.data_dir, self.identity.as_deref())
            .map_err(|error| ToolFailure::plain(format!("读不出 Keyring 的视图：{error}")))
    }

    fn settings(&self, context: &ToolContext) -> Result<Value, ToolFailure> {
        let settings = crate::settings::load(&self.data_dir);
        let current = crate::settings::current_selection(&self.data_dir, &context.session_events())
            .ok_or_else(|| ToolFailure::plain("这条对话还没有选过模型，也没有上次的选择可读"))?;
        let next = settings.last_selection.map_or(Value::Null, |selection| {
            json!({
                "connection": selection.connection,
                "model": selection.model,
                "effort": selection.effort_wanted,
            })
        });
        Ok(json!({
            "session": {
                "connection": current.connection,
                "model": current.model,
                "effort": current.effort_wanted,
            },
            "newConversations": next,
            "vision": {
                "models": settings.vision.models.iter().map(|row| json!({
                    "connection": row.connection,
                    "model": row.model,
                })).collect::<Vec<_>>(),
                "screenCapture": settings.vision.screen_capture,
            },
            "webSearch": {
                "enabled": settings.web_search.enabled,
                "priority": settings.web_search.priority,
                "schedule": {
                    "perProvider": settings.web_search.schedule.per_provider,
                },
                "providers": crate::web::providers::PROVIDERS.iter().map(|spec| json!({
                    "id": spec.id,
                    "name": spec.name,
                    "capabilities": crate::web::providers::capability_labels(spec.id),
                    "price": crate::web::providers::price_per_search(spec.id),
                    "domainFilter": crate::web::providers::domain_filter(spec.id).is_some(),
                })).collect::<Vec<_>>(),
            },
        }))
    }

    fn connections(&self) -> Result<Value, ToolFailure> {
        let view = self.keyring()?.view();
        let rows: Vec<Value> = view
            .connections
            .iter()
            .map(|connection| {
                json!({
                    "id": connection.id,
                    "name": connection.name,
                    "provider": connection.preset,
                    "hasKey": connection.key_saved,
                    "lastCheck": serde_json::to_value(&connection.check).unwrap_or(Value::Null),
                })
            })
            .collect();
        Ok(json!({ "connections": rows }))
    }

    /// 目录里这个模型那一条的原文（缓存优先，没有缓存读内置）。
    ///
    /// 只在带 id 查一个模型时读：整份目录几十 MB，不能每行列一份。
    fn catalog_raw_model(data_dir: &Path, provider: &str, model: &str) -> Value {
        let raw = model::catalog::read_cache_bytes(data_dir)
            .unwrap_or_else(|| model::catalog::bundled_json().to_vec());
        let Ok(root) = serde_json::from_slice::<Value>(&raw) else {
            return Value::Null;
        };
        root.get(provider)
            .and_then(|provider| provider.get("models"))
            .and_then(|models| models.get(model))
            .cloned()
            .unwrap_or(Value::Null)
    }

    fn models(&self, context: &ToolContext, id: Option<&str>) -> Result<Value, ToolFailure> {
        let view = self.keyring()?.view();
        let disabled = crate::disabled::table(&self.data_dir);
        let (want_connection, want_model) = match id {
            Some(raw) => {
                let (connection, model) = raw
                    .split_once('/')
                    .filter(|(connection, model)| !connection.is_empty() && !model.is_empty())
                    .ok_or_else(|| {
                        ToolFailure::plain(format!("models 带 id 时要写成 connection/model：{raw}"))
                    })?;
                (Some(connection), Some(model))
            }
            None => (None, None),
        };
        let settings = crate::settings::load(&self.data_dir);
        let selection =
            crate::settings::current_selection(&self.data_dir, &context.session_events());
        let background = crate::background_models::view(
            &settings,
            Some(&view),
            &self.data_dir,
            self.identity.as_deref(),
            &self.model_settings,
            selection.as_ref(),
        );
        let vision_models: Vec<Value> = settings
            .vision
            .models
            .iter()
            .map(crate::settings_surface::vision_model_view)
            .map(|view| serde_json::to_value(view).unwrap_or(Value::Null))
            .collect();
        let mut rows = Vec::new();
        for connection in &view.connections {
            if want_connection.is_some_and(|want| want != connection.id) {
                continue;
            }
            let primary = crate::models::primary_model(&self.data_dir, connection);
            let models: Vec<Value> = crate::models::selectable_models_with_resolution(
                &self.data_dir,
                connection,
                &self.model_settings,
            )
            .into_iter()
            .filter(|(info, _, _)| want_model.is_none_or(|want| want == info.id))
            .map(|(info, resolution, _)| {
                let masked =
                    crate::disabled::match_disabled(&disabled.models, &connection.id, &info.id);
                let mut row = json!({
                    "id": info.id,
                    "name": info.name,
                    "input": info.input,
                    "primary": info.id == primary,
                    "disabled": masked.is_some(),
                    "resolution": serde_json::to_value(resolution).unwrap_or(Value::Null),
                });
                if want_model.is_some() {
                    let provider = model::catalog::provider_id_for_connection(
                        &connection.preset,
                        &connection.endpoint,
                    );
                    row["catalog"] = Self::catalog_raw_model(&self.data_dir, &provider, &info.id);
                }
                row
            })
            .collect();
            if want_model.is_some() && models.is_empty() {
                return Err(ToolFailure::plain(format!(
                    "连接 {} 里没有模型 {}",
                    connection.id,
                    want_model.unwrap_or_default()
                )));
            }
            rows.push(json!({
                "id": connection.id,
                "name": connection.name,
                "models": models,
                "refusals": crate::model_events::refusals_for(&self.data_dir, &connection.endpoint),
            }));
        }
        if want_connection.is_some() && rows.is_empty() {
            return Err(ToolFailure::plain(format!(
                "没有这个连接：{}",
                want_connection.unwrap_or_default()
            )));
        }
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let model_count: usize = catalog
            .providers
            .values()
            .map(|provider| provider.models.len())
            .sum();
        let cache_invalidation = serde_json::to_value(
            crate::model_settings_write::cache_invalidation_of(&view.connections),
        )
        .unwrap_or(Value::Null);
        Ok(json!({
            "connections": rows,
            "disabled": disabled.models,
            "disabledUnknown": disabled.unknown,
            "cacheInvalidation": cache_invalidation,
            "backgroundModels": serde_json::to_value(background).unwrap_or(Value::Null),
            "visionModels": vision_models,
            "catalog": {
                "providers": catalog.providers.len(),
                "models": model_count,
                "path": model::catalog::cache_path(&self.data_dir).display().to_string(),
            },
        }))
    }

    fn usage(&self, context: &ToolContext) -> Result<Value, ToolFailure> {
        let events = context.session_events();
        if events.is_empty() {
            return Err(ToolFailure::plain("拿不到这条对话的会话日志"));
        }
        let view = self.keyring()?.view();
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let current = crate::settings::current_selection(&self.data_dir, &events)
            .ok_or_else(|| ToolFailure::plain("这条对话还没有选过模型，也没有上次的选择可读"))?;
        let stats =
            crate::stats::session_stats(&events, &view.connections, &catalog, &current, 0, 0);
        Ok(json!({
            "turns": stats.turns,
            "steps": stats.steps,
            "inputTokens": stats.input_tokens,
            "outputTokens": stats.output_tokens,
            "cacheReadTokens": stats.cache_read_tokens,
            "cacheWriteTokens": stats.cache_write_tokens,
            "costUsd": stats.cost_usd,
            "unpriced": stats.unpriced,
            "connection": stats.connection,
            "model": stats.model,
        }))
    }
}

/// 产品信息和能力边界（A04）：编进二进制的常数，不读磁盘。
fn wait_action(kind: &str) -> (&'static str, &'static str) {
    match kind {
        "resume" | "confirm" => ("去看", "你"),
        "answer" => ("去答", "你"),
        "judge" => ("去判", "你"),
        "accept" => ("看交付记录", "你"),
        _ => ("查看", "你"),
    }
}

fn task_action(task: &TaskFact, group: &str) -> (&'static str, &'static str) {
    if group == "problems" {
        return ("让 Kind 补条件", "Kind");
    }
    if group == "advancing" {
        return ("ThinAgent 推进", "ThinAgent");
    }
    if task.after_waiting {
        ("等前置完成", "ThinAgent")
    } else if task.stage == "needs_conditions" {
        ("等 Kind 补条件", "Kind")
    } else {
        ("等排程", "排程")
    }
}

fn task_reason(task: &TaskFact) -> String {
    task.latest
        .as_ref()
        .and_then(|latest| {
            latest
                .question
                .clone()
                .or_else(|| Some(latest.summary.clone()))
        })
        .filter(|text| !text.trim().is_empty())
        .or_else(|| task.after_waiting.then(|| "等前置完成".to_owned()))
        .unwrap_or_else(|| task.stage.clone())
}

fn project_task(task: &TaskFact, group: &str) -> Value {
    let (action, owner) = task_action(task, group);
    let cancel = if task.cancelled_at.is_none() && task.stage != "closed" {
        json!("取消（Kind 出卡）")
    } else {
        Value::Null
    };
    json!({
        "id": task.id,
        "title": task.title,
        "stage": task.stage,
        "reason": task_reason(task),
        "also": [],
        "action": action,
        "actionOwner": owner,
        "cancel": cancel,
    })
}

fn project_wait(item: &WaitItem) -> Value {
    let (action, owner) = wait_action(&item.kind);
    let id = item
        .task_id
        .clone()
        .unwrap_or_else(|| format!("{}:{}:{}", item.kind, item.title, item.at));
    json!({
        "id": id,
        "taskId": item.task_id,
        "appointmentId": item.appointment_id,
        "title": item.title,
        "stage": item.stage,
        "reason": item.body,
        "need": item.need,
        "also": item.also,
        "action": action,
        "actionOwner": owner,
        "cancel": "取消（Kind 出卡）",
    })
}

fn week_start_ms(now_ms: i64) -> i64 {
    let Some(now) = Local.timestamp_millis_opt(now_ms).single() else {
        return now_ms;
    };
    let date = now.date_naive();
    let monday = date - chrono::Duration::days(i64::from(date.weekday().num_days_from_monday()));
    Local
        .from_local_datetime(&monday.and_hms_opt(0, 0, 0).expect("midnight is valid"))
        .single()
        .map(|at| at.timestamp_millis())
        .unwrap_or(now_ms)
}

/// T077.1 F2：逐条照抄 web/src/pages/work/workModel.ts 的 columnOf 顺序：
/// 已关闭 → 等你 → 排队 → 在做 → 门已判 → 其余等你。
fn column_of(
    id: &str,
    stage: &str,
    gate: bool,
    wait_task_ids: &std::collections::HashSet<&str>,
) -> &'static str {
    if stage == "closed" {
        return "done";
    }
    if wait_task_ids.contains(id) {
        return "wait";
    }
    if stage == "needs_conditions" || stage == "pending" {
        return "queue";
    }
    if stage == "running" || stage == "ready_for_review" {
        return "doing";
    }
    if gate && stage == "requirement_met" {
        return "doing";
    }
    "wait"
}

fn done_this_week(
    stage: &str,
    gate: bool,
    cancelled_at: Option<i64>,
    closed_at: Option<i64>,
    week_start: i64,
) -> bool {
    stage == "closed"
        && !gate
        && cancelled_at.is_none()
        && closed_at.is_some_and(|at| at >= week_start)
}

fn project_work(response: &WorkResponse, now_ms: i64) -> Value {
    let wait_ids: std::collections::HashSet<&str> = response
        .wait
        .iter()
        .filter_map(|item| item.task_id.as_deref())
        .collect();
    let by_id: std::collections::HashMap<&str, &TaskFact> = response
        .tasks
        .iter()
        .map(|task| (task.id.as_str(), task))
        .collect();
    let mut problems = Vec::new();
    let mut advancing = Vec::new();
    let week_start = week_start_ms(now_ms);
    for task in &response.tasks {
        // G1：分组逐条照 web workModel.ts 的 columnOf / problemsOf / advancingOf。
        match column_of(task.id.as_str(), &task.stage, task.gate, &wait_ids) {
            "queue" => {
                if task.stage == "needs_conditions" && !task.after_waiting {
                    problems.push(project_task(task, "problems"));
                }
            }
            "doing" => advancing.push(project_task(task, "advancing")),
            _ => {}
        }
    }
    let done: Vec<&TaskFact> = response
        .tasks
        .iter()
        .filter(|task| {
            done_this_week(
                &task.stage,
                task.gate,
                task.cancelled_at,
                task.closed_at,
                week_start,
            )
        })
        .collect();
    let task_columns = {
        let mut groups = serde_json::Map::new();
        for id in ["wait", "queue", "doing", "done"] {
            groups.insert(id.to_owned(), json!([]));
        }
        for task in &response.tasks {
            let column = column_of(task.id.as_str(), &task.stage, task.gate, &wait_ids);
            groups[column].as_array_mut().unwrap().push(json!(task.id));
        }
        Value::Object(groups)
    };
    // J3：queue 就是 columns.queue，个数取列表长度；出了问题但仍在队列里的任务两边都在。
    let queue: Vec<Value> = task_columns["queue"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|id| by_id.get(id).map(|task| project_task(task, "queue")))
        .collect();
    json!({
        "generatedAt": response.generated_at,
        "counts": {
            "wait": response.wait.len(),
            "problems": problems.len(),
            "advancing": advancing.len(),
            "queue": queue.len(),
            "doneThisWeek": done.len(),
        },
        "wait": response.wait.iter().map(project_wait).collect::<Vec<_>>(),
        "controls": &response.controls,
        "rootCancellations": &response.root_cancellations,
        "problems": problems,
        "advancing": advancing,
        "queue": queue,
        "columns": task_columns,
        "doneThisWeek": {
            "count": done.len(),
            "titles": done.iter().map(|task| task.title.clone()).collect::<Vec<_>>(),
        },
    })
}

/// 「谁在用」的 Kind 读法：和 skill-read 的 usedBy 同一份形状（camelCase）。
fn used_by_json(used: &crate::protocol::SkillUsedByView) -> Value {
    serde_json::to_value(used).unwrap_or(Value::Null)
}

fn skill_when(origin: &skillstore::Origin) -> String {
    if let Some(when) = origin.when_text.as_deref()
        && !when.trim().is_empty()
    {
        return when.to_owned();
    }
    let entry = origin.entry_file.as_deref().unwrap_or("SKILL.md");
    let Ok(raw) = std::fs::read_to_string(origin.content_path.join(entry)) else {
        return String::new();
    };
    tools::parse_skill_frontmatter(&raw)
        .map(|frontmatter| frontmatter.description)
        .unwrap_or_default()
}

fn tool_can(tool: &str) -> &'static str {
    match tool {
        "read" => "读文件内容。",
        "glob" => "按路径模式找文件。",
        "grep" => "按内容搜文件。",
        "skill" => "加载技能说明再照做。",
        "todo_write" => "给这一轮列待办。",
        "ask_user_question" => "问你问题。",
        "canvas" => "把代码/文档/网页画成可看的画布。",
        "aios_query" => "读 AIOS 自己的设置、连接、模型、用量、工作页、技能和日历。",
        "propose_action" => "出确认卡；改设置、建项目、派任务图都等你在卡上点。",
        "compact_thread" => {
            "用户说「现在压缩」时出一张压缩卡；你点了才压，和圆环里的压缩同一条路。"
        }
        "skill_upstream_check" => "按你的要求现在去 GitHub 查技能有没有新版（没有定时器）。",
        "skill_merge_resolve" => "读新版合并的冲突区间；回填写入要你在卡上点确认。",
        "project_create" => "用户直接说要建项目时，当场建并回执。",
        "web_search" => "搜网页（要你在设置页存 Exa key）。",
        "web_fetch" => "读网页链接（要你在设置页存 Exa key）。",
        "memory_remember" => "在你明确说了以后，记一条长期记忆。",
        "memory_note" => "记一条自己的笔记。",
        "memory_about_draft" => "起草「关于你」的更新，等你确认。",
        "memory_search" => "搜记忆、日记和 Kind 对话。",
        "memory_read" => "读一条记忆或日记。",
        "memory_diary" => "追加一行日记。",
        "memory_dream_now" => "整理一次记忆（做梦）。",
        "memory_undo_dream" => "撤销上一次整理。",
        "memory_delete_note" => "用户明确说删时删一条笔记。",
        "kind_react" => "先给用户本轮消息回一个表情（最多一个）。",
        "kind_say" => "最后把回答分成 2 条以上发；成功后这一轮结束。",
        "task_accept" => "派一个任务或一张任务图，交给 ThinAgent。",
        "task_status" => "读一个任务的状态和最近报告。",
        "task_delivery" => "读任务的交付记录和结果卡。",
        "task_stop" => "停掉任务正在跑的这一轮（不是取消任务）。",
        "task_update" => "改未完成任务的写入范围或要求。",
        "task_graph_propose" => "提议一张任务图，用户确认后才派。",
        "task_continue" => "让被卡住/被停的任务在原会话接着做。",
        "gate_check_again" => "重跑程序门检查。",
        "gate_checks_rewrite" => "按用户要求改一版里程碑检查（记理由、旧版留着）。",
        "appointment_cancel" => "取消一条日历约定。",
        _ => "做这件事。",
    }
}

/// T077.1 F1：product 的「能做」跟着装配实际开出的完整 Kind 名单逐行生成。
fn product(tools: &[String]) -> Value {
    let can: Vec<String> = tools
        .iter()
        .map(|tool| format!("{tool}：{}", tool_can(tool)))
        .collect();
    json!({
        "product": "AIOS",
        "about": "面向个人的桌面智能体工作台：把模型、工具和个人上下文组织成可执行的任务流。",
        "can": can,
        "cannot": [
            "建连接、填 key 或换/回显 key：key 值只在设置页由你亲手填，Kind 的工具参数和回复里都不出现。",
            "现拉厂商的模型列表、现测连接：那是设置页上的按钮。",
            "绕过确认卡改设置、派任务、接受结果或替你做判断：这些都要你在卡上点。"
        ]
    })
}

impl Tool for QueryTool {
    fn name(&self) -> &str {
        "aios_query"
    }

    fn description(&self) -> &str {
        "Read AIOS's own current settings, connections, models, this conversation's usage, skills, or what AIOS can and cannot do. Read-only: it never changes anything and never returns API keys."
    }

    fn parameters(&self) -> &Value {
        &self.parameters
    }

    fn condition(&self) -> ToolCondition {
        ToolCondition::AfterSkill(vec![
            "aios-guide".to_owned(),
            "aios-settings".to_owned(),
            "aios-calendar".to_owned(),
            "aios-team".to_owned(),
        ])
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let (topic, project_id) = match parse_topic(&call.arguments) {
                Ok(parsed) => parsed,
                Err(failure) => return ToolResult::error(call.id, failure),
            };
            match self.read(topic, project_id.as_deref(), context) {
                Ok(value) => ToolResult::success(
                    call.id,
                    serde_json::to_string_pretty(&value)
                        .unwrap_or_else(|error| format!("查询结果没法序列化成 JSON：{error}")),
                ),
                Err(failure) => ToolResult::error(call.id, failure),
            }
        })
    }
}

fn parse_topic(arguments: &str) -> Result<(Topic, Option<String>), ToolFailure> {
    let args: Value = serde_json::from_str(arguments)
        .map_err(|error| ToolFailure::plain(format!("arguments must be a JSON object: {error}")))?;
    let name = args
        .get("topic")
        .and_then(Value::as_str)
        .ok_or_else(|| ToolFailure::plain("invalid topic: expected a non-empty string"))?;
    let topic = Topic::parse(name).ok_or_else(|| {
        ToolFailure::plain(format!(
            "invalid topic {name:?}: expected settings, connections, models, usage, product, calendar, work, project, skill or team"
        ))
    })?;
    let id = args.get("id").and_then(Value::as_str).map(str::to_owned);
    Ok((topic, id))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::work::WaitItem;

    /// 构造与根会话同一份的 TaskRuntime；工作主题只走它的公共装配。
    fn runtime_for(data: &Path) -> Arc<crate::executor::TaskRuntime> {
        let options = crate::root::RootSessionOptions {
            data_dir: data.to_path_buf(),
            cwd: data.to_path_buf(),
            model: model::DeepSeekConfig {
                provider: "deepseek".to_owned(),
                base_url: "http://127.0.0.1:1".to_owned(),
                model: "deepseek-flash".to_owned(),
                max_tokens: 2048,
                context_window: model::DEFAULT_CONTEXT_WINDOW,
                effort: model::Effort::new("high"),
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
            projects: None,
            task_runtime: None,
        };
        Arc::new(
            crate::executor::TaskRuntime::new(
                &options,
                Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
                Arc::new(std::sync::Mutex::new(None)),
                Weak::new(),
                None,
            )
            .unwrap(),
        )
    }

    fn query_tool(data: &Path) -> (Arc<crate::executor::TaskRuntime>, QueryTool) {
        let runtime = runtime_for(data);
        let tool = QueryTool::new(
            data,
            None,
            Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        )
        .with_task_runtime(Some(Arc::downgrade(&runtime)));
        (runtime, tool)
    }

    #[test]
    fn product_can_has_exactly_one_line_per_complete_kind_tool() {
        let full = crate::root::kind_tool_names(true);
        let body = product(&full);
        let can = body["can"].as_array().expect("can 数组");
        let names: Vec<&str> = can
            .iter()
            .filter_map(Value::as_str)
            .map(|line| line.split('：').next().unwrap_or(""))
            .collect();
        assert_eq!(names.len(), full.len(), "每个 Kind 工具一行");
        for tool in &full {
            assert!(names.contains(&tool.as_str()), "工具面漏了 {tool}");
            assert!(
                can.iter().any(|line| {
                    line.as_str()
                        .is_some_and(|text| text.starts_with(&(tool.clone() + "：")))
                }),
                "工具面缺一行 {tool}"
            );
        }
        for name in names {
            assert!(full.iter().any(|tool| tool == name), "名单外工具 {name}");
        }
        for task_tool in [
            "task_accept",
            "task_status",
            "task_delivery",
            "task_stop",
            "task_update",
            "task_graph_propose",
            "task_continue",
            "gate_check_again",
            "appointment_cancel",
        ] {
            assert!(
                full.iter().any(|tool| tool == task_tool),
                "缺任务工具 {task_tool}"
            );
        }
        let base = product(&crate::root::kind_tool_names(false));
        assert!(
            !base["can"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .any(|line| line.starts_with("task_accept：")),
            "没任务运行时不能列任务工具"
        );
        let cannot = body["cannot"].as_array().expect("cannot 数组");
        assert_eq!(cannot.len(), 3, "不能只留永远成立的三条");
        let text = serde_json::to_string(cannot).unwrap();
        assert!(text.contains("建连接"));
        assert!(text.contains("填 key"));
        assert!(text.contains("绕过确认卡"));
    }

    fn wait(kind: &str, task: &str, title: &str) -> WaitItem {
        WaitItem {
            kind: kind.to_owned(),
            task_id: Some(task.to_owned()),
            title: title.to_owned(),
            stage: Some("ready_for_review".to_owned()),
            need: "要你".to_owned(),
            body: "原因原文".to_owned(),
            at: 1_700_000_000_000,
            turn: None,
            also: Vec::new(),
            pick: None,
            write: None,
            version: None,
            appointment_id: None,
        }
    }

    #[test]
    fn work_columns_follow_the_shared_web_grouping_fixture() {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../../web/src/pages/work/work-grouping.fixture.json"
        ))
        .unwrap();
        let wait_ids: std::collections::HashSet<&str> = fixture["waitTaskIds"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .collect();
        let mut groups = serde_json::Map::new();
        for id in ["wait", "queue", "doing", "done"] {
            groups.insert(id.to_owned(), json!([]));
        }
        for task in fixture["tasks"].as_array().unwrap() {
            let id = task["id"].as_str().unwrap();
            let stage = task["stage"].as_str().unwrap();
            let gate = task["gate"].as_bool().unwrap();
            let column = column_of(id, stage, gate, &wait_ids);
            groups[column].as_array_mut().unwrap().push(json!(id));
        }
        for key in ["wait", "queue", "doing", "done"] {
            assert_eq!(
                Value::Object(groups.clone())[key],
                fixture["groups"][key],
                "组 {key} 与页面夹具不一致"
            );
        }
        // 不自己复写过滤条件：拿同一份夹具跑产品投影，取 problems 的 id 比。
        let tasks: Vec<TaskFact> = fixture["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .map(|task| {
                let mut fact = task_fact(
                    task["id"].as_str().unwrap(),
                    task["stage"].as_str().unwrap(),
                    task["afterWaiting"].as_bool() == Some(true),
                );
                fact.gate = task["gate"].as_bool().unwrap();
                fact.closed_at = task["closedAt"].as_i64();
                fact.cancelled_at = task["cancelledAt"].as_i64();
                fact
            })
            .collect();
        let waits: Vec<WaitItem> = fixture["waitTaskIds"]
            .as_array()
            .unwrap()
            .iter()
            .map(|id| {
                serde_json::from_value(json!({
                    "kind": "accept",
                    "taskId": id.as_str().unwrap(),
                    "title": id.as_str().unwrap(),
                    "need": "等你",
                    "body": "夹具",
                    "at": 0,
                }))
                .unwrap()
            })
            .collect();
        let response = WorkResponse {
            generated_at: fixture["now"].as_i64().unwrap(),
            tasks,
            wait: waits,
            graphs: Vec::new(),
            controls: Vec::new(),
            root_cancellations: Vec::new(),
        };
        let projected = project_work(&response, response.generated_at);
        let problems: Vec<&str> = projected["problems"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|item| item["id"].as_str())
            .collect();
        assert_eq!(
            json!(problems),
            fixture["problems"],
            "出了问题的任务两边都在"
        );
        let now = fixture["now"].as_i64().unwrap();
        let week_start = week_start_ms(now);
        let done: Vec<&str> = fixture["tasks"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|task| {
                done_this_week(
                    task["stage"].as_str().unwrap(),
                    task["gate"].as_bool().unwrap(),
                    task["cancelledAt"].as_i64(),
                    task["closedAt"].as_i64(),
                    week_start,
                )
            })
            .map(|task| task["id"].as_str().unwrap())
            .collect();
        assert_eq!(
            json!(done),
            fixture["doneThisWeek"],
            "本周完成与页面夹具不一致"
        );
    }

    #[test]
    fn work_topic_merges_calendar_pause_wait_like_page_snapshot() {
        use std::sync::Arc;

        let data = tempfile::tempdir().unwrap();
        let now = 1_700_000_000_000_i64;
        let calendar = calendar::CalendarStore::open(data.path().join("calendar.sqlite")).unwrap();
        let appointment = calendar
            .create_appointment(calendar::NewAppointment {
                title: "循环约定".to_owned(),
                condition: "列给我".to_owned(),
                schedule: calendar::Schedule {
                    rule: "FREQ=DAILY".to_owned(),
                    timezone: "Asia/Shanghai".to_owned(),
                    start_at: now,
                },
                binding: calendar::Binding::Task("task-cycle".to_owned()),
                model: None,
                watch: None,
                cycle: Some(calendar::CycleSpec {
                    task_id: "task-cycle".to_owned(),
                    max_rounds: None,
                }),
                duration_minutes: None,
            })
            .unwrap();
        let paused = calendar
            .pause_with_reason(&appointment.id, "等你确认下一轮")
            .unwrap();
        let (runtime, tool) = query_tool(data.path());
        let page = runtime.work_snapshot(&[], &[]).unwrap();
        assert_eq!(page.wait.len(), 1, "同一装配会合并日历暂停项");

        let context = ToolContext::with_session(
            data.path(),
            Arc::new(tools::ToolSessionState::new(data.path(), "test")),
        );
        let projected = tool.work(&context).unwrap();
        assert_eq!(projected["counts"]["wait"], page.wait.len());
        assert_eq!(projected["wait"][0]["appointmentId"], paused.id);
        assert!(
            projected["wait"][0]["reason"]
                .as_str()
                .is_some_and(|reason| reason.contains("等你确认下一轮"))
        );
    }

    #[test]
    fn work_without_runtime_reports_error_instead_of_healthy_empty_snapshot() {
        let data = tempfile::tempdir().unwrap();
        let tool = QueryTool::new(
            data.path(),
            None,
            Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        );
        let context = ToolContext::with_session(
            data.path(),
            Arc::new(tools::ToolSessionState::new(data.path(), "test")),
        );
        let failure = tool.work(&context).expect_err("无运行时要报错");
        assert!(
            failure.message.contains("任务运行时不可用"),
            "不能回健康空：{failure:?}"
        );
    }

    #[test]
    fn work_projection_keeps_page_wait_count_and_no_cancel_or_graph_edges() {
        let response = WorkResponse {
            generated_at: 1_700_000_000_000,
            tasks: Vec::new(),
            wait: vec![
                wait("accept", "task-a", "任务甲"),
                wait("confirm", "task-b", "任务乙"),
            ],
            graphs: Vec::new(),
            controls: Vec::new(),
            root_cancellations: Vec::new(),
        };
        let projected = project_work(&response, response.generated_at);
        assert_eq!(projected["counts"]["wait"], 2);
        assert_eq!(projected["wait"].as_array().unwrap().len(), 2);
        let text = projected.to_string();
        assert!(!text.contains("edges"));
        assert!(!text.contains("edges"));
        assert!(!text.contains("payload"));
        assert!(text.contains("任务甲"));
        assert!(text.contains("原因原文"));
        assert!(text.contains("actionOwner"));
    }

    fn task_fact(id: &str, stage: &str, after_waiting: bool) -> TaskFact {
        serde_json::from_value(json!({
            "id": id,
            "title": id,
            "stage": stage,
            "version": 1,
            "attempts": 0,
            "createdAt": 1_699_000_000_000_i64,
            "running": false,
            "gate": false,
            "after": [],
            "afterWaiting": after_waiting,
        }))
        .unwrap()
    }

    #[test]
    fn projection_queue_is_the_column_including_problem_tasks() {
        let response = WorkResponse {
            generated_at: 1_700_000_000_000,
            tasks: vec![
                task_fact("problem-1", "needs_conditions", false),
                task_fact("queue-1", "pending", false),
            ],
            wait: Vec::new(),
            graphs: Vec::new(),
            controls: Vec::new(),
            root_cancellations: Vec::new(),
        };
        let projected = project_work(&response, response.generated_at);
        let ids = |key: &str| -> Vec<String> {
            projected[key]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|item| item["id"].as_str().map(str::to_owned))
                .collect()
        };
        assert_eq!(ids("problems"), vec!["problem-1"]);
        assert_eq!(ids("queue"), vec!["problem-1", "queue-1"]);
        assert_eq!(projected["counts"]["queue"], 2);
        assert_eq!(projected["columns"]["queue"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn skill_topic_reads_the_same_store_as_the_ability_page() {
        use std::sync::Arc;
        let data = tempfile::tempdir().unwrap();
        let skill = data.path().join("skills/demo");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\nname: demo\ndescription: 演示\n---\n\n# Demo\n",
        )
        .unwrap();
        std::fs::write(skill.join("notes.md"), "notes\n").unwrap();
        // 同一份「谁在用」：一个角色当前版配着 demo，一张流程当前版的一步也配着 demo。
        let team_store = team::RoleStore::open(data.path().join(team::TEAM_DB_FILE)).unwrap();
        team_store
            .onboard(
                "req-skill-query-role",
                team::NewRole {
                    project_id: None,
                    profile: team::RoleProfile {
                        name: "小禾".to_owned(),
                        color: String::new(),
                        summary: "核对资料".to_owned(),
                        responsible: "负责核对".to_owned(),
                        how: "先找一手来源".to_owned(),
                        self_check: "每条有出处".to_owned(),
                        not_do: "不编造".to_owned(),
                        skills: vec!["demo".to_owned()],
                        model: None,
                        write_files: false,
                        run_commands: false,
                        knowledge: Vec::new(),
                        experience: Vec::new(),
                    },
                    reason: "招一个核对资料的人".to_owned(),
                },
                1_000,
            )
            .unwrap();
        let flow_store = flows::FlowStore::open(data.path().join(flows::FLOWS_DB_FILE)).unwrap();
        let graph: flows::FlowGraph = serde_json::from_value(serde_json::json!({
            "nodes": [
                {"id": "start", "kind": "start", "name": "起点", "start": "manual", "goal": "核对", "goalBy": "kind"},
                {"id": "a", "kind": "station", "name": "收集", "skills": ["demo"]},
                {"id": "end", "kind": "end", "name": "终点", "result": [{"name": "结论"}]}
            ],
            "edges": [
                {"id": "e1", "source": "start", "target": "a"},
                {"id": "e2", "source": "a", "target": "end"}
            ]
        }))
        .unwrap();
        flow_store
            .create(
                "req-skill-query-flow",
                flows::NewFlow {
                    name: "定价流程".to_owned(),
                    source_kind: flows::FlowSourceKind::User,
                    source: "你建的".to_owned(),
                    graph,
                },
                1_000,
            )
            .unwrap();

        let tool = QueryTool::new(
            data.path(),
            None,
            std::sync::Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        );
        let context = ToolContext::with_session(
            data.path(),
            Arc::new(tools::ToolSessionState::new(data.path(), "test")),
        );
        let list = tool.skill(None).unwrap();
        let rows = list["skills"].as_array().unwrap();
        let demo = rows
            .iter()
            .find(|row| row["id"] == "demo")
            .expect("列表里有 demo");
        assert_eq!(demo["when"], "演示");
        assert_eq!(demo["usedBy"]["roles"][0]["roleName"], "小禾");
        assert_eq!(demo["usedBy"]["steps"][0]["flowName"], "定价流程");
        assert_eq!(demo["usedBy"]["steps"][0]["stepName"], "收集");
        let one = tool.skill(Some("demo")).unwrap();
        assert_eq!(one["id"], "demo");
        assert_eq!(one["files"], 2);
        assert_eq!(one["stats"]["copies"], 0);
        assert!(one["acts"].as_array().unwrap().is_empty());
        assert!(one["upstream"].is_null());
        assert_eq!(
            one["usedBy"], demo["usedBy"],
            "Kind 读的「谁在用」和列表同一份"
        );
    }

    #[test]
    fn flow_topic_reads_the_same_store_as_the_flow_page() {
        let data = tempfile::tempdir().unwrap();
        let store = flows::FlowStore::open(data.path().join(flows::FLOWS_DB_FILE)).unwrap();
        let mut graph = flows::starter_graph();
        let start = graph
            .nodes
            .iter_mut()
            .find(|node| node.id == "start")
            .unwrap();
        start.start = Some(flows::FlowStartMode::Cron);
        start.schedule = Some(
            serde_json::from_value(serde_json::json!({
                "freq": "day", "time": "09:00", "tz": "Asia/Shanghai"
            }))
            .unwrap(),
        );
        let receipt = store
            .create(
                "req-flow-query",
                flows::NewFlow {
                    name: "核对定价".to_owned(),
                    source_kind: flows::FlowSourceKind::User,
                    source: "你建的".to_owned(),
                    graph,
                },
                1_000,
            )
            .unwrap();
        let tool = QueryTool::new(
            data.path(),
            None,
            std::sync::Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        );
        let list = tool.flow(None).unwrap();
        let rows = list["flows"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "核对定价");
        assert_eq!(rows[0]["version"], 1);
        let one = tool.flow(Some(&receipt.flow_id)).unwrap();
        assert_eq!(one["flow"]["id"], receipt.flow_id);
        assert_eq!(one["flow"]["values"].as_array().unwrap().len(), 1);
        assert!(
            one["flow"]["checks"]["errors"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let runs = one["flow"]["nextRuns"]["start"]["runs"]
            .as_array()
            .expect("Kind 读流程要带「接下来 5 次」");
        assert_eq!(runs.len(), flows::NEXT_RUNS);
        assert!(
            runs.iter()
                .all(|run| run["text"].as_str().unwrap_or_default().contains("09:00"))
        );
    }

    #[test]
    fn flow_topic_keeps_healthy_empty_task_store_readable() {
        let data = tempfile::tempdir().unwrap();
        let store = flows::FlowStore::open(data.path().join(flows::FLOWS_DB_FILE)).unwrap();
        store
            .create(
                "req-flow-empty",
                flows::NewFlow {
                    name: "空库流程".to_owned(),
                    source_kind: flows::FlowSourceKind::User,
                    source: "你建的".to_owned(),
                    graph: flows::starter_graph(),
                },
                1_000,
            )
            .unwrap();
        let _tasks = tasks::Store::open(data.path().join(crate::TASKS_DB_FILE)).unwrap();
        let tool = QueryTool::new(
            data.path(),
            None,
            std::sync::Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        );
        let list = tool.flow(None).unwrap();
        assert_eq!(list["flows"].as_array().unwrap().len(), 1);
    }

    #[test]
    fn flow_topic_reports_task_store_decode_failure() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join(crate::TASKS_DB_FILE);
        let store = tasks::Store::open(&path).unwrap();
        drop(store);
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO task (id, value) VALUES (?1, ?2)",
            rusqlite::params!["broken-task", "{not-json"],
        )
        .unwrap();
        drop(conn);
        let tool = QueryTool::new(
            data.path(),
            None,
            std::sync::Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        );
        let error = tool
            .flow(None)
            .expect_err("已有任务库解码失败时不能回空流程");
        assert!(
            error.message.contains("流程关联任务读不出来"),
            "{}",
            error.message
        );
    }

    #[test]
    fn team_topic_reads_the_same_store_as_the_team_page() {
        let data = tempfile::tempdir().unwrap();
        let store = team::RoleStore::open(data.path().join(team::TEAM_DB_FILE)).unwrap();
        let receipt = store
            .onboard(
                "req-team-query",
                team::NewRole {
                    project_id: None,
                    profile: team::RoleProfile {
                        name: "小禾".to_owned(),
                        color: String::new(),
                        summary: "核对资料".to_owned(),
                        responsible: "负责核对".to_owned(),
                        how: "先找一手来源".to_owned(),
                        self_check: "每条有出处".to_owned(),
                        not_do: "不编造".to_owned(),
                        skills: vec!["web".to_owned()],
                        model: None,
                        write_files: false,
                        run_commands: false,
                        knowledge: Vec::new(),
                        experience: Vec::new(),
                    },
                    reason: "招一个核对资料的人".to_owned(),
                },
                1_000,
            )
            .unwrap();
        let tool = QueryTool::new(
            data.path(),
            None,
            std::sync::Arc::new(crate::model_settings_cache::ModelSettingsCache::new()),
        );
        let list = tool.team(None).unwrap();
        let rows = list["people"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["name"], "小禾");
        assert_eq!(rows[0]["currentVersion"], 1);
        let one = tool.team(Some(&receipt.role_id)).unwrap();
        assert_eq!(one["role"]["id"], receipt.role_id);
        assert_eq!(
            one["role"]["versions"][0]["change"]["decidedBy"],
            "onboarding"
        );
        assert_eq!(one["role"]["versions"][0]["schemaVersion"], 1);
    }
}
