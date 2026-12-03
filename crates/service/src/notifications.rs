//! 系统通知：本轮只设置/协议/权限读，不真发；真发送等 Tauri 外壳。

use crate::ServiceError;
use crate::root_lifecycle::RootHost;

impl RootHost {
    pub(crate) fn notification_read(&self) -> crate::protocol::NotificationSettingsResponse {
        let settings = crate::settings::load(&self.options.data_dir).notifications;
        crate::protocol::NotificationSettingsResponse {
            system: settings.system,
            decide: settings.decide,
            know: settings.know,
            permission: settings.permission.clone(),
            platform: "等待打包外壳（Tauri）".to_owned(),
        }
    }

    pub(crate) async fn notification_update(
        &self,
        request: crate::protocol::NotificationSettingsUpdateRequest,
    ) -> Result<crate::protocol::NotificationSettingsResponse, ServiceError> {
        crate::settings::update_checked(&self.options.data_dir, |settings| {
            if let Some(system) = request.system {
                settings.notifications.system = system;
            }
            if let Some(decide) = request.decide {
                settings.notifications.decide = decide;
            }
            if let Some(know) = request.know {
                settings.notifications.know = know;
            }
        })
        .map_err(|error| match error {
            crate::settings::UpdateError::Unreadable(reason) => {
                ServiceError::SettingsUnreadable(reason)
            }
            crate::settings::UpdateError::Invalid(reason) => ServiceError::SettingsInvalid(reason),
        })?;
        self.emit_settings_changed(&["notifications"]);
        Ok(self.notification_read())
    }

    pub(crate) fn notification_permission_check(
        &self,
    ) -> crate::protocol::NotificationSettingsResponse {
        self.notification_read()
    }
}

/// 假插件缝：本轮不真发，单测记录 send 调用与拦截。
pub(crate) trait NotificationPlugin {
    fn send(&mut self, text: &str);
}

pub(crate) fn deliver(
    settings: &crate::settings::NotificationSettings,
    permission: &str,
    decide: bool,
    plugin: &mut dyn NotificationPlugin,
) -> bool {
    if !should_send(settings, permission, decide) {
        return false;
    }
    plugin.send(if decide {
        "要你决定"
    } else {
        "只要知道"
    });
    true
}

/// 真发送前的纯条件：总开关、对应类别、权限 granted 三者都满足才发。
pub(crate) fn should_send(
    settings: &crate::settings::NotificationSettings,
    permission: &str,
    decide: bool,
) -> bool {
    if !settings.system || permission != "granted" {
        return false;
    }
    if decide {
        settings.decide
    } else {
        settings.know
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings() -> crate::settings::NotificationSettings {
        crate::settings::NotificationSettings::default()
    }

    struct FakePlugin {
        sent: Vec<String>,
    }

    impl NotificationPlugin for FakePlugin {
        fn send(&mut self, text: &str) {
            self.sent.push(text.to_owned());
        }
    }

    #[test]
    fn fake_plugin_records_only_allowed_sends() {
        let mut value = settings();
        let mut plugin = FakePlugin { sent: vec![] };
        assert!(
            !deliver(&value, "granted", true, &mut plugin),
            "总开关关不送"
        );
        value.system = true;
        value.decide = true;
        assert!(
            !deliver(&value, "denied", true, &mut plugin),
            "权限拒绝不送"
        );
        assert!(deliver(&value, "granted", true, &mut plugin));
        assert_eq!(plugin.sent, vec!["要你决定".to_owned()]);
        value.know = false;
        assert!(
            !deliver(&value, "granted", false, &mut plugin),
            "只要知道默认关"
        );
        value.know = true;
        assert!(deliver(&value, "granted", false, &mut plugin));
        assert_eq!(
            plugin.sent,
            vec!["要你决定".to_owned(), "只要知道".to_owned()]
        );
    }

    #[test]
    fn send_needs_system_category_and_granted_permission() {
        let mut value = settings();
        value.decide = true;
        assert!(!should_send(&value, "granted", true), "总开关默认关");
        value.system = true;
        assert!(!should_send(&value, "unasked", true), "权限没给");
        assert!(!should_send(&value, "denied", true), "权限被拒");
        assert!(should_send(&value, "granted", true), "要你决定");
        assert!(!should_send(&value, "granted", false), "只要知道默认关");
        value.know = true;
        assert!(should_send(&value, "granted", false));
        value.decide = false;
        assert!(!should_send(&value, "granted", true));
    }
}
