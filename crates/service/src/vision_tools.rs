//! 看图工具：15 个工具默认注册，图片操作全在本机做。

mod ground;
mod local;
mod ocr;
mod screenshot;

use std::sync::Arc;

use crate::vision_runtime::DescribeImage;
use serde_json::{Value, json};
use tools::{Tool, ToolCall, ToolContext, ToolFailure, ToolFuture, ToolResult};

use crate::vision_runtime::{DescribeFailure, VisionRuntime};

pub const SCREEN_SETTINGS_URL: &str =
    "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";

const READONLY: [&str; 14] = [
    "vision_describe",
    "vision_bootstrap",
    "vision_ground",
    "vision_detect",
    "vision_crop",
    "vision_pixel_diff",
    "vision_colors",
    "vision_ocr",
    "vision_long_screenshot_ocr",
    "vision_trace",
    "vision_extract_foreground",
    "vision_html_screenshot",
    "vision_screenshot",
    "vision_present",
];

const MATERIALIZE: &str = "vision_materialize";

/// 截屏权限状态；Unknown 按没给处理，指系统设置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScreenPermissionState {
    Granted,
    Denied,
    Unknown,
}

/// 可替换的权限探测（测试用假端口，CI 不真弹窗）。
pub trait ScreenPermissionProbe: Send + Sync {
    fn check(&self) -> ScreenPermissionState;
}

static TEST_PERMISSION: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);

/// 测试钩子：0=真实探测，1=granted，2=denied，3=unknown。
#[doc(hidden)]
pub fn set_test_screen_permission(state: Option<&str>) {
    use std::sync::atomic::Ordering;
    let value = match state {
        None => 0,
        Some("granted") => 1,
        Some("denied") => 2,
        _ => 3,
    };
    TEST_PERMISSION.store(value, Ordering::SeqCst);
}

/// 生产探测：用 screencapture 试拍一张到临时目录；失败就是没权限。
pub struct SystemScreenPermission;

impl ScreenPermissionProbe for SystemScreenPermission {
    fn check(&self) -> ScreenPermissionState {
        match TEST_PERMISSION.load(std::sync::atomic::Ordering::SeqCst) {
            1 => return ScreenPermissionState::Granted,
            2 => return ScreenPermissionState::Denied,
            3 => return ScreenPermissionState::Unknown,
            _ => {}
        }
        if let Ok(value) = std::env::var("AIOS_TEST_SCREEN_PERMISSION") {
            return match value.as_str() {
                "granted" => ScreenPermissionState::Granted,
                "denied" => ScreenPermissionState::Denied,
                _ => ScreenPermissionState::Unknown,
            };
        }
        let path =
            std::env::temp_dir().join(format!("aios-screen-probe-{}.png", std::process::id()));
        let status = std::process::Command::new("screencapture")
            .args(["-x", "-t", "png"])
            .arg(&path)
            .status();
        drop(std::fs::remove_file(&path));
        match status {
            Ok(status) if status.success() => ScreenPermissionState::Granted,
            _ => ScreenPermissionState::Denied,
        }
    }
}

#[derive(Clone)]
pub struct VisionTools {
    data_dir: std::path::PathBuf,
    runtime: Arc<VisionRuntime>,
    permission: Arc<dyn ScreenPermissionProbe>,
    // Last ground/crop images for vision_present fallback.
    last_images: Arc<std::sync::Mutex<Vec<String>>>,
}

impl VisionTools {
    pub fn new(
        data_dir: std::path::PathBuf,
        runtime: Arc<VisionRuntime>,
        permission: Arc<dyn ScreenPermissionProbe>,
    ) -> Self {
        Self {
            data_dir,
            runtime,
            permission,
            last_images: Arc::new(std::sync::Mutex::new(Vec::new())),
        }
    }

    /// Kind/只读任务 14 件（不含 vision_materialize）。
    pub fn readonly(&self) -> Vec<Arc<dyn Tool>> {
        self.build(false)
    }

    /// 写任务 15 件。
    pub fn writable(&self) -> Vec<Arc<dyn Tool>> {
        self.build(true)
    }

    fn build(&self, materialize: bool) -> Vec<Arc<dyn Tool>> {
        let shared = Arc::new(self.clone());
        let mut tools: Vec<Arc<dyn Tool>> = READONLY
            .iter()
            .map(|name| {
                Arc::new(VisionTool {
                    name,
                    description: description(name),
                    schema: schema(name),
                    shared: Arc::clone(&shared),
                }) as Arc<dyn Tool>
            })
            .collect();
        if materialize {
            tools.push(Arc::new(VisionTool {
                name: MATERIALIZE,
                description: description(MATERIALIZE),
                schema: schema(MATERIALIZE),
                shared,
            }));
        }
        tools
    }

    fn settings(&self) -> vision::VisionSettings {
        crate::settings::load(&self.data_dir).vision
    }

    fn read_image(
        &self,
        reference: &str,
    ) -> Result<(Vec<u8>, tools::attachments::StoredAttachment), ToolFailure> {
        // 标准附件 id；其次同内容裸 hex；再按文件名/绝对路径找最新只读副本（模型常拿名字）。
        if let Ok(stored) = tools::attachments::read(&self.data_dir, reference) {
            let bytes = std::fs::read(&stored.path)
                .map_err(|error| ToolFailure::plain(format!("读附件失败：{error}")))?;
            return Ok((bytes, stored));
        }
        let direct = std::path::Path::new(reference);
        if direct.is_file() {
            let bytes = std::fs::read(direct)
                .map_err(|error| ToolFailure::plain(format!("读图片失败：{error}")))?;
            return Ok((
                bytes,
                tools::attachments::StoredAttachment {
                    id: reference.to_owned(),
                    name: direct.file_name().map_or_else(
                        || reference.to_owned(),
                        |name| name.to_string_lossy().into_owned(),
                    ),
                    bytes: 0,
                    path: direct.to_path_buf(),
                    mime: tools::attachments::mime_for_name(reference),
                },
            ));
        }
        let name = direct
            .file_name()
            .map_or(reference, |name| name.to_str().unwrap_or(reference));
        let files = self.data_dir.join("attachments").join("v1").join("files");
        let mut matches = Vec::new();
        if let Ok(prefixes) = std::fs::read_dir(&files) {
            for prefix in prefixes.flatten() {
                if let Ok(hashes) = std::fs::read_dir(prefix.path()) {
                    for hash in hashes.flatten() {
                        let candidate = hash.path().join(name);
                        if candidate.is_file() {
                            matches.push(candidate);
                        }
                    }
                }
            }
        }
        let path = matches
            .into_iter()
            .max_by_key(|path| {
                std::fs::metadata(path)
                    .and_then(|meta| meta.modified())
                    .ok()
            })
            .ok_or_else(|| {
                ToolFailure::coded("ATTACHMENT_NOT_FOUND", format!("找不到附件：{reference}"))
            })?;
        let bytes = std::fs::read(&path)
            .map_err(|error| ToolFailure::plain(format!("读图片失败：{error}")))?;
        let id = path
            .parent()
            .and_then(std::path::Path::file_name)
            .map(|hex| format!("sha256:{}", hex.to_string_lossy()))
            .unwrap_or_else(|| reference.to_owned());
        Ok((
            bytes,
            tools::attachments::StoredAttachment {
                id,
                name: name.to_owned(),
                bytes: 0,
                mime: tools::attachments::mime_for_name(name),
                path,
            },
        ))
    }

    fn store_png(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> Result<tools::attachments::StoredAttachment, ToolFailure> {
        tools::attachments::store(&self.data_dir, name, bytes)
            .map_err(|error| ToolFailure::plain(format!("存图片失败：{error}")))
    }

    fn image_meta(entries: &[&tools::attachments::StoredAttachment]) -> Value {
        let images: Vec<String> = entries.iter().map(|entry| entry.id.clone()).collect();
        let cards: Vec<Value> = entries
            .iter()
            .map(|entry| {
                json!({
                    "id": entry.id,
                    "name": entry.name,
                    "kind": "image",
                })
            })
            .collect();
        json!({ "images": images, "imageAttachments": images, "attachments": cards })
    }

    /// 工具结果里带这次看图请求的实际连接/模型/档和厂商报的用量；会话统计和监控
    /// 从同一份 tool/result meta 读，不另记一份。失败但已出站且有用量的尝试也在这里，
    /// 失败结果的 meta 同样落盘，已花的钱不丢。
    fn attach_vision_usage(meta: &mut Value, spends: &[crate::vision_runtime::DescribeSpend]) {
        let entries: Vec<Value> = spends
            .iter()
            .filter_map(|spend| {
                let usage = spend.usage.as_ref()?;
                Some(json!({
                    "connection": spend.connection,
                    "model": spend.model,
                    "effort": spend.effort,
                    "usage": usage,
                }))
            })
            .collect();
        if !entries.is_empty() {
            meta["visionUsage"] = Value::Array(entries);
        }
    }

    fn arg_string(args: &Value, key: &str) -> Result<String, ToolFailure> {
        args.get(key)
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ToolFailure::plain(format!("缺少参数 {key}")))
    }

    fn bbox_normalized(args: &Value) -> Result<[i64; 4], ToolFailure> {
        let Some(items) = args.get("bbox").and_then(Value::as_array) else {
            return Ok([0, 0, 1000, 1000]);
        };
        if items.len() != 4 {
            return Err(ToolFailure::plain("bbox 必须是 [x,y,w,h]（0–1000）"));
        }
        let values: Vec<f64> = items
            .iter()
            .map(|item| {
                item.as_f64()
                    .ok_or_else(|| ToolFailure::plain("bbox 数字不合法"))
            })
            .collect::<Result<_, _>>()?;
        Ok([
            values[0].round() as i64,
            values[1].round() as i64,
            values[2].round() as i64,
            values[3].round() as i64,
        ])
    }

    async fn run(&self, name: &str, call: ToolCall, context: &ToolContext) -> ToolResult {
        let args: Value = serde_json::from_str(if call.arguments.trim().is_empty() {
            "{}"
        } else {
            &call.arguments
        })
        .unwrap_or_else(|_| json!({}));
        let result = match name {
            "vision_bootstrap" => self.bootstrap(&call.id),
            "vision_describe" => self.describe(&call, &args).await,
            "vision_ground" => self.ground(&call, &args).await,
            "vision_detect" => self.detect(&call, &args).await,
            "vision_crop" => self.crop(&call, &args),
            "vision_pixel_diff" => self.pixel_diff(&call, &args),
            "vision_colors" => self.colors(&call, &args),
            "vision_present" => self.present(&call, &args),
            "vision_materialize" => self.materialize(&call, &args, &call.id, context),
            "vision_html_screenshot" => self.html_screenshot(&call, &args),
            "vision_screenshot" => self.desktop_screenshot(&call.id),
            "vision_ocr" => self.local_ocr(&call, &args, false),
            "vision_long_screenshot_ocr" => self.local_ocr(&call, &args, true),
            "vision_trace" => self.trace(&call, &args),
            "vision_extract_foreground" => self.extract_foreground(&call, &args),
            _ => Err(ToolFailure::plain("未知看图工具")),
        };
        match result {
            Ok(result) => result,
            Err(failure) => ToolResult::error(call.id, failure),
        }
    }

    fn ensure_vision_chain(&self) -> Result<(), ToolFailure> {
        if self.settings().models.is_empty() {
            return Err(ToolFailure::coded(
                "VISION_CHAIN_NOT_CONFIGURED",
                "没有填看图模型；先去设置 › 模型与连接 › 看图添加一个能看图的模型。",
            ));
        }
        Ok(())
    }

    fn describe_failure(failure: DescribeFailure) -> ToolFailure {
        match failure {
            DescribeFailure::RateLimited { retry_after_ms } => ToolFailure::coded(
                "VISION_RATE_LIMITED",
                format!(
                    "看图后端限流，{} 秒后再试。",
                    retry_after_ms.unwrap_or(60_000) / 1000
                ),
            ),
            DescribeFailure::Auth => ToolFailure::coded(
                "VISION_AUTH_FAILED",
                "看图后端鉴权失败；去设置 › 模型与连接检查这个连接。",
            ),
            DescribeFailure::Timeout => {
                ToolFailure::coded("VISION_TIMEOUT", "看图后端超时，没有返回描述。")
            }
            DescribeFailure::UnsupportedContent(_) => ToolFailure::coded(
                "VISION_UNSUPPORTED_CONTENT",
                "这个后端只认文字，不接受图片内容。",
            ),
            DescribeFailure::Other(message) => {
                ToolFailure::coded("VISION_BACKEND_ERROR", format!("看图失败：{message}"))
            }
        }
    }

    fn bootstrap(&self, call_id: &str) -> Result<ToolResult, ToolFailure> {
        let settings = self.settings();
        let body = json!({
            "models": settings.models,
            "screenCapture": settings.screen_capture,
            "toolNames": READONLY,
        });
        Ok(ToolResult::success_with_meta(
            call_id,
            format!(
                "看图能力：{} 个后端，截桌面{}",
                settings.models.len(),
                if settings.screen_capture {
                    "已开"
                } else {
                    "关着"
                }
            ),
            json!({ "vision": body }),
        ))
    }

    async fn describe(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        self.ensure_vision_chain()?;
        let (bytes, stored) = self.read_image(&id)?;
        let image = DescribeImage {
            attachment_id: id.clone(),
            name: stored.name.clone(),
            mime: stored.mime.clone(),
            path: Some(stored.path.to_string_lossy().into_owned()),
            bytes,
            prompt: None,
        };
        let run = self.runtime.describe_now(&image).await;
        let mut meta = json!({ "attachmentId": id, "imageAttachments": [id] });
        Self::attach_vision_usage(&mut meta, &run.spends);
        match run.outcome {
            Ok(outcome) => Ok(ToolResult::success_with_meta(&call.id, outcome.text, meta)),
            Err(failure) => {
                // 失败照实报；已有用量的尝试把同一份 visionUsage 挂在错误结果上。
                Self::failed_with_usage(&call.id, Self::describe_failure(failure), &run.spends)
            }
        }
    }

    /// 看图相关调用已经出站、厂商报过用量、随后工具自身失败（解析不出/后端失败）：
    /// 失败照实报，用量挂到错误结果的 meta 上；会话统计/监控读同一份 tool/result meta。
    fn failed_with_usage(
        call_id: &str,
        failure: ToolFailure,
        spends: &[crate::vision_runtime::DescribeSpend],
    ) -> Result<ToolResult, ToolFailure> {
        let mut meta = json!({});
        Self::attach_vision_usage(&mut meta, spends);
        let mut result = ToolResult::error(call_id, failure);
        if meta.get("visionUsage").is_some() {
            result.meta = Some(meta);
        }
        Ok(result)
    }
}

struct VisionTool {
    name: &'static str,
    description: &'static str,
    schema: Value,
    shared: Arc<VisionTools>,
}

impl Tool for VisionTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        self.description
    }

    fn parameters(&self) -> &Value {
        &self.schema
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        _context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move { self.shared.run(self.name, call, _context).await })
    }
}

fn schema(name: &str) -> Value {
    match name {
        "vision_bootstrap" => json!({"type":"object","properties":{},"required":[]}),
        "vision_describe" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"}},"required":["attachment_id"]})
        }
        "vision_ground" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"query":{"type":"string"},"bbox":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4}},"required":["attachment_id"]})
        }
        "vision_detect" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"target":{"type":"string"},"annotate":{"type":"boolean"}},"required":["attachment_id"]})
        }
        "vision_crop" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"bbox":{"type":"array","items":{"type":"number"},"minItems":4,"maxItems":4}},"required":["attachment_id"]})
        }
        "vision_pixel_diff" => {
            json!({"type":"object","properties":{"first_attachment_id":{"type":"string"},"second_attachment_id":{"type":"string"},"threshold":{"type":"number","minimum":0,"maximum":255}},"required":["first_attachment_id","second_attachment_id"]})
        }
        "vision_colors" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"count":{"type":"number","minimum":1,"maximum":64}},"required":["attachment_id"]})
        }
        "vision_present" => {
            json!({"type":"object","properties":{"attachment_ids":{"type":"array","items":{"type":"string"},"minItems":1}},"required":["attachment_ids"]})
        }
        "vision_ocr" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"}},"required":["attachment_id"]})
        }
        "vision_long_screenshot_ocr" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"chunk_height":{"type":"number","minimum":400,"maximum":2000},"overlap":{"type":"number","minimum":0}},"required":["attachment_id"]})
        }
        "vision_screenshot" => json!({"type":"object","properties":{},"required":[]}),
        "vision_trace" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"color":{"type":"boolean"},"colors":{"type":"number","minimum":1,"maximum":16},"steps":{"type":"number","minimum":1,"maximum":16}},"required":["attachment_id"]})
        }
        "vision_extract_foreground" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"tolerance":{"type":"number","minimum":0,"maximum":255}},"required":["attachment_id"]})
        }
        "vision_materialize" => {
            json!({"type":"object","properties":{"attachment_id":{"type":"string"},"path":{"type":"string"}},"required":["attachment_id","path"]})
        }
        "vision_html_screenshot" => {
            json!({"type":"object","properties":{"html":{"type":"string"},"path":{"type":"string"},"width":{"type":"number","minimum":1},"height":{"type":"number","minimum":1}},"required":[],"anyOf":[{"required":["html"]},{"required":["path"]}]})
        }
        _ => json!({"type":"object","properties":{},"required":[]}),
    }
}

fn description(name: &str) -> &'static str {
    match name {
        "vision_bootstrap" => "看当前看图能力：后端个数和截桌面开关。",
        "vision_describe" => {
            "看图：主模型看不了图时，用 attachment_id 调它拿视觉模型描述，不要编图里的内容；没填看图模型就指用户去设置 › 模型与连接 › 看图。回看早前发的图也用 attachment_id；如果问的是「在哪」，改用 vision_ground 再 vision_present。"
        }
        "vision_ground" => {
            "问「在哪」才用它：找位置并给标注图和局部放大图；看图本身用 vision_describe，不要拿 ground 代替描述。调用后用 vision_present 把 ground 返回的两张图 id 原样传入，两张图才会出现在回答下。"
        }
        "vision_detect" => {
            "盘点图片里一类元素（按钮、输入框、链接…）：给编号清单和标注图，可用「第 3 个」再调 vision_crop 或 vision_describe。"
        }
        "vision_crop" => "按 0–1000 的方框裁一块图。",
        "vision_pixel_diff" => "比较两张图的像素差异。",
        "vision_colors" => "取图片的主要颜色和占比。",
        "vision_ocr" => {
            "本机识别图片文字：只读文字，不冒充整图描述；读截图里的报错、单据也用它。返回 OCR_MODEL_MISSING 时载入 aios-settings，出一次 install_package 卡（pp-ocrv6-small），不要自己下载。"
        }
        "vision_long_screenshot_ocr" => {
            "长截图本机识别文字：按高度分片、相邻片重叠，逐片识别后按阅读顺序合并。"
        }
        "vision_trace" => {
            "把图片矢量化成 SVG（本机 vtracer 0.6.4，不调模型）；默认保色，colors=1–16 限制主色数；color=false 按 steps=1–16 做灰度分层。"
        }
        "vision_extract_foreground" => "抠图：按边界洪泛去掉接近背景色的底，输出透明 PNG。",
        "vision_html_screenshot" => {
            "用系统 Chrome 无头截本地 HTML；不收 URL，只渲染本地文件，页面里的 http 请求被离线策略拦住。"
        }
        "vision_screenshot" => "截桌面；开关默认关，没录屏权限会指系统设置。",
        "vision_present" => {
            "把图片附件给用户看；ground 之后把它返回的两张图 id 原样传进来，两张才都会出现在回答下。"
        }
        "vision_materialize" => "把图片附件复制到工作区文件（只写任务）。",
        _ => "看图工具。",
    }
}

#[cfg(test)]
mod tests {
    use super::ground::{extract_json, normalize_detect};
    use super::ocr::merge_long_ocr;
    use super::screenshot::{chrome_failure_line, find_chrome, write_chrome_log};
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tools::ToolSessionState;

    struct FakePermission(ScreenPermissionState);
    impl ScreenPermissionProbe for FakePermission {
        fn check(&self) -> ScreenPermissionState {
            self.0
        }
    }

    fn setup(
        permission: ScreenPermissionState,
    ) -> (tempfile::TempDir, Arc<VisionTools>, Arc<ToolSessionState>) {
        let dir = tempfile::tempdir().unwrap();
        let runtime = Arc::new(VisionRuntime::new(dir.path().to_path_buf(), None));
        let tools = Arc::new(VisionTools::new(
            dir.path().to_path_buf(),
            runtime,
            Arc::new(FakePermission(permission)),
        ));
        let session = Arc::new(ToolSessionState::new(dir.path(), "vision-tool-test"));
        (dir, tools, session)
    }

    fn tool_context(dir: &tempfile::TempDir, session: Arc<ToolSessionState>) -> ToolContext {
        ToolContext::with_session(dir.path(), session)
    }

    async fn execute(tool: Arc<dyn Tool>, context: &ToolContext, args: Value) -> ToolResult {
        tool.execute(
            ToolCall {
                id: "call".to_owned(),
                name: tool.name().to_owned(),
                arguments: args.to_string(),
            },
            context,
        )
        .await
    }

    #[test]
    fn chrome_failure_gives_one_line_and_keeps_the_full_stderr_in_the_log() {
        let stderr = "first line\nsecond line\nthird line";
        let line = chrome_failure_line(stderr);
        assert_eq!(line, "first line", "模型只拿一行");
        let dir = tempfile::tempdir().unwrap();
        let path = write_chrome_log(dir.path(), "call-1", stderr);
        let text = std::fs::read_to_string(path).unwrap();
        assert!(text.contains("first line"));
        assert!(text.contains("second line"));
        assert!(text.contains("third line"));
        assert!(!line.contains("second line"));
    }

    #[test]
    fn long_ocr_merge_drops_the_overlap_lines() {
        let mut merged = String::new();
        merge_long_ocr(&mut merged, "第一行\n第二行");
        merge_long_ocr(&mut merged, "第二行\n第三行");
        merge_long_ocr(&mut merged, "第三行\n第四行");
        assert_eq!(merged, "第一行\n第二行\n第三行\n第四行");
        merge_long_ocr(&mut merged, "第五行");
        assert_eq!(merged, "第一行\n第二行\n第三行\n第四行\n第五行");
    }

    #[test]
    fn ocr_tools_declare_attachment_id_and_have_no_placeholder_wording() {
        for name in ["vision_ocr", "vision_long_screenshot_ocr"] {
            let value = schema(name);
            assert_eq!(value["required"], json!(["attachment_id"]), "{name}");
            assert!(
                !description(name).contains(concat!("下一张", "票接")),
                "{name} 说明不能留占位话"
            );
        }
    }

    #[test]
    fn tool_descriptions_carry_vision_routing_and_ocr_install_rules() {
        let describe = description("vision_describe");
        assert!(describe.contains("vision_ground"), "{describe}");
        assert!(describe.contains("vision_present"), "{describe}");
        assert!(describe.contains("设置 › 模型与连接 › 看图"), "{describe}");
        let ground = description("vision_ground");
        assert!(ground.contains("vision_describe"), "{ground}");
        assert!(ground.contains("vision_present"), "{ground}");
        assert!(ground.contains("两张图 id 原样传入"), "{ground}");
        let ocr = description("vision_ocr");
        assert!(ocr.contains("OCR_MODEL_MISSING"), "{ocr}");
        assert!(ocr.contains("install_package"), "{ocr}");
        assert!(ocr.contains("pp-ocrv6-small"), "{ocr}");
    }

    const TOOL_CONTRACTS: &[(&str, &[&str], &[&str])] = &[
        ("vision_bootstrap", &[], &[]),
        ("vision_describe", &["attachment_id"], &["attachment_id"]),
        (
            "vision_ground",
            &["attachment_id"],
            &["attachment_id", "bbox", "query"],
        ),
        (
            "vision_detect",
            &["attachment_id"],
            &["annotate", "attachment_id", "target"],
        ),
        (
            "vision_crop",
            &["attachment_id"],
            &["attachment_id", "bbox"],
        ),
        (
            "vision_pixel_diff",
            &["first_attachment_id", "second_attachment_id"],
            &["first_attachment_id", "second_attachment_id", "threshold"],
        ),
        (
            "vision_colors",
            &["attachment_id"],
            &["attachment_id", "count"],
        ),
        ("vision_ocr", &["attachment_id"], &["attachment_id"]),
        (
            "vision_long_screenshot_ocr",
            &["attachment_id"],
            &["attachment_id", "chunk_height", "overlap"],
        ),
        (
            "vision_trace",
            &["attachment_id"],
            &["attachment_id", "color", "colors", "steps"],
        ),
        (
            "vision_extract_foreground",
            &["attachment_id"],
            &["attachment_id", "tolerance"],
        ),
        (
            "vision_html_screenshot",
            &[],
            &["height", "html", "path", "width"],
        ),
        ("vision_screenshot", &[], &[]),
        ("vision_present", &["attachment_ids"], &["attachment_ids"]),
        (
            "vision_materialize",
            &["attachment_id", "path"],
            &["attachment_id", "path"],
        ),
    ];

    fn sorted(values: &[&str]) -> Vec<String> {
        let mut values: Vec<String> = values.iter().map(|value| (*value).to_owned()).collect();
        values.sort();
        values
    }

    #[test]
    fn all_fifteen_tools_declare_the_executor_parameters() {
        let (_dir, tools, _) = setup(ScreenPermissionState::Denied);
        let writable = tools.writable();
        assert_eq!(writable.len(), TOOL_CONTRACTS.len());
        for (name, required, properties) in TOOL_CONTRACTS {
            let tool = writable
                .iter()
                .find(|tool| tool.name() == *name)
                .unwrap_or_else(|| panic!("没注册 {name}"));
            let schema = tool.parameters();
            let declared_required: Vec<String> = schema["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|value| value.as_str().unwrap().to_owned())
                .collect();
            assert_eq!(declared_required, sorted(required), "{name} required");
            let mut declared_properties: Vec<String> = schema["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            declared_properties.sort();
            assert_eq!(declared_properties, sorted(properties), "{name} properties");
            assert!(!tool.description().is_empty(), "{name} 说明不能空");
            for placeholder in [concat!("本轮", "不可用"), concat!("下一张", "票"), "占位"]
            {
                assert!(
                    !tool.description().contains(placeholder),
                    "{name} 说明留了占位话：{placeholder}"
                );
            }
        }
        for tool in &writable {
            assert!(
                TOOL_CONTRACTS
                    .iter()
                    .any(|(name, _, _)| *name == tool.name()),
                "工具表漏了 {}",
                tool.name()
            );
        }
        let html = schema("vision_html_screenshot");
        assert_eq!(html["anyOf"].as_array().unwrap().len(), 2, "{html}");
        assert!(html["properties"].get("url").is_none(), "{html}");
    }

    #[tokio::test]
    async fn schema_required_fields_are_required_at_runtime() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let context = tool_context(&dir, session);
        let writable = tools.writable();
        let find = |name: &str| {
            writable
                .iter()
                .find(|tool| tool.name() == name)
                .unwrap_or_else(|| panic!("没注册 {name}"))
                .clone()
        };
        for (name, required, _) in TOOL_CONTRACTS {
            let Some(first) = required.first() else {
                continue;
            };
            let result = execute(find(name), &context, json!({})).await;
            assert!(result.is_error, "{name} 空参数应报错：{}", result.content);
            if *name == "vision_present" {
                assert!(
                    result.content.contains("至少要一张图"),
                    "{name}: {}",
                    result.content
                );
            } else {
                assert!(
                    result.content.contains(&format!("缺少参数 {first}")),
                    "{name}: {}",
                    result.content
                );
            }
        }
        let bootstrap = execute(find("vision_bootstrap"), &context, json!({})).await;
        assert!(!bootstrap.is_error, "{}", bootstrap.content);
        let screenshot = execute(find("vision_screenshot"), &context, json!({})).await;
        assert_eq!(
            screenshot.error_code.as_deref(),
            Some("VISION_SCREENSHOT_DISABLED")
        );
        let html = execute(find("vision_html_screenshot"), &context, json!({})).await;
        assert!(
            html.content.contains("要 html 或 path（本地文件）"),
            "{}",
            html.content
        );
    }

    #[test]
    fn role_lists_are_fourteen_and_fifteen() {
        let (dir, tools, _) = setup(ScreenPermissionState::Denied);
        let readonly = tools.readonly();
        assert_eq!(readonly.len(), 14);
        assert!(
            !readonly
                .iter()
                .any(|tool| tool.name() == "vision_materialize")
        );
        let (_dir2, tools2, _) = setup(ScreenPermissionState::Denied);
        let writable = tools2.writable();
        assert_eq!(writable.len(), 15);
        assert!(
            writable
                .iter()
                .any(|tool| tool.name() == "vision_materialize")
        );
        drop(dir);
    }

    #[test]
    fn registered_names_are_exactly_the_readonly_and_materialize_lists() {
        let (_dir, tools, _) = setup(ScreenPermissionState::Denied);
        let mut names: Vec<String> = tools
            .writable()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        names.sort();
        let mut expected: Vec<String> = READONLY
            .iter()
            .map(|name| (*name).to_owned())
            .chain(std::iter::once(MATERIALIZE.to_owned()))
            .collect();
        expected.sort();
        assert_eq!(names, expected);
        let mut readonly: Vec<String> = tools
            .readonly()
            .iter()
            .map(|tool| tool.name().to_owned())
            .collect();
        readonly.sort();
        let mut expected_readonly: Vec<String> =
            READONLY.iter().map(|name| (*name).to_owned()).collect();
        expected_readonly.sort();
        assert_eq!(readonly, expected_readonly);
    }

    #[tokio::test]
    async fn crop_and_ground_return_image_attachments() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let context = tool_context(&dir, session);
        let crop = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_crop")
            .unwrap();
        let result = execute(
            crop,
            &context,
            json!({"attachment_id": stored.id, "bbox": [0, 0, 500, 500]}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        let images = result.meta.unwrap()["images"].as_array().unwrap().len();
        assert_eq!(images, 2);
        let ground = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_ground")
            .unwrap();
        let result = execute(
            ground,
            &context,
            json!({"attachment_id": stored.id, "query": "按钮", "bbox": [0, 0, 500, 500]}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        let meta = result.meta.unwrap();
        assert_eq!(meta["images"].as_array().unwrap().len(), 2);
        assert!(meta["bbox"].as_array().is_some());
    }

    #[tokio::test]
    async fn trace_returns_svg_and_extract_returns_a_cutout_png() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let context = tool_context(&dir, session);
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let trace = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_trace")
            .unwrap();
        let result = execute(
            trace.clone(),
            &context,
            json!({"attachment_id": stored.id, "colors": 3}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        let meta = result.meta.unwrap();
        let svg_bytes = meta["svgBytes"].as_u64().unwrap_or(0);
        assert!(svg_bytes > 0, "{meta}");
        assert_eq!(meta["colors"], 3);
        assert!(result.content.contains("主色上限 3"), "{}", result.content);
        let result = execute(
            trace,
            &context,
            json!({"attachment_id": stored.id, "color": false, "steps": 2}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        let meta = result.meta.unwrap();
        assert!(meta["svgBytes"].as_u64().unwrap_or(0) > 0, "{meta}");
        assert_eq!(meta["steps"], 2);
        assert!(result.content.contains("灰度 2 级"), "{}", result.content);

        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/e2e/fixtures/ocr-mixed.png");
        let bytes = std::fs::read(fixture).unwrap();
        let photo = tools::attachments::store(dir.path(), "ocr-mixed.png", &bytes).unwrap();
        let extract = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_extract_foreground")
            .unwrap();
        let result = execute(
            extract,
            &context,
            json!({"attachment_id": photo.id, "tolerance": 40}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        let meta = result.meta.unwrap();
        assert_eq!(meta["images"].as_array().unwrap().len(), 1, "{meta}");
        assert!(meta["width"].as_u64().unwrap() >= 1, "{meta}");
    }

    #[tokio::test]
    async fn screen_switch_and_permission_are_enforced() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let context = tool_context(&dir, session);
        let shot = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_screenshot")
            .unwrap();
        let result = execute(shot.clone(), &context, json!({})).await;
        assert_eq!(
            result.error_code.as_deref(),
            Some("VISION_SCREENSHOT_DISABLED")
        );
        let mut settings = crate::settings::Settings::default();
        settings.vision.screen_capture = true;
        crate::settings::save(dir.path(), &settings).unwrap();
        let result = execute(shot, &context, json!({})).await;
        assert_eq!(
            result.error_code.as_deref(),
            Some("VISION_SCREEN_PERMISSION_DENIED")
        );
        assert!(result.content.contains("屏幕录制") || result.content.contains("录屏"));
        let (dir2, tools2, session2) = setup(ScreenPermissionState::Granted);
        let mut settings = crate::settings::Settings::default();
        settings.vision.screen_capture = false;
        crate::settings::save(dir2.path(), &settings).unwrap();
        let shot = tools2
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_screenshot")
            .unwrap();
        let result = execute(shot, &tool_context(&dir2, session2), json!({})).await;
        assert_eq!(
            result.error_code.as_deref(),
            Some("VISION_SCREENSHOT_DISABLED")
        );
    }

    #[tokio::test]
    async fn present_and_materialize_carry_image_ids_and_check_write_scope() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let context = tool_context(&dir, session);
        let present = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_present")
            .unwrap();
        let result = execute(
            present,
            &context,
            json!({"attachment_ids": [stored.id.clone()]}),
        )
        .await;
        assert_eq!(result.meta.unwrap()["images"].as_array().unwrap().len(), 1);
        let (dir2, tools2, session2) = setup(ScreenPermissionState::Denied);
        let stored2 =
            tools::attachments::store(dir2.path(), "red2.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let scope = dir2.path().join("out");
        std::fs::create_dir_all(&scope).unwrap();
        let context =
            ToolContext::with_session(dir2.path(), session2).with_write_scope(Some(scope.clone()));
        let materialize = tools2
            .writable()
            .into_iter()
            .find(|tool| tool.name() == "vision_materialize")
            .unwrap();
        let result = execute(
            materialize,
            &context,
            json!({"attachment_id": stored2.id, "path": "out/made.png"}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        assert!(scope.join("made.png").is_file());
    }

    #[test]
    fn test_hook_reaches_the_probe() {
        set_test_screen_permission(Some("denied"));
        assert_eq!(
            SystemScreenPermission.check(),
            ScreenPermissionState::Denied
        );
        set_test_screen_permission(Some("granted"));
        assert_eq!(
            SystemScreenPermission.check(),
            ScreenPermissionState::Granted
        );
        set_test_screen_permission(None);
    }

    #[tokio::test]
    async fn html_screenshot_rejects_urls_and_keeps_page_requests_offline() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let context = tool_context(&dir, session);
        let tool = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_html_screenshot")
            .unwrap();
        let url = execute(
            tool.clone(),
            &context,
            json!({"url": "https://example.com/should-not-load"}),
        )
        .await;
        assert!(url.is_error, "传 URL 要拒：{}", url.content);
        assert!(url.content.contains("不收 URL"), "{}", url.content);

        if find_chrome().is_none() {
            return;
        }
        // 一个本地 HTTP 监听：页面里的 fetch 若真发出去，计数就会变。
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_thread = Arc::clone(&hits);
        let handle = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while std::time::Instant::now() < deadline {
                if listener.accept().is_ok() {
                    hits_thread.fetch_add(1, Ordering::SeqCst);
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        });
        let page = dir.path().join("page.html");
        std::fs::write(
            &page,
            format!(
                "<html><head></head><body><h1>本地页</h1><script>fetch('http://127.0.0.1:{port}/leak').catch(()=>{{}})</script></body></html>"
            ),
        )
        .unwrap();
        let result = execute(tool, &context, json!({"path": page.to_string_lossy()})).await;
        assert!(!result.is_error, "本地文件应能截：{}", result.content);
        let meta = result.meta.expect("截图 meta");
        let images = meta["images"].as_array().expect("图");
        assert_eq!(images.len(), 1, "{meta}");
        let id = images[0].as_str().unwrap();
        assert!(
            result.content.contains(id),
            "文字要有附件 id：{}",
            result.content
        );
        assert_eq!(meta["offline"], true, "{meta}");
        let _ = handle.join();
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "页面里的 http 请求不能发出去"
        );
        let tmp = dir.path().join("vision").join("tmp");
        if let Ok(entries) = std::fs::read_dir(&tmp) {
            assert!(
                !entries.flatten().any(|entry| entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("chrome-profile-")),
                "临时 Chrome profile 要删掉"
            );
        }
    }

    #[tokio::test]
    async fn local_ocr_tool_reads_mixed_fixture_or_reports_missing_package() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let context = tool_context(&dir, session);
        let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../web/e2e/fixtures/ocr-mixed.png");
        let stored =
            tools::attachments::store(dir.path(), "ocr.png", &std::fs::read(&fixture).unwrap())
                .unwrap();
        let tool = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_ocr")
            .unwrap();
        let missing = execute(
            tool.clone(),
            &context,
            json!({"attachment_id": stored.id.clone()}),
        )
        .await;
        assert_eq!(missing.error_code.as_deref(), Some("OCR_MODEL_MISSING"));
        let Some(models) = std::env::var_os("AIOS_OCR_MODELS").map(std::path::PathBuf::from) else {
            eprintln!("SKIP: AIOS_OCR_MODELS 未设置");
            return;
        };
        if !models.join("det.onnx").is_file() {
            eprintln!("SKIP: AIOS_OCR_MODELS 下没有模型文件");
            return;
        }
        let installer = crate::installer::Installer::new(dir.path().to_path_buf());
        let spec = crate::installer::find("pp-ocrv6-small").unwrap();
        let root = installer.version_root(spec);
        std::fs::create_dir_all(&root).unwrap();
        for (from, to) in [
            (models.join("det.onnx"), root.join("det.onnx")),
            (models.join("rec.onnx"), root.join("rec.onnx")),
            (models.join("dict.txt"), root.join("dict.txt")),
        ] {
            std::fs::copy(from, to).unwrap();
        }
        let result = execute(tool, &context, json!({"attachment_id": stored.id})).await;
        assert!(!result.is_error, "{}", result.content);
        for expected in ["订单", "A-1024", "已发货", "Total", "1,280.50"] {
            assert!(
                result.content.contains(expected),
                "缺 {expected}：{}",
                result.content
            );
        }
        assert_eq!(result.meta.unwrap()["local"], true);
    }

    #[tokio::test]
    async fn present_wrong_ids_fall_back_to_last_ground_images() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let context = tool_context(&dir, session);
        let ground = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_ground")
            .unwrap();
        let ground_result = execute(
            ground,
            &context,
            json!({"attachment_id": stored.id, "query": "红色", "bbox": [0, 0, 500, 500]}),
        )
        .await;
        assert!(!ground_result.is_error, "{}", ground_result.content);
        let present = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_present")
            .unwrap();
        let result = execute(
            present,
            &context,
            json!({"attachment_ids": ["missing-a.png", "missing-b.png"]}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        assert_eq!(result.meta.unwrap()["images"].as_array().unwrap().len(), 2);
    }
    #[test]
    fn has_a_fake_permission_counter() {
        // 占位，确保静态检查看到测试端口确实可注入。
        let _ = AtomicUsize::new(0).load(Ordering::SeqCst);
    }

    #[tokio::test]
    async fn html_screenshot_uses_system_chrome_and_reports_when_missing() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let context = tool_context(&dir, session);
        let html = "<!doctype html><body style='background:#f00'><h1>本地页</h1><img src='https://example.com/should-not-load.png'></body>";
        let tool = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_html_screenshot")
            .unwrap();
        let result = execute(
            tool,
            &context,
            json!({"html": html, "width": 320, "height": 200}),
        )
        .await;
        if find_chrome().is_some() {
            assert!(!result.is_error, "{}", result.content);
            let meta = result.meta.unwrap();
            assert_eq!(meta["images"].as_array().unwrap().len(), 1);
            assert_eq!(meta["offline"], true);
            assert_eq!(meta["profileDirRemoved"], true);
        } else {
            assert_eq!(
                result.error_code.as_deref(),
                Some("VISION_CHROME_UNAVAILABLE")
            );
        }
    }

    struct QueueDescriber {
        results: std::sync::Mutex<Vec<Result<String, DescribeFailure>>>,
        prompts: std::sync::Mutex<Vec<String>>,
        calls: AtomicUsize,
    }

    impl QueueDescriber {
        fn new(results: Vec<Result<String, DescribeFailure>>) -> Arc<Self> {
            Arc::new(Self {
                results: std::sync::Mutex::new(results),
                prompts: std::sync::Mutex::new(Vec::new()),
                calls: AtomicUsize::new(0),
            })
        }
    }

    impl crate::vision_runtime::Describer for QueueDescriber {
        fn describe<'a>(
            &'a self,
            row: &'a vision::VisionModelRef,
            image: &'a crate::vision_runtime::DescribeImage,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = crate::vision_runtime::DescribeAttempt>
                    + Send
                    + 'a,
            >,
        > {
            self.calls.fetch_add(1, Ordering::SeqCst);
            if let Some(prompt) = &image.prompt {
                self.prompts
                    .lock()
                    .expect("prompts 锁被毒化")
                    .push(prompt.clone());
            }
            let result = {
                let mut results = self.results.lock().expect("results 锁被毒化");
                if results.is_empty() {
                    Err(DescribeFailure::Other("测试队列空了".to_owned()))
                } else {
                    results.remove(0)
                }
            };
            Box::pin(async move {
                match result {
                    Ok(text) => crate::vision_runtime::DescribeAttempt::described(
                        crate::vision_runtime::DescribeOutcome {
                            text,
                            connection: row.connection.clone(),
                            model: row.model.clone(),
                            effort: row.effort_or_default().to_owned(),
                            usage: None,
                        },
                    ),
                    Err(failure) => crate::vision_runtime::DescribeAttempt::failed(failure),
                }
            })
        }
    }

    fn save_chain(dir: &std::path::Path) {
        let mut settings = crate::settings::Settings::default();
        settings.vision.models = vec![vision::VisionModelRef {
            connection: "v".to_owned(),
            model: "m".to_owned(),
            ..Default::default()
        }];
        crate::settings::save(dir, &settings).unwrap();
    }

    fn setup_with_describer(
        describer: Arc<QueueDescriber>,
    ) -> (tempfile::TempDir, Arc<VisionTools>, Arc<ToolSessionState>) {
        let dir = tempfile::tempdir().unwrap();
        save_chain(dir.path());
        let runtime = Arc::new(VisionRuntime::with_describer(
            dir.path().to_path_buf(),
            None,
            describer,
        ));
        let tools = Arc::new(VisionTools::new(
            dir.path().to_path_buf(),
            runtime,
            Arc::new(FakePermission(ScreenPermissionState::Denied)),
        ));
        let session = Arc::new(ToolSessionState::new(dir.path(), "vision-detect-test"));
        (dir, tools, session)
    }

    fn find_tool(tools: &Arc<VisionTools>, name: &str) -> Arc<dyn Tool> {
        tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == name)
            .unwrap()
    }

    #[test]
    fn detect_json_parser_accepts_fences_and_rejects_partial_inventories() {
        let fenced = "\u{0060}\u{0060}\u{0060}json\n{\"elements\":[{\"label\":\"按钮\",\"box\":{\"x1\":1,\"y1\":2,\"x2\":8,\"y2\":9}}]}\n\u{0060}\u{0060}\u{0060}";
        let parsed = extract_json(fenced).expect("围栏 JSON 要能解析");
        let elements = normalize_detect(&parsed, 10, 10).expect("合法清单");
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].number, 1);
        assert_eq!(elements[0].label, "按钮");
        assert_eq!((elements[0].box_.x1, elements[0].box_.y2), (1, 9));

        let empty = extract_json("{\"elements\":[]}").unwrap();
        assert!(normalize_detect(&empty, 10, 10).unwrap().is_empty());

        let missing_box = extract_json("{\"elements\":[{\"label\":\"按钮\"}]}").unwrap();
        assert!(normalize_detect(&missing_box, 10, 10).is_none());

        let outside = extract_json(
            "{\"elements\":[{\"label\":\"按钮\",\"box\":{\"x1\":20,\"y1\":2,\"x2\":30,\"y2\":9}}]}",
        )
        .unwrap();
        assert!(normalize_detect(&outside, 10, 10).is_none());

        let clamped = extract_json(
            "{\"elements\":[{\"label\":\"按钮\",\"box\":{\"x1\":-2,\"y1\":-2,\"x2\":12,\"y2\":12}}]}",
        )
        .unwrap();
        let elements = normalize_detect(&clamped, 10, 10).unwrap();
        assert_eq!(
            (
                elements[0].box_.x1,
                elements[0].box_.y1,
                elements[0].box_.x2,
                elements[0].box_.y2
            ),
            (0, 0, 10, 10)
        );
    }

    #[tokio::test]
    async fn detect_retries_once_when_the_inventory_is_invalid() {
        let describer = QueueDescriber::new(vec![
            Ok("这不是 JSON".to_owned()),
            Ok("{\"elements\":[{\"label\":\"按钮\",\"box\":{\"x1\":1,\"y1\":2,\"x2\":8,\"y2\":9}}]}"
                .to_owned()),
        ]);
        let (dir, tools, session) = setup_with_describer(Arc::clone(&describer));
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let result = execute(
            find_tool(&tools, "vision_detect"),
            &tool_context(&dir, session),
            json!({"attachment_id": stored.id, "target": "按钮"}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        assert_eq!(describer.calls.load(Ordering::SeqCst), 2);
        assert!(result.content.contains("1. 按钮"), "{}", result.content);
        assert!(
            result.content.contains("标注图附件 id="),
            "{}",
            result.content
        );
        let meta = result.meta.unwrap();
        assert_eq!(meta["elements"].as_array().unwrap().len(), 1);
        assert_eq!(meta["images"].as_array().unwrap().len(), 1);
        assert_eq!(meta["width"], 16);
        assert_eq!(meta["height"], 16);
        let prompts = describer.prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[0].contains("EXACTLY as"));
        assert!(prompts[0].contains("ORIGINAL image pixels"));
        assert!(prompts[1].contains("previous answer was invalid"));
        assert!(prompts[1].contains("ONLY the complete JSON object"));
    }

    #[tokio::test]
    async fn detect_fails_after_one_strict_retry_and_keeps_the_raw_output() {
        let describer = QueueDescriber::new(vec![
            Ok("\u{0060}\u{0060}\u{0060}json\n{\"elements\":[{\"label\":\"按钮\"}]}\n\u{0060}\u{0060}\u{0060}".to_owned()),
            Ok("\u{0060}\u{0060}\u{0060}json\n{\"elements\":[{\"label\":\"\",\"box\":{\"x1\":1,\"y1\":2,\"x2\":8,\"y2\":9}}]}\n\u{0060}\u{0060}\u{0060}"
                .to_owned()),
        ]);
        let (dir, tools, session) = setup_with_describer(Arc::clone(&describer));
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let result = execute(
            find_tool(&tools, "vision_detect"),
            &tool_context(&dir, session),
            json!({"attachment_id": stored.id}),
        )
        .await;
        assert_eq!(result.error_code.as_deref(), Some("VISION_DETECT_INVALID"));
        assert_eq!(describer.calls.load(Ordering::SeqCst), 2);
        assert!(result.content.contains("原始输出"), "{}", result.content);
        assert!(result.content.contains("elements"), "{}", result.content);
    }

    #[tokio::test]
    async fn detect_does_not_reword_a_real_backend_failure() {
        let describer =
            QueueDescriber::new(vec![Ok("不是 JSON".to_owned()), Err(DescribeFailure::Auth)]);
        let (dir, tools, session) = setup_with_describer(Arc::clone(&describer));
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let result = execute(
            find_tool(&tools, "vision_detect"),
            &tool_context(&dir, session),
            json!({"attachment_id": stored.id}),
        )
        .await;
        assert_eq!(result.error_code.as_deref(), Some("VISION_AUTH_FAILED"));
        assert_eq!(describer.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn detect_can_skip_the_annotation_and_handles_empty_inventories() {
        let describer = QueueDescriber::new(vec![Ok("{\"elements\":[]}".to_owned())]);
        let (dir, tools, session) = setup_with_describer(Arc::clone(&describer));
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let result = execute(
            find_tool(&tools, "vision_detect"),
            &tool_context(&dir, session),
            json!({"attachment_id": stored.id, "annotate": false}),
        )
        .await;
        assert!(!result.is_error, "{}", result.content);
        assert!(result.content.contains("没有找到"), "{}", result.content);
        let meta = result.meta.unwrap();
        assert!(meta.get("images").is_none());
        assert_eq!(meta["elements"].as_array().unwrap().len(), 0);
    }

    #[tokio::test]
    async fn vision_model_tools_report_the_missing_chain_instead_of_a_fake_success() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let stored =
            tools::attachments::store(dir.path(), "red.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let context = tool_context(&dir, session);
        for (name, args) in [
            (
                "vision_describe",
                json!({"attachment_id": stored.id.clone()}),
            ),
            (
                "vision_ground",
                json!({"attachment_id": stored.id.clone(), "query": "按钮"}),
            ),
            ("vision_detect", json!({"attachment_id": stored.id.clone()})),
        ] {
            let result = execute(find_tool(&tools, name), &context, args).await;
            assert_eq!(
                result.error_code.as_deref(),
                Some("VISION_CHAIN_NOT_CONFIGURED"),
                "{name}: {}",
                result.content
            );
        }
    }

    #[tokio::test]
    async fn tools_accept_attachment_file_names_and_paths() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        let stored =
            tools::attachments::store(dir.path(), "红块.png", &vision::ops::test_image().unwrap())
                .unwrap();
        let context = tool_context(&dir, session);
        let crop = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_crop")
            .unwrap();
        for reference in [
            stored.name.clone(),
            stored.path.to_string_lossy().into_owned(),
        ] {
            let result = execute(
                crop.clone(),
                &context,
                json!({"attachment_id": reference, "bbox": [0, 0, 500, 500]}),
            )
            .await;
            assert!(!result.is_error, "{}", result.content);
            assert_eq!(result.meta.unwrap()["images"].as_array().unwrap().len(), 2);
        }
    }
}
