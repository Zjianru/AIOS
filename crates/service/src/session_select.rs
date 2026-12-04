//! 选择模型：写会话日志与 settings.json，空闲跨连接时重开根会话。

use crate::error::ServiceError;
use crate::protocol::{
    CacheInvalidationModel, CacheInvalidationView, SessionModelSelectRequest,
    SessionModelSelectResponse,
};
use crate::root_lifecycle::{ReopenMode, RootHost};
use crate::stats;

impl RootHost {
    /// 选模型（连接/模型/想要的档；下一轮生效，D26）。
    ///
    /// 选择是 durable 事实：写 session/model 事件（重开会话从日志恢复）并更新 settings.json
    /// 的上次选择（新会话继承）。同连接换模型/档只改下一轮；跨连接时若当前空闲则重建根
    /// agent（新连接从下一轮开始用），已用上下文保留、不重复通知 Keyring；正在跑一轮时只
    /// 记录选择，根会话仍用旧连接（known：运行中跨连接热切换不打断当前轮）。这时的恢复
    /// 路径是重启，或空闲时先选另一个连接再选回来；recheck 在根状态 Ok 时不重建。
    pub async fn session_model_select(
        &self,
        request: SessionModelSelectRequest,
    ) -> Result<SessionModelSelectResponse, ServiceError> {
        let current = self
            .selection
            .lock()
            .expect("selection 锁被毒化")
            .clone()
            .unwrap_or_else(|| session::ModelSelection {
                connection: "deepseek".to_owned(),
                model: self.options.model.model.clone(),
                effort_wanted: self.options.model.effort.as_str().to_owned(),
            });
        let target = session::ModelSelection {
            connection: request
                .connection
                .unwrap_or_else(|| current.connection.clone()),
            model: request.model.unwrap_or_else(|| current.model.clone()),
            effort_wanted: request
                .effort_wanted
                .unwrap_or_else(|| current.effort_wanted.clone()),
        };
        // 先写 durable 设置（新会话默认用上一次选的）：写失败就不动内存和会话日志，
        // 页面收到 settings/unavailable，不会以为已经换过去了。
        self.remember_selection(&target)?;
        let cross_connection = target.connection != current.connection;
        let idle = {
            let guard = self.inner.lock().await;
            let Some(host) = guard.as_ref() else {
                return Err(ServiceError::RootUnavailable(
                    self.state.lock().expect("root state 锁被毒化").clone(),
                ));
            };
            // 用户从设置页/会话里改的；trace 判断事件的来源照实写。
            monitor::trace::note_model_source(host.agent().id().as_str(), "user");
            host.agent().select(&target).await?;
            !host.agent().is_running()
        };
        if cross_connection && idle {
            self.reopen(Some(&target), ReopenMode::HotSwitch)
                .await
                .map_err(ServiceError::RootUnavailable)?;
        }
        // 响应报实际生效的选择（跨连接重建后 factory 解析的 connection 可能不同）。
        let actual = self
            .selection
            .lock()
            .expect("selection 锁被毒化")
            .clone()
            .unwrap_or(target);
        // 窗口跟实际生效的模型：同一连接换模型不重建根 agent，这里先换窗口；
        // 跨连接热切换由 reopen 按新 factory 配置/解析结果换，不能再用旧连接的重算盖回去。
        if !cross_connection && let Some(window) = self.model_context_window(&actual) {
            self.context.lock().expect("context 锁被毒化").window = window;
            let guard = self.inner.lock().await;
            if let Some(host) = guard.as_ref() {
                host.agent().set_context_window(window);
            }
        }
        let effort_actual = self
            .keyring()
            .ok()
            .and_then(|keyring| {
                let view = keyring.view();
                view.connections
                    .iter()
                    .find(|connection| connection.id == actual.connection)
                    .map(|connection| stats::actual_effort_of(connection, &actual))
            })
            .unwrap_or_else(|| actual.effort_wanted.clone());
        // E3（D73）：同一连接换选择后，从对话末尾接一句当前模型 · 思考强度；
        // 旧消息前缀一字不改，只在末尾追加一条程序消息，下一轮请求看得到。
        if !cross_connection
            && (actual.model != current.model
                || actual.effort_wanted != current.effort_wanted
                || actual.connection != current.connection)
        {
            let guard = self.inner.lock().await;
            if let Some(host) = guard.as_ref() {
                let text = format!(
                    "当前模型换成 {} · 思考强度 {effort_actual}；估花费和时长时按这一份算。",
                    actual.model
                );
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map(|elapsed| elapsed.as_millis())
                    .unwrap_or(0);
                let rpc = format!("model-selection:{stamp}");
                // 走生产发送路径（和别的程序消息同一条路），不手填 turn；
                // turn 由 agent 按真实轮次记，trace 父落在当轮。Inject 不唤醒回复。
                let sent = host
                    .send_message(
                        &rpc,
                        model::UserMessage::text_with_request_id(&text, &rpc).as_program("inject"),
                        crate::protocol::DeliveryMode::Inject,
                    )
                    .await;
                if let Err(error) = sent {
                    eprintln!("模型选择备注没追加进 Kind 会话：{error}");
                }
            }
        }
        let effort_changed = actual.effort_wanted != current.effort_wanted;
        let cache_invalidation = effort_changed.then(|| {
            let fields = vec!["effort".to_owned()];
            CacheInvalidationView::new(
                fields.clone(),
                vec![CacheInvalidationModel {
                    connection: actual.connection.clone(),
                    model: actual.model.clone(),
                    fields,
                }],
            )
        });
        Ok(SessionModelSelectResponse {
            connection: actual.connection,
            model: actual.model,
            effort_wanted: actual.effort_wanted,
            effort_actual,
            cache_invalidation,
        })
    }

    /// 这个 (连接, 模型) 的这一轮窗口：和 begin_turn 同一个解析（目录→借来的→缺省 200k）。
    fn model_context_window(&self, selection: &session::ModelSelection) -> Option<u64> {
        Some(
            self.model_settings
                .resolve_from_keyring(
                    &self.options.data_dir,
                    self.options.identity.as_deref(),
                    &selection.connection,
                    &selection.model,
                )
                .context_window
                .value,
        )
    }
}

/// 按 Keyring 当前视图解析 (连接, 模型) 的上下文窗口：显式模型行优先，其次厂商存下的
/// 列表/内置目录。没有 Keyring/连接/模型信息时返回 None，调用方保留装配时的窗口。
///
/// 服务里两处都要用它：同连接换模型（下一轮生效）和打开/重开根会话（压缩阈值从第一轮
/// 起就得按新模型算，不能等撞一次溢出）。
pub(crate) fn model_context_window(
    data_dir: &std::path::Path,
    identity: Option<&std::path::Path>,
    selection: &session::ModelSelection,
) -> Option<u64> {
    // 和每轮解析同一个函数：目录没有这个模型时借同名/缺省 200k，不再返回 None 留着旧窗口。
    let cache = crate::model_settings_cache::ModelSettingsCache::new();
    Some(
        cache
            .resolve_from_keyring(data_dir, identity, &selection.connection, &selection.model)
            .context_window
            .value,
    )
}
