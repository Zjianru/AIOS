//! 服务端动作登记：确认卡背后能做的事由这里登记，卡片和提议工具只认登记表。
//!
//! 每个动作说清四件事：名字、属于哪个 skill、details 的校验与当前事实（describe）、
//! 点确认之前核对事实还成不成立（reconcile）、以及真正执行（act）。具体域的动作只加
//! 登记，不碰卡片和提议工具的代码。

mod appointments;
mod calendar_actions;
mod cancel_tasks;
mod confirm_write_scope;
mod create_project;
mod flow_actions;
mod install_package;
mod mask;
mod memory_actions;
mod model_actions;

pub use model_actions::CatalogRefreshAction;
mod plugin_set;
mod project_actions;
mod resume_task;
mod select_model;
mod set_paused;
mod settings_actions;
mod share_actions;
mod skill_actions;
mod start_task_graph;
mod start_task_graph_without_gates;
mod task_actions;
mod task_capability;
mod team_actions;
mod update_gate_commands;
mod update_task_requirement;

use std::collections::BTreeMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::root_lifecycle::RootHost;

/// 事实行：一行「名称：值」，由服务端按当前状态填，模型给不了。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CardFact {
    pub name: String,
    pub value: String,
}

/// 动作读当前状态时能看到的只读面：设置、连接和这条对话的日志。
pub struct ActionEnv<'a> {
    pub data_dir: &'a Path,
    pub identity: Option<&'a Path>,
    pub events: &'a [session::Event],
    /// 发起这次操作/卡片的会话 id；日历条件等要和用户原话对时用。
    pub conversation: Option<&'a str>,
}

/// 执行结果：给用户看的一句结果，加上落进 card/decision 的数据。
#[derive(Debug, Clone, PartialEq)]
pub struct ActionOutcome {
    pub summary: String,
    pub data: serde_json::Value,
}

/// 动作执行的异步返回（dyn 兼容；不用 async-trait）。
pub type ActionFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// 一个登记的动作。
pub trait ActionKind: Send + Sync {
    /// details 里的 action 值；也是登记表的键。
    fn name(&self) -> &str;

    /// 提议这个动作的 skill：本轮加载过它，动作才能用。
    fn skill(&self) -> &str;

    /// 校验并规范化 details；不合法时返回给模型看的原因。
    fn details(&self, raw: &serde_json::Value) -> Result<serde_json::Value, String>;

    /// 提议时在 details 上补卡片需要的当前事实（比如逐项 expected），卡片打开后
    /// details 不再重算这些值；点卡时才能拿它和现在比出「已经变了」。默认同 details。
    fn prepare(
        &self,
        raw: &serde_json::Value,
        _env: &ActionEnv<'_>,
    ) -> Result<serde_json::Value, String> {
        self.details(raw)
    }

    /// 读当前状态，给出这一项的事实行。做不到时（模型不存在、已经是要改成的样子）
    /// 返回原因，这次提议就被拒绝。
    fn describe(
        &self,
        details: &serde_json::Value,
        env: &ActionEnv<'_>,
    ) -> Result<Vec<CardFact>, String>;

    /// 点确认之前核事实还成不成立。默认重算 describe，和提议时的事实逐行比。
    fn reconcile(
        &self,
        details: &serde_json::Value,
        facts: &[CardFact],
        env: &ActionEnv<'_>,
    ) -> Result<(), String> {
        let current = self.describe(details, env)?;
        if current == facts {
            Ok(())
        } else {
            Err("卡片上的之前和之后已经变了".to_owned())
        }
    }

    /// 走正式的内部操作；失败返回原因（记 failed 回执，不再执行）。
    fn act<'a>(
        &'a self,
        details: &'a serde_json::Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>>;
}

/// 动作登记表：按名字查；skill 名单给提议工具的开出条件用。
#[derive(Default, Clone)]
pub struct ActionRegistry {
    kinds: BTreeMap<String, Arc<dyn ActionKind>>,
}

impl ActionRegistry {
    pub fn empty() -> Self {
        Self::default()
    }

    /// 产品设置域的动作。数据目录和钥匙位置在这里带上，动作每次自己读当前状态。
    pub fn settings(data_dir: PathBuf, identity: Option<PathBuf>) -> Self {
        let mut registry = Self::empty();
        registry.register(Arc::new(select_model::SelectModelAction::new(
            data_dir.clone(),
            identity.clone(),
        )));
        registry.register(Arc::new(mask::MaskAction::mask(
            data_dir.clone(),
            identity.clone(),
        )));
        registry.register(Arc::new(mask::MaskAction::unmask(
            data_dir.clone(),
            identity.clone(),
        )));
        registry.register(Arc::new(set_paused::SetPausedAction::new(data_dir.clone())));
        registry.register(Arc::new(plugin_set::SetPluginAction::new(data_dir.clone())));
        registry.register(Arc::new(cancel_tasks::CancelTasksAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(resume_task::ResumeTaskAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(confirm_write_scope::ConfirmWriteScopeAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(start_task_graph::StartTaskGraphAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(
            start_task_graph_without_gates::StartTaskGraphWithoutGatesAction::new(data_dir.clone()),
        ));
        registry.register(Arc::new(
            update_task_requirement::UpdateTaskRequirementAction::new(data_dir.clone()),
        ));
        registry.register(Arc::new(
            update_gate_commands::UpdateGateCommandsAction::new(data_dir.clone()),
        ));
        registry.register(Arc::new(create_project::CreateProjectAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(team_actions::TeamOnboardAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(team_actions::TeamProbationAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(team_actions::TeamOnboardDraftAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(team_actions::TeamDiscardAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(team_actions::TeamReviseAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(team_actions::TeamSetStatusAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(flow_actions::FlowCreateAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(flow_actions::FlowSaveAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(flow_actions::FlowArchiveAction::new(
            data_dir.clone(),
            true,
        )));
        registry.register(Arc::new(flow_actions::FlowArchiveAction::new(
            data_dir.clone(),
            false,
        )));
        registry.register(Arc::new(flow_actions::FlowReplaceRoleAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(flow_actions::FlowApplyFixesAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(share_actions::ShareExportAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(share_actions::ShareImportAction::new(
            data_dir.clone(),
            identity.clone(),
        )));
        registry.register(Arc::new(share_actions::ShareDeleteAction::new(
            data_dir.clone(),
            identity.clone(),
        )));
        registry.register(Arc::new(install_package::InstallPackageAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(install_package::UninstallPackageAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(task_actions::TaskInterruptAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(task_capability::AddTaskCapabilityAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(task_actions::TaskSetProjectAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(task_actions::AcceptDeliveriesAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(task_actions::GateJudgeAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(task_actions::TaskRedLinesAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(project_actions::ProjectUpdateAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(calendar_actions::AppointmentAction::pause(
            data_dir.clone(),
        )));
        registry.register(Arc::new(calendar_actions::AppointmentAction::resume(
            data_dir.clone(),
        )));
        registry.register(Arc::new(calendar_actions::AppointmentAction::run_now(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::delete(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::forget(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::restore(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::correct(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::pin(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::dream_settings(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::permit(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::resolve_replace(
            data_dir.clone(),
        )));
        registry.register(Arc::new(memory_actions::MemoryAction::resolve_about_draft(
            data_dir.clone(),
        )));
        for action in model_actions::actions() {
            registry.register(action);
        }
        registry.register(Arc::new(settings_actions::SettingsUpdateAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(skill_actions::SkillCopyChangeAction));
        registry.register(Arc::new(skill_actions::SkillCopyPinAction));
        registry.register(Arc::new(skill_actions::SkillMergeResolveAction));
        registry.register(Arc::new(settings_actions::WebSearchUpdateAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(settings_actions::RuleUpdateAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(settings_actions::NotificationUpdateAction::new(
            data_dir.clone(),
        )));
        registry.register(Arc::new(settings_actions::ConnectionAction::new(
            data_dir.clone(),
            identity.clone(),
            settings_actions::ConnectionKind::Update,
        )));
        registry.register(Arc::new(settings_actions::ConnectionAction::new(
            data_dir.clone(),
            identity.clone(),
            settings_actions::ConnectionKind::Delete,
        )));
        registry.register(Arc::new(settings_actions::ConnectionAction::new(
            data_dir.clone(),
            identity.clone(),
            settings_actions::ConnectionKind::Revoke,
        )));
        registry.register(Arc::new(settings_actions::KeyringAction::new(
            data_dir.clone(),
            identity.clone(),
        )));
        registry.register(Arc::new(settings_actions::ExaKeyDeleteAction::new(
            data_dir.clone(),
            identity,
        )));
        registry.register(Arc::new(appointments::CreateAppointmentAction));
        registry.register(Arc::new(appointments::UpdateAppointmentAction));
        registry.register(Arc::new(crate::compact_card::CompactThreadAction::new(
            data_dir.clone(),
        )));
        registry
    }

    /// 登记一个动作；同一个名字登记两次是装配错误。
    pub fn register(&mut self, kind: Arc<dyn ActionKind>) {
        let name = kind.name().to_owned();
        assert!(!self.kinds.contains_key(&name), "动作被重复登记：{name}");
        self.kinds.insert(name, kind);
    }

    pub fn get(&self, name: &str) -> Option<&Arc<dyn ActionKind>> {
        self.kinds.get(name)
    }

    /// 登记表里的动作名，升序（拒绝原因里列给模型看）。
    pub fn names(&self) -> Vec<String> {
        self.kinds.keys().cloned().collect()
    }

    /// 登记过的动作属于哪些 skill，升序去重。
    pub fn skills(&self) -> Vec<String> {
        let mut skills: Vec<String> = self
            .kinds
            .values()
            .map(|kind| kind.skill().to_owned())
            .collect();
        skills.sort();
        skills.dedup();
        skills
    }

    pub fn is_empty(&self) -> bool {
        self.kinds.is_empty()
    }
}
