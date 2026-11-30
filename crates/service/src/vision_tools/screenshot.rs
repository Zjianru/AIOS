//! 截图：系统 Chrome 截本地 HTML，screencapture 截桌面。

use super::{SCREEN_SETTINGS_URL, ScreenPermissionState, VisionTools};
use serde_json::{Value, json};
use tools::{ToolCall, ToolFailure, ToolResult};

impl VisionTools {
    pub(super) fn html_screenshot(
        &self,
        call: &ToolCall,
        args: &Value,
    ) -> Result<ToolResult, ToolFailure> {
        if args.get("url").is_some() {
            return Err(ToolFailure::plain(
                "截图只渲染本地文件，不收 URL；把页面存成本地 html 再传 path（或直接传 html）。",
            ));
        }
        let html = args.get("html").and_then(Value::as_str);
        let path = args.get("path").and_then(Value::as_str);
        let width = args
            .get("width")
            .and_then(Value::as_u64)
            .unwrap_or(1280)
            .clamp(1, 4096);
        let height = args
            .get("height")
            .and_then(Value::as_u64)
            .unwrap_or(900)
            .clamp(1, 4096);
        let root = self.data_dir.join("vision").join("tmp");
        std::fs::create_dir_all(&root).map_err(|error| ToolFailure::plain(error.to_string()))?;
        let (source, source_root) = if let Some(html) = html {
            // 本地字符串也落在临时目录里渲染；只放行这个目录下的 file:。
            let file = root.join(format!("{}.html", call.id));
            std::fs::write(&file, inject_html_guard(html, None))
                .map_err(|error| ToolFailure::plain(error.to_string()))?;
            (file, root.clone())
        } else if let Some(path) = path {
            let target = std::path::PathBuf::from(path);
            let target = std::fs::canonicalize(&target)
                .map_err(|error| ToolFailure::plain(format!("本地文件读不到：{error}")))?;
            if !target.is_file() {
                return Err(ToolFailure::plain("path 要是本地 html 文件"));
            }
            let source_root = target
                .parent()
                .map(std::path::Path::to_path_buf)
                .ok_or_else(|| ToolFailure::plain("本地文件没有所在目录"))?;
            let body = std::fs::read_to_string(&target)
                .map_err(|error| ToolFailure::plain(format!("本地文件读不出来：{error}")))?;
            let file = root.join(format!("{}.html", call.id));
            // 副本放临时目录，用 <base> 指回源目录，相对资源照旧能读；原文件不改。
            std::fs::write(&file, inject_html_guard(&body, Some(&source_root)))
                .map_err(|error| ToolFailure::plain(error.to_string()))?;
            (file, source_root)
        } else {
            return Err(ToolFailure::plain("要 html 或 path（本地文件）"));
        };
        let output = root.join(format!("{}.png", call.id));
        let chrome = find_chrome().ok_or_else(|| {
            ToolFailure::coded(
                "VISION_CHROME_UNAVAILABLE",
                "没找到系统 Chrome，网页截图用不了。",
            )
        })?;
        // 每次独立临时 profile，不碰用户默认 Chrome；结束就删。
        let profile = tempfile::Builder::new()
            .prefix("chrome-profile-")
            .tempdir_in(&root)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        let file_url = reqwest::Url::from_file_path(&source)
            .map_err(|_| ToolFailure::plain("本地文件路径转不成 URL"))?;
        let chrome_output = std::process::Command::new(chrome)
            .args([
                "--headless=new",
                "--disable-gpu",
                "--hide-scrollbars",
                "--incognito",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-default-apps",
                "--no-first-run",
                "--metrics-recording-only",
                "--disable-features=OptimizationHints,MediaRouter,Translate",
                "--virtual-time-budget=3000",
                // 只渲染本地文件：外部域名一律解析不到；页面里的 http 请求由 CSP
                // （connect-src 'none'）先挡，不靠假代理。
                "--host-resolver-rules=MAP * ~NOTFOUND",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg(format!("--window-size={width},{height}"))
            .arg(format!("--screenshot={}", output.display()))
            .arg(file_url.as_str())
            .output()
            .map_err(|error| ToolFailure::coded("VISION_CHROME_UNAVAILABLE", error.to_string()))?;
        let stderr = String::from_utf8_lossy(&chrome_output.stderr).into_owned();
        let profile_dir = profile.path().to_path_buf();
        drop(profile);
        if !chrome_output.status.success() || !output.exists() {
            // #21：模型只拿一行原因；完整 stderr 进运维日志。
            let log_path = write_chrome_log(&self.data_dir, &call.id, &stderr);
            return Err(ToolFailure::coded(
                "VISION_CHROME_UNAVAILABLE",
                format!(
                    "Chrome 截图失败：{}（完整 stderr 在 {}）",
                    chrome_failure_line(&stderr),
                    log_path.display()
                ),
            ));
        }
        let bytes =
            std::fs::read(&output).map_err(|error| ToolFailure::plain(error.to_string()))?;
        let stored = self.store_png("web-screenshot.png", &bytes)?;
        let mut meta = Self::image_meta(&[&stored]);
        meta["offline"] = json!(true);
        meta["sourceRoot"] = json!(source_root.to_string_lossy());
        meta["profileDirRemoved"] = json!(!profile_dir.exists());
        Ok(ToolResult::success_with_meta(
            &call.id,
            format!(
                "网页截图好了（离线渲染）。图片附件：{}；模型看不了图时用 vision_describe 传这个 attachment_id。",
                stored.id
            ),
            meta,
        ))
    }

    pub(super) fn desktop_screenshot(&self, call_id: &str) -> Result<ToolResult, ToolFailure> {
        let settings = self.settings();
        if !settings.screen_capture {
            return Err(ToolFailure::coded(
                "VISION_SCREENSHOT_DISABLED",
                "截桌面开关关着；要先在设置 › 模型与连接 › 看图里打开。",
            ));
        }
        match self.permission.check() {
            ScreenPermissionState::Granted => {}
            ScreenPermissionState::Denied | ScreenPermissionState::Unknown => {
                return Err(ToolFailure::coded(
                    "VISION_SCREEN_PERMISSION_DENIED",
                    format!(
                        "系统没给屏幕录制权限；去「系统设置 › 隐私与安全性 › 录屏与系统录音」打开（{SCREEN_SETTINGS_URL}）。"
                    ),
                ));
            }
        }
        let root = self.data_dir.join("vision").join("tmp");
        std::fs::create_dir_all(&root).map_err(|error| ToolFailure::plain(error.to_string()))?;
        let output = root.join(format!("desktop-{call_id}.png"));
        let status = std::process::Command::new("screencapture")
            .args(["-x", "-t", "png"])
            .arg(&output)
            .status()
            .map_err(|error| {
                ToolFailure::coded("VISION_SCREEN_PERMISSION_DENIED", error.to_string())
            })?;
        if !status.success() || !output.exists() {
            return Err(ToolFailure::coded(
                "VISION_SCREEN_PERMISSION_DENIED",
                "截桌面失败；去系统设置检查录屏权限。",
            ));
        }
        let bytes =
            std::fs::read(&output).map_err(|error| ToolFailure::plain(error.to_string()))?;
        let stored = self.store_png("desktop.png", &bytes)?;
        Ok(ToolResult::success_with_meta(
            call_id,
            "桌面截图好了。",
            Self::image_meta(&[&stored]),
        ))
    }
}

fn inject_html_guard(html: &str, base: Option<&std::path::Path>) -> String {
    let csp = "<meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src file: data: blob:; style-src 'unsafe-inline' file: data:; script-src 'unsafe-inline' file: data:; font-src file: data:; media-src file: data: blob:; connect-src 'none'; frame-src file: data: blob:\">";
    let base = base
        .and_then(|base| reqwest::Url::from_file_path(base).ok())
        .map(|url| format!("<base href=\"{url}\">"))
        .unwrap_or_default();
    let injection = format!("{csp}{base}");
    let lower = html.to_ascii_lowercase();
    if let Some(at) = lower.find("<head>") {
        let insert = at + "<head>".len();
        format!("{}{}{}", &html[..insert], injection, &html[insert..])
    } else {
        format!("{injection}{html}")
    }
}

/// 模型只看到一行原因；完整 stderr 在运维日志里。
pub(super) fn chrome_failure_line(stderr: &str) -> String {
    stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("没有 stderr")
        .chars()
        .take(300)
        .collect()
}

fn now_millis_for_log() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0)
}

pub(super) fn write_chrome_log(
    data_dir: &std::path::Path,
    call_id: &str,
    stderr: &str,
) -> std::path::PathBuf {
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join("vision-chrome.log");
    let line = format!(
        "{} call={} stderr_bytes={}\n{}\n---\n",
        now_millis_for_log(),
        call_id,
        stderr.len(),
        stderr
    );
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = file.write_all(line.as_bytes());
    }
    path
}

pub(super) fn find_chrome() -> Option<std::path::PathBuf> {
    for candidate in [
        "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
        "/Applications/Chromium.app/Contents/MacOS/Chromium",
        "/usr/bin/google-chrome",
    ] {
        let path = std::path::PathBuf::from(candidate);
        if path.is_file() {
            return Some(path);
        }
    }
    None
}
