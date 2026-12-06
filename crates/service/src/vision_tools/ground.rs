//! 看图定位与元素盘点：模型给框，本机画标注图和放大图。

use super::VisionTools;
use crate::vision_runtime::DescribeImage;
use serde_json::{Value, json};
use tools::{ToolCall, ToolFailure, ToolResult};

impl VisionTools {
    pub(super) async fn ground(
        &self,
        call: &ToolCall,
        args: &Value,
    ) -> Result<ToolResult, ToolFailure> {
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
        let mut spends = Vec::new();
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
            let run = self.runtime.describe_now(&ask).await;
            spends = run.spends;
            let outcome = match run.outcome {
                Ok(outcome) => outcome,
                Err(failure) => {
                    return Self::failed_with_usage(
                        &call.id,
                        Self::describe_failure(failure),
                        &spends,
                    );
                }
            };
            let Some(parsed) = parse_bbox(&outcome.text) else {
                return Self::failed_with_usage(
                    &call.id,
                    ToolFailure::coded(
                        "VISION_GROUND_INVALID",
                        format!(
                            "看图模型没有给出可用方框。原始输出：{}",
                            truncate_chars(&outcome.text, 500)
                        ),
                    ),
                    &spends,
                );
            };
            parsed
        };
        let x = bbox[0] * i64::from(width) / 1000;
        let y = bbox[1] * i64::from(height) / 1000;
        let w = bbox[2] * i64::from(width) / 1000;
        let h = bbox[3] * i64::from(height) / 1000;
        let annotated = vision::ops::annotate(&image, x, y, w, h);
        let crop = vision::ops::crop(&image, x, y, w, h);
        let annotated_bytes = match vision::ops::encode_png(&annotated) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Self::failed_with_usage(&call.id, ToolFailure::plain(error), &spends);
            }
        };
        let crop_bytes = match vision::ops::encode_png(&crop) {
            Ok(bytes) => bytes,
            Err(error) => {
                return Self::failed_with_usage(&call.id, ToolFailure::plain(error), &spends);
            }
        };
        let annotated = match self.store_png("ground-annotated.png", &annotated_bytes) {
            Ok(saved) => saved,
            Err(failure) => return Self::failed_with_usage(&call.id, failure, &spends),
        };
        let crop = match self.store_png("ground-crop.png", &crop_bytes) {
            Ok(saved) => saved,
            Err(failure) => return Self::failed_with_usage(&call.id, failure, &spends),
        };
        let meta = Self::image_meta(&[&annotated, &crop]);
        let mut meta = meta;
        meta["bbox"] = json!([x, y, w, h]);
        Self::attach_vision_usage(&mut meta, &spends);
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
    pub(super) async fn detect(
        &self,
        call: &ToolCall,
        args: &Value,
    ) -> Result<ToolResult, ToolFailure> {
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
        let mut spends = Vec::new();
        let first_run = self
            .runtime
            .describe_now(&ask(prompt.clone(), bytes.clone()))
            .await;
        spends.extend(first_run.spends);
        let first = match first_run.outcome {
            Ok(outcome) => outcome,
            Err(failure) => {
                return Self::failed_with_usage(&call.id, Self::describe_failure(failure), &spends);
            }
        };
        let mut raw = first.text.clone();
        let mut elements =
            extract_json(&raw).and_then(|parsed| normalize_detect(&parsed, width, height));
        if elements.is_none() {
            let retry_prompt = format!(
                "{prompt}\nYour previous answer was invalid or did not satisfy the exact elements/label/box schema. Respond with ONLY the complete JSON object, no prose, no fences."
            );
            let retry_run = self.runtime.describe_now(&ask(retry_prompt, bytes)).await;
            spends.extend(retry_run.spends);
            let retry = match retry_run.outcome {
                Ok(outcome) => outcome,
                Err(failure) => {
                    return Self::failed_with_usage(
                        &call.id,
                        Self::describe_failure(failure),
                        &spends,
                    );
                }
            };
            raw = retry.text.clone();
            elements =
                extract_json(&raw).and_then(|parsed| normalize_detect(&parsed, width, height));
        }
        let Some(elements) = elements else {
            return Self::failed_with_usage(
                &call.id,
                ToolFailure::coded(
                    "VISION_DETECT_INVALID",
                    format!(
                        "看图模型没有给出可用的元素清单。原始输出：{}",
                        truncate_chars(&raw, 500)
                    ),
                ),
                &spends,
            );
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
            let encoded = match vision::ops::encode_png(&annotated) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return Self::failed_with_usage(&call.id, ToolFailure::plain(error), &spends);
                }
            };
            let saved = match self.store_png("detect-annotated.png", &encoded) {
                Ok(saved) => saved,
                Err(failure) => return Self::failed_with_usage(&call.id, failure, &spends),
            };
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
        Self::attach_vision_usage(&mut meta, &spends);
        Ok(ToolResult::success_with_meta(&call.id, text, meta))
    }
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
pub(super) fn extract_json(text: &str) -> Option<Value> {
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
pub(super) struct DetectedElement {
    pub(super) number: usize,
    pub(super) label: String,
    #[serde(rename = "box")]
    pub(super) box_: DetectedBox,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub(super) struct DetectedBox {
    pub(super) x1: i64,
    pub(super) y1: i64,
    pub(super) x2: i64,
    pub(super) y2: i64,
}

/// DSH normalizeDetectResult：结构缺一项就整体无效；只有空数组是「零命中」。
pub(super) fn normalize_detect(
    parsed: &Value,
    width: u32,
    height: u32,
) -> Option<Vec<DetectedElement>> {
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
