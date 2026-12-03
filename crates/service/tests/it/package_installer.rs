//! 包状态/卸载走协议；下载/sha 的 mock 在 installer 单测里。

use service::{Call, RootHost};

#[tokio::test]
async fn package_status_lists_the_pinned_ocr_package_and_uninstall_rejects_unknown() {
    let data = tempfile::tempdir().unwrap();
    let host: RootHost = crate::common::open(crate::common::options(data.path())).await;
    let response = host
        .dispatch(Call::PackageStatus(service::PackageStatusRequest {}))
        .await
        .expect("包状态");
    let service::Response::PackageStatus(response) = response else {
        panic!("not PackageStatus");
    };
    let ocr = response
        .packages
        .iter()
        .find(|package| package.id == "pp-ocrv6-small")
        .expect("OCR 包在清单里");
    assert_eq!(ocr.state, "not-installed");
    assert!(ocr.version.contains("28fe5895"));
    assert_eq!(ocr.total_bytes, 9_880_512 + 21_159_378 + 74_947);
    assert_eq!(ocr.unpacked_bytes, ocr.total_bytes);
    assert!(ocr.name.contains("OCR"));
    assert_eq!(ocr.license, "Apache-2.0");
    let error = host
        .dispatch(Call::PackageUninstall(service::PackageUninstallRequest {
            id: "evil".to_owned(),
        }))
        .await
        .expect_err("清单外包不能卸载");
    assert!(error.to_string().contains("清单外包"), "{error}");
    host.shutdown().await;
}

#[tokio::test]
async fn package_status_maps_downloading_verifying_installed_and_failed() {
    use service::installer::{Installer, find};
    let spec = find("pp-ocrv6-small").expect("manifest");

    let case = |state: serde_json::Value| {
        let data = tempfile::tempdir().unwrap();
        let installer = Installer::new(data.path().to_path_buf());
        let root = installer.version_root(spec);
        match state["kind"].as_str().unwrap_or_default() {
            "installed" => {
                std::fs::create_dir_all(&root).unwrap();
                for file in &spec.files {
                    std::fs::write(root.join(&file.target), b"x").unwrap();
                }
            }
            _ => {
                let tmp = installer.package_root(&spec.id).join("tmp");
                std::fs::create_dir_all(&tmp).unwrap();
                std::fs::write(tmp.join("status.json"), state.to_string()).unwrap();
            }
        }
        (data, installer)
    };

    let (downloading_dir, _) = case(serde_json::json!({
        "state": "downloading", "done": 10, "total": 100
    }));
    let (verifying_dir, _) = case(serde_json::json!({
        "state": "verifying", "done": 100, "total": 100
    }));
    let (installed_dir, _) = case(serde_json::json!({"kind": "installed"}));
    let (failed_dir, _) = case(serde_json::json!({
        "state": "failed", "reason": "sha256 不符"
    }));

    async fn status_of(data: &std::path::Path) -> service::PackageStatusView {
        let host: RootHost = crate::common::open(crate::common::options(data)).await;
        let response = host
            .dispatch(Call::PackageStatus(service::PackageStatusRequest {}))
            .await
            .expect("status");
        let service::Response::PackageStatus(response) = response else {
            panic!("not PackageStatus");
        };
        host.shutdown().await;
        response
            .packages
            .into_iter()
            .find(|package| package.id == "pp-ocrv6-small")
            .expect("ocr package")
    }

    let downloading = status_of(downloading_dir.path()).await;
    assert_eq!(downloading.state, "downloading");
    assert_eq!(downloading.done_bytes, 10);
    assert_eq!(downloading.total_bytes, 100);

    let verifying = status_of(verifying_dir.path()).await;
    assert_eq!(verifying.state, "verifying");

    let installed = status_of(installed_dir.path()).await;
    assert_eq!(installed.state, "installed");
    assert!(installed.installed_at.is_some());

    let failed = status_of(failed_dir.path()).await;
    assert_eq!(failed.state, "failed");
    assert_eq!(failed.reason.as_deref(), Some("sha256 不符"));
}

#[tokio::test]
async fn package_uninstall_pushes_status_with_manifest_fields() {
    let data = tempfile::tempdir().unwrap();
    let host: RootHost = crate::common::open(crate::common::options(data.path())).await;
    let mut events = host.subscribe_events();
    let response = host
        .dispatch(Call::PackageUninstall(service::PackageUninstallRequest {
            id: "office-preview".to_owned(),
        }))
        .await
        .expect("卸载");
    let service::Response::PackageUninstall(response) = response else {
        panic!("not PackageUninstall");
    };
    assert!(!response.removed, "本来就没装");
    let event = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let event = events.recv().await.expect("事件");
            if event.event_type == "package/status" {
                break event;
            }
        }
    })
    .await
    .expect("等 package/status 推送");
    assert_eq!(event.seq, 0);
    assert_eq!(event.data["id"], "office-preview");
    assert_eq!(event.data["state"], "not-installed");
    assert_eq!(event.data["name"], "Office 预览插件包");
    assert_eq!(event.data["license"], "MPL-2.0 + OFL-1.1");
    assert_eq!(event.data["unpackedBytes"], 168_835_719_u64);
    assert_eq!(event.data["totalBytes"], 75_223_913_u64);
    host.shutdown().await;
}
