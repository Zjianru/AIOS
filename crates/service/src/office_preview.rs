//! Office 预览读接口（D181、T108.3）：一次返回七态，PDF 字节仍走 file_read_bytes。
//!
//! 顺序照 spec：插件开关 → 格式 → 大小 → 包检查（坏/密码不依赖包）→ 没装包 →
//! 转换（缓存/队列在 office crate）。装好的包根一律用 installed_dir(data_dir,
//! "office-preview")；缓存放同一个插件数据目录，和 office_create 共用。

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use ring::digest::{SHA256, digest};

use crate::error::ServiceError;
use crate::protocol::{OfficePreviewRequest, OfficePreviewResponse};
use crate::root_lifecycle::RootHost;

const PACKAGE_ID: &str = "office-preview";
const CACHE_DIR: &str = "office-preview/cache";

/// 解析出来的输入（还没读字节）。
struct PreviewTarget {
    extension: String,
    size: u64,
    path: Option<PathBuf>,
    attachment_id: Option<String>,
}

impl RootHost {
    pub(crate) async fn office_preview(
        &self,
        request: OfficePreviewRequest,
    ) -> Result<OfficePreviewResponse, ServiceError> {
        // 插件关着只回一句话；不读文件、不起进程。
        if !crate::settings::load(&self.options.data_dir).plugins.office {
            return Ok(plain("plugin-off"));
        }
        let target = self.preview_target(&request).await?;
        let mut response = OfficePreviewResponse {
            state: "no-package".to_owned(),
            size: target.size,
            content_version: String::new(),
            pages: None,
            missing_fonts: Vec::new(),
            pdf_path: None,
            reason: None,
        };
        if !matches!(target.extension.as_str(), "docx" | "xlsx" | "pptx") {
            response.state = "unsupported-format".to_owned();
            return Ok(response);
        }
        if target.size > office::MAX_INPUT_BYTES {
            response.state = "unopenable".to_owned();
            response.reason = Some(format!(
                "文件 {} 字节，超过 {} 字节上限",
                target.size,
                office::MAX_INPUT_BYTES
            ));
            return Ok(response);
        }
        let bytes = self.read_target(&target).await?;
        response.content_version = content_version(&bytes);

        let Some(package_root) =
            crate::installer::installed_dir(&self.options.data_dir, PACKAGE_ID)
        else {
            // 没装包也先做前置检查：坏了/有密码/格式不对照实写，不拿「没装包」盖住。
            if let Some(outcome) = office::preflight(&target.extension, &bytes) {
                apply_outcome(&mut response, outcome);
            }
            return Ok(response);
        };

        let cache_dir = self.options.data_dir.join(CACHE_DIR);
        let generation = crate::installer::find(PACKAGE_ID)
            .map(|spec| spec.version.clone())
            .unwrap_or_else(|| {
                package_root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("unknown")
                    .to_owned()
            });
        let extension = target.extension.clone();
        // 转换会等 dsoffice（最长 60 秒），不占 tokio worker。
        let converted = tokio::task::spawn_blocking(move || {
            let converter = cached_converter(package_root, cache_dir, generation);
            converter.convert(&extension, &bytes)
        })
        .await;
        match converted {
            Ok(outcome) => apply_outcome(&mut response, outcome),
            Err(error) => {
                response.state = "not-converted".to_owned();
                response.reason = Some(format!("预览转换没跑完：{error}"));
            }
        }
        Ok(response)
    }

    async fn preview_target(
        &self,
        request: &OfficePreviewRequest,
    ) -> Result<PreviewTarget, ServiceError> {
        match (request.path.as_deref(), request.attachment_id.as_deref()) {
            (Some(path), None) => self.path_target(path, request.task_id.as_deref()),
            (None, Some(id)) => self.attachment_target(id),
            (Some(_), Some(_)) => Err(ServiceError::InvalidPath(
                "path 和 attachmentId 只能给一个".to_owned(),
            )),
            (None, None) => Err(ServiceError::InvalidPath(
                "要给 path 或 attachmentId".to_owned(),
            )),
        }
    }

    fn path_target(
        &self,
        requested: &str,
        task_id: Option<&str>,
    ) -> Result<PreviewTarget, ServiceError> {
        let raw = PathBuf::from(requested);
        let mut path = if raw.is_absolute() {
            raw.clone()
        } else {
            self.options.cwd.join(&raw)
        };
        // 交付记录/结果卡给的是相对任务 cwd 的路径；文件实际在 library/office/<taskId>/。
        // cwd 下没有时再按任务目录找，仍走 check_preview_path 的受控根判定。
        if !raw.is_absolute()
            && !path.exists()
            && let Some(task_id) = task_id.filter(|id| {
                !id.is_empty()
                    && id.chars().all(|character| {
                        character.is_ascii_alphanumeric() || character == '-' || character == '_'
                    })
            })
        {
            let in_library = self
                .options
                .data_dir
                .join("library")
                .join("office")
                .join(task_id)
                .join(&raw);
            if in_library.exists() {
                path = in_library;
            }
        }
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
        let name = canonical
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("office")
            .to_owned();
        Ok(PreviewTarget {
            extension: extension_of(&name),
            size: metadata.len(),
            path: Some(canonical),
            attachment_id: None,
        })
    }

    fn attachment_target(&self, id: &str) -> Result<PreviewTarget, ServiceError> {
        let stored = tools::attachments::read(&self.options.data_dir, id)
            .map_err(|error| ServiceError::AttachmentInvalid(error.to_string()))?;
        Ok(PreviewTarget {
            extension: extension_of(&stored.name),
            size: stored.bytes as u64,
            path: None,
            attachment_id: Some(stored.id),
        })
    }

    async fn read_target(&self, target: &PreviewTarget) -> Result<Vec<u8>, ServiceError> {
        if let Some(path) = &target.path {
            return std::fs::read(path)
                .map_err(|error| ServiceError::InvalidPath(format!("读不了文件：{error}")));
        }
        let id = target.attachment_id.as_deref().ok_or_else(|| {
            ServiceError::AttachmentInvalid("预览输入没有路径也没有附件 id".to_owned())
        })?;
        let stored = tools::attachments::read(&self.options.data_dir, id)
            .map_err(|error| ServiceError::AttachmentInvalid(error.to_string()))?;
        std::fs::read(&stored.path)
            .map_err(|error| ServiceError::AttachmentInvalid(format!("读不了附件：{error}")))
    }
}

fn extension_of(name: &str) -> String {
    name.rsplit_once('.')
        .map(|(_, extension)| extension.to_ascii_lowercase())
        .unwrap_or_default()
}

fn content_version(bytes: &[u8]) -> String {
    let digest = digest(&SHA256, bytes);
    let mut hex = String::with_capacity(71);
    hex.push_str("sha256:");
    for byte in digest.as_ref() {
        use std::fmt::Write as _;
        write!(hex, "{byte:02x}").expect("写入 String 不会失败");
    }
    hex
}

fn plain(state: &str) -> OfficePreviewResponse {
    OfficePreviewResponse {
        state: state.to_owned(),
        size: 0,
        content_version: String::new(),
        pages: None,
        missing_fonts: Vec::new(),
        pdf_path: None,
        reason: None,
    }
}

/// 把转换结果映射成页面七态的字段；size/content_version 保留调用方填好的。
fn apply_outcome(response: &mut OfficePreviewResponse, outcome: office::ConvertOutcome) {
    match outcome {
        office::ConvertOutcome::Ready {
            pdf_path,
            pages,
            missing_fonts,
            ..
        } => {
            response.state = "ready".to_owned();
            response.pages = Some(pages);
            response.missing_fonts = missing_fonts;
            response.pdf_path = Some(pdf_path.display().to_string());
        }
        office::ConvertOutcome::UnsupportedFormat => {
            response.state = "unsupported-format".to_owned();
        }
        office::ConvertOutcome::PasswordProtected => {
            response.state = "password".to_owned();
        }
        office::ConvertOutcome::Unopenable { reason } => {
            response.state = "unopenable".to_owned();
            response.reason = Some(reason);
        }
        office::ConvertOutcome::NotConverted { reason } => {
            response.state = "not-converted".to_owned();
            response.reason = Some(reason);
        }
    }
}

/// 一个数据目录下同一份包/缓存的 Converter 复用：字体清单和队列跟着它。
/// 包换了版本目录就换 key（缓存键里的 generation 也换）。
type ConverterKey = (PathBuf, PathBuf, String);
static CONVERTERS: OnceLock<Mutex<BTreeMap<ConverterKey, Arc<office::Converter>>>> =
    OnceLock::new();

fn cached_converter(
    package_root: PathBuf,
    cache_dir: PathBuf,
    generation: String,
) -> Arc<office::Converter> {
    let key = (package_root.clone(), cache_dir.clone(), generation.clone());
    let mut cached = CONVERTERS
        .get_or_init(|| Mutex::new(BTreeMap::new()))
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(converter) = cached.get(&key) {
        return Arc::clone(converter);
    }
    let converter = Arc::new(office::Converter::new(
        office::ConverterConfig::new(&package_root, &cache_dir).with_generation(generation),
    ));
    cached.insert(key, Arc::clone(&converter));
    converter
}

#[cfg(test)]
mod tests {
    use super::*;

    fn response(size: u64, version: &str) -> OfficePreviewResponse {
        OfficePreviewResponse {
            state: "no-package".to_owned(),
            size,
            content_version: version.to_owned(),
            pages: None,
            missing_fonts: Vec::new(),
            pdf_path: None,
            reason: None,
        }
    }

    #[test]
    fn ready_maps_pages_fonts_and_pdf_path() {
        let mut mapped = response(10, "sha256:abc");
        apply_outcome(
            &mut mapped,
            office::ConvertOutcome::Ready {
                pdf_path: PathBuf::from("/tmp/cache/a.pdf"),
                pages: 3,
                missing_fonts: vec!["Calibri".to_owned()],
                from_cache: true,
            },
        );
        assert_eq!(mapped.state, "ready");
        assert_eq!(mapped.pages, Some(3));
        assert_eq!(mapped.missing_fonts, vec!["Calibri"]);
        assert_eq!(mapped.pdf_path.as_deref(), Some("/tmp/cache/a.pdf"));
        assert_eq!(mapped.size, 10, "size 由调用方填好，映射不改");
        assert_eq!(mapped.content_version, "sha256:abc");
    }

    #[test]
    fn terminal_states_keep_the_reason() {
        let mut password = response(1, "sha256:abc");
        apply_outcome(&mut password, office::ConvertOutcome::PasswordProtected);
        assert_eq!(password.state, "password");

        let mut broken = response(1, "sha256:abc");
        apply_outcome(
            &mut broken,
            office::ConvertOutcome::Unopenable {
                reason: "不是 zip".to_owned(),
            },
        );
        assert_eq!(broken.state, "unopenable");
        assert_eq!(broken.reason.as_deref(), Some("不是 zip"));

        let mut failed = response(1, "sha256:abc");
        apply_outcome(
            &mut failed,
            office::ConvertOutcome::NotConverted {
                reason: "超时".to_owned(),
            },
        );
        assert_eq!(failed.state, "not-converted");
        assert_eq!(failed.reason.as_deref(), Some("超时"));
    }

    #[test]
    fn content_version_is_sha256_of_the_bytes() {
        let version = content_version(b"hello");
        assert!(version.starts_with("sha256:"), "{version}");
        assert_eq!(
            version,
            "sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824"
        );
    }
}
