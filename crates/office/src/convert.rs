//! 预览转换内核：OOXML 前置检查、dsoffice 进程、字体、队列与缓存。
//!
//! 只做预览用 PDF（生成后 PNG 归出图那条线）。入口 Converter::convert 按顺序：
//! 扩展名 → 50MB 上限 → OLE 头（有密码）→ OOXML 包检查 → 内容 sha256 缓存 →
//! 队列（同时 2、等 8）→ 独立进程 + 临时 profile（60 秒超时）→ 输出上限 →
//! PDF 页树页数。失败原因按 spec 的七种状态归并，ops 事件经 ConversionObserver
//! 交给调用方（服务层接 monitor::emit_ops）。
//!
//! 参数照 kit 0.2.4 lib/index.js 的 runNative（858-890）与
//! prepareNativeFontProfile（750-763）；字体替身表照 FONT_FALLBACKS（1362）；
//! 页数照 pdfPageCount（1842）。限制值照 dsh-office-to-pdf 0.2.2-rc.1。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{BufRead, BufReader, BufWriter, Cursor, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use ring::digest::SHA256;
use serde::{Deserialize, Serialize};

/// 输入上限：50MB（dsh-office-to-pdf 同值）。
pub const MAX_INPUT_BYTES: u64 = 50 * 1024 * 1024;
/// 输出上限：100MB。
pub const MAX_OUTPUT_BYTES: u64 = 100 * 1024 * 1024;
/// 同时转换份数。
pub const MAX_CONCURRENCY: usize = 2;
/// 排队上限；再多直接拒。
pub const MAX_QUEUED: usize = 8;
/// 拿到槽位后的超时。
pub const CONVERT_TIMEOUT: Duration = Duration::from_secs(60);
/// OOXML 条目数上限（kit DEFAULT_LIMITS.maxArchiveEntries）。
pub const MAX_ARCHIVE_ENTRIES: usize = 20_000;
/// OOXML 解压总量上限（kit DEFAULT_LIMITS.maxUncompressedBytes）。
pub const MAX_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
/// 转换缓存最多留几份（dsh-office-to-pdf lib/types/index.js:58-59 的 maxCachedEntries）。
pub const MAX_CACHED_ENTRIES: usize = 8;
/// 转换缓存最多占多少字节（同上 maxCachedBytes，128MiB）。
pub const MAX_CACHED_BYTES: u64 = 128 * 1024 * 1024;

const OLE_SIGNATURE: [u8; 8] = [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1];
/// 单个 XML 部件最多读这么多字节；防 512MB 总量里塞一个巨大 document.xml 撑爆内存。
const MAX_XML_PART_BYTES: u64 = 64 * 1024 * 1024;

/// 转换结果。状态值给 office_preview 直接映射页面七态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "kebab-case")]
pub enum ConvertOutcome {
    /// 转好了；PDF 在缓存目录。
    Ready {
        pdf_path: PathBuf,
        pages: u32,
        missing_fonts: Vec<String>,
        from_cache: bool,
    },
    /// 老格式或不是 docx/xlsx/pptx。
    UnsupportedFormat,
    /// OLE 复合文件头：按 spec 判「有密码」。
    PasswordProtected,
    /// 包坏了、超 50MB、zip bomb 等：打不开这个文件。
    Unopenable { reason: String },
    /// 有槽位但引擎失败/超时/页树读不出/排队满。
    NotConverted { reason: String },
}

impl ConvertOutcome {
    /// 稳定状态名，进协议和 ops 用。
    pub fn state(&self) -> &'static str {
        match self {
            Self::Ready { .. } => "ready",
            Self::UnsupportedFormat => "unsupported-format",
            Self::PasswordProtected => "password",
            Self::Unopenable { .. } => "unopenable",
            Self::NotConverted { .. } => "not-converted",
        }
    }

    /// 页面上写的那一句话。
    pub fn message(&self) -> &'static str {
        match self {
            Self::Ready { .. } => "转好了",
            Self::UnsupportedFormat => "这种格式不预览",
            Self::PasswordProtected => "文件有密码，打不开",
            Self::Unopenable { .. } => "打不开这个文件",
            Self::NotConverted { .. } => "没转成",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Unopenable { reason } | Self::NotConverted { reason } => Some(reason),
            _ => None,
        }
    }
}

/// 出图结果：PDF 一共几页、这次出了几张、PNG 落在哪。只报事实，不判断图好不好看。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedImages {
    /// PDF 页树里的总页数。
    pub pdf_pages: u32,
    /// 这次实际写出的 PNG（顺序从第 1 页起）。
    pub image_paths: Vec<PathBuf>,
    /// PNG 字节合计。
    pub png_bytes: u64,
}

/// 出图结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RenderOutcome {
    Rendered(RenderedImages),
    Failed { reason: String },
}

/// 一条 ops 事件；服务侧转成 monitor::emit_ops("office.convert", ...)。
#[derive(Debug, Clone, Serialize)]
pub struct ConversionEvent {
    pub extension: String,
    pub input_bytes: u64,
    pub state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    pub missing_fonts: usize,
    pub from_cache: bool,
    pub elapsed_ms: u64,
}

/// 失败/成功都从这里出去；默认实现写 D192 的 ops 日志。
pub trait ConversionObserver: Send + Sync {
    fn record(&self, event: &ConversionEvent);
}

/// 默认出口：monitor 的 ops sink；服务没装监控时 emit 静默丢弃。
struct MonitorObserver;

impl ConversionObserver for MonitorObserver {
    fn record(&self, event: &ConversionEvent) {
        use monitor::Severity;
        let severity = if event.state == "ready" {
            Severity::Info
        } else {
            Severity::Warn
        };
        let attributes = vec![
            (
                "aios.office.extension".to_owned(),
                serde_json::json!(event.extension),
            ),
            (
                "aios.office.state".to_owned(),
                serde_json::json!(event.state),
            ),
            (
                "aios.office.from_cache".to_owned(),
                serde_json::json!(event.from_cache),
            ),
        ];
        let body = serde_json::json!({
            "extension": event.extension,
            "state": event.state,
            "reason": event.reason,
            "pages": event.pages,
            "missing_fonts": event.missing_fonts,
            "from_cache": event.from_cache,
            "input_bytes": event.input_bytes,
            "elapsed_ms": event.elapsed_ms,
        });
        let _ = monitor::emit_ops("aios.office.convert", severity, attributes, body);
    }
}

/// 转换器配置。package_root 是装好的 office-preview 版本目录（含 pack/kit、pack/fonts）。
pub struct ConverterConfig {
    pub package_root: PathBuf,
    /// 装好的包版本（缓存键的一部分）；包更新后旧 PDF 不再命中。
    pub generation: String,
    pub cache_dir: PathBuf,
    pub scratch_root: PathBuf,
    /// 系统字体目录；默认 macOS 四处（含 MobileAsset）。
    pub font_dirs: Vec<PathBuf>,
    /// 测试替身；生产留空，从 package_root/pack/kit 推。
    pub engine_executable: Option<PathBuf>,
    pub program_directory: Option<PathBuf>,
    pub timeout: Duration,
    pub max_input_bytes: u64,
    pub max_output_bytes: u64,
    pub observer: Option<Arc<dyn ConversionObserver>>,
}

impl ConverterConfig {
    pub fn new(package_root: impl Into<PathBuf>, cache_dir: impl Into<PathBuf>) -> Self {
        let package_root = package_root.into();
        // 装好的版本目录名带版本（kit@0.2.4 + 字体 commit …）；包一换目录名就换，
        // 所以默认拿目录名当 generation。调用方有更准的版本也可以显式覆盖。
        let generation = package_root
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("unknown")
            .to_owned();
        Self {
            package_root,
            generation,
            cache_dir: cache_dir.into(),
            scratch_root: std::env::temp_dir(),
            font_dirs: default_font_dirs(),
            engine_executable: None,
            program_directory: None,
            timeout: CONVERT_TIMEOUT,
            max_input_bytes: MAX_INPUT_BYTES,
            max_output_bytes: MAX_OUTPUT_BYTES,
            observer: Some(Arc::new(MonitorObserver)),
        }
    }

    /// 显式指定缓存 generation（生产默认用安装版本目录名）。
    pub fn with_generation(mut self, generation: impl Into<String>) -> Self {
        self.generation = generation.into();
        self
    }

    /// 测试/无系统字体环境：不扫主机字体。
    pub fn without_system_fonts(mut self) -> Self {
        self.font_dirs.clear();
        self
    }
}

/// 预览前置检查：不碰引擎、不依赖插件包，只按 spec 的规矩判格式/大小/OLE 头/OOXML 包。
///
/// 返回 Some 就是终态（格式不预览、有密码、打不开），调用方不该再起进程；
/// None 才能继续转换或列「没装包」。convert 内部也走这一份，口径一致。
pub fn preflight(extension: &str, bytes: &[u8]) -> Option<ConvertOutcome> {
    preflight_with_limits(extension, bytes, MAX_INPUT_BYTES)
}

fn preflight_with_limits(
    extension: &str,
    bytes: &[u8],
    max_input_bytes: u64,
) -> Option<ConvertOutcome> {
    let extension = extension.trim_start_matches('.').to_ascii_lowercase();
    let format = Format::from_extension(&extension)?;
    if bytes.len() as u64 > max_input_bytes {
        return Some(ConvertOutcome::Unopenable {
            reason: format!(
                "文件 {} 字节，超过 {} 字节上限",
                bytes.len(),
                max_input_bytes
            ),
        });
    }
    if bytes.starts_with(&OLE_SIGNATURE) {
        return Some(ConvertOutcome::PasswordProtected);
    }
    match inspect_ooxml(bytes, format, ArchiveLimits::default()) {
        Ok(_) => None,
        Err(reason) => Some(ConvertOutcome::Unopenable { reason }),
    }
}

/// 缓存命中即最近使用；拿不到写权限就保持原 mtime（不影响读）。
fn touch_cache_file(path: &Path) {
    if let Ok(file) = OpenOptions::new().write(true).open(path) {
        drop(file.set_modified(SystemTime::now()));
    }
}

fn default_font_dirs() -> Vec<PathBuf> {
    let mut dirs = vec![
        PathBuf::from("/System/Library/Fonts"),
        PathBuf::from("/Library/Fonts"),
    ];
    if let Some(home) = std::env::var_os("HOME") {
        dirs.push(PathBuf::from(home).join("Library/Fonts"));
    }
    // 照 kit mobileAssetFontDirectories：AssetsV2 下所有 com_apple_MobileAsset_Font*。
    let assets = Path::new("/System/Library/AssetsV2");
    if let Ok(entries) = fs::read_dir(assets) {
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| name.starts_with("com_apple_MobileAsset_Font"))
            })
            .map(|entry| entry.path())
            .collect();
        found.sort();
        dirs.extend(found);
    }
    dirs
}

/// 转换入口。构造一次，进程内复用（队列和字体清单跟着它）。
pub struct Converter {
    engine: PathBuf,
    program_dir: PathBuf,
    fonts: FontInventory,
    generation: String,
    cache_dir: PathBuf,
    /// 缓存写入/淘汰串行：并发转完两份时不能同时按旧清单算额度。
    cache_lock: Mutex<()>,
    scratch_root: PathBuf,
    timeout: Duration,
    max_input_bytes: u64,
    max_output_bytes: u64,
    gate: Gate,
    observer: Option<Arc<dyn ConversionObserver>>,
    sequence: AtomicU64,
}

impl Converter {
    pub fn new(config: ConverterConfig) -> Self {
        let engine = config
            .engine_executable
            .unwrap_or_else(|| config.package_root.join("pack/kit/bin/dsoffice"));
        let program_dir = config.program_directory.unwrap_or_else(|| {
            config
                .package_root
                .join("pack/kit/program/LibreOfficeDev.app/Contents/Resources")
        });
        let mut font_dirs = vec![config.package_root.join("pack/fonts")];
        font_dirs.extend(config.font_dirs.iter().cloned());
        Self {
            engine,
            program_dir,
            fonts: FontInventory::scan(&font_dirs),
            generation: config.generation,
            cache_dir: config.cache_dir,
            cache_lock: Mutex::new(()),
            scratch_root: config.scratch_root,
            timeout: config.timeout,
            max_input_bytes: config.max_input_bytes,
            max_output_bytes: config.max_output_bytes,
            gate: Gate::new(),
            observer: config.observer,
            sequence: AtomicU64::new(0),
        }
    }

    /// 转一份 Office 字节。不依赖扩展名大小写；只认 docx/xlsx/pptx。
    pub fn convert(&self, extension: &str, bytes: &[u8]) -> ConvertOutcome {
        let started = Instant::now();
        let extension = extension.trim_start_matches('.').to_ascii_lowercase();
        let outcome = self.convert_inner(&extension, bytes);
        if let Some(observer) = &self.observer {
            observer.record(&ConversionEvent {
                extension: extension.clone(),
                input_bytes: bytes.len() as u64,
                state: outcome.state(),
                reason: outcome.reason().map(str::to_owned),
                pages: match &outcome {
                    ConvertOutcome::Ready { pages, .. } => Some(*pages),
                    _ => None,
                },
                missing_fonts: match &outcome {
                    ConvertOutcome::Ready { missing_fonts, .. } => missing_fonts.len(),
                    _ => 0,
                },
                from_cache: matches!(
                    &outcome,
                    ConvertOutcome::Ready {
                        from_cache: true,
                        ..
                    }
                ),
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        }
        outcome
    }

    fn convert_inner(&self, extension: &str, bytes: &[u8]) -> ConvertOutcome {
        let Some(format) = Format::from_extension(extension) else {
            return ConvertOutcome::UnsupportedFormat;
        };
        let declared = match preflight_with_limits(extension, bytes, self.max_input_bytes) {
            Some(outcome) => return outcome,
            None => match inspect_ooxml(bytes, format, ArchiveLimits::default()) {
                Ok(families) => families,
                // preflight 已经查过同一个包；这里只可能因为两次读之间文件被动过。
                Err(reason) => return ConvertOutcome::Unopenable { reason },
            },
        };
        let key = cache_key(format, &self.generation, bytes);
        if let Some(hit) = self.cache_lookup(&key) {
            return hit;
        }
        let permit = match self.gate.acquire() {
            Ok(permit) => permit,
            Err(()) => {
                return ConvertOutcome::NotConverted {
                    reason: format!(
                        "转换排队已满（同时 {MAX_CONCURRENCY} 份，最多等 {MAX_QUEUED} 份）"
                    ),
                };
            }
        };
        let missing = missing_families(&declared, &self.fonts);
        let substitutions = substitutions(&missing, &self.fonts);
        let result = self.run_engine(format, bytes, &substitutions, &missing, &key);
        drop(permit);
        result
    }

    fn cache_lookup(&self, key: &str) -> Option<ConvertOutcome> {
        let pdf_path = self.cache_dir.join(format!("{key}.pdf"));
        let meta_path = self.cache_dir.join(format!("{key}.json"));
        let meta: CacheMeta = serde_json::from_slice(&fs::read(meta_path).ok()?).ok()?;
        let size = fs::metadata(&pdf_path).ok()?.len();
        if size == 0 || size > self.max_output_bytes {
            return None;
        }
        // 磁盘命中就是最近使用：淘汰按 mtime 排序，这里把这份挪到最新。
        touch_cache_file(&pdf_path);
        Some(ConvertOutcome::Ready {
            pdf_path,
            pages: meta.pages,
            missing_fonts: meta.missing_fonts,
            from_cache: true,
        })
    }

    /// 写入前按最近使用淘汰：份数、字节都收进上限（kit 的 maxCachedEntries/maxCachedBytes）。
    /// 只算 PDF 字节，meta 跟着 PDF 一起删；同名 key 是覆盖写，不参与淘汰。
    fn evict_cache(&self, incoming_key: &str, incoming_bytes: u64) {
        let Ok(entries) = fs::read_dir(&self.cache_dir) else {
            return;
        };
        let mut cached: Vec<(PathBuf, PathBuf, u64, SystemTime)> = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("pdf") {
                continue;
            }
            let Some(stem) = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(str::to_owned)
            else {
                continue;
            };
            if stem == incoming_key {
                continue;
            }
            let Ok(metadata) = fs::metadata(&path) else {
                continue;
            };
            let modified = metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            cached.push((
                path,
                self.cache_dir.join(format!("{stem}.json")),
                metadata.len(),
                modified,
            ));
        }
        // 旧文件在前；mtime 相同再按路径定序，测试里也能复现。
        cached.sort_by(|left, right| left.3.cmp(&right.3).then_with(|| left.0.cmp(&right.0)));
        let mut count = cached.len() + 1;
        let mut bytes = cached.iter().map(|entry| entry.2).sum::<u64>() + incoming_bytes;
        for (pdf, meta, size, _) in cached {
            if count <= MAX_CACHED_ENTRIES && bytes <= MAX_CACHED_BYTES {
                break;
            }
            drop(fs::remove_file(&pdf));
            drop(fs::remove_file(&meta));
            count = count.saturating_sub(1);
            bytes = bytes.saturating_sub(size);
        }
    }

    fn store_cache(&self, key: &str, pdf: &[u8], pages: u32, missing: &[String]) {
        if fs::create_dir_all(&self.cache_dir).is_err() {
            return;
        }
        let _guard = self
            .cache_lock
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.evict_cache(key, pdf.len() as u64);
        let sequence = self.sequence.fetch_add(1, Ordering::Relaxed);
        let pdf_tmp = self.cache_dir.join(format!(".{key}.{sequence}.pdf.tmp"));
        let meta_tmp = self.cache_dir.join(format!(".{key}.{sequence}.json.tmp"));
        let pdf_path = self.cache_dir.join(format!("{key}.pdf"));
        let meta_path = self.cache_dir.join(format!("{key}.json"));
        let meta = CacheMeta {
            pages,
            missing_fonts: missing.to_vec(),
        };
        let stored = (|| -> std::io::Result<()> {
            fs::write(&pdf_tmp, pdf)?;
            fs::write(&meta_tmp, serde_json::to_vec(&meta)?)?;
            fs::rename(&pdf_tmp, &pdf_path)?;
            fs::rename(&meta_tmp, &meta_path)?;
            Ok(())
        })();
        if stored.is_err() {
            drop(fs::remove_file(&pdf_tmp));
            drop(fs::remove_file(&meta_tmp));
        }
    }

    fn run_engine(
        &self,
        format: Format,
        bytes: &[u8],
        substitutions: &[(String, String)],
        missing: &[String],
        key: &str,
    ) -> ConvertOutcome {
        let scratch = match tempfile::Builder::new()
            .prefix("aios-office-")
            .tempdir_in(&self.scratch_root)
        {
            Ok(dir) => dir,
            Err(error) => {
                return ConvertOutcome::NotConverted {
                    reason: format!("建临时目录失败：{error}"),
                };
            }
        };
        let profile = scratch.path().join("profile");
        if let Err(error) = prepare_profile(&profile, substitutions) {
            return ConvertOutcome::NotConverted {
                reason: format!("建临时 profile 失败：{error}"),
            };
        }
        let output = scratch.path().join("output.pdf");
        let mut command = Command::new(&self.engine);
        command
            .arg("--program-directory")
            .arg(&self.program_dir)
            .arg("--input-bytes")
            .arg(bytes.len().to_string())
            .arg("--input-format")
            .arg(format.as_str())
            .arg("--output-path")
            .arg(&output)
            .arg("--profile-directory")
            .arg(&profile)
            .arg("--max-output-bytes")
            .arg(self.max_output_bytes.to_string())
            .arg("--max-image-resolution")
            .arg("144")
            .arg("--format")
            .arg("pdf")
            .arg("--recalculate")
            .arg("false");
        for path in &self.fonts.files {
            command.arg("--font-file").arg(path);
        }
        // 照 kit nativeEnvironment：只留白名单，其余全部改到临时 profile。
        command.env_clear().env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        );
        for key in ["LANG", "LC_ALL", "TZ"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("TMPDIR", &profile)
            .env("TMP", &profile)
            .env("TEMP", &profile)
            .env("SAL_DISABLE_PRINTERLIST", "1")
            .env("SAL_DISABLE_DEFAULTPRINTER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                return ConvertOutcome::NotConverted {
                    reason: format!("起 dsoffice 失败：{error}"),
                };
            }
        };
        let mut stdin = child.stdin.take().expect("stdin 已 piped");
        let mut stdout = child.stdout.take().expect("stdout 已 piped");
        let mut stderr = child.stderr.take().expect("stderr 已 piped");
        let input = bytes.to_vec();
        let writer = std::thread::spawn(move || {
            drop(stdin.write_all(&input));
        });
        let stdout_reader = std::thread::spawn(move || {
            let mut buffer = Vec::new();
            drop(stdout.by_ref().take(1 << 20).read_to_end(&mut buffer));
            buffer
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buffer = Vec::new();
            drop(stderr.by_ref().take(1 << 16).read_to_end(&mut buffer));
            buffer
        });
        let deadline = Instant::now() + self.timeout;
        let mut timed_out = false;
        loop {
            match child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        timed_out = true;
                        drop(child.kill());
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(10));
                }
                Err(_) => {
                    drop(child.kill());
                    break;
                }
            }
        }
        let status = child.wait();
        drop(writer.join());
        let stdout = stdout_reader.join().unwrap_or_default();
        let stderr = stderr_reader.join().unwrap_or_default();
        if timed_out {
            return ConvertOutcome::NotConverted {
                reason: format!(
                    "转换超时（{} 秒），进程和临时 profile 已删除",
                    self.timeout.as_secs()
                ),
            };
        }
        let response: EngineResponse = match serde_json::from_slice(&stdout) {
            Ok(response) => response,
            Err(error) => {
                return ConvertOutcome::NotConverted {
                    reason: format!(
                        "引擎返回的不是 JSON（退出码 {}）：{error}；stderr：{}",
                        status
                            .map(|status| status.code().unwrap_or(-1))
                            .unwrap_or(-1),
                        String::from_utf8_lossy(&stderr).trim()
                    ),
                };
            }
        };
        if !response.ok {
            return ConvertOutcome::NotConverted {
                reason: format!(
                    "引擎失败（{}）：{}",
                    response.code.as_deref().unwrap_or("failed"),
                    response.error.as_deref().unwrap_or("没有原因")
                ),
            };
        }
        let output_bytes = match fs::read(&output) {
            Ok(bytes) => bytes,
            Err(error) => {
                return ConvertOutcome::NotConverted {
                    reason: format!("引擎没写出 PDF：{error}"),
                };
            }
        };
        if output_bytes.len() as u64 > self.max_output_bytes {
            return ConvertOutcome::NotConverted {
                reason: format!(
                    "输出 {} 字节，超过 {} 字节上限",
                    output_bytes.len(),
                    self.max_output_bytes
                ),
            };
        }
        let pages = match pdf_page_count(&output_bytes) {
            Ok(pages) => pages,
            Err(error) => {
                return ConvertOutcome::NotConverted {
                    reason: format!("PDF 页树读不出：{error}"),
                };
            }
        };
        self.store_cache(key, &output_bytes, pages, missing);
        ConvertOutcome::Ready {
            pdf_path: self.cache_dir.join(format!("{key}.pdf")),
            pages,
            missing_fonts: missing.to_vec(),
            from_cache: false,
        }
    }

    /// 把转换好的 PDF 每页出成 PNG：走 kit 0.2.4 renderImagesWithNative 的原生协议
    /// （`--operation render-images`、`--input-format pdf`、dpi 默认 144），最多
    /// `max_pages` 张，所以 PNG 张数 = min(PDF 页数, max_pages)。
    ///
    /// 每页发给引擎 `P <index> <part> <width> <height> <x> <y> <twipsW> <twipsH>`，
    /// 引擎在临时目录吐 RGBA，这里编成 PNG；引擎给的路径必须就在临时目录里。
    /// 输出目录在失败时整个删掉（调用方只拿到原因）；程序不判图好不好看。
    pub fn render_images(
        &self,
        pdf_path: &Path,
        output_dir: &Path,
        max_pages: usize,
        dpi: u32,
    ) -> RenderOutcome {
        let started = Instant::now();
        let outcome = self.render_images_inner(pdf_path, output_dir, max_pages, dpi);
        if let RenderOutcome::Failed { reason } = &outcome
            && let Some(observer) = &self.observer
        {
            observer.record(&ConversionEvent {
                extension: "pdf".to_owned(),
                input_bytes: fs::metadata(pdf_path).map(|m| m.len()).unwrap_or(0),
                state: "render-failed",
                reason: Some(reason.clone()),
                pages: None,
                missing_fonts: 0,
                from_cache: false,
                elapsed_ms: started.elapsed().as_millis() as u64,
            });
        }
        outcome
    }

    fn render_images_inner(
        &self,
        pdf_path: &Path,
        output_dir: &Path,
        max_pages: usize,
        dpi: u32,
    ) -> RenderOutcome {
        if !(24..=600).contains(&dpi) {
            return RenderOutcome::Failed {
                reason: "dpi 必须在 24 到 600 之间".to_owned(),
            };
        }
        if max_pages == 0 {
            return RenderOutcome::Failed {
                reason: "最多出 0 张图，没有页可出".to_owned(),
            };
        }
        let pdf = match fs::read(pdf_path) {
            Ok(bytes) => bytes,
            Err(error) => {
                return RenderOutcome::Failed {
                    reason: format!("读不了要出图的 PDF：{error}"),
                };
            }
        };
        if pdf.len() as u64 > self.max_output_bytes {
            return RenderOutcome::Failed {
                reason: format!(
                    "PDF {} 字节，超过 {} 字节上限",
                    pdf.len(),
                    self.max_output_bytes
                ),
            };
        }
        let permit = match self.gate.acquire() {
            Ok(permit) => permit,
            Err(()) => {
                return RenderOutcome::Failed {
                    reason: format!(
                        "出图排队已满（同时 {MAX_CONCURRENCY} 份，最多等 {MAX_QUEUED} 份）"
                    ),
                };
            }
        };
        let result = self.run_render(&pdf, output_dir, max_pages, dpi);
        drop(permit);
        result
    }

    fn run_render(
        &self,
        pdf: &[u8],
        output_dir: &Path,
        max_pages: usize,
        dpi: u32,
    ) -> RenderOutcome {
        let created_output_dir = !output_dir.exists();
        if let Err(error) = fs::create_dir_all(output_dir) {
            return RenderOutcome::Failed {
                reason: format!("建出图目录失败：{error}"),
            };
        }
        let scratch = match tempfile::Builder::new()
            .prefix("aios-office-images-")
            .tempdir_in(&self.scratch_root)
        {
            Ok(dir) => dir,
            Err(error) => {
                if created_output_dir {
                    drop(fs::remove_dir_all(output_dir));
                }
                return RenderOutcome::Failed {
                    reason: format!("建临时目录失败：{error}"),
                };
            }
        };
        let profile = scratch.path().join("profile");
        if let Err(error) = prepare_profile(&profile, &[]) {
            if created_output_dir {
                drop(fs::remove_dir_all(output_dir));
            }
            return RenderOutcome::Failed {
                reason: format!("建临时 profile 失败：{error}"),
            };
        }
        let mut command = Command::new(&self.engine);
        command
            .arg("--operation")
            .arg("render-images")
            .arg("--program-directory")
            .arg(&self.program_dir)
            .arg("--input-bytes")
            .arg(pdf.len().to_string())
            .arg("--input-format")
            .arg("pdf")
            .arg("--scratch-directory")
            .arg(scratch.path())
            .arg("--profile-directory")
            .arg(&profile)
            .arg("--max-output-bytes")
            .arg(self.max_output_bytes.to_string())
            .arg("--max-image-resolution")
            .arg(dpi.to_string());
        for path in &self.fonts.files {
            command.arg("--font-file").arg(path);
        }
        command.env_clear().env(
            "PATH",
            std::env::var_os("PATH").unwrap_or_else(|| "/usr/bin:/bin".into()),
        );
        for key in ["LANG", "LC_ALL", "TZ"] {
            if let Some(value) = std::env::var_os(key) {
                command.env(key, value);
            }
        }
        command
            .env("HOME", &profile)
            .env("USERPROFILE", &profile)
            .env("TMPDIR", &profile)
            .env("TMP", &profile)
            .env("TEMP", &profile)
            .env("SAL_DISABLE_PRINTERLIST", "1")
            .env("SAL_DISABLE_DEFAULTPRINTER", "1")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = match command.spawn() {
            Ok(child) => child,
            Err(error) => {
                if created_output_dir {
                    drop(fs::remove_dir_all(output_dir));
                }
                return RenderOutcome::Failed {
                    reason: format!("起 dsoffice 失败：{error}"),
                };
            }
        };
        let mut stdin = child.stdin.take().expect("stdin 已 piped");
        let stdout = child.stdout.take().expect("stdout 已 piped");
        let mut stderr = child.stderr.take().expect("stderr 已 piped");
        // 输入字节照 kit 先写进 stdin，再走 P/DONE 命令（同一个管道）。
        if let Err(error) = stdin.write_all(pdf).and_then(|()| stdin.flush()) {
            drop(child.kill());
            drop(child.wait());
            if created_output_dir {
                drop(fs::remove_dir_all(output_dir));
            }
            return RenderOutcome::Failed {
                reason: format!("给引擎写 PDF 字节失败：{error}"),
            };
        }
        let (sender, receiver) = std::sync::mpsc::channel::<String>();
        let stdout_reader = std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            loop {
                let mut line = String::new();
                match reader.read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {
                        if sender.send(line).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let stderr_reader = std::thread::spawn(move || {
            let mut buffer = Vec::new();
            drop(stderr.by_ref().take(1 << 16).read_to_end(&mut buffer));
            buffer
        });
        let deadline = Instant::now() + self.timeout;
        let next = |stage: &str| -> Result<RenderEngineMessage, String> {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(format!(
                    "出图超时（{} 秒）：等 {stage} 响应时到点",
                    self.timeout.as_secs()
                ));
            }
            let line = receiver.recv_timeout(remaining).map_err(|_| {
                format!(
                    "出图超时（{} 秒）：等 {stage} 响应时到点",
                    self.timeout.as_secs()
                )
            })?;
            serde_json::from_str(&line)
                .map_err(|error| format!("出图引擎的 {stage} 响应不是 JSON：{error}"))
        };
        let result = (|| -> Result<RenderedImages, String> {
            let mut ready = next("ready")?;
            if !ready.ok {
                return Err(render_engine_error(&ready, "ready"));
            }
            if ready.kind.as_deref() != Some("ready") {
                return Err("出图引擎没有先报 ready".to_owned());
            }
            if ready.document_type.as_deref() != Some("pdf") {
                return Err(format!(
                    "出图引擎把输入当成 {:?}，不是 pdf",
                    ready.document_type
                ));
            }
            let pages = ready
                .pages
                .take()
                .ok_or_else(|| "出图 ready 没有页尺寸".to_owned())?;
            if pages.is_empty() {
                return Err("PDF 没有可出的页".to_owned());
            }
            let total = pages.len() as u32;
            let selected = pages.len().min(max_pages);
            let mut image_paths = Vec::with_capacity(selected);
            let mut png_bytes = 0u64;
            for (index, page) in pages.iter().take(selected).enumerate() {
                let width = render_pixels(page.width, dpi)?;
                let height = render_pixels(page.height, dpi)?;
                if u64::from(width) * u64::from(height).max(1) > 16_777_216 {
                    return Err(format!(
                        "第 {} 页像素超过 kit 上限（{width}x{height}）",
                        index + 1
                    ));
                }
                writeln!(
                    stdin,
                    "P {} 0 {width} {height} 0 0 {} {}",
                    index + 1,
                    page.width,
                    page.height
                )
                .map_err(|error| format!("给引擎写出图命令失败：{error}"))?;
                stdin
                    .flush()
                    .map_err(|error| format!("给引擎写出图命令失败：{error}"))?;
                let paint = next("paint")?;
                if !paint.ok {
                    return Err(render_engine_error(&paint, "paint"));
                }
                if paint.kind.as_deref() != Some("paint")
                    || paint.index != Some(index + 1)
                    || paint.width != Some(width)
                    || paint.height != Some(height)
                {
                    return Err(format!("第 {} 页的 paint 响应和请求对不上", index + 1));
                }
                let tile = paint
                    .path
                    .as_deref()
                    .ok_or_else(|| "paint 响应没有路径".to_owned())?;
                let tile = PathBuf::from(tile);
                if tile.parent() != Some(scratch.path()) {
                    return Err("引擎给的 RGBA 不在临时目录里".to_owned());
                }
                let rgba =
                    fs::read(&tile).map_err(|error| format!("读引擎的 RGBA 失败：{error}"))?;
                let expected = usize::try_from(u64::from(width) * u64::from(height) * 4)
                    .map_err(|_| "页像素太大".to_owned())?;
                if rgba.len() != expected {
                    return Err(format!(
                        "第 {} 页像素不完整（{} != {expected}）",
                        index + 1,
                        rgba.len()
                    ));
                }
                let target = output_dir.join(format!("page-{:04}.png", index + 1));
                let size = write_rgba_png(&target, width, height, &rgba)?;
                png_bytes += size;
                if png_bytes > self.max_output_bytes {
                    return Err(format!("PNG 合计超过 {} 字节上限", self.max_output_bytes));
                }
                image_paths.push(target);
            }
            writeln!(stdin, "DONE").map_err(|error| format!("给引擎写 DONE 失败：{error}"))?;
            stdin
                .flush()
                .map_err(|error| format!("给引擎写 DONE 失败：{error}"))?;
            let done = next("done")?;
            if !done.ok {
                return Err(render_engine_error(&done, "done"));
            }
            if done.kind.as_deref() != Some("done") {
                return Err("出图引擎没有回 done".to_owned());
            }
            Ok(RenderedImages {
                pdf_pages: total,
                image_paths,
                png_bytes,
            })
        })();
        drop(stdin);
        let result = result.and_then(|images| {
            let status = child
                .wait()
                .map_err(|error| format!("等出图引擎退出失败：{error}"))?;
            if status.success() {
                Ok(images)
            } else {
                Err(format!("出图引擎退出码 {status}"))
            }
        });
        if result.is_err() {
            child.kill().ok();
            child.wait().ok();
        }
        stdout_reader.join().ok();
        stderr_reader.join().ok();
        match result {
            Ok(images) => RenderOutcome::Rendered(images),
            Err(reason) => {
                if created_output_dir {
                    drop(fs::remove_dir_all(output_dir));
                }
                RenderOutcome::Failed { reason }
            }
        }
    }
}

fn render_engine_error(response: &RenderEngineMessage, stage: &str) -> String {
    format!(
        "出图引擎 {stage} 失败（{}）：{}",
        response.code.as_deref().unwrap_or("failed"),
        response.error.as_deref().unwrap_or("没有原因")
    )
}

fn render_pixels(twips: u64, dpi: u32) -> Result<u32, String> {
    let pixels = (twips as f64 / 15.0) * (f64::from(dpi) / 96.0);
    if !pixels.is_finite() || !(1.0..=8192.0).contains(&pixels) {
        return Err(format!("页尺寸 {twips} twips 按 {dpi} dpi 出图超出上限"));
    }
    Ok(pixels.round() as u32)
}

/// 把一页 RGBA 写成 PNG（RGBA8、无交错）；返回文件字节数。
fn write_rgba_png(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<u64, String> {
    let file = File::create_new(path).map_err(|error| format!("写 PNG 失败：{error}"))?;
    let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder
        .write_header()
        .map_err(|error| format!("PNG 头写失败：{error}"))?;
    writer
        .write_image_data(rgba)
        .map_err(|error| format!("PNG 数据写失败：{error}"))?;
    writer
        .finish()
        .map_err(|error| format!("PNG 收尾失败：{error}"))?;
    fs::metadata(path)
        .map(|meta| meta.len())
        .map_err(|error| format!("读 PNG 大小失败：{error}"))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CacheMeta {
    pages: u32,
    missing_fonts: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct EngineResponse {
    ok: bool,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

/// 出图原生协议的一行响应；ready/paint/done 共用，缺的字段是 None。
#[derive(Debug, Deserialize)]
struct RenderEngineMessage {
    ok: bool,
    #[serde(default)]
    kind: Option<String>,
    #[serde(default, rename = "documentType")]
    document_type: Option<String>,
    #[serde(default)]
    pages: Option<Vec<RenderPageSize>>,
    #[serde(default)]
    index: Option<usize>,
    #[serde(default)]
    path: Option<String>,
    #[serde(default)]
    width: Option<u32>,
    #[serde(default)]
    height: Option<u32>,
    #[serde(default)]
    code: Option<String>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RenderPageSize {
    width: u64,
    height: u64,
}

/// 同时 2 份、等 8 份的闸门；拿到槽位才起进程，超时从拿到槽位算。
struct Gate {
    state: Mutex<GateState>,
    ready: Condvar,
}

#[derive(Default)]
struct GateState {
    running: usize,
    waiting: usize,
}

struct Permit<'a>(&'a Gate);

impl Gate {
    fn new() -> Self {
        Self {
            state: Mutex::new(GateState::default()),
            ready: Condvar::new(),
        }
    }

    fn acquire(&self) -> Result<Permit<'_>, ()> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if state.running < MAX_CONCURRENCY {
            state.running += 1;
            return Ok(Permit(self));
        }
        if state.waiting >= MAX_QUEUED {
            return Err(());
        }
        state.waiting += 1;
        while state.running >= MAX_CONCURRENCY {
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        state.waiting -= 1;
        state.running += 1;
        Ok(Permit(self))
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        let mut state = self
            .0
            .state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        state.running -= 1;
        self.0.ready.notify_one();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Format {
    Docx,
    Xlsx,
    Pptx,
}

impl Format {
    fn from_extension(extension: &str) -> Option<Self> {
        match extension {
            "docx" => Some(Self::Docx),
            "xlsx" => Some(Self::Xlsx),
            "pptx" => Some(Self::Pptx),
            _ => None,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Docx => "docx",
            Self::Xlsx => "xlsx",
            Self::Pptx => "pptx",
        }
    }

    fn main_part(self) -> &'static str {
        match self {
            Self::Docx => "word/document.xml",
            Self::Xlsx => "xl/workbook.xml",
            Self::Pptx => "ppt/presentation.xml",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            Self::Docx => {
                "application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml"
            }
            Self::Xlsx => {
                "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml"
            }
            Self::Pptx => {
                "application/vnd.openxmlformats-officedocument.presentationml.presentation.main+xml"
            }
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct ArchiveLimits {
    max_entries: usize,
    max_uncompressed: u64,
}

impl Default for ArchiveLimits {
    fn default() -> Self {
        Self {
            max_entries: MAX_ARCHIVE_ENTRIES,
            max_uncompressed: MAX_UNCOMPRESSED_BYTES,
        }
    }
}

/// 查包：完整 OOXML、主部件和 content type 对、条目数/解压总量有上限；
/// 同时收文件声明的主字体（按出现顺序去重）。
fn inspect_ooxml(
    bytes: &[u8],
    format: Format,
    limits: ArchiveLimits,
) -> Result<Vec<String>, String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))
        .map_err(|error| format!("不是完整的 OOXML 包：{error}"))?;
    let mut names = BTreeSet::new();
    let mut total = 0_u64;
    for index in 0..archive.len() {
        let entry = archive
            .by_index_raw(index)
            .map_err(|error| format!("读包内条目失败：{error}"))?;
        let name = entry
            .name()
            .map_err(|error| format!("读包内条目名失败：{error}"))?
            .into_owned();
        if !names.insert(name.clone()) {
            return Err(format!("包内条目重复：{name}"));
        }
        total = total.saturating_add(entry.size());
        if names.len() > limits.max_entries {
            return Err(format!("包内条目超过 {} 个上限", limits.max_entries));
        }
        if total > limits.max_uncompressed {
            return Err(format!("解压总量超过 {} 字节上限", limits.max_uncompressed));
        }
    }
    for required in ["[Content_Types].xml", "_rels/.rels", format.main_part()] {
        if !names.contains(required) {
            return Err(format!("缺部件 {required}"));
        }
    }
    let content_types = read_part(&mut archive, "[Content_Types].xml", 1024 * 1024)?;
    let content_types = String::from_utf8_lossy(&content_types);
    if !content_types.contains(format.content_type()) {
        return Err(format!(
            "content type 里没有 {} 的主部件声明",
            format.as_str()
        ));
    }
    let mut families = Vec::new();
    let mut seen = BTreeSet::new();
    for name in names.iter() {
        let is_document_xml = match format {
            Format::Docx => name.starts_with("word/") && name.ends_with(".xml"),
            Format::Xlsx => name.starts_with("xl/") && name.ends_with(".xml"),
            Format::Pptx => name.starts_with("ppt/") && name.ends_with(".xml"),
        };
        if !is_document_xml || name.ends_with("/fontTable.xml") || name.contains("/theme/") {
            continue;
        }
        let Ok(data) = read_part(&mut archive, name, MAX_XML_PART_BYTES) else {
            continue;
        };
        collect_declared_families(&data, format, &mut families, &mut seen);
    }
    Ok(families)
}

fn read_part(
    archive: &mut zip::ZipArchive<Cursor<&[u8]>>,
    name: &str,
    limit: u64,
) -> Result<Vec<u8>, String> {
    let mut file = archive
        .by_name(name)
        .map_err(|error| format!("读部件 {name} 失败：{error}"))?;
    if file.size() > limit {
        return Err(format!("部件 {name} 超过 {limit} 字节上限"));
    }
    let mut data = Vec::new();
    file.by_ref()
        .take(limit)
        .read_to_end(&mut data)
        .map_err(|error| format!("解压部件 {name} 失败：{error}"))?;
    Ok(data)
}

fn collect_declared_families(
    xml: &[u8],
    format: Format,
    families: &mut Vec<String>,
    seen: &mut BTreeSet<String>,
) {
    use quick_xml::Reader;
    use quick_xml::events::Event;
    let mut reader = Reader::from_reader(xml);
    let mut buffer = Vec::new();
    loop {
        match reader.read_event_into(&mut buffer) {
            Ok(Event::Start(event)) | Ok(Event::Empty(event)) => {
                let local = event.local_name();
                let tag = local.as_ref();
                let mut declared: Vec<String> = Vec::new();
                for attribute in event.attributes().flatten() {
                    let key = attribute.key.local_name();
                    let key = key.as_ref();
                    let value = attribute.value.to_string();
                    let wanted = match (format, tag) {
                        (Format::Docx, "rFonts") => {
                            matches!(key, "ascii" | "hAnsi" | "eastAsia" | "cs")
                        }
                        (Format::Xlsx, "name") => key == "val",
                        _ => key == "typeface",
                    };
                    if wanted {
                        declared.push(value);
                    }
                }
                for value in declared {
                    for family in value.split(';') {
                        let family = family.trim().trim_matches(&['\'', '"'][..]);
                        if family.is_empty()
                            || family.starts_with("+mj-")
                            || family.starts_with("+mn-")
                        {
                            continue;
                        }
                        let key = family_key(family);
                        if seen.insert(key) {
                            families.push(family.to_owned());
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buffer.clear();
    }
}

/// 照 kit fontSearchName：全角转半角、小写、去掉标点，再查 LibreOffice 的
/// 本地化名字表（只收中文相关的；表外名字原样返回）。
fn family_key(family: &str) -> String {
    let mut normalized = String::new();
    for character in family.trim().chars() {
        let character = if ('\u{ff00}'..='\u{ff5e}').contains(&character) {
            char::from_u32(character as u32 - 0xfee0).unwrap_or(character)
        } else {
            character
        };
        let lower = character.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric()
            || matches!(lower, ';' | '(' | ')')
            || ('\u{80}'..='\u{ffff}').contains(&lower)
        {
            normalized.push(lower);
        }
    }
    localized_font_search_name(&normalized)
        .map(str::to_owned)
        .unwrap_or(normalized)
}

fn localized_font_search_name(name: &str) -> Option<&'static str> {
    Some(match name {
        "宋体" => "simsun",
        "新宋体" => "nsimsun",
        "黑体" => "simhei",
        "楷体" => "simkai",
        "中易宋体" => "zycjksun",
        "中易黑体" => "zycjkhei",
        "中易楷体" => "zycjkkai",
        "方正黑体" => "fzhei",
        "方正楷体" => "fzkai",
        "方正宋一" => "fzsong",
        "方正书宋" => "fzshusong",
        "方正仿宋" => "fzfangsong",
        "微软雅黑" => "microsoftyahei",
        "微軟正黑體" => "microsoftjhenghei",
        "細明體" => "mingliu",
        "新細明體" => "pmingliu",
        _ => return None,
    })
}

#[derive(Debug, Default)]
struct FontInventory {
    files: Vec<PathBuf>,
    families: BTreeMap<String, String>,
}

impl FontInventory {
    fn scan(dirs: &[PathBuf]) -> Self {
        let mut inventory = Self::default();
        let mut files = Vec::new();
        for dir in dirs {
            collect_font_files(dir, &mut files, 0);
            if files.len() >= MAX_ARCHIVE_ENTRIES {
                break;
            }
        }
        files.sort();
        files.dedup();
        for path in files {
            let Some(names) = read_font_families(&path) else {
                continue;
            };
            for name in names {
                inventory.families.entry(family_key(&name)).or_insert(name);
            }
            inventory.files.push(path);
        }
        inventory
    }

    fn has(&self, family: &str) -> bool {
        self.families.contains_key(&family_key(family))
    }
}

fn collect_font_files(dir: &Path, files: &mut Vec<PathBuf>, depth: usize) {
    if depth > 6 || files.len() >= MAX_ARCHIVE_ENTRIES {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if file_type.is_dir() {
            collect_font_files(&path, files, depth + 1);
        } else if file_type.is_file() {
            let extension = path
                .extension()
                .and_then(|extension| extension.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if matches!(extension.as_str(), "ttf" | "otf" | "ttc" | "otc") {
                files.push(path);
            }
        }
    }
}

/// 只读 sfnt 的 name 表，不把整份字体读进内存。
#[allow(clippy::chunks_exact_to_as_chunks)]
fn read_font_families(path: &Path) -> Option<Vec<String>> {
    let mut file = File::open(path).ok()?;
    let mut header = [0_u8; 12];
    file.read_exact(&mut header).ok()?;
    let face_offsets: Vec<u64> = if &header[0..4] == b"ttcf" {
        let count = u32::from_be_bytes([header[8], header[9], header[10], header[11]]) as usize;
        if count == 0 || count > 64 {
            return None;
        }
        let mut offsets = vec![0_u8; count * 4];
        file.read_exact(&mut offsets).ok()?;
        offsets
            .chunks_exact(4)
            .map(|offset| u32::from_be_bytes([offset[0], offset[1], offset[2], offset[3]]) as u64)
            .collect()
    } else {
        vec![0]
    };
    let mut names = Vec::new();
    for face_offset in face_offsets {
        let Some(face_names) = read_face_families(&mut file, face_offset) else {
            continue;
        };
        for name in face_names {
            if !names.contains(&name) {
                names.push(name);
            }
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

#[allow(clippy::chunks_exact_to_as_chunks)]
fn read_face_families(file: &mut File, face_offset: u64) -> Option<Vec<String>> {
    file.seek(SeekFrom::Start(face_offset)).ok()?;
    let mut face = [0_u8; 12];
    file.read_exact(&mut face).ok()?;
    let table_count = u16::from_be_bytes([face[4], face[5]]) as usize;
    if table_count == 0 || table_count > 512 {
        return None;
    }
    let mut records = vec![0_u8; table_count * 16];
    file.read_exact(&mut records).ok()?;
    let name_offset = records.chunks_exact(16).find_map(|record| {
        (&record[0..4] == b"name")
            .then(|| u32::from_be_bytes([record[8], record[9], record[10], record[11]]) as u64)
    })?;
    file.seek(SeekFrom::Start(name_offset)).ok()?;
    let mut table = Vec::new();
    file.take(4 * 1024 * 1024).read_to_end(&mut table).ok()?;
    let name_header = table.get(0..6)?;
    let count = u16::from_be_bytes([name_header[2], name_header[3]]) as usize;
    let storage_offset = u16::from_be_bytes([name_header[4], name_header[5]]) as usize;
    if count == 0 || count > 4096 {
        return None;
    }
    let records = table.get(6..6 + count * 12)?;
    let mut names = Vec::new();
    for record in records.chunks_exact(12) {
        let platform = u16::from_be_bytes([record[0], record[1]]);
        let name_id = u16::from_be_bytes([record[6], record[7]]);
        if name_id != 1 && name_id != 16 {
            continue;
        }
        let length = u16::from_be_bytes([record[8], record[9]]) as usize;
        let offset = u16::from_be_bytes([record[10], record[11]]) as usize;
        let Some(start) = storage_offset.checked_add(offset) else {
            continue;
        };
        let Some(end) = start.checked_add(length) else {
            continue;
        };
        let Some(slice) = table.get(start..end) else {
            continue;
        };
        let name = match platform {
            0 | 3 => {
                if slice.len() % 2 != 0 {
                    continue;
                }
                let units: Vec<u16> = slice
                    .chunks_exact(2)
                    .map(|pair| u16::from_be_bytes([pair[0], pair[1]]))
                    .collect();
                let Ok(name) = String::from_utf16(&units) else {
                    continue;
                };
                name
            }
            _ => String::from_utf8_lossy(slice).into_owned(),
        };
        let name = name.trim().to_owned();
        if !name.is_empty() && !names.contains(&name) {
            names.push(name);
        }
    }
    if names.is_empty() { None } else { Some(names) }
}

fn missing_families(declared: &[String], fonts: &FontInventory) -> Vec<String> {
    declared
        .iter()
        .filter(|family| !fonts.has(family))
        .cloned()
        .collect()
}

/// kit FONT_FALLBACKS 原表（1362 起）；只用于往 profile 里写替身。
const FONT_FALLBACKS: &[&[&str]] = &[
    &["Calibri", "Carlito"],
    &["Calibri Light", "Carlito", "Calibri"],
    &["Cambria", "Caladea"],
    &[
        "宋体",
        "SimSun",
        "NSimSun",
        "Songti SC",
        "STSong",
        "Noto Serif CJK SC",
        "Noto Serif SC",
        "Source Han Serif SC",
    ],
    &[
        "黑体",
        "SimHei",
        "Heiti SC",
        "STHeiti",
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "Source Han Sans SC",
    ],
    &[
        "微软雅黑",
        "Microsoft YaHei",
        "Microsoft YaHei UI",
        "PingFang SC",
        "Noto Sans CJK SC",
        "Noto Sans SC",
    ],
    &["楷体", "KaiTi", "Kaiti SC", "STKaiti", "LXGW WenKai"],
    &[
        "仿宋",
        "FangSong",
        "STFangsong",
        "Songti SC",
        "Noto Serif CJK SC",
    ],
    &[
        "sans-serif",
        "Arial",
        "Liberation Sans",
        "Helvetica",
        "DejaVu Sans",
        "Calibri",
        "Calibri Light",
        "Carlito",
        "Microsoft YaHei",
        "Microsoft YaHei UI",
        "微软雅黑",
        "PingFang SC",
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "Source Han Sans SC",
        "SimHei",
        "黑体",
        "Heiti SC",
        "STHeiti",
    ],
    &[
        "serif",
        "Times New Roman",
        "Liberation Serif",
        "Times",
        "DejaVu Serif",
        "Cambria",
        "Caladea",
        "SimSun",
        "NSimSun",
        "宋体",
        "Songti SC",
        "STSong",
        "Noto Serif CJK SC",
        "Noto Serif SC",
        "Source Han Serif SC",
    ],
    &[
        "monospace",
        "Courier New",
        "Liberation Mono",
        "DejaVu Sans Mono",
        "Menlo",
        "Monaco",
        "Courier",
        "NSimSun",
        "Noto Sans Mono CJK SC",
        "Microsoft YaHei",
        "Microsoft YaHei UI",
        "微软雅黑",
        "PingFang SC",
        "Noto Sans CJK SC",
        "Noto Sans SC",
        "Source Han Sans SC",
        "SimHei",
        "黑体",
        "Heiti SC",
        "STHeiti",
    ],
    &[
        "Symbol",
        "Standard Symbols PS",
        "Symbola",
        "Segoe UI Symbol",
        "Apple Symbols",
        "FreeSerif",
        "DejaVu Sans",
    ],
];

fn substitutions(missing: &[String], fonts: &FontInventory) -> Vec<(String, String)> {
    let mut result = Vec::new();
    for family in missing {
        let Some(group) = FONT_FALLBACKS
            .iter()
            .find(|group| family_key(group[0]) == family_key(family))
        else {
            continue;
        };
        if let Some(substitute) = group.iter().skip(1).find(|candidate| fonts.has(candidate)) {
            let installed = fonts
                .families
                .get(&family_key(substitute))
                .cloned()
                .unwrap_or_else(|| (*substitute).to_owned());
            result.push((family.clone(), installed));
        }
    }
    result
}

fn prepare_profile(profile: &Path, substitutions: &[(String, String)]) -> std::io::Result<()> {
    let user = profile.join("user");
    fs::create_dir_all(&user)?;
    let mut nodes = String::new();
    for (family, substitute) in substitutions {
        nodes.push_str(&format!(
            "<node oor:name=\"{}\" oor:op=\"replace\"><prop oor:name=\"SubstFonts\" oor:op=\"fuse\"><value>{}</value></prop></node>",
            xml_text(&family_key(family)),
            xml_text(substitute)
        ));
    }
    let xml = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?><oor:items xmlns:oor=\"http://openoffice.org/2001/registry\"><item oor:path=\"/org.openoffice.Office.Calc/Input\"><prop oor:name=\"WarnActiveSheet\" oor:op=\"fuse\"><value>false</value></prop></item><item oor:path=\"/org.openoffice.VCL/FontSubstitutions/en\">{nodes}</item></oor:items>\n"
    );
    let path = user.join("registrymodifications.xcu");
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(xml.as_bytes())
}

fn xml_text(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn cache_key(format: Format, generation: &str, bytes: &[u8]) -> String {
    let mut context = ring::digest::Context::new(&SHA256);
    context.update(format.as_str().as_bytes());
    context.update(&[0]);
    // 包版本进键：装了新引擎/字体后，旧 PDF 不再命中。
    context.update(generation.as_bytes());
    context.update(&[0]);
    context.update(bytes);
    let digest = context.finish();
    let mut key = String::with_capacity(64);
    for byte in digest.as_ref() {
        key.push_str(&format!("{byte:02x}"));
    }
    key
}

/// 照 kit pdfPageCount：经典 xref 表 → trailer /Root → catalog /Pages → 直接 /Count。
fn pdf_page_count(pdf: &[u8]) -> Result<u32, String> {
    if !pdf.starts_with(b"%PDF-") {
        return Err("文件头不是 %PDF-".to_owned());
    }
    let window_start = pdf.len().saturating_sub(8192);
    let window = &pdf[window_start..];
    let Some(startxref) = rfind_bytes(window, b"startxref") else {
        return Err("文件末尾没有 startxref".to_owned());
    };
    let rest = String::from_utf8_lossy(&window[startxref + "startxref".len()..]);
    let rest = rest.trim();
    let mut parts = rest.split_whitespace();
    let table_offset: usize = parts
        .next()
        .ok_or("startxref 后没有偏移")?
        .parse()
        .map_err(|_| "startxref 偏移不是数字")?;
    if parts.next() != Some("%%EOF") {
        return Err("文件没有以 %%EOF 结束".to_owned());
    }
    let startxref_absolute = window_start + startxref;
    if table_offset >= startxref_absolute {
        return Err("startxref 偏移不在 trailer 之前".to_owned());
    }
    let trailer = find_bytes(&pdf[table_offset..startxref_absolute], b"trailer")
        .map(|position| table_offset + position)
        .ok_or("xref 表和 startxref 之间没有 trailer")?;
    let offsets = parse_xref(pdf, table_offset, trailer)?;
    let root =
        reference(&pdf[trailer..startxref_absolute], b"/Root").ok_or("trailer 里没有 /Root")?;
    let catalog = indirect_object(pdf, &offsets, root)?;
    if !has_type(catalog, b"/Catalog") {
        return Err("/Root 不是 catalog".to_owned());
    }
    let pages_reference = reference(catalog, b"/Pages").ok_or("catalog 里没有 /Pages")?;
    let pages = indirect_object(pdf, &offsets, pages_reference)?;
    let count = direct_count(pages).ok_or("页树根没有直接的 /Count")?;
    Ok(count)
}

fn has_type(object: &[u8], kind: &[u8]) -> bool {
    let mut search = 0;
    while let Some(position) = find_bytes(&object[search..], b"/Type") {
        let mut index = search + position + b"/Type".len();
        while index < object.len() && object[index].is_ascii_whitespace() {
            index += 1;
        }
        if object[index..].starts_with(kind) {
            return true;
        }
        search += position + b"/Type".len();
    }
    false
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

fn parse_xref(pdf: &[u8], offset: usize, trailer: usize) -> Result<BTreeMap<u32, usize>, String> {
    let table = String::from_utf8_lossy(&pdf[offset..trailer]);
    let mut lines = table.lines();
    let first = lines.next().unwrap_or_default().trim();
    if first != "xref" {
        return Err("startxref 指的不是 xref 表".to_owned());
    }
    let mut offsets = BTreeMap::new();
    while let Some(line) = lines.next() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with("trailer") {
            break;
        }
        let mut header = line.split_whitespace();
        let start: u32 = header
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or("xref 子段头无效")?;
        let count: u32 = header
            .next()
            .and_then(|value| value.parse().ok())
            .ok_or("xref 子段数量无效")?;
        for index in 0..count {
            let entry = lines.next().ok_or("xref 条目不够")?.trim();
            let mut fields = entry.split_whitespace();
            let entry_offset = fields
                .next()
                .and_then(|value| value.parse::<usize>().ok())
                .ok_or("xref 条目偏移无效")?;
            let _generation = fields.next();
            let kind = fields.next().ok_or("xref 条目类型缺失")?;
            if kind == "n" {
                offsets.insert(start + index, entry_offset);
            }
        }
    }
    if offsets.is_empty() {
        return Err("xref 表里没有对象".to_owned());
    }
    Ok(offsets)
}

fn reference(text: &[u8], key: &[u8]) -> Option<(u32, u16)> {
    let position = find_bytes(text, key)?;
    let rest = &text[position + key.len()..];
    let text = String::from_utf8_lossy(rest);
    let mut parts = text.split_whitespace();
    let number = parts.next()?.parse().ok()?;
    let generation = parts.next()?.parse().ok()?;
    if parts.next()? != "R" {
        return None;
    }
    Some((number, generation))
}

fn indirect_object<'a>(
    pdf: &'a [u8],
    offsets: &BTreeMap<u32, usize>,
    (number, generation): (u32, u16),
) -> Result<&'a [u8], String> {
    let offset = *offsets
        .get(&number)
        .ok_or_else(|| format!("xref 里没有对象 {number}"))?;
    let rest = pdf
        .get(offset..)
        .ok_or_else(|| format!("对象 {number} 偏移越界"))?;
    let head_end = find_bytes(&rest[..rest.len().min(64)], b"obj")
        .map(|position| position + 3)
        .ok_or_else(|| format!("对象 {number} 头里没有 obj"))?;
    let header = String::from_utf8_lossy(&rest[..head_end]);
    let mut parts = header.split_whitespace();
    let found: u32 = parts
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("对象 {number} 头无效"))?;
    let found_generation: u16 = parts
        .next()
        .and_then(|value| value.parse().ok())
        .ok_or_else(|| format!("对象 {number} 世代无效"))?;
    if found != number || found_generation != generation {
        return Err(format!("对象 {number} 的头对不上"));
    }
    let body_start = offset + head_end;
    let end = find_bytes(&pdf[body_start..], b"endobj")
        .map(|position| body_start + position)
        .ok_or_else(|| format!("对象 {number} 没有 endobj"))?;
    Ok(&pdf[body_start..end])
}

fn direct_count(pages: &[u8]) -> Option<u32> {
    if !has_type(pages, b"/Pages") {
        return None;
    }
    let mut position = find_bytes(pages, b"/Count")? + b"/Count".len();
    while position < pages.len() && pages[position].is_ascii_whitespace() {
        position += 1;
    }
    let digits_start = position;
    while position < pages.len() && pages[position].is_ascii_digit() {
        position += 1;
    }
    if position == digits_start {
        return None;
    }
    let count: u32 = std::str::from_utf8(&pages[digits_start..position])
        .ok()?
        .parse()
        .ok()?;
    let mut after = position;
    while after < pages.len() && pages[after].is_ascii_whitespace() {
        after += 1;
    }
    if after < pages.len() && pages[after].is_ascii_digit() {
        let mut end = after;
        while end < pages.len() && pages[end].is_ascii_digit() {
            end += 1;
        }
        let mut tail = end;
        while tail < pages.len() && pages[tail].is_ascii_whitespace() {
            tail += 1;
        }
        if tail < pages.len() && pages[tail] == b'R' {
            return None;
        }
    }
    Some(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn minimal_pdf(pages: u32) -> Vec<u8> {
        let mut pdf = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        offsets.push(pdf.len());
        pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!("2 0 obj\n<< /Type /Pages /Count {pages} /Kids [] >>\nendobj\n").as_bytes(),
        );
        let xref = pdf.len();
        pdf.extend_from_slice(b"xref\n0 3\n0000000000 65535 f \n");
        for offset in &offsets {
            pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
        }
        pdf.extend_from_slice(
            format!("trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n").as_bytes(),
        );
        pdf
    }

    fn fake_engine(dir: &Path, payload: &[u8], marker: &Path, sleep_seconds: u64) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let encoded = base64(payload);
        let script = format!(
            "#!/bin/sh\nout=\"\"\nprof=\"\"\nwhile [ \"$#\" -gt 0 ]; do\n  case \"$1\" in\n    --output-path) out=\"$2\"; shift 2;;\n    --profile-directory) prof=\"$2\"; shift 2;;\n    *) shift;;\n  esac\ndone\ncat > /dev/null\nprintf '%s\\n' start >> '{}'\nsleep {}\nmkdir -p \"$prof/user\"\nprintf '%s' '{}' | /usr/bin/base64 -D > \"$out\"\nprintf '%s\\n' '{{\"ok\":true,\"missingFonts\":[]}}'\n",
            marker.display(),
            sleep_seconds,
            encoded
        );
        let path = dir.join("fake-dsoffice");
        fs::write(&path, script).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    fn base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut output = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0] as u32;
            let b1 = *chunk.get(1).unwrap_or(&0) as u32;
            let b2 = *chunk.get(2).unwrap_or(&0) as u32;
            let triple = (b0 << 16) | (b1 << 8) | b2;
            output.push(TABLE[(triple >> 18) as usize & 63] as char);
            output.push(TABLE[(triple >> 12) as usize & 63] as char);
            output.push(if chunk.len() > 1 {
                TABLE[(triple >> 6) as usize & 63] as char
            } else {
                '='
            });
            output.push(if chunk.len() > 2 {
                TABLE[triple as usize & 63] as char
            } else {
                '='
            });
        }
        output
    }

    fn build_converter(engine: PathBuf, cache: &Path, scratch: &Path, marker: &Path) -> Converter {
        let mut config =
            ConverterConfig::new(cache.join("pkg"), cache.join("cache")).without_system_fonts();
        config.scratch_root = scratch.to_path_buf();
        config.engine_executable = Some(engine);
        config.program_directory = Some(marker.to_path_buf());
        Converter::new(config)
    }

    fn engine_starts(marker: &Path) -> usize {
        fs::read_to_string(marker)
            .unwrap_or_default()
            .lines()
            .count()
    }

    #[test]
    fn preflight_rejects_legacy_password_oversize_and_broken_without_process() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 0);
        let mut config = ConverterConfig::new(dir.path().join("pkg"), dir.path().join("cache"))
            .without_system_fonts();
        config.scratch_root = dir.path().to_path_buf();
        config.engine_executable = Some(engine.clone());
        config.program_directory = Some(dir.path().to_path_buf());
        let converter = Converter::new(config);
        assert_eq!(
            converter.convert("doc", b"legacy"),
            ConvertOutcome::UnsupportedFormat
        );
        assert_eq!(
            ConvertOutcome::UnsupportedFormat.message(),
            "这种格式不预览"
        );
        let mut ole = OLE_SIGNATURE.to_vec();
        ole.resize(512, 0);
        assert_eq!(
            converter.convert("docx", &ole),
            ConvertOutcome::PasswordProtected
        );
        assert_eq!(
            ConvertOutcome::PasswordProtected.message(),
            "文件有密码，打不开"
        );
        let mut small = ConverterConfig::new(dir.path().join("pkg"), dir.path().join("cache2"))
            .without_system_fonts();
        small.scratch_root = dir.path().to_path_buf();
        small.engine_executable = Some(engine);
        small.program_directory = Some(dir.path().to_path_buf());
        small.max_input_bytes = 8;
        let small = Converter::new(small);
        assert!(matches!(
            small.convert("docx", b"123456789"),
            ConvertOutcome::Unopenable { .. }
        ));
        assert!(matches!(
            converter.convert("docx", b"not a zip"),
            ConvertOutcome::Unopenable { .. }
        ));
        assert_eq!(engine_starts(&marker), 0, "前置检查不能起进程");
    }

    fn docx_with_east_asian_font() -> Vec<u8> {
        build_docx(
            "<w:p><w:r><w:rPr><w:rFonts w:ascii=\"Calibri\" w:eastAsia=\"宋体\"/></w:rPr><w:t>中文测试</w:t></w:r></w:p>",
        )
    }

    fn docx_with_fonts(families: &[&str]) -> Vec<u8> {
        let mut body = String::new();
        for family in families {
            body.push_str(&format!(
                "<w:p><w:r><w:rPr><w:rFonts w:ascii=\"{family}\"/></w:rPr><w:t>文字</w:t></w:r></w:p>"
            ));
        }
        build_docx(&body)
    }

    fn build_docx(body: &str) -> Vec<u8> {
        use std::io::Write as _;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("[Content_Types].xml", options).unwrap();
            writer
                .write_all(
                    b"<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\"><Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/><Override PartName=\"/word/document.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.wordprocessingml.document.main+xml\"/></Types>",
                )
                .unwrap();
            writer.start_file("_rels/.rels", options).unwrap();
            writer
                .write_all(
                    b"<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\"><Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"word/document.xml\"/></Relationships>",
                )
                .unwrap();
            writer.start_file("word/document.xml", options).unwrap();
            let xml = format!(
                "<?xml version=\"1.0\" encoding=\"UTF-8\"?><w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body>{body}</w:body></w:document>"
            );
            writer.write_all(xml.as_bytes()).unwrap();
            writer.finish().unwrap();
        }
        cursor.into_inner()
    }

    #[test]
    fn declared_fonts_that_are_missing_are_listed_even_with_fallbacks() {
        let bytes = docx_with_fonts(&["Calibri", "等线", "Calibri Light", "微软雅黑"]);
        let declared = inspect_ooxml(&bytes, Format::Docx, ArchiveLimits::default()).unwrap();
        assert_eq!(
            declared,
            vec!["Calibri", "等线", "Calibri Light", "微软雅黑"]
        );
        let fonts = FontInventory::default();
        let missing = missing_families(&declared, &fonts);
        assert_eq!(missing, declared);
        let first = substitutions(&missing, &fonts);
        assert!(first.is_empty(), "没有本机字体就不写替身");
        let mut fonts = FontInventory::default();
        fonts.families.insert("carlito".into(), "Carlito".into());
        let with_carlito = substitutions(&missing, &fonts);
        assert_eq!(
            with_carlito,
            vec![
                ("Calibri".to_owned(), "Carlito".to_owned()),
                ("Calibri Light".to_owned(), "Carlito".to_owned())
            ],
            "有替身也列缺字体；Calibri 和 Calibri Light 都替到 Carlito"
        );
    }

    #[test]
    fn page_count_reads_the_page_tree() {
        assert_eq!(pdf_page_count(&minimal_pdf(3)).unwrap(), 3);
        assert!(pdf_page_count(b"not a pdf").is_err());
        let mut broken = minimal_pdf(2);
        broken.truncate(60);
        assert!(pdf_page_count(&broken).is_err());
    }

    #[test]
    fn gate_allows_two_and_eight_waiting_then_rejects() {
        let gate = Arc::new(Gate::new());
        let first = gate.acquire().unwrap();
        let second = gate.acquire().unwrap();
        let mut handles = Vec::new();
        for _ in 0..MAX_QUEUED {
            let gate = Arc::clone(&gate);
            handles.push(std::thread::spawn(move || gate.acquire().map(|_| ())));
        }
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            let waiting = gate.state.lock().unwrap().waiting;
            if waiting == MAX_QUEUED {
                break;
            }
            assert!(Instant::now() < deadline, "8 个等待没排上");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(gate.acquire().is_err(), "第 9 个等待必须拒");
        drop(first);
        drop(second);
        for handle in handles {
            assert!(handle.join().unwrap().is_ok());
        }
    }

    #[test]
    fn second_conversion_is_a_cache_hit_without_process() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(2), &marker, 0);
        let converter = build_converter(engine, dir.path(), dir.path(), &marker);
        let bytes = docx_with_fonts(&["Calibri"]);
        let first = converter.convert("docx", &bytes);
        let ConvertOutcome::Ready {
            pages,
            from_cache,
            missing_fonts,
            ..
        } = first
        else {
            panic!("第一次没转成：{first:?}");
        };
        assert_eq!(pages, 2);
        assert!(!from_cache);
        assert_eq!(missing_fonts, vec!["Calibri"]);
        let second = converter.convert("docx", &bytes);
        let ConvertOutcome::Ready {
            from_cache: true, ..
        } = second
        else {
            panic!("第二次不是缓存：{second:?}");
        };
        assert_eq!(engine_starts(&marker), 1, "缓存命中不能再起进程");
    }

    fn build_converter_with_package(
        engine: PathBuf,
        package: &Path,
        cache: &Path,
        scratch: &Path,
        marker: &Path,
    ) -> Converter {
        let mut config = ConverterConfig::new(package, cache).without_system_fonts();
        config.scratch_root = scratch.to_path_buf();
        config.engine_executable = Some(engine);
        config.program_directory = Some(marker.to_path_buf());
        Converter::new(config)
    }

    fn set_mtime(path: &Path, seconds: u64) {
        let file = OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(seconds))
            .unwrap();
    }

    /// 缓存最多 8 份：第 9 份写进来前，mtime 最老的那份（PDF + meta）一起删。
    #[test]
    fn cache_keeps_at_most_eight_and_evicts_the_oldest() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 0);
        let cache = dir.path().join("cache");
        let package = dir.path().join("pkg");
        let converter = build_converter_with_package(engine, &package, &cache, dir.path(), &marker);
        let mut keys = Vec::new();
        for index in 0..8 {
            let bytes = build_docx(&format!("<w:p><w:r><w:t>第 {index} 份</w:t></w:r></w:p>"));
            assert!(matches!(
                converter.convert("docx", &bytes),
                ConvertOutcome::Ready { .. }
            ));
            let key = cache_key(Format::Docx, "pkg", &bytes);
            // 让淘汰顺序可复现：每份的 mtime 依次变新。
            set_mtime(&cache.join(format!("{key}.pdf")), 1_000 + index as u64);
            keys.push(key);
        }
        assert_eq!(
            fs::read_dir(&cache)
                .unwrap()
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "pdf"))
                .count(),
            8,
            "写满 8 份后不该再多"
        );

        let ninth = build_docx("<w:p><w:r><w:t>第 9 份</w:t></w:r></w:p>");
        assert!(matches!(
            converter.convert("docx", &ninth),
            ConvertOutcome::Ready { .. }
        ));
        let ninth_key = cache_key(Format::Docx, "pkg", &ninth);
        assert!(
            !cache.join(format!("{}.pdf", keys[0])).exists(),
            "最旧的一份要被淘汰"
        );
        assert!(
            !cache.join(format!("{}.json", keys[0])).exists(),
            "meta 跟着 PDF 一起删"
        );
        for key in &keys[1..] {
            assert!(cache.join(format!("{key}.pdf")).exists(), "其余 7 份要留着");
        }
        assert!(
            cache.join(format!("{ninth_key}.pdf")).exists(),
            "第 9 份要落盘"
        );
        assert_eq!(
            fs::read_dir(&cache)
                .unwrap()
                .flatten()
                .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "pdf"))
                .count(),
            8,
            "淘汰后仍是 8 份"
        );
    }

    /// 同一个文件、同一个缓存目录，换了装好的包版本（目录名变）就不能命中旧 PDF。
    #[test]
    fn changing_the_installed_package_version_misses_the_cache() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 0);
        let cache = dir.path().join("cache");
        let bytes = docx_with_fonts(&["Calibri"]);

        let first = build_converter_with_package(
            engine.clone(),
            &dir.path().join("kit-0-2-4"),
            &cache,
            dir.path(),
            &marker,
        );
        let ConvertOutcome::Ready {
            from_cache: false, ..
        } = first.convert("docx", &bytes)
        else {
            panic!("第一次应该真转");
        };
        assert_eq!(engine_starts(&marker), 1);

        // 同一个包目录名 → 命中；换版本目录名 → 重新起进程。
        let same = build_converter_with_package(
            engine.clone(),
            &dir.path().join("kit-0-2-4"),
            &cache,
            dir.path(),
            &marker,
        );
        assert!(matches!(
            same.convert("docx", &bytes),
            ConvertOutcome::Ready {
                from_cache: true,
                ..
            }
        ));
        assert_eq!(engine_starts(&marker), 1, "同版本缓存命中");

        let newer = build_converter_with_package(
            engine,
            &dir.path().join("kit-0-2-5"),
            &cache,
            dir.path(),
            &marker,
        );
        let ConvertOutcome::Ready {
            from_cache: false, ..
        } = newer.convert("docx", &bytes)
        else {
            panic!("换包版本后不该命中旧 PDF");
        };
        assert_eq!(engine_starts(&marker), 2, "换包版本要重新转");
    }

    #[test]
    fn timeout_kills_process_and_removes_scratch() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let scratch = dir.path().join("scratch");
        fs::create_dir(&scratch).unwrap();
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 5);
        let mut config = ConverterConfig::new(dir.path().join("pkg"), dir.path().join("cache"))
            .without_system_fonts();
        config.scratch_root = scratch.clone();
        config.engine_executable = Some(engine);
        config.program_directory = Some(dir.path().to_path_buf());
        config.timeout = Duration::from_millis(120);
        let converter = Converter::new(config);
        let started = Instant::now();
        let outcome = converter.convert("docx", &docx_with_fonts(&[]));
        assert!(matches!(outcome, ConvertOutcome::NotConverted { .. }));
        assert!(outcome.reason().unwrap().contains("超时"));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(
            fs::read_dir(&scratch).unwrap().count(),
            0,
            "临时 profile 不能残留"
        );
    }

    #[test]
    fn output_limit_and_unreadable_page_tree_are_not_converted() {
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 0);
        let mut config = ConverterConfig::new(dir.path().join("pkg"), dir.path().join("cache"))
            .without_system_fonts();
        config.scratch_root = dir.path().to_path_buf();
        config.engine_executable = Some(engine);
        config.program_directory = Some(dir.path().to_path_buf());
        config.max_output_bytes = 10;
        let converter = Converter::new(config);
        let outcome = converter.convert("docx", &docx_with_fonts(&[]));
        assert!(matches!(outcome, ConvertOutcome::NotConverted { .. }));
        assert!(outcome.reason().unwrap().contains("超过"));

        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), b"not a pdf", &marker, 0);
        let second_converter = build_converter(engine, dir.path(), dir.path(), &marker);
        let outcome = second_converter.convert("docx", &docx_with_fonts(&[]));
        assert!(matches!(outcome, ConvertOutcome::NotConverted { .. }));
        assert!(outcome.reason().unwrap().contains("页树"));
    }

    #[test]
    fn observer_sees_failures_and_cache_hits() {
        struct Recorder(Mutex<Vec<ConversionEvent>>);
        impl ConversionObserver for Recorder {
            fn record(&self, event: &ConversionEvent) {
                self.0.lock().unwrap().push(event.clone());
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 0);
        let recorder = Arc::new(Recorder(Mutex::new(Vec::new())));
        let mut config = ConverterConfig::new(dir.path().join("pkg"), dir.path().join("cache"))
            .without_system_fonts();
        config.scratch_root = dir.path().to_path_buf();
        config.engine_executable = Some(engine);
        config.program_directory = Some(dir.path().to_path_buf());
        config.observer = Some(recorder.clone());
        let converter = Converter::new(config);
        converter.convert("doc", b"x");
        let bytes = docx_with_fonts(&[]);
        converter.convert("docx", &bytes);
        converter.convert("docx", &bytes);
        let events = recorder.0.lock().unwrap();
        assert_eq!(events.len(), 3);
        assert_eq!(events[0].state, "unsupported-format");
        assert_eq!(events[1].state, "ready");
        assert!(events[1].pages == Some(1));
        assert!(events[2].from_cache);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn system_ttc_fonts_are_read_across_faces() {
        let songti = Path::new("/System/Library/Fonts/Songti.ttc");
        if songti.exists() {
            let names = read_font_families(songti).expect("读 Songti.ttc");
            assert!(
                names.iter().any(|name| name.contains("Songti")),
                "Songti.ttc 字族没读到：{names:?}"
            );
        }
        let arial = Path::new("/System/Library/Fonts/Supplemental/Arial.ttf");
        if arial.exists() {
            let names = read_font_families(arial).expect("读 Arial.ttf");
            assert!(names.iter().any(|name| name == "Arial"), "{names:?}");
        }
    }

    #[test]
    fn missing_main_part_is_unopenable() {
        use std::io::Write as _;
        let mut cursor = Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut cursor);
            let options = zip::write::SimpleFileOptions::default();
            writer.start_file("[Content_Types].xml", options).unwrap();
            writer.write_all(b"<Types/>").unwrap();
            writer.start_file("_rels/.rels", options).unwrap();
            writer.write_all(b"<Relationships/>").unwrap();
            writer.finish().unwrap();
        }
        let error = inspect_ooxml(&cursor.into_inner(), Format::Docx, ArchiveLimits::default())
            .unwrap_err();
        assert!(error.contains("缺部件"), "{error}");
    }

    #[test]
    fn default_observer_writes_ops_log() {
        let dir = tempfile::tempdir().unwrap();
        let monitor = monitor::Monitor::open(dir.path()).unwrap();
        let marker = dir.path().join("starts");
        let engine = fake_engine(dir.path(), &minimal_pdf(1), &marker, 0);
        let converter = build_converter(engine, dir.path(), dir.path(), &marker);
        converter.convert("doc", b"legacy");
        let path = monitor.path();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut text = String::new();
        while Instant::now() < deadline {
            text = fs::read_to_string(&path).unwrap_or_default();
            if text.contains("aios.office.convert") && text.contains("unsupported-format") {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            text.contains("aios.office.convert") && text.contains("unsupported-format"),
            "ops 日志没写：{text}"
        );
    }

    #[test]
    fn zip_limits_reject_oversized_archives() {
        let bytes = docx_with_fonts(&["Calibri"]);
        let error = inspect_ooxml(
            &bytes,
            Format::Docx,
            ArchiveLimits {
                max_entries: 2,
                max_uncompressed: MAX_UNCOMPRESSED_BYTES,
            },
        )
        .unwrap_err();
        assert!(error.contains("条目"), "{error}");
        let error = inspect_ooxml(
            &bytes,
            Format::Docx,
            ArchiveLimits {
                max_entries: MAX_ARCHIVE_ENTRIES,
                max_uncompressed: 10,
            },
        )
        .unwrap_err();
        assert!(error.contains("解压总量"), "{error}");
    }

    fn pdf_font_names(pdf: &[u8]) -> Vec<String> {
        let mut names = Vec::new();
        let mut search = 0;
        while let Some(position) = find_bytes(&pdf[search..], b"/BaseFont") {
            let mut start = search + position + b"/BaseFont".len();
            while start < pdf.len() && pdf[start].is_ascii_whitespace() {
                start += 1;
            }
            if start < pdf.len() && pdf[start] == b'/' {
                start += 1;
            }
            let mut end = start;
            while end < pdf.len()
                && !pdf[end].is_ascii_whitespace()
                && !matches!(pdf[end], b'/' | b'>' | b'<' | b'(')
            {
                end += 1;
            }
            if let Ok(name) = std::str::from_utf8(&pdf[start..end])
                && !name.is_empty()
                && !names.iter().any(|known| known == name)
            {
                names.push(name.to_owned());
            }
            search = search + position + b"/BaseFont".len();
        }
        names
    }

    #[test]
    fn real_engine_converts_three_samples_when_package_root_is_set() {
        let Some(root) = std::env::var_os("AIOS_OFFICE_PREVIEW_ROOT") else {
            eprintln!("跳过真引擎：设置 AIOS_OFFICE_PREVIEW_ROOT 指向 pack 根目录");
            return;
        };
        let root = PathBuf::from(root);
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures/office");
        let cache = tempfile::tempdir().unwrap();
        let converter = Converter::new(ConverterConfig::new(&root, cache.path()));
        for name in ["sample.docx", "sample.xlsx", "sample.pptx"] {
            let bytes = fs::read(fixtures.join(name)).unwrap();
            let extension = name.rsplit('.').next().unwrap();
            let outcome = converter.convert(extension, &bytes);
            eprintln!("{name}: {outcome:?}");
            let ConvertOutcome::Ready {
                pages,
                missing_fonts,
                ..
            } = outcome
            else {
                panic!("{name} 没转成");
            };
            assert!(pages >= 1, "{name} 页数 {pages}");
            eprintln!("{name}: pages={pages} missing_fonts={missing_fonts:?}");
            if name == "sample.docx" {
                let pdf = fs::read(converter.cache_dir.join(format!(
                    "{}.pdf",
                    cache_key(Format::Docx, &converter.generation, &bytes)
                )))
                .unwrap();
                let fonts = pdf_font_names(&pdf);
                eprintln!("sample.docx PDF fonts: {fonts:?}");
            }
        }
        let chinese_docx = docx_with_east_asian_font();
        let outcome = converter.convert("docx", &chinese_docx);
        let ConvertOutcome::Ready { pdf_path, .. } = &outcome else {
            panic!("中文样例没转成：{outcome:?}");
        };
        let fonts = pdf_font_names(&fs::read(pdf_path).unwrap());
        eprintln!("中文样例 PDF fonts: {fonts:?}");
        assert!(
            fonts.iter().any(|font| [
                "PingFang",
                "Songti",
                "STSong",
                "STHeiti",
                "Heiti",
                "Hiragino",
                "Noto",
                "SourceHan",
                "SimSun"
            ]
            .iter()
            .any(|hint| font.contains(hint))),
            "中文样例 PDF 里没有中文字体：{fonts:?}"
        );

        let declared = docx_with_fonts(&["Calibri", "等线", "Calibri Light", "微软雅黑"]);
        let outcome = converter.convert("docx", &declared);
        let ConvertOutcome::Ready { missing_fonts, .. } = outcome else {
            panic!("四个字体样例没转成：{outcome:?}");
        };
        eprintln!("four declared fonts missing: {missing_fonts:?}");
        for expected in ["Calibri", "等线", "Calibri Light", "微软雅黑"] {
            assert!(
                missing_fonts.iter().any(|font| font == expected),
                "缺字体没列 {expected}: {missing_fonts:?}"
            );
        }
    }
}

#[cfg(test)]
mod render_tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn fake_render_engine(dir: &Path, pages: u32) -> PathBuf {
        let script = r#"#!/usr/bin/env python3
import sys, json, os
args = sys.argv[1:]
def val(flag):
    return args[args.index(flag) + 1]
if '--operation' in args and val('--operation') == 'render-images':
    scratch = val('--scratch-directory')
    n = PAGES
    pages = [{"width": 150, "height": 150} for _ in range(n)]
    print(json.dumps({"ok": True, "kind": "ready", "documentType": "pdf", "tileMode": 0, "pages": pages}), flush=True)
    for line in sys.stdin:
        line = line.strip()
        if line == 'DONE':
            print(json.dumps({"ok": True, "kind": "done"}), flush=True)
            sys.exit(0)
        parts = line.split()
        if parts and parts[0] == 'P':
            index = int(parts[1]); width = int(parts[3]); height = int(parts[4])
            path = os.path.join(scratch, 'tile-%d.rgba' % index)
            with open(path, 'wb') as handle:
                handle.write(b'\x10' * (width * height * 4))
            print(json.dumps({"ok": True, "kind": "paint", "index": index, "path": path, "width": width, "height": height}), flush=True)
else:
    sys.stdin.buffer.read()
    sys.exit(1)
"#;
        let script = script.replace("PAGES", &pages.to_string());
        let path = dir.join("fake-render-dsoffice");
        fs::write(&path, script).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    fn render_converter(dir: &Path, engine: PathBuf, pages: u32) -> Converter {
        let _ = pages;
        let mut config =
            ConverterConfig::new(dir.join("pkg"), dir.join("cache")).without_system_fonts();
        config.scratch_root = dir.to_path_buf();
        config.engine_executable = Some(engine);
        config.program_directory = Some(dir.to_path_buf());
        Converter::new(config)
    }

    #[test]
    fn render_images_caps_at_max_pages_and_writes_png() {
        let dir = tempfile::tempdir().unwrap();
        let engine = fake_render_engine(dir.path(), 150);
        let converter = render_converter(dir.path(), engine, 150);
        let pdf = dir.path().join("input.pdf");
        fs::write(&pdf, b"%PDF-1.4\n").unwrap();
        let out = dir.path().join("images");
        let outcome = converter.render_images(&pdf, &out, 100, 144);
        let RenderOutcome::Rendered(rendered) = outcome else {
            panic!("要出图成功：{outcome:?}");
        };
        assert_eq!(rendered.pdf_pages, 150);
        assert_eq!(rendered.image_paths.len(), 100, "张数 = min(页数,100)");
        assert!(rendered.png_bytes > 0);
        for path in &rendered.image_paths {
            let bytes = fs::read(path).unwrap();
            assert_eq!(
                &bytes[..8],
                &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]
            );
        }
    }

    #[test]
    fn render_images_failure_removes_the_output_directory() {
        let dir = tempfile::tempdir().unwrap();
        let engine = fake_render_engine(dir.path(), 0);
        let converter = render_converter(dir.path(), engine, 0);
        let pdf = dir.path().join("input.pdf");
        fs::write(&pdf, b"%PDF-1.4\n").unwrap();
        let out = dir.path().join("images");
        let outcome = converter.render_images(&pdf, &out, 100, 144);
        assert!(
            matches!(outcome, RenderOutcome::Failed { .. }),
            "{outcome:?}"
        );
        assert!(!out.exists(), "失败要删掉出图目录");
    }
}

#[cfg(test)]
mod render_real_tests {
    use super::*;

    /// 真引擎：本机 kit 缓存（AIOS_OFFICE_PREVIEW_ROOT 指向 pack 根），三份样例各转一次再出图，
    /// 核 PNG 张数 = min(PDF 页数, 100)。不联网；没设环境变量就跳过。
    #[test]
    fn real_engine_renders_three_samples() {
        let Some(root) = std::env::var_os("AIOS_OFFICE_PREVIEW_ROOT") else {
            eprintln!("跳过真引擎出图：设置 AIOS_OFFICE_PREVIEW_ROOT 指向 pack 根目录");
            return;
        };
        let root = PathBuf::from(root);
        let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web/e2e/fixtures/office");
        let cache = tempfile::tempdir().unwrap();
        let converter = Converter::new(ConverterConfig::new(root, cache.path()));
        for extension in ["docx", "xlsx", "pptx"] {
            let bytes = fs::read(fixtures.join(format!("sample.{extension}"))).unwrap();
            let ConvertOutcome::Ready {
                pdf_path, pages, ..
            } = converter.convert(extension, &bytes)
            else {
                panic!("{extension} 没转成");
            };
            let out = cache.path().join(format!("images-{extension}"));
            let RenderOutcome::Rendered(rendered) =
                converter.render_images(&pdf_path, &out, 100, 144)
            else {
                panic!("{extension} 没出图");
            };
            assert_eq!(rendered.pdf_pages, pages, "{extension}");
            assert_eq!(
                rendered.image_paths.len(),
                pages.min(100) as usize,
                "{extension} 张数 = min(页数,100)"
            );
            for path in &rendered.image_paths {
                let png = fs::read(path).unwrap();
                assert_eq!(&png[..8], &[0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a]);
            }
            eprintln!(
                "{extension}: pages={pages} png={} bytes={}",
                rendered.image_paths.len(),
                rendered.png_bytes
            );
        }
    }
}
