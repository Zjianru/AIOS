//! T103.3 诊断包：ZIP 只写本机 ~/Downloads，永不带 Keyring key；日志/记录默认不带。

use crate::ServiceError;
use crate::root_lifecycle::RootHost;
use std::io::Write;
use std::path::{Path, PathBuf};

pub(crate) fn build(
    data_dir: &Path,
    range: &str,
    include_logs: bool,
    include_records: bool,
    confirmed: bool,
) -> Result<(PathBuf, Vec<String>, u64), ServiceError> {
    if !confirmed {
        return Err(ServiceError::SettingsInvalid(
            "导出前请确认「分享前请确认」".to_owned(),
        ));
    }
    let hours = match range {
        "24h" => 24,
        "3d" => 72,
        "7d" => 168,
        _ => {
            return Err(ServiceError::SettingsInvalid(
                "范围只能是 24h、3d、7d".to_owned(),
            ));
        }
    };
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        ServiceError::SettingsInvalid("找不到 HOME，不能写 ~/Downloads".to_owned())
    })?;
    let downloads = home.join("Downloads");
    std::fs::create_dir_all(&downloads)
        .map_err(|error| ServiceError::SettingsInvalid(format!("建不了 ~/Downloads：{error}")))?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|value| value.as_secs())
        .unwrap_or(0);
    let path = downloads.join(format!("aios-诊断-{range}-{now}.zip"));
    let file = std::fs::File::create(&path)
        .map_err(|error| ServiceError::SettingsInvalid(format!("建不了诊断包：{error}")))?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    let mut files = Vec::new();

    let meta = format!(
        "AIOS diagnostics\nversion: {}\nrange: {range}\ncreated: {now}\n",
        env!("CARGO_PKG_VERSION")
    );
    zip.start_file("meta.txt", options).map_err(zip_error)?;
    zip.write_all(meta.as_bytes()).map_err(zip_error)?;
    files.push("meta.txt".to_owned());

    let cutoff = now.saturating_sub(hours * 3600);
    if include_logs {
        let dir = data_dir.join("monitor");
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let Ok(meta) = entry.metadata() else { continue };
                if meta
                    .modified()
                    .ok()
                    .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_some_and(|time| time.as_secs() >= cutoff)
                {
                    add(&mut zip, &mut files, &path, "logs", options)?;
                }
            }
        }
    }
    if include_records {
        let dir = data_dir.join("sessions");
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                if entry.path().is_file() {
                    add(&mut zip, &mut files, &entry.path(), "records", options)?;
                }
            }
        }
    }
    let file = zip.finish().map_err(zip_error)?;
    let bytes = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    Ok((path, files, bytes))
}

fn add(
    zip: &mut zip::ZipWriter<std::fs::File>,
    files: &mut Vec<String>,
    path: &Path,
    prefix: &str,
    options: zip::write::SimpleFileOptions,
) -> Result<(), ServiceError> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let entry = format!("{prefix}/{name}");
    let bytes = std::fs::read(path).map_err(zip_error)?;
    zip.start_file(entry.clone(), options).map_err(zip_error)?;
    zip.write_all(&bytes).map_err(zip_error)?;
    files.push(entry);
    Ok(())
}

fn zip_error(error: impl std::fmt::Display) -> ServiceError {
    ServiceError::SettingsInvalid(format!("诊断包写不了：{error}"))
}

impl RootHost {
    pub(crate) async fn diagnostics_export(
        &self,
        request: crate::protocol::DiagnosticsExportRequest,
    ) -> Result<crate::protocol::DiagnosticsExportResponse, ServiceError> {
        let (path, files, bytes) = build(
            &self.options.data_dir,
            &request.range,
            request.include_logs,
            request.include_records,
            request.confirmed,
        )?;
        Ok(crate::protocol::DiagnosticsExportResponse {
            path: path.display().to_string(),
            files,
            bytes,
        })
    }

    pub(crate) async fn diagnostics_open(
        &self,
        request: crate::protocol::DiagnosticsOpenRequest,
    ) -> Result<crate::protocol::DiagnosticsExportResponse, ServiceError> {
        let path = PathBuf::from(&request.path);
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        if !path.starts_with(home.join("Downloads")) || !path.is_file() {
            return Err(ServiceError::SettingsInvalid(
                "只能打开 ~/Downloads 里的诊断包".to_owned(),
            ));
        }
        #[cfg(target_os = "macos")]
        {
            use std::process::Command;
            Command::new("open")
                .arg("-R")
                .arg(&path)
                .spawn()
                .map_err(|error| ServiceError::SettingsInvalid(format!("打开位置失败：{error}")))?;
        }
        Ok(crate::protocol::DiagnosticsExportResponse {
            path: path.display().to_string(),
            files: Vec::new(),
            bytes: std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0),
        })
    }
}

impl RootHost {
    pub(crate) fn about_read(&self) -> crate::protocol::AboutReadResponse {
        crate::protocol::AboutReadResponse {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            data_dir: self.options.data_dir.display().to_string(),
            logs_dir: self.options.data_dir.join("monitor").display().to_string(),
            license: "AIOS 及其开源组件许可原文随应用提供".to_owned(),
        }
    }
}
