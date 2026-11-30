//! ops state：向在跑的进程要一份当下状态（Go expvar 的只读出口；D195）。
//!
//! 只读现有内存状态：根会话、任务执行者的在跑表/席位、后台子进程、定时器。
//! 监控目录大小和丢弃计数由 web 层补（Monitor 在那边）。

use serde_json::json;

use crate::RootHost;

impl RootHost {
    /// 当下状态 JSON。root 段是 Kind 根会话；tasks 段是任务执行者的在跑表。
    pub async fn ops_state(&self) -> serde_json::Value {
        let info = self.info();
        let root = {
            let inner = self.inner.lock().await;
            inner.as_ref().map(|host| {
                let agent = host.agent();
                let step = agent.current_step();
                json!({
                    "sessionId": agent.id().as_str(),
                    "running": agent.is_running(),
                    "inFlightRequestAt": agent.in_flight_request_at(),
                    "currentTurn": step.map(|(turn, _)| turn),
                    "currentStep": step.map(|(_, step)| step),
                })
            })
        };
        let tasks = self
            .task_runtime()
            .map_or_else(|| json!({}), |runtime| runtime.ops_state());
        json!({
            "generatedAt": now_ms(),
            "root": root,
            "rootState": info.root,
            "tasks": tasks,
        })
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}
