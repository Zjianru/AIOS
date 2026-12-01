//! 诊断包：ZIP 只写本机 ~/Downloads，永不带 Keyring key；日志/记录默认不带。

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
    let home = std::env::var_os("HOME").map(PathBuf::from).ok_or_else(|| {
        ServiceError::SettingsInvalid("找不到 HOME，不能写 ~/Downloads".to_owned())
    })?;
    build_with_home(
        data_dir,
        &home,
        range,
        include_logs,
        include_records,
        confirmed,
    )
}

/// 测试可指定 HOME 的版本；生产只从环境读。
fn build_with_home(
    data_dir: &Path,
    home: &Path,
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
                if !packable_log(&path) {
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

/// 能进诊断包的监控文件——端点令牌文件一律不进（正常已挪出 monitor，
/// 旧版本留下的也挡一层）。
fn packable_log(path: &Path) -> bool {
    path.is_file()
        && !path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.starts_with("endpoint-"))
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
        Self::reveal_in_finder(&path)?;
        Ok(crate::protocol::DiagnosticsExportResponse {
            path: path.display().to_string(),
            files: Vec::new(),
            bytes: std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0),
        })
    }

    /// 「在 Finder 中显示」：只定位用户给的本机文件；相对路径/不存在/不是文件一律拒。
    pub(crate) fn file_reveal(
        &self,
        request: crate::protocol::FileRevealRequest,
    ) -> Result<crate::protocol::FileRevealResponse, ServiceError> {
        let path = validated_reveal_path(&request.path)?;
        Self::reveal_in_finder(&path)?;
        Ok(crate::protocol::FileRevealResponse {
            path: path.display().to_string(),
        })
    }

    /// 打开 Finder 并选中这个文件；macOS 用系统 open -R，其它平台明确拒绝。
    fn reveal_in_finder(path: &Path) -> Result<(), ServiceError> {
        #[cfg(target_os = "macos")]
        {
            use std::process::Command;
            Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn()
                .map_err(|error| ServiceError::SettingsInvalid(format!("打开位置失败：{error}")))?;
            Ok(())
        }
        #[cfg(not(target_os = "macos"))]
        {
            let _ = path;
            Err(ServiceError::SettingsInvalid(
                "这个系统没有 Finder".to_owned(),
            ))
        }
    }
}

/// 「在 Finder 中显示」只接受本机绝对路径上的真实文件；返回原路径。
fn validated_reveal_path(raw: &str) -> Result<PathBuf, ServiceError> {
    let path = PathBuf::from(raw.trim());
    if !path.is_absolute() {
        return Err(ServiceError::SettingsInvalid(
            "在 Finder 中显示需要一个本机绝对路径".to_owned(),
        ));
    }
    if !path.is_file() {
        return Err(ServiceError::SettingsInvalid(format!(
            "这个路径不是文件：{}",
            path.display()
        )));
    }
    Ok(path)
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

#[cfg(test)]
mod reveal_tests {
    use super::*;

    #[test]
    fn reveal_path_must_be_absolute_and_a_real_file() {
        assert!(validated_reveal_path("relative/file.md").is_err());
        assert!(validated_reveal_path("").is_err());
        let directory = tempfile::tempdir().unwrap();
        assert!(
            validated_reveal_path(directory.path().to_str().unwrap()).is_err(),
            "目录不是文件"
        );
        let file = directory.path().join("deliverable.md");
        std::fs::write(&file, b"x").unwrap();
        assert_eq!(validated_reveal_path(file.to_str().unwrap()).unwrap(), file);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_packing_skips_the_ops_endpoint_token_file() {
        let data = tempfile::tempdir().unwrap();
        let logs = data.path().join("monitor");
        std::fs::create_dir_all(&logs).unwrap();
        let log = logs.join("2026-12-01-1.jsonl");
        std::fs::write(&log, "{}\n").unwrap();
        let endpoint = logs.join("endpoint-123.json");
        std::fs::write(&endpoint, "{\"token\":\"secret\"}").unwrap();
        assert!(packable_log(&log), "普通监控日志进包");
        assert!(!packable_log(&endpoint), "端点令牌文件不进包");
        assert!(!packable_log(&logs), "目录不当文件");
    }

    #[test]
    fn diagnostics_zip_has_no_endpoint_token_file() {
        let home = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let monitor = data.path().join("monitor");
        std::fs::create_dir_all(&monitor).unwrap();
        let log = monitor.join("2026-12-01-1.jsonl");
        std::fs::write(&log, "{\"a\":1}\n").unwrap();
        let endpoint = monitor.join(format!("endpoint-{}.json", std::process::id()));
        std::fs::write(&endpoint, "{\"token\":\"secret\"}").unwrap();
        let (path, files, _bytes) =
            build_with_home(data.path(), home.path(), "24h", true, false, true).expect("诊断包");
        assert!(
            !files.iter().any(|file| file.contains("endpoint-")),
            "诊断包文件清单不能有端点令牌：{files:?}"
        );
        assert!(
            files.iter().any(|file| file.ends_with(".jsonl")),
            "普通监控日志要进包：{files:?}"
        );
        let file = std::fs::File::open(&path).expect("打开诊断 zip");
        let mut zip = zip::ZipArchive::new(file).expect("诊断 zip");
        let names: Vec<String> = (0..zip.len())
            .map(|index| {
                zip.by_index(index)
                    .expect("zip 项")
                    .name()
                    .expect("zip 名称")
                    .to_string()
            })
            .collect();
        assert!(
            names.iter().any(|name| name.ends_with(".jsonl")),
            "zip 里有普通日志：{names:?}"
        );
        assert!(
            !names.iter().any(|name| name.contains("endpoint-")),
            "zip 里不能有端点令牌文件：{names:?}"
        );
        let _ = std::fs::remove_file(&path);
    }
}
