//! skill 能力（T006.1c 目录；T006.11b 用户显式 /name 调用通道）。
//!
//! 行为照 DSH tool-skill：
//! - 目录：可用 skill 的 name + description 作为 source=skill-catalog 的 user 消息，有变化才追加；
//! - 用户显式 /name：只扫这一步 claim 到的 source=user 消息，空白边界的 /name 命中
//!  user-invocable skill 时注入全文（renderSkillContent，source=skill-invocation），
//!  放在目录之后（DSH：背景注入先、模型要执行的材料最后）；
//!  disable-model-invocation skill 是这条通道的专属入口，未知/不允许的名字保持普通文本。
//!
//! 手动 /compact 的 PreStep（trigger=Some(Manual)）跳过，避免手动压缩顺带注入。

use std::sync::{Arc, Mutex};

use crate::capabilities::{
    Capability, HookEvent, HookFuture, HookOutcome, HookPoint, PreStepPhase,
};
use crate::skill_catalog::SkillCatalogState;
use model::{ContentBlock, Message, MessageSource};
use session::EventKind;
use tools::{invoked_skill_names, load_user_invocable_skill_in_roots, render_skill_content};

pub(crate) struct SkillCapability {
    state: Arc<Mutex<SkillCatalogState>>,
    roots: Vec<std::path::PathBuf>,
    /// 程序自带的 skill 来源（排在用户根后面）。
    bundled: Vec<tools::BundledSkill>,
    /// 插件开关：Office skill 插件关着时整份不进目录。
    plugin_switches: tools::PluginSwitches,
    /// 每步求值的授权工具名单；None = 不按能力授权收紧。
    authorized_tools: Option<crate::AuthorizedTools>,
    /// T110.2：这一版角色配的 skill 名字；None = 不按名字收窄。
    filter: Option<Vec<String>>,
}

/// 装载带回来的两样：目录状态 + 用户根；自带的来源由调用方另存（能力不重复持有）。
type Loaded = (
    Arc<Mutex<SkillCatalogState>>,
    Vec<std::path::PathBuf>,
    Vec<tools::BundledSkill>,
    tools::PluginSwitches,
);

impl SkillCapability {
    /// T006.1e：从会话日志对账并装载 skill 目录状态（状态归能力）。
    pub(crate) fn load(
        store: &session::SessionStore,
        roots: Vec<std::path::PathBuf>,
        bundled: Vec<tools::BundledSkill>,
        plugin_switches: tools::PluginSwitches,
    ) -> Loaded {
        let mut state = SkillCatalogState::default();
        state.rehydrate(&store.derive_messages());
        (Arc::new(Mutex::new(state)), roots, bundled, plugin_switches)
    }

    pub(crate) fn new(
        (state, roots, bundled, plugin_switches): Loaded,
        authorized_tools: Option<crate::AuthorizedTools>,
        filter: Option<Vec<String>>,
    ) -> Self {
        Self {
            state,
            roots,
            bundled,
            plugin_switches,
            authorized_tools,
            filter,
        }
    }

    fn allowed(&self, name: &str) -> bool {
        self.filter
            .as_ref()
            .is_none_or(|names| names.iter().any(|item| item == name))
    }

    /// 能力授权允许出现的自带 skill；目录还要按凭证/插件把它们分成可用和缺项两种。
    fn authorized_bundled(&self) -> Vec<tools::BundledSkill> {
        let authorized = self.authorized_tools.as_ref().and_then(|source| source());
        self.bundled
            .iter()
            .copied()
            .filter(|skill| self.allowed(skill.name))
            .filter(|skill| {
                authorized
                    .as_ref()
                    .is_none_or(|names| skill.tools.iter().all(|tool| names.contains(*tool)))
            })
            .collect()
    }

    /// 现在能进目录、也能被显式加载的自带 skill：授权、凭证、插件三样都过。
    fn available_bundled(
        &self,
        tool_keys: &std::collections::BTreeSet<tools::ToolKey>,
    ) -> Vec<tools::BundledSkill> {
        self.authorized_bundled()
            .into_iter()
            .filter(|skill| skill.available(tool_keys, &self.plugin_switches))
            .collect()
    }
}

impl Capability for SkillCapability {
    fn name(&self) -> &'static str {
        "skill"
    }

    fn hooks(&self) -> &'static [HookPoint] {
        &[HookPoint::PreStep]
    }

    fn on_hook<'a>(&'a self, event: &'a HookEvent<'a>) -> HookFuture<'a> {
        Box::pin(async move {
            let HookEvent::PreStep {
                trigger,
                phase,
                messages,
                ..
            } = event
            else {
                return Ok(HookOutcome::Continue);
            };
            if trigger.is_some() {
                return Ok(HookOutcome::Continue);
            }
            let host = event.host();
            let tool_keys = host.tool_keys();
            let available = self.available_bundled(&tool_keys);
            if *phase == PreStepPhase::FixedBlocks {
                let authorized = self.authorized_bundled();
                let catalog = self
                    .state
                    .lock()
                    .expect("agent skill 目录锁被毒化")
                    .prepare(
                        &self.roots,
                        &authorized,
                        self.filter.as_deref(),
                        &tool_keys,
                        &self.plugin_switches,
                    );
                if let Some(message) = catalog {
                    host.append(&[EventKind::UserMessage {
                        turn: event.turn(),
                        step: event.step(),
                        message,
                    }])
                    .await?;
                }
                return Ok(HookOutcome::Continue);
            }
            if *phase != PreStepPhase::Inject {
                return Ok(HookOutcome::Continue);
            }

            // T006.11b：用户显式 /name（只扫 source=user 的 claimed 消息，排除注入上下文）。
            // 凭证没存的自带 skill 不进这条通道，和目录保持一致。
            // available 已在上面按凭证、插件和能力授权过滤。
            let mut injected: Vec<String> = Vec::new();
            for message in messages.iter() {
                if !matches!(message.source, MessageSource::User { .. }) {
                    continue;
                }
                for block in &message.content {
                    let ContentBlock::Text { text, .. } = block else {
                        continue;
                    };
                    for name in invoked_skill_names(text) {
                        if injected.iter().any(|existing| existing == &name) {
                            continue;
                        }
                        if !self.allowed(&name) {
                            continue;
                        }
                        let Some(skill) =
                            load_user_invocable_skill_in_roots(&self.roots, &available, &name)
                        else {
                            continue;
                        };
                        injected.push(name.clone());
                        let message = Message::skill_invocation(render_skill_content(&skill), name);
                        host.append(&[EventKind::UserMessage {
                            turn: event.turn(),
                            step: event.step(),
                            message,
                        }])
                        .await?;
                    }
                }
            }
            Ok(HookOutcome::Continue)
        })
    }
}
