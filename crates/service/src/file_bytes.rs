//! 只读文件字节（预览用；路径或附件 id 二选一）。
//!
//! 校验照 read 工具：路径相对根会话 cwd 解析、必须存在且是普通文件；附件走附件仓库。
//! 只读、不做内容解释；坏文件/超限报结构化错误，页面按错误显示。

use std::path::PathBuf;

use crate::error::ServiceError;
use crate::protocol::{FileReadBytesRequest, FileReadBytesResponse};
use crate::root_lifecycle::RootHost;
use base64::Engine as _;

const MAX_PREVIEW_BYTES: u64 = 50 * 1024 * 1024;

impl RootHost {
    pub(crate) async fn file_read_bytes(
        &self,
        request: FileReadBytesRequest,
    ) -> Result<FileReadBytesResponse, ServiceError> {
        match (request.path.as_deref(), request.attachment_id.as_deref()) {
            (Some(path), None) => self.read_path_bytes(path).await,
            (None, Some(id)) => self.read_attachment_bytes(id).await,
            (Some(_), Some(_)) => Err(ServiceError::InvalidPath(
                "path 和 attachmentId 只能给一个".to_owned(),
            )),
            (None, None) => Err(ServiceError::InvalidPath(
                "要给 path 或 attachmentId".to_owned(),
            )),
        }
    }

    async fn read_path_bytes(
        &self,
        requested: &str,
    ) -> Result<FileReadBytesResponse, ServiceError> {
        let path = PathBuf::from(requested);
        let path = if path.is_absolute() {
            path
        } else {
            self.options.cwd.join(path)
        };
        let canonical = std::fs::canonicalize(&path).map_err(|error| {
            ServiceError::InvalidPath(format!("读不到 {}：{error}", path.display()))
        })?;
        self.check_preview_path(&canonical)?;
        let metadata = std::fs::metadata(&canonical)
            .map_err(|error| ServiceError::InvalidPath(format!("读不到文件信息：{error}")))?;
        if !metadata.is_file() {
            return Err(ServiceError::InvalidPath(format!(
                "{} 不是普通文件",
                canonical.display()
            )));
        }
        let size = metadata.len();
        if size > MAX_PREVIEW_BYTES {
            return Err(ServiceError::InvalidPath(format!(
                "文件太大（{} 字节，预览上限 {} 字节）",
                size, MAX_PREVIEW_BYTES
            )));
        }
        let bytes = std::fs::read(&canonical)
            .map_err(|error| ServiceError::InvalidPath(format!("读不了文件：{error}")))?;
        let mime = mime_for(&canonical);
        let content_version = format!(
            "{}:{}",
            size,
            metadata
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|duration| duration.as_nanos())
                .unwrap_or(0)
        );
        let text = extracted_text(&canonical, &bytes);
        Ok(FileReadBytesResponse {
            mime,
            bytes_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            size,
            content_version,
            text,
        })
    }

    /// 预览缓存目录（office_preview 转出来的 PDF 落这里；和 office_create 共用一份）。
    pub(crate) fn preview_cache_dir(&self) -> std::path::PathBuf {
        self.options.data_dir.join("office-preview").join("cache")
    }

    /// 只读预览不越出三处受控根：根会话工作目录、<data>/library/office（交付物）、
    /// 预览缓存目录（office_preview 返回的 PDF）。绝对路径也必须在其中；符号链接按
    /// canonical 后判，cwd 内指向外部的也拒绝。file_read_bytes 与 office_preview 共用。
    pub(crate) fn check_preview_path(
        &self,
        canonical: &std::path::Path,
    ) -> Result<(), ServiceError> {
        let cwd = std::fs::canonicalize(&self.options.cwd)
            .map_err(|error| ServiceError::InvalidPath(format!("工作目录读不出来：{error}")))?;
        let library =
            std::fs::canonicalize(self.options.data_dir.join("library").join("office")).ok();
        let cache = std::fs::canonicalize(self.preview_cache_dir()).ok();
        let in_cwd = canonical.starts_with(&cwd);
        let in_library = library
            .as_ref()
            .is_some_and(|root| canonical.starts_with(root));
        let in_cache = cache.as_ref().is_some_and(|root| {
            canonical.starts_with(root) && canonical.extension().is_some_and(|ext| ext == "pdf")
        });
        if !in_cwd && !in_library && !in_cache {
            return Err(ServiceError::InvalidPath(format!(
                "路径不在会话工作目录、Office 交付目录或预览缓存内：{}（工作目录：{}）",
                canonical.display(),
                cwd.display()
            )));
        }
        Ok(())
    }

    async fn read_attachment_bytes(&self, id: &str) -> Result<FileReadBytesResponse, ServiceError> {
        let stored = tools::attachments::read(&self.options.data_dir, id)
            .map_err(|error| ServiceError::AttachmentInvalid(error.to_string()))?;
        let size = stored.bytes as u64;
        if size > MAX_PREVIEW_BYTES {
            return Err(ServiceError::AttachmentInvalid(format!(
                "附件太大（{size} 字节，预览上限 {MAX_PREVIEW_BYTES} 字节）"
            )));
        }
        let bytes = std::fs::read(&stored.path)
            .map_err(|error| ServiceError::AttachmentInvalid(format!("读不了附件：{error}")))?;
        let text = stored
            .mime
            .as_deref()
            .and_then(|mime| text_for_mime(mime, &bytes));
        Ok(FileReadBytesResponse {
            mime: stored
                .mime
                .unwrap_or_else(|| "application/octet-stream".to_owned()),
            bytes_base64: base64::engine::general_purpose::STANDARD.encode(&bytes),
            size,
            content_version: stored.id,
            text,
        })
    }
}

fn extracted_text(path: &std::path::Path, bytes: &[u8]) -> Option<String> {
    let format = office::OfficeFormat::from_path(path)?;
    text_for_format(format, bytes)
}

fn text_for_mime(mime: &str, bytes: &[u8]) -> Option<String> {
    let format = if mime.contains("wordprocessingml") {
        office::OfficeFormat::Docx
    } else if mime.contains("presentationml") {
        office::OfficeFormat::Pptx
    } else {
        return None;
    };
    text_for_format(format, bytes)
}

/// docx/pptx 的「读到的文字（不含版式）」：给预览卡列文本；有界。
fn text_for_format(format: office::OfficeFormat, bytes: &[u8]) -> Option<String> {
    if format == office::OfficeFormat::Xlsx {
        return None;
    }
    let document = office::read_bytes(bytes, format).ok()?;
    let mut lines = Vec::new();
    for paragraph in &document.paragraphs {
        if !paragraph.text.trim().is_empty() {
            lines.push(format!("[段落 {}] {}", paragraph.index, paragraph.text));
        }
    }
    for table in &document.tables {
        lines.push(format!("[表格 {}]", table.anchor));
        for row in &table.rows {
            lines.push(row.join(" | "));
        }
    }
    for slide in &document.slides {
        lines.push(format!("[第 {} 页]", slide.number));
        for shape in &slide.shapes {
            let text = shape.texts.join(" ");
            if !text.trim().is_empty() {
                lines.push(format!("{}：{}", shape.name, text));
            }
        }
    }
    if lines.is_empty() {
        return Some("（没有可显示的文字）".to_owned());
    }
    let mut text = lines.join("\n");
    if text.chars().count() > 20_000 {
        text = text.chars().take(20_000).collect::<String>() + "\n…（后面还有，已截断）";
    }
    Some(text)
}

fn mime_for(path: &std::path::Path) -> String {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(tools::attachments::mime_for_name)
        .unwrap_or_else(|| "application/octet-stream".to_owned())
}
