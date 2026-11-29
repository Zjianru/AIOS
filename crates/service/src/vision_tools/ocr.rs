//! 本机 OCR：整图识别与长截图分片识别。

use super::VisionTools;
use serde_json::{Value, json};
use tools::{ToolCall, ToolFailure, ToolResult};

impl VisionTools {
    pub(super) fn local_ocr(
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
}

/// 长截图逐片 OCR 的合并：相邻片重叠，下一片开头与上一片结尾重复的行只留一份。
pub(super) fn merge_long_ocr(merged: &mut String, next: &str) {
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
