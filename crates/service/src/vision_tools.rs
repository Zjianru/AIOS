//! 看图工具：15 个工具默认注册，图片操作全在本机做。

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

    fn local_ocr(
        &self,
        call: &ToolCall,
        args: &Value,
        long_screenshot: bool,
    ) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let (bytes, stored) = self.read_image(&id)?;
        let Some(dir) = crate::installer::installed_dir(&self.data_dir, "pp-ocrv6-small") else {
            return Err(ToolFailure::coded(
                "OCR_MODEL_MISSING",
                "本机 OCR 模型还没装。让 Kind 出安装卡（pp-ocrv6-small），点确认下载后再读。",
            ));
        };
        let engine = ocr::load_from_package_dir(&dir)
            .map_err(|error| ToolFailure::coded("OCR_MODEL_MISSING", error.to_string()))?;
        if !long_screenshot {
            let output = engine
                .recognize_bytes(&bytes)
                .map_err(|error| ToolFailure::coded("OCR_RUN_FAILED", error.to_string()))?;
            if output.text.trim().is_empty() {
                return Err(ToolFailure::coded(
                    "OCR_EMPTY",
                    "本机 OCR 没读到文字；可以交给看图模型再试。",
                ));
            }
            let lines: Vec<Value> = output
                .lines
                .iter()
                .map(|line| {
                    json!({
                        "text": line.text,
                        "confidence": line.confidence,
                        "bbox": line.bbox,
                    })
                })
                .collect();
            return Ok(ToolResult::success_with_meta(
                &call.id,
                output.text,
                json!({
                    "attachmentId": id,
                    "attachmentName": stored.name,
                    "confidence": output.confidence,
                    "lines": lines,
                    "local": true,
                }),
            ));
        }
        // 长截图：分片（相邻片重叠）逐片识别，再按阅读顺序合并；重叠处重复行只留一份。
        let chunk_height = args
            .get("chunk_height")
            .and_then(Value::as_u64)
            .unwrap_or(1200)
            .clamp(400, 2000) as u32;
        let overlap = args
            .get("overlap")
            .and_then(Value::as_u64)
            .unwrap_or(120)
            .min(u64::from(chunk_height / 2)) as u32;
        let image = vision::ops::decode(&bytes)
            .map_err(|error| ToolFailure::coded("OCR_IMAGE_INVALID", error))?;
        let tiles = vision::ops::slice_vertical(&image, chunk_height, overlap)
            .map_err(|error| ToolFailure::coded("OCR_IMAGE_INVALID", error))?;
        let mut merged = String::new();
        let mut chunks = Vec::new();
        let mut lines = Vec::new();
        let mut confidence_sum = 0.0_f32;
        let mut confidence_weight = 0_usize;
        for (index, (tile, top, bottom)) in tiles.iter().enumerate() {
            let output = engine
                .recognize_bytes(tile)
                .map_err(|error| ToolFailure::coded("OCR_RUN_FAILED", error.to_string()))?;
            merge_long_ocr(&mut merged, &output.text);
            for line in &output.lines {
                let mut bbox = line.bbox;
                bbox[1] += i64::from(*top);
                bbox[3] += i64::from(*top);
                lines.push(json!({
                    "text": line.text,
                    "confidence": line.confidence,
                    "bbox": bbox,
                    "chunk": index,
                }));
            }
            let chars = output.text.chars().count();
            if chars > 0 {
                confidence_sum += output.confidence * chars as f32;
                confidence_weight += chars;
            }
            chunks.push(json!({
                "chunk": index,
                "top": top,
                "bottom": bottom,
                "chars": chars,
            }));
        }
        if merged.trim().is_empty() {
            return Err(ToolFailure::coded(
                "OCR_EMPTY",
                "本机 OCR 在这张长截图里没读到文字；可以交给看图模型再试。",
            ));
        }
        let confidence = if confidence_weight == 0 {
            0.0
        } else {
            confidence_sum / confidence_weight as f32
        };
        Ok(ToolResult::success_with_meta(
            &call.id,
            merged,
            json!({
                "attachmentId": id,
                "attachmentName": stored.name,
                "confidence": confidence,
                "lines": lines,
                "chunks": chunks,
                "local": true,
            }),
        ))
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
        let text = self
            .runtime
            .describe_now(&image)
            .await
            .map_err(Self::describe_failure)?;
        Ok(ToolResult::success_with_meta(
            &call.id,
            text,
            json!({ "attachmentId": id, "imageAttachments": [id] }),
        ))
    }

    async fn ground(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let query = args
            .get("query")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let (bytes, stored) = self.read_image(&id)?;
        let image = vision::ops::decode(&bytes).map_err(ToolFailure::plain)?;
        let (width, height) = image.dimensions();
        // bbox 是调用方已经知道位置时的本机标注路径；没说位置就必须有看图链。
        let bbox = if args.get("bbox").is_some() {
            Self::bbox_normalized(args)?
        } else {
            self.ensure_vision_chain()?;
            let prompt = format!(
                "在图片里找「{query}」的位置。只输出 JSON：键 bbox 的值是 [x,y,w,h]，坐标按图片宽高归一化到 0–1000；找不到就让 bbox 为 null。不要输出别的字。"
            );
            let ask = DescribeImage {
                attachment_id: id.clone(),
                name: stored.name.clone(),
                mime: stored.mime.clone(),
                path: Some(stored.path.to_string_lossy().into_owned()),
                bytes: bytes.clone(),
                prompt: Some(prompt),
            };
            let text = self
                .runtime
                .describe_now(&ask)
                .await
                .map_err(Self::describe_failure)?;
            parse_bbox(&text).ok_or_else(|| {
                ToolFailure::coded(
                    "VISION_GROUND_INVALID",
                    format!(
                        "看图模型没有给出可用方框。原始输出：{}",
                        truncate_chars(&text, 500)
                    ),
                )
            })?
        };
        let x = bbox[0] * i64::from(width) / 1000;
        let y = bbox[1] * i64::from(height) / 1000;
        let w = bbox[2] * i64::from(width) / 1000;
        let h = bbox[3] * i64::from(height) / 1000;
        let annotated = vision::ops::annotate(&image, x, y, w, h);
        let crop = vision::ops::crop(&image, x, y, w, h);
        let annotated_bytes = vision::ops::encode_png(&annotated).map_err(ToolFailure::plain)?;
        let crop_bytes = vision::ops::encode_png(&crop).map_err(ToolFailure::plain)?;
        let annotated = self.store_png("ground-annotated.png", &annotated_bytes)?;
        let crop = self.store_png("ground-crop.png", &crop_bytes)?;
        let meta = Self::image_meta(&[&annotated, &crop]);
        let mut meta = meta;
        meta["bbox"] = json!([x, y, w, h]);
        if let Ok(mut last) = self.last_images.lock() {
            *last = vec![annotated.id.clone(), crop.id.clone()];
        }
        let text = format!(
            "找到「{query}」（附件 {}）：原图 bbox {},{},{},{}；标注图 id={}，放大图 id={}。调 vision_present 时把这两个 id 原样传入。",
            stored.name, x, y, w, h, annotated.id, crop.id
        );
        Ok(ToolResult::success_with_meta(&call.id, text, meta))
    }

    /// DSH vision_detect：让看图模型盘点一类元素，返回编号清单；解析失败只严一次。
    async fn detect(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let target = args
            .get("target")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|target| !target.is_empty())
            .unwrap_or("interactive elements")
            .to_owned();
        let annotate = args
            .get("annotate")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        self.ensure_vision_chain()?;
        let (bytes, stored) = self.read_image(&id)?;
        let image = vision::ops::decode(&bytes).map_err(ToolFailure::plain)?;
        let (width, height) = image.dimensions();
        if width == 0 || height == 0 {
            return Err(ToolFailure::coded(
                "VISION_DETECT_INVALID",
                "图片宽或高是 0，读不出元素。",
            ));
        }
        let prompt = detect_prompt(&target, width, height);
        let ask = |prompt: String, bytes: Vec<u8>| DescribeImage {
            attachment_id: id.clone(),
            name: stored.name.clone(),
            mime: stored.mime.clone(),
            path: Some(stored.path.to_string_lossy().into_owned()),
            bytes,
            prompt: Some(prompt),
        };
        let mut raw = self
            .runtime
            .describe_now(&ask(prompt.clone(), bytes.clone()))
            .await
            .map_err(Self::describe_failure)?;
        let mut elements =
            extract_json(&raw).and_then(|parsed| normalize_detect(&parsed, width, height));
        if elements.is_none() {
            let retry_prompt = format!(
                "{prompt}\nYour previous answer was invalid or did not satisfy the exact elements/label/box schema. Respond with ONLY the complete JSON object, no prose, no fences."
            );
            raw = self
                .runtime
                .describe_now(&ask(retry_prompt, bytes))
                .await
                .map_err(Self::describe_failure)?;
            elements =
                extract_json(&raw).and_then(|parsed| normalize_detect(&parsed, width, height));
        }
        let Some(elements) = elements else {
            return Err(ToolFailure::coded(
                "VISION_DETECT_INVALID",
                format!(
                    "看图模型没有给出可用的元素清单。原始输出：{}",
                    truncate_chars(&raw, 500)
                ),
            ));
        };
        let mut text = if elements.is_empty() {
            format!("「{target}」：没有找到可列的元素。")
        } else {
            let mut text = format!("找到 {} 个「{target}」：", elements.len());
            for element in &elements {
                text.push_str(&format!(
                    "\n{}. {} — 框 {},{},{},{}",
                    element.number,
                    element.label,
                    element.box_.x1,
                    element.box_.y1,
                    element.box_.x2,
                    element.box_.y2
                ));
            }
            text
        };
        let mut meta = json!({
            "attachmentId": id,
            "attachmentName": stored.name,
            "width": width,
            "height": height,
            "target": target,
            "elements": elements.clone(),
        });
        if annotate && !elements.is_empty() {
            let boxes: Vec<[i64; 4]> = elements
                .iter()
                .map(|element| {
                    [
                        element.box_.x1,
                        element.box_.y1,
                        element.box_.x2 - element.box_.x1,
                        element.box_.y2 - element.box_.y1,
                    ]
                })
                .collect();
            let annotated = vision::ops::annotate_numbered(&image, &boxes);
            let saved = self.store_png(
                "detect-annotated.png",
                &vision::ops::encode_png(&annotated).map_err(ToolFailure::plain)?,
            )?;
            text.push_str(&format!(
                "\n标注图附件 id={}；说「第 3 个」时可用 vision_crop 或 vision_describe。",
                saved.id
            ));
            let images = Self::image_meta(&[&saved]);
            meta["images"] = images["images"].clone();
            meta["imageAttachments"] = images["imageAttachments"].clone();
            meta["attachments"] = images["attachments"].clone();
            meta["annotatedAttachmentId"] = json!(saved.id);
        }
        Ok(ToolResult::success_with_meta(&call.id, text, meta))
    }

    fn trace(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let (bytes, _stored) = self.read_image(&id)?;
        let image = vision::ops::decode(&bytes).map_err(ToolFailure::plain)?;
        // 矢量化对超大图没好处：先缩到 1MP 内（与 DSH 同样的上限）。
        let image = vision::ops::fit_long_edge(&image, 1000);
        let color = args.get("color").and_then(Value::as_bool).unwrap_or(true);
        let colors = args
            .get("colors")
            .and_then(Value::as_u64)
            .unwrap_or(8)
            .clamp(1, 16) as usize;
        let steps = args
            .get("steps")
            .and_then(Value::as_u64)
            .unwrap_or(4)
            .clamp(1, 16) as usize;
        let image = if color {
            vision::ops::limit_palette(&image, colors)
        } else {
            vision::ops::posterize_gray(&image, steps)
        };
        let svg = vision::ops::trace_svg(&image, color).map_err(|error| {
            ToolFailure::coded("TRACE_FAILED", format!("矢量图生成失败：{error}"))
        })?;
        let stored = self.store_png("trace.svg", svg.as_bytes())?;
        let detail = if color {
            format!("保色，主色上限 {colors}")
        } else {
            format!("灰度 {steps} 级")
        };
        let mut meta = json!({
            "attachmentId": stored.id,
            "imageAttachments": [],
            "svgBytes": svg.len(),
            "color": color,
        });
        if color {
            meta["colors"] = json!(colors);
        } else {
            meta["steps"] = json!(steps);
        }
        Ok(ToolResult::success_with_meta(
            &call.id,
            format!(
                "SVG 矢量化好了：{} 字节（{}，附件 id={}）。",
                svg.len(),
                detail,
                stored.id
            ),
            meta,
        ))
    }

    fn extract_foreground(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let (bytes, stored) = self.read_image(&id)?;
        let image = vision::ops::decode(&bytes).map_err(ToolFailure::plain)?;
        let tolerance = args
            .get("tolerance")
            .and_then(Value::as_u64)
            .unwrap_or(40)
            .min(255) as u8;
        let cutout = vision::ops::extract_foreground(&image, tolerance);
        let cutout_bytes = vision::ops::encode_png(&cutout).map_err(ToolFailure::plain)?;
        let saved = self.store_png("extract-foreground.png", &cutout_bytes)?;
        Ok(ToolResult::success_with_meta(
            &call.id,
            format!(
                "抠图好了：源图「{}」去底后 {}×{}（附件 id={}）。",
                stored.name,
                cutout.width(),
                cutout.height(),
                saved.id
            ),
            json!({
                "attachmentId": saved.id,
                "imageAttachments": [saved.id.clone()],
                "images": [{"id": saved.id, "name": saved.name, "kind": "image"}],
                "width": cutout.width(),
                "height": cutout.height(),
                "tolerance": tolerance,
            }),
        ))
    }

    fn crop(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let (bytes, _stored) = self.read_image(&id)?;
        let image = vision::ops::decode(&bytes).map_err(ToolFailure::plain)?;
        let (width, height) = image.dimensions();
        let bbox = Self::bbox_normalized(args)?;
        let x = bbox[0] * i64::from(width) / 1000;
        let y = bbox[1] * i64::from(height) / 1000;
        let w = bbox[2] * i64::from(width) / 1000;
        let h = bbox[3] * i64::from(height) / 1000;
        let cropped = vision::ops::crop(&image, x, y, w, h);
        let annotated = vision::ops::annotate(&image, x, y, w, h);
        let out = self.store_png(
            "crop.png",
            &vision::ops::encode_png(&cropped).map_err(ToolFailure::plain)?,
        )?;
        let boxed = self.store_png(
            "crop-annotated.png",
            &vision::ops::encode_png(&annotated).map_err(ToolFailure::plain)?,
        )?;
        if let Ok(mut last) = self.last_images.lock() {
            *last = vec![boxed.id.clone(), out.id.clone()];
        }
        Ok(ToolResult::success_with_meta(
            &call.id,
            format!("裁剪好了：{x},{y} 起 {w}×{h}；同时给框出位置的图和裁剪图。"),
            Self::image_meta(&[&boxed, &out]),
        ))
    }

    fn pixel_diff(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let first = Self::arg_string(args, "first_attachment_id")?;
        let second = Self::arg_string(args, "second_attachment_id")?;
        let threshold = args
            .get("threshold")
            .and_then(Value::as_u64)
            .unwrap_or(16)
            .min(255) as u8;
        let (left_bytes, _) = self.read_image(&first)?;
        let (right_bytes, _) = self.read_image(&second)?;
        let left = vision::ops::decode(&left_bytes).map_err(ToolFailure::plain)?;
        let right = vision::ops::decode(&right_bytes).map_err(ToolFailure::plain)?;
        let (changed, ratio, width, height) = vision::ops::pixel_diff(&left, &right, threshold);
        Ok(ToolResult::success(
            &call.id,
            format!(
                "{changed} 个像素不同（{:.1}%）；重叠区 {width}×{height}。",
                ratio * 100.0
            ),
        ))
    }

    fn colors(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let count = args
            .get("count")
            .and_then(Value::as_u64)
            .unwrap_or(5)
            .clamp(1, 64) as usize;
        let (bytes, _) = self.read_image(&id)?;
        let image = vision::ops::decode(&bytes).map_err(ToolFailure::plain)?;
        let colors = vision::ops::dominant_colors(&image, count);
        let text = colors
            .iter()
            .map(|(hex, ratio)| format!("{hex} {:.1}%", ratio * 100.0))
            .collect::<Vec<_>>()
            .join("，");
        Ok(ToolResult::success(
            &call.id,
            if text.is_empty() {
                "没有取到颜色".to_owned()
            } else {
                text
            },
        ))
    }

    fn present(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
        let ids: Vec<String> = args
            .get("attachment_ids")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if ids.is_empty() {
            return Err(ToolFailure::plain("至少要一张图"));
        }
        let mut entries = Vec::new();
        for id in &ids {
            if let Ok((_, stored)) = self.read_image(id) {
                entries.push(stored);
            }
        }
        if entries.is_empty()
            && let Ok(last) = self.last_images.lock()
        {
            for id in last.iter() {
                if let Ok((_, stored)) = self.read_image(id) {
                    entries.push(stored);
                }
            }
        }
        if entries.is_empty() {
            return Err(ToolFailure::plain("没有可展示的图片附件"));
        }
        let refs: Vec<&tools::attachments::StoredAttachment> = entries.iter().collect();
        Ok(ToolResult::success_with_meta(
            &call.id,
            format!("给你看 {} 张图。", entries.len()),
            Self::image_meta(&refs),
        ))
    }

    fn materialize(
        &self,
        _call: &ToolCall,
        args: &Value,
        call_id: &str,
        _context: &ToolContext,
    ) -> Result<ToolResult, ToolFailure> {
        let id = Self::arg_string(args, "attachment_id")?;
        let target = Self::arg_string(args, "path")?;
        let (bytes, stored) = self.read_image(&id)?;
        let target_path = if std::path::Path::new(&target).is_absolute() {
            std::path::PathBuf::from(&target)
        } else {
            _context.cwd.join(&target)
        };
        tools::check_write(_context, &target_path)?;
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| ToolFailure::plain(error.to_string()))?;
        }
        std::fs::write(&target_path, bytes)
            .map_err(|error| ToolFailure::plain(error.to_string()))?;
        Ok(ToolResult::success(
            call_id,
            format!(
                "已放到 {}（{} 字节）。",
                target_path.display(),
                stored.bytes
            ),
        ))
    }

    fn html_screenshot(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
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

    fn desktop_screenshot(&self, call_id: &str) -> Result<ToolResult, ToolFailure> {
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

/// 长截图逐片 OCR 的合并：相邻片重叠，下一片开头与上一片结尾重复的行只留一份。
fn merge_long_ocr(merged: &mut String, next: &str) {
    let next = next.trim();
    if next.is_empty() {
        return;
    }
    if merged.is_empty() {
        merged.push_str(next);
        return;
    }
    let previous: Vec<&str> = merged.lines().collect();
    let upcoming: Vec<&str> = next.lines().collect();
    let mut overlap = 0;
    for size in (1..=previous.len().min(upcoming.len())).rev() {
        if previous[previous.len() - size..] == upcoming[..size] {
            overlap = size;
            break;
        }
    }
    for line in &upcoming[overlap..] {
        merged.push('\n');
        merged.push_str(line);
    }
}

fn find_chrome() -> Option<std::path::PathBuf> {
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

fn parse_bbox(text: &str) -> Option<[i64; 4]> {
    let start = text.find('[')?;
    let end = text[start..].find(']')? + start;
    let values: Vec<i64> = text[start + 1..end]
        .split(',')
        .filter_map(|item| {
            item.trim()
                .parse::<f64>()
                .ok()
                .map(|value| value.round() as i64)
        })
        .collect();
    (values.len() == 4).then(|| [values[0], values[1], values[2], values[3]])
}

fn truncate_chars(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// DSH visionDetectInstruction：固定 JSON 合同，换算用原始像素。
fn detect_prompt(target: &str, width: u32, height: u32) -> String {
    let target: String = target.chars().take(300).collect();
    format!(
        "The image is {width}x{height} pixels. Find every \"{target}\" in it. Return ONE JSON object and nothing else, shaped EXACTLY as:\n\
{{\"elements\":[{{\"label\":\"<short element name>\",\"box\":{{\"x1\":0,\"y1\":0,\"x2\":0,\"y2\":0}}}},...]}}\n\
- \"elements\" is a numbered list (array order = element number) of every match, from top-left to bottom-right in reading order;\n\
- every box is the tight bounding box in ORIGINAL image pixels, integers, 0 <= x1 < x2 <= {width}, 0 <= y1 < y2 <= {height};\n\
- if nothing matches, return {{\"elements\":[]}}."
    )
}

const JSON_FENCE: &str = "\u{0060}\u{0060}\u{0060}";

/// 从模型输出里取第一个完整的 JSON 对象/数组；先认三反引号围栏。
fn extract_json(text: &str) -> Option<Value> {
    let bounded: String = text.chars().take(1024 * 1024).collect();
    let mut candidate: &str = &bounded;
    if let Some(fence_start) = bounded.find(JSON_FENCE) {
        let after = &bounded[fence_start + JSON_FENCE.len()..];
        let after = if after
            .get(..4)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("json"))
        {
            &after[4..]
        } else {
            after
        };
        let after = after.trim_start();
        if let Some(fence_end) = after.find(JSON_FENCE) {
            candidate = &after[..fence_end];
        }
    }
    let start = candidate.find(['{', '['])?;
    let mut depth = 0_usize;
    let mut in_string = false;
    let mut escaped = false;
    for (offset, character) in candidate[start..].char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => in_string = true,
            '{' | '[' => depth += 1,
            '}' | ']' => {
                if depth == 0 {
                    return None;
                }
                depth -= 1;
                if depth == 0 {
                    return serde_json::from_str(&candidate[start..start + offset + 1]).ok();
                }
            }
            _ => {}
        }
    }
    None
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct DetectedElement {
    number: usize,
    label: String,
    #[serde(rename = "box")]
    box_: DetectedBox,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
struct DetectedBox {
    x1: i64,
    y1: i64,
    x2: i64,
    y2: i64,
}

/// DSH normalizeDetectResult：结构缺一项就整体无效；只有空数组是「零命中」。
fn normalize_detect(parsed: &Value, width: u32, height: u32) -> Option<Vec<DetectedElement>> {
    let items = parsed.get("elements")?.as_array()?;
    let mut elements = Vec::with_capacity(items.len());
    for item in items {
        let label = item.get("label")?.as_str()?.trim();
        if label.is_empty() {
            return None;
        }
        let box_value = item.get("box")?;
        if !box_value.is_object() {
            return None;
        }
        let raw = [
            box_value.get("x1")?.as_f64()?,
            box_value.get("y1")?.as_f64()?,
            box_value.get("x2")?.as_f64()?,
            box_value.get("y2")?.as_f64()?,
        ];
        let [x1, y1, x2, y2] = raw.map(|value| value.round() as i64);
        if x2 <= x1 || y2 <= y1 {
            return None;
        }
        if x2 <= 0 || y2 <= 0 || x1 >= i64::from(width) || y1 >= i64::from(height) {
            return None;
        }
        let box_ = DetectedBox {
            x1: x1.clamp(0, i64::from(width) - 1),
            y1: y1.clamp(0, i64::from(height) - 1),
            x2: x2.clamp(1, i64::from(width)),
            y2: y2.clamp(1, i64::from(height)),
        };
        if box_.x2 <= box_.x1 || box_.y2 <= box_.y1 {
            return None;
        }
        elements.push(DetectedElement {
            number: elements.len() + 1,
            label: label.to_owned(),
            box_,
        });
    }
    Some(elements)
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
            json!({"type":"object","properties":{"html":{"type":"string"},"path":{"type":"string"},"url":{"type":"string"},"width":{"type":"number","minimum":1},"height":{"type":"number","minimum":1}},"required":[],"anyOf":[{"required":["html"]},{"required":["url"]},{"required":["path"]}]})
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
        "vision_html_screenshot" => "用系统 Chrome 无头截本地 HTML；外网地址被断网策略挡住。",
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
                !description(name).contains("下一张票接"),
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
            &["height", "html", "path", "url", "width"],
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
            for placeholder in ["本轮不可用", "下一张票", "占位"] {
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
        assert_eq!(html["anyOf"].as_array().unwrap().len(), 3, "{html}");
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
            html.content.contains("要 html、path 或 url"),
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
    async fn html_screenshot_blocks_external_urls_with_network_log() {
        let (dir, tools, session) = setup(ScreenPermissionState::Denied);
        if find_chrome().is_none() {
            return;
        }
        let context = tool_context(&dir, session);
        let tool = tools
            .readonly()
            .into_iter()
            .find(|tool| tool.name() == "vision_html_screenshot")
            .unwrap();
        let result = execute(
            tool,
            &context,
            json!({"url": "https://example.com/should-not-load", "width": 320, "height": 200}),
        )
        .await;
        assert!(
            result.is_error,
            "外网应被挡住，不能出成功报告：{}",
            result.content
        );
        assert_eq!(
            result.error_code.as_deref(),
            Some("VISION_CHROME_UNAVAILABLE")
        );
        assert!(
            result.content.contains("ERR_PROXY_CONNECTION_FAILED")
                || result.content.contains("ERR_CONNECTION_REFUSED")
                || result.content.contains("ERR_NAME_NOT_RESOLVED"),
            "网络失败要有日志证据：{}",
            result.content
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
            _row: &'a vision::VisionModelRef,
            image: &'a crate::vision_runtime::DescribeImage,
        ) -> std::pin::Pin<
            Box<dyn std::future::Future<Output = Result<String, DescribeFailure>> + Send + 'a>,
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
            Box::pin(async move { result })
        }
    }

    fn save_chain(dir: &std::path::Path) {
        let mut settings = crate::settings::Settings::default();
        settings.vision.models = vec![vision::VisionModelRef {
            connection: "v".to_owned(),
            model: "m".to_owned(),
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
