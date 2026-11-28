//! T103.4 通知设置：默认值、持久化、权限只读（不弹系统框）。

use service::{Call, NotificationSettingsReadRequest, NotificationSettingsUpdateRequest, Response};

use crate::common::open;

async fn read(host: &service::RootHost) -> service::NotificationSettingsResponse {
    match host
        .dispatch(Call::NotificationSettingsRead(
            NotificationSettingsReadRequest {},
        ))
        .await
        .expect("read")
    {
        Response::NotificationSettingsRead(view) => view,
        other => panic!("期望 read：{other:?}"),
    }
}

#[tokio::test]
async fn notification_defaults_update_and_permission_are_read_only() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let host = open(crate::common::options(&data)).await;
    let defaults = read(&host).await;
    assert!(!defaults.system);
    assert!(defaults.decide);
    assert!(!defaults.know);
    assert_eq!(defaults.permission, "unasked");
    assert!(defaults.platform.contains("外壳"));

    let updated = match host
        .dispatch(Call::NotificationSettingsUpdate(
            NotificationSettingsUpdateRequest {
                system: Some(true),
                decide: Some(false),
                know: Some(true),
            },
        ))
        .await
        .expect("update")
    {
        Response::NotificationSettingsUpdate(view) => view,
        other => panic!("期望 update：{other:?}"),
    };
    assert!(updated.system);
    assert!(!updated.decide);
    assert!(updated.know);

    let checked = match host
        .dispatch(Call::NotificationPermissionCheck(
            NotificationSettingsReadRequest {},
        ))
        .await
        .expect("check")
    {
        Response::NotificationPermissionCheck(view) => view,
        other => panic!("期望 check：{other:?}"),
    };
    assert_eq!(checked.permission, "unasked");
    assert!(checked.system && checked.know);
    assert_eq!(read(&host).await, checked, "重读同一份设置");
}

#[tokio::test]
async fn notification_permission_six_states_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).unwrap();
    let host = open(crate::common::options(&data)).await;
    for permission in ["unasked", "asking", "granted", "denied", "unsupported"] {
        let mut settings = service::settings::load(&data);
        settings.notifications.system = true;
        settings.notifications.permission = permission.to_owned();
        service::settings::save(&data, &settings).unwrap();
        assert_eq!(read(&host).await.permission, permission);
    }
    let mut settings = service::settings::load(&data);
    settings.notifications.system = false;
    settings.notifications.permission = "granted".to_owned();
    service::settings::save(&data, &settings).unwrap();
    let state = read(&host).await;
    assert!(!state.system);
    assert_eq!(state.permission, "granted");
}
