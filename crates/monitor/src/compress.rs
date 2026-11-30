//! 日志轮转压缩：冷 JSONL 压成 .jsonl.zst（level 3）。
//!
//! 步骤照 Codex rollout/src/compression.rs:960-1005：写临时文件 → 复查源文件没变 →
//! 改名发布（不覆盖已有目标）→ 最后删源文件；中途源文件变了就丢掉临时文件、不发布。

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

/// 压缩结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    Compressed,
    /// 压缩期间源文件变了（例如写入线程又追加）：不发布、不删源文件。
    SourceChanged,
    /// 已有同名的 .jsonl.zst（别的压缩者先发布了）：保留源文件，不覆盖。
    TargetExists,
}

/// 压缩一个文件；after_temp 是测试缝（临时文件写完、复查源文件之前调用）。
pub fn compress_file(path: &Path, after_temp: impl FnOnce(&Path)) -> Result<Outcome, String> {
    let temp = PathBuf::from(format!("{}.zst.tmp", path.display()));
    let target = PathBuf::from(format!("{}.zst", path.display()));
    let before = fs::metadata(path).map_err(|error| format!("读源文件信息失败：{error}"))?;
    if target.exists() {
        return Ok(Outcome::TargetExists);
    }
    let _ = fs::remove_file(&temp);
    let mut source = File::open(path).map_err(|error| format!("打开源文件失败：{error}"))?;
    let mut encoder = zstd::stream::write::Encoder::new(
        File::create(&temp).map_err(|error| format!("建临时文件失败：{error}"))?,
        3,
    )
    .map_err(|error| format!("建 zstd 编码器失败：{error}"))?;
    io::copy(&mut source, &mut encoder).map_err(|error| format!("压缩写入失败：{error}"))?;
    let file = encoder
        .finish()
        .map_err(|error| format!("收尾 zstd 失败：{error}"))?;
    file.sync_all()
        .map_err(|error| format!("临时文件同步失败：{error}"))?;
    drop(file);
    after_temp(path);
    let after = fs::metadata(path).map_err(|error| format!("复查源文件失败：{error}"))?;
    if after.len() != before.len() || after.modified().ok() != before.modified().ok() {
        let _ = fs::remove_file(&temp);
        return Ok(Outcome::SourceChanged);
    }
    // 不覆盖已有目标：先硬链接到目标（目标存在会失败），再删临时文件。
    if fs::hard_link(&temp, &target).is_err() {
        let _ = fs::remove_file(&temp);
        return Ok(Outcome::TargetExists);
    }
    let _ = fs::remove_file(&temp);
    fs::remove_file(path).map_err(|error| format!("删源文件失败：{error}"))?;
    Ok(Outcome::Compressed)
}

/// 启动时扫一遍：昨天及更早的文件；或不是本进程、且一小时没动过的当天文件。
pub fn startup_candidates(dir: &Path, current: &Path, today: &str, pid: u32) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return candidates;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path == *current || path.extension().is_none_or(|ext| ext != "jsonl") {
            continue;
        }
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        // 文件名：YYYY-MM-DD-pid-nonce.jsonl
        let date = name.get(0..10).unwrap_or("");
        let file_pid = name
            .split('-')
            .nth(3)
            .and_then(|pid| pid.parse::<u32>().ok());
        let old_date = date != today;
        let stale = entry
            .metadata()
            .ok()
            .and_then(|metadata| metadata.modified().ok())
            .and_then(|modified| modified.elapsed().ok())
            .is_some_and(|elapsed| elapsed.as_secs() >= 3600);
        let other_pid = file_pid.is_some_and(|file_pid| file_pid != pid);
        if old_date || (other_pid && stale) {
            candidates.push(path);
        }
    }
    candidates.sort();
    candidates
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::io::Write;

    fn lines(path: &Path) -> String {
        let file = File::open(path).expect("打开源文件");
        let mut decoder = zstd::stream::read::Decoder::new(file).expect("zstd 解码器");
        let mut text = String::new();
        decoder.read_to_string(&mut text).expect("解压");
        text
    }

    #[test]
    fn compressed_file_matches_source_bytes_and_source_is_removed() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("2026-11-30-1-1.jsonl");
        let body = "{\"a\":1}\n{\"b\":\"中文\"}\n";
        fs::write(&path, body).expect("写源文件");
        let outcome = compress_file(&path, |_| {}).expect("压缩");
        assert_eq!(outcome, Outcome::Compressed);
        assert!(!path.exists(), "源文件删掉");
        assert_eq!(lines(&dir.path().join("2026-11-30-1-1.jsonl.zst")), body);
    }

    #[test]
    fn source_appended_during_compression_is_not_published_or_removed() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("2026-11-30-1-1.jsonl");
        fs::write(&path, "{\"a\":1}\n").expect("写源文件");
        let outcome = compress_file(&path, |source| {
            let mut file = fs::OpenOptions::new()
                .append(true)
                .open(source)
                .expect("追加");
            writeln!(file, "{{\"b\":2}}").expect("写");
        })
        .expect("压缩");
        assert_eq!(outcome, Outcome::SourceChanged);
        assert!(path.exists(), "源文件保留");
        assert!(
            !dir.path().join("2026-11-30-1-1.jsonl.zst").exists(),
            "不发布"
        );
        assert!(
            !dir.path().join("2026-11-30-1-1.jsonl.zst.tmp").exists(),
            "临时文件清掉"
        );
    }
}
