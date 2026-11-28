//! T103.4 系统通知：本轮只设置/协议/权限读，不真发；真发送等 Tauri 外壳。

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
        let mut settings = crate::settings::load_for_write(&self.options.data_dir)
            .map_err(ServiceError::SettingsUnreadable)?;
        if let Some(system) = request.system {
            settings.notifications.system = system;
        }
        if let Some(decide) = request.decide {
            settings.notifications.decide = decide;
        }
        if let Some(know) = request.know {
            settings.notifications.know = know;
        }
        crate::settings::save(&self.options.data_dir, &settings)
            .map_err(ServiceError::SettingsInvalid)?;
        self.emit_settings_changed();
        Ok(self.notification_read())
    }

    pub(crate) fn notification_permission_check(
        &self,
    ) -> crate::protocol::NotificationSettingsResponse {
        self.notification_read()
    }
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
