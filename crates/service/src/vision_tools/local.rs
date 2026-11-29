//! 本机图片操作：裁剪、取色、差异、矢量化、抠图和展示。

use super::VisionTools;
use serde_json::{Value, json};
use tools::{ToolCall, ToolContext, ToolFailure, ToolResult};

impl VisionTools {
    pub(super) fn trace(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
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

    pub(super) fn extract_foreground(
        &self,
        call: &ToolCall,
        args: &Value,
    ) -> Result<ToolResult, ToolFailure> {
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

    pub(super) fn crop(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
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

    pub(super) fn pixel_diff(
        &self,
        call: &ToolCall,
        args: &Value,
    ) -> Result<ToolResult, ToolFailure> {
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

    pub(super) fn colors(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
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

    pub(super) fn present(&self, call: &ToolCall, args: &Value) -> Result<ToolResult, ToolFailure> {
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

    pub(super) fn materialize(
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
}
