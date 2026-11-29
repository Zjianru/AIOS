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
        let html = args.get("html").and_then(Value::as_str);
        let path = args.get("path").and_then(Value::as_str);
        let url = args.get("url").and_then(Value::as_str);
        let width = args.get("width").and_then(Value::as_u64).unwrap_or(1280);
        let height = args.get("height").and_then(Value::as_u64).unwrap_or(900);
        let root = self.data_dir.join("vision").join("tmp");
        std::fs::create_dir_all(&root).map_err(|error| ToolFailure::plain(error.to_string()))?;
        let source = if let Some(html) = html {
            let file = root.join(format!("{}.html", call.id));
            std::fs::write(&file, html).map_err(|error| ToolFailure::plain(error.to_string()))?;
            file
        } else if let Some(url) = url {
            let file = root.join(format!("{}.url", call.id));
            std::fs::write(&file, url).map_err(|error| ToolFailure::plain(error.to_string()))?;
            file
        } else if let Some(path) = path {
            std::path::PathBuf::from(path)
        } else {
            return Err(ToolFailure::plain("要 html、path 或 url"));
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
        let chrome_output = std::process::Command::new(chrome)
            .args([
                "--headless=new",
                "--disable-gpu",
                "--no-sandbox",
                "--hide-scrollbars",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-default-apps",
                "--no-first-run",
                "--metrics-recording-only",
                "--disable-features=OptimizationHints,MediaRouter,Translate",
                "--virtual-time-budget=3000",
                "--host-resolver-rules=MAP * ~NOTFOUND",
                // 外网统一指向一个关闭的本地代理，连接必然失败；本地 file:// 不受影响。
                "--proxy-server=127.0.0.1:9",
            ])
            .arg(format!("--user-data-dir={}", profile.path().display()))
            .arg(format!("--window-size={width},{height}"))
            .arg(format!("--screenshot={}", output.display()))
            .arg(if url.is_some() {
                url.unwrap_or_default().to_owned()
            } else {
                format!("file://{}", source.display())
            })
            .output()
            .map_err(|error| ToolFailure::coded("VISION_CHROME_UNAVAILABLE", error.to_string()))?;
        let stderr = String::from_utf8_lossy(&chrome_output.stderr);
        let stderr_tail: String = stderr
            .chars()
            .rev()
            .take(4000)
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        let profile_dir = profile.path().to_path_buf();
        drop(profile);
        if !chrome_output.status.success() || !output.exists() {
            return Err(ToolFailure::coded(
                "VISION_CHROME_UNAVAILABLE",
                format!("Chrome 截图失败：{}", stderr_tail.trim()),
            ));
        }
        let bytes =
            std::fs::read(&output).map_err(|error| ToolFailure::plain(error.to_string()))?;
        let stored = self.store_png("web-screenshot.png", &bytes)?;
        let mut meta = Self::image_meta(&[&stored]);
        meta["offline"] = json!(true);
        meta["chromeStderr"] = json!(stderr_tail);
        meta["profileDirRemoved"] = json!(!profile_dir.exists());
        Ok(ToolResult::success_with_meta(
            &call.id,
            "网页截图好了（Chrome 临时 profile，外网被代理挡住）。",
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
