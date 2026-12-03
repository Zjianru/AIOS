//! 通用包安装器：内置官方清单、逐文件 sha256、原子落盘、卸载只删包目录。

use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};

/// 清单里的一个文件；URL 和 sha256 都必须来自内置清单。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageFile {
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub target: String,
    /// 安装卡上按文件展示的版本（短 commit）。
    pub version: String,
    /// 原样落盘，还是把 tgz 解到 `target` 目录。
    #[serde(default, skip_serializing_if = "is_plain_kind")]
    pub kind: PackageFileKind,
    /// tgz 解开后要逐文件核对的内层文件；target 相对解开目录。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub inner: Vec<PackageInnerFile>,
    /// 只解开 `inner` 列出的文件，打包附带的 README/ChangeLog 等不落盘；
    /// 默认 false：解出的普通文件必须和 `inner` 完全一致。
    #[serde(default, skip_serializing_if = "is_false")]
    pub only_inner: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PackageFileKind {
    #[default]
    Plain,
    Tgz,
}

fn is_plain_kind(kind: &PackageFileKind) -> bool {
    *kind == PackageFileKind::Plain
}

/// tgz 解开后的一个内层文件；`target` 必须是相对解开目录的普通路径。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageInnerFile {
    pub target: String,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSpec {
    pub id: String,
    pub name: String,
    pub version: String,
    pub purpose: String,
    pub source: String,
    pub license: String,
    pub total_bytes: u64,
    /// 装好后占的字节数（tgz 按解开后算）；0 表示同 total_bytes。
    #[serde(default)]
    pub unpacked_bytes: u64,
    pub files: Vec<PackageFile>,
}

const OCR_DET_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_det_onnx/resolve/28fe5895c24fd108c19eb3e8479f4ab385fbfc62/inference.onnx";
const OCR_REC_URL: &str = "https://huggingface.co/PaddlePaddle/PP-OCRv6_small_rec_onnx/resolve/b8f84f0b80c529de40b4fbb3544b84fa7233a513/inference.onnx";
const OCR_DICT_URL: &str = "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/dab3fe35379033fdcb2d0e9572fac0b36c9a9ebf/ppocr/utils/dict/ppocrv6_dict.txt";

const KIT_TGZ_URL: &str = "https://registry.npmjs.org/@deepseek-ai/libreoffice-kit-darwin-arm64/-/libreoffice-kit-darwin-arm64-0.2.4.tgz";
const KIT_TGZ_SHA256: &str = "6a56ca010fd72ad84cfbb2c34da7d47d82bf504b5272d9a4424738126d653918";
const KIT_TGZ_BYTES: u64 = 69_762_616;
/// kit 解开后的总字节数（812 个普通文件，2026-12-03 实解；内层清单同目录 JSON）。
const KIT_UNPACKED_BYTES: u64 = 161_395_852;

/// Liberation 2.1.5 官方 release 正文附件（不是 assets）；12 个 ttf + LICENSE。
const LIBERATION_TGZ_URL: &str = "https://github.com/liberationfonts/liberation-fonts/files/7261482/liberation-fonts-ttf-2.1.5.tar.gz";
const LIBERATION_TGZ_SHA256: &str =
    "7191c669bf38899f73a2094ed00f7b800553364f90e2637010a69c0e268f25d0";
const LIBERATION_TGZ_BYTES: u64 = 2_385_008;
/// 12 个 ttf（4,359,164）+ LICENSE（4,414）。
const LIBERATION_UNPACKED_BYTES: u64 = 4_363_578;

/// Liberation tarball 里要落盘的 12 个 ttf 和 LICENSE；README/ChangeLog/AUTHORS/TODO 不装。
const LIBERATION_FONTS: &[(&str, &str)] = &[
    (
        "LiberationMono-Bold.ttf",
        "bd62a0672d0b9b6710b01df434c80ad54fa5f0835207eb7b17b7a761463067bb",
    ),
    (
        "LiberationMono-BoldItalic.ttf",
        "79451f3c09fe25116098853b7a2ca6e2436220ccc11af022979adbcf195be130",
    ),
    (
        "LiberationMono-Italic.ttf",
        "605c01c711b44480a7508d349dfbf3264e81fa43d69e61cfa7d10b86e764c4d1",
    ),
    (
        "LiberationMono-Regular.ttf",
        "f2b83c763e8afd21709333370bed4774337fae82267937e2b5aea7e2fbd922c1",
    ),
    (
        "LiberationSans-Bold.ttf",
        "788abee4c806d660e8aee46689dd8540cd4bb98da03dcc9d171ce3efd99a9173",
    ),
    (
        "LiberationSans-BoldItalic.ttf",
        "698da70fc191cc5f33ad4d6d3fe830fe4624b898ea2e3169955928b7c491f1ee",
    ),
    (
        "LiberationSans-Italic.ttf",
        "e5bae5c4cde31f22142753855f4f8fb86da6ff39955ed3c0a11248b0d16948b0",
    ),
    (
        "LiberationSans-Regular.ttf",
        "76d04c18ea243f426b7de1f3ad208e927008f961dc5945e5aad352d0dfde8ee8",
    ),
    (
        "LiberationSerif-Bold.ttf",
        "d754ba427cfe0bca54ae052384baa8f842da5bd6550ad4da024ac441e7a7d5ce",
    ),
    (
        "LiberationSerif-BoldItalic.ttf",
        "f17db8af71e24d2066b587546021d4f0b296be389512b658dec3c09affeb11a7",
    ),
    (
        "LiberationSerif-Italic.ttf",
        "0e3dea9f8d613e006ccfa62201f33e265d19167bd0907725c3e145368b04fc2e",
    ),
    (
        "LiberationSerif-Regular.ttf",
        "058ea80864aef09a23f45cbec2bb5400bc3dfbdea01c3f10538a21fcb497fb74",
    ),
    (
        "LICENSE",
        "93fed46019c38bbe566b479d22148e2e8a1e85ada614accb0211c37b2c61c19b",
    ),
];

const FONTS_COMMIT: &str = "659809eda7ec80537c26fcc286990c183a71dab0";

/// Google Fonts 固定提交里的一个字体文件；URL 由 family/name 拼出，不追 main。
struct FontPin {
    family: &'static str,
    name: &'static str,
    size: u64,
    sha256: &'static str,
}

const FONT_PINS: &[FontPin] = &[
    FontPin {
        family: "ofl/carlito",
        name: "Carlito-Regular.ttf",
        size: 628_032,
        sha256: "f6418f708baede9789daef5d458c0f53d2a888af9820e8062934e504fedc6595",
    },
    FontPin {
        family: "ofl/carlito",
        name: "Carlito-Bold.ttf",
        size: 682_468,
        sha256: "bb5d20f79b82599ec72983597437373a80f2d2085fa91fc144fd74e876a594db",
    },
    FontPin {
        family: "ofl/carlito",
        name: "Carlito-Italic.ttf",
        size: 615_236,
        sha256: "0b019225e58d702bfedcbd35c21696769f8ee115cb6343f84c2f240312450d1c",
    },
    FontPin {
        family: "ofl/carlito",
        name: "Carlito-BoldItalic.ttf",
        size: 808_508,
        sha256: "b32928186c119599e03ca6a1ffc680fdcb7fac95772f4b95d989cf6cd3861517",
    },
    FontPin {
        family: "ofl/caladea",
        name: "Caladea-Regular.ttf",
        size: 81_600,
        sha256: "f1e899278b7b4491aba5b6a8253c4b04c050cc59b21865be5c37559a775153cd",
    },
    FontPin {
        family: "ofl/caladea",
        name: "Caladea-Bold.ttf",
        size: 84_492,
        sha256: "ae3cb2dcbc925809dd29d2a44e9802211cab66be541bacbfc9c08c74b27c3742",
    },
    FontPin {
        family: "ofl/caladea",
        name: "Caladea-Italic.ttf",
        size: 83_780,
        sha256: "4359a8e24f748b6447b1ff6d7a174febe70961d29f8bb8634b56dacd740a3deb",
    },
    FontPin {
        family: "ofl/caladea",
        name: "Caladea-BoldItalic.ttf",
        size: 83_356,
        sha256: "ccabaa7b7e2fdf253d2b1a5fa699dd8a3df8d835a9eb285ad82631a677eb76c0",
    },
];

/// 字体许可证原文（OFL-1.1），装到字体同目录。
const FONT_LICENSES: &[(&str, &str, u64, &str)] = &[
    (
        "ofl/carlito/OFL.txt",
        "OFL-Carlito.txt",
        4_424,
        "58402f82a7c332a700294988fe7554fbb0a63a8d27ccc1ee3bbc640311990a00",
    ),
    (
        "ofl/caladea/OFL.txt",
        "OFL-Caladea.txt",
        4_393,
        "ccdab61d371d8c8683a128a92cd7d498dbdb1d37689f7cb21f1bf6b16658d213",
    ),
];

/// 内置官方清单；只允许这些包，URL 不追 main/latest。
pub fn manifest() -> &'static [PackageSpec] {
    static MANIFEST: std::sync::OnceLock<Vec<PackageSpec>> = std::sync::OnceLock::new();
    MANIFEST.get_or_init(|| {
        // 只在显式测试进程里允许用本地假清单；生产只读内置清单。
        if let Some(path) = std::env::var_os("AIOS_PACKAGE_TEST_MANIFEST")
            && let Ok(text) = std::fs::read_to_string(path)
            && let Ok(specs) = serde_json::from_str::<Vec<PackageSpec>>(&text)
        {
            return specs;
        }
        vec![
            PackageSpec {
                id: "pp-ocrv6-small".to_owned(),
                name: "本机 OCR（PP-OCRv6 small）".to_owned(),
                version: "det@28fe5895 / rec@b8f84f0b / dict@dab3fe35".to_owned(),
                purpose: "中英混排截图在本机逐字识别，不联网、不装系统 OCR。".to_owned(),
                source:
                    "HuggingFace PaddlePaddle/PP-OCRv6_small_det_onnx + _rec_onnx；PaddleOCR dict"
                        .to_owned(),
                license: "Apache-2.0".to_owned(),
                total_bytes: 9_880_512 + 21_159_378 + 74_947,
                unpacked_bytes: 9_880_512 + 21_159_378 + 74_947,
                files: vec![
                    PackageFile {
                        url: OCR_DET_URL.to_owned(),
                        sha256: "d73e0058b7a8086bbd57f3d10b8bcd4ff95363f67e06e2762b5e814fe9c9410e"
                            .to_owned(),
                        size: 9_880_512,
                        target: "det.onnx".to_owned(),
                        version: "det@28fe5895".to_owned(),
                        kind: PackageFileKind::Plain,
                        inner: Vec::new(),
                        only_inner: false,
                    },
                    PackageFile {
                        url: OCR_REC_URL.to_owned(),
                        sha256: "5435fd747c9e0efe15a96d0b378d5bd157e9492ed8fd80edf08f30d02fa24634"
                            .to_owned(),
                        size: 21_159_378,
                        target: "rec.onnx".to_owned(),
                        version: "rec@b8f84f0b".to_owned(),
                        kind: PackageFileKind::Plain,
                        inner: Vec::new(),
                        only_inner: false,
                    },
                    PackageFile {
                        url: OCR_DICT_URL.to_owned(),
                        sha256: "b5f2bfe2bdd9448429e3e82b51c789775d9b42f2403d082b00662eb77e401c5d"
                            .to_owned(),
                        size: 74_947,
                        target: "dict.txt".to_owned(),
                        version: "dict@dab3fe35".to_owned(),
                        kind: PackageFileKind::Plain,
                        inner: Vec::new(),
                        only_inner: false,
                    },
                ],
            },
            office_preview_spec(),
        ]
    })
}

/// 预览插件包：kit 引擎 tgz + Carlito/Caladea/Liberation 字体与许可证原文。
///
/// Liberation 2.1.5 从官方 release 正文附件取；tarball 里另带 README 等文档，
/// 只落 12 个 ttf 和 LICENSE。
fn office_preview_spec() -> PackageSpec {
    let inner: Vec<PackageInnerFile> =
        serde_json::from_str(include_str!("installer_office_preview_inner.json"))
            .expect("内置 office-preview 内层清单");
    let font_version = format!("fonts@{}", &FONTS_COMMIT[..8]);
    let mut files = vec![PackageFile {
        url: KIT_TGZ_URL.to_owned(),
        sha256: KIT_TGZ_SHA256.to_owned(),
        size: KIT_TGZ_BYTES,
        target: "pack/kit".to_owned(),
        version: "kit@0.2.4".to_owned(),
        kind: PackageFileKind::Tgz,
        inner,
        only_inner: false,
    }];
    let mut font_bytes = 0_u64;
    for pin in FONT_PINS {
        font_bytes += pin.size;
        files.push(PackageFile {
            url: format!(
                "https://raw.githubusercontent.com/google/fonts/{FONTS_COMMIT}/{}/{}",
                pin.family, pin.name
            ),
            sha256: pin.sha256.to_owned(),
            size: pin.size,
            target: format!("pack/fonts/{}", pin.name),
            version: font_version.clone(),
            kind: PackageFileKind::Plain,
            inner: Vec::new(),
            only_inner: false,
        });
    }
    for (path, name, size, sha256) in FONT_LICENSES {
        font_bytes += size;
        files.push(PackageFile {
            url: format!("https://raw.githubusercontent.com/google/fonts/{FONTS_COMMIT}/{path}"),
            sha256: (*sha256).to_owned(),
            size: *size,
            target: format!("pack/fonts/{name}"),
            version: font_version.clone(),
            kind: PackageFileKind::Plain,
            inner: Vec::new(),
            only_inner: false,
        });
    }
    let liberation_inner: Vec<PackageInnerFile> = LIBERATION_FONTS
        .iter()
        .map(|(name, sha256)| PackageInnerFile {
            target: (*name).to_owned(),
            sha256: (*sha256).to_owned(),
        })
        .collect();
    files.push(PackageFile {
        url: LIBERATION_TGZ_URL.to_owned(),
        sha256: LIBERATION_TGZ_SHA256.to_owned(),
        size: LIBERATION_TGZ_BYTES,
        target: "pack/fonts/liberation".to_owned(),
        version: "liberation@2.1.5".to_owned(),
        kind: PackageFileKind::Tgz,
        inner: liberation_inner,
        only_inner: true,
    });
    PackageSpec {
        id: "office-preview".to_owned(),
        name: "Office 预览插件包".to_owned(),
        version: format!(
            "kit@0.2.4 + carlito/caladea@{} + liberation@2.1.5",
            &FONTS_COMMIT[..8]
        ),
        purpose: "把 Word、Excel、PowerPoint 转成 PDF 照原样预览；生成后出图自检，只读。"
            .to_owned(),
        source: format!(
            "npm @deepseek-ai/libreoffice-kit-darwin-arm64@0.2.4（MPL-2.0）；Google Fonts carlito、caladea@{FONTS_COMMIT}（OFL-1.1）；GitHub liberationfonts/liberation-fonts 2.1.5 release 附件（OFL-1.1）"
        ),
        license: "MPL-2.0 + OFL-1.1".to_owned(),
        total_bytes: KIT_TGZ_BYTES + font_bytes + LIBERATION_TGZ_BYTES,
        unpacked_bytes: KIT_UNPACKED_BYTES + font_bytes + LIBERATION_UNPACKED_BYTES,
        files,
    }
}

pub fn find(id: &str) -> Option<&'static PackageSpec> {
    manifest().iter().find(|spec| spec.id == id)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageState {
    NotInstalled,
    Downloading { done: u64, total: u64 },
    Verifying { done: u64 },
    Installed { installed_at: u64 },
    Failed { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageStatus {
    pub id: String,
    pub version: String,
    pub name: String,
    pub source: String,
    pub license: String,
    pub total_bytes: u64,
    pub unpacked_bytes: u64,
    pub state: PackageState,
}

/// 状态视图带着清单里的展示字段，设置页和安装卡不用另存一份。
fn package_status_with(spec: &PackageSpec, state: PackageState) -> PackageStatus {
    PackageStatus {
        id: spec.id.clone(),
        version: spec.version.clone(),
        name: spec.name.clone(),
        source: spec.source.clone(),
        license: spec.license.clone(),
        total_bytes: spec.total_bytes,
        unpacked_bytes: if spec.unpacked_bytes == 0 {
            spec.total_bytes
        } else {
            spec.unpacked_bytes
        },
        state,
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct StatusFile {
    state: String,
    #[serde(default)]
    done: u64,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    reason: Option<String>,
}

pub struct Installer {
    data_dir: PathBuf,
}

impl Installer {
    pub fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    pub fn package_root(&self, id: &str) -> PathBuf {
        self.data_dir.join("packages").join(id)
    }

    pub fn version_root(&self, spec: &PackageSpec) -> PathBuf {
        self.package_root(&spec.id).join(version_dir(spec))
    }

    pub fn status(&self, id: &str) -> PackageStatus {
        let Some(spec) = find(id) else {
            return PackageStatus {
                id: id.to_owned(),
                version: String::new(),
                name: String::new(),
                source: String::new(),
                license: String::new(),
                total_bytes: 0,
                unpacked_bytes: 0,
                state: PackageState::NotInstalled,
            };
        };
        self.status_for_spec(spec)
    }

    fn status_for_spec(&self, spec: &PackageSpec) -> PackageStatus {
        let package_root = self.package_root(&spec.id);
        if let Some(installed_root) = installed_version_dir(&package_root, spec) {
            let installed_at = std::fs::metadata(&installed_root)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |duration| duration.as_secs());
            return package_status_with(spec, PackageState::Installed { installed_at });
        }
        let status = read_status(&package_root.join("tmp").join("status.json"));
        let state = match status.state.as_str() {
            "downloading" => PackageState::Downloading {
                done: status.done,
                total: status.total,
            },
            "verifying" => PackageState::Verifying { done: status.done },
            "failed" => PackageState::Failed {
                reason: status.reason.unwrap_or_else(|| "安装失败".to_owned()),
            },
            _ => PackageState::NotInstalled,
        };
        package_status_with(spec, state)
    }

    pub fn statuses(&self) -> Vec<PackageStatus> {
        manifest()
            .iter()
            .map(|spec| self.status_for_spec(spec))
            .collect()
    }

    pub fn uninstall(&self, id: &str) -> Result<bool, String> {
        if find(id).is_none() {
            return Err(format!("清单外包：{id}"));
        }
        let root = self.package_root(id);
        if !root.exists() {
            return Ok(false);
        }
        std::fs::remove_dir_all(&root).map_err(|error| format!("删除包目录失败：{error}"))?;
        Ok(true)
    }

    /// 只接受内置清单里的 id；外部 URL/版本在清单校验时拒绝。
    pub async fn install(&self, id: &str) -> Result<(), String> {
        let mut ignore = |_: &PackageStatus| {};
        self.install_with_progress(id, &mut ignore).await
    }

    /// 生产安装入口：状态每变一次就回调（下载进度、核对中、已装、失败）。
    pub async fn install_with_progress(
        &self,
        id: &str,
        on_status: &mut (dyn FnMut(&PackageStatus) + Send),
    ) -> Result<(), String> {
        let spec = find(id).ok_or_else(|| format!("清单外包：{id}"))?;
        self.install_spec_with_progress(spec, on_status).await
    }

    /// 测试用的通用安装入口；生产只走 install_with_progress(id)。
    #[cfg(test)]
    pub(crate) async fn install_spec(&self, spec: &PackageSpec) -> Result<(), String> {
        let mut ignore = |_: &PackageStatus| {};
        self.install_spec_with_progress(spec, &mut ignore).await
    }

    pub(crate) async fn install_spec_with_progress(
        &self,
        spec: &PackageSpec,
        on_status: &mut (dyn FnMut(&PackageStatus) + Send),
    ) -> Result<(), String> {
        let package_root = self.package_root(&spec.id);
        let version_root = self.version_root(spec);
        if installed_version_dir(&package_root, spec).is_some() {
            // 已装（至少文件齐）不重复下载；具体安装时间由调用方重读。
            return Ok(());
        }
        let tmp = package_root.join("tmp");
        // 先解到包目录里的暂存目录，全部核过再整目录换进去；暂存名不进状态扫描。
        let stage = package_root.join(format!(".staging-{}", version_dir(spec)));
        if let Err(error) = std::fs::create_dir_all(&tmp) {
            return Err(format!("创建临时目录失败：{error}"));
        }
        drop(std::fs::remove_dir_all(&stage));
        if let Err(error) = std::fs::create_dir_all(&stage) {
            return Err(format!("创建暂存目录失败：{error}"));
        }
        let total = spec.total_bytes;
        let mut done = 0_u64;
        record_status(
            &tmp,
            spec,
            on_status,
            PackageState::Downloading { done, total },
        );
        let outcome = match install_into(spec, &stage, &tmp, &mut done, on_status).await {
            Ok(()) => finalize_install(&stage, &version_root),
            Err(reason) => Err(reason),
        };
        match outcome {
            Ok(()) => {
                drop(std::fs::remove_dir_all(&tmp));
                on_status(&self.status_for_spec(spec));
                Ok(())
            }
            Err(reason) => {
                // 失败不落半包：暂存目录整个删掉，只留状态文件。
                drop(std::fs::remove_dir_all(&stage));
                record_status(
                    &tmp,
                    spec,
                    on_status,
                    PackageState::Failed {
                        reason: reason.clone(),
                    },
                );
                Err(reason)
            }
        }
    }
}

/// 整目录换进最终版本目录；这个版本目录若残留半包，换掉它，别的版本目录不动。
fn finalize_install(stage: &Path, version_root: &Path) -> Result<(), String> {
    if version_root.exists() {
        std::fs::remove_dir_all(version_root)
            .map_err(|error| format!("清理旧版本目录失败：{error}"))?;
    }
    std::fs::rename(stage, version_root).map_err(|error| format!("原子落盘失败：{error}"))
}

/// 清单内文件不允许目标路径逃逸。
fn target_escapes(target: &str) -> bool {
    Path::new(target).components().any(|component| {
        matches!(
            component,
            Component::ParentDir | Component::RootDir | Component::Prefix(_)
        )
    })
}

/// 逐文件下载/核对到暂存目录；任何一步失败由调用方删暂存并写失败状态。
async fn install_into(
    spec: &PackageSpec,
    stage: &Path,
    tmp: &Path,
    done: &mut u64,
    on_status: &mut (dyn FnMut(&PackageStatus) + Send),
) -> Result<(), String> {
    let total = spec.total_bytes;
    for file in &spec.files {
        if target_escapes(&file.target) {
            return Err(format!("目标路径不合法：{}", file.target));
        }
        let bytes = download(file, *done, |absolute| {
            record_status(
                tmp,
                spec,
                on_status,
                PackageState::Downloading {
                    done: absolute,
                    total,
                },
            );
        })
        .await?;
        *done = done.saturating_add(bytes.len() as u64);
        record_status(
            tmp,
            spec,
            on_status,
            PackageState::Downloading { done: *done, total },
        );
        record_status(
            tmp,
            spec,
            on_status,
            PackageState::Verifying { done: *done },
        );
        if bytes.len() as u64 != file.size {
            return Err(format!(
                "文件大小不对：{}（{}≠{}）",
                file.target,
                bytes.len(),
                file.size
            ));
        }
        let actual = hex(digest(&SHA256, &bytes).as_ref());
        if actual != file.sha256 {
            return Err(format!("sha256 不符：{}", file.target));
        }
        let target = stage.join(&file.target);
        if file.kind == PackageFileKind::Tgz {
            unpack_tgz(&bytes, &target, &file.inner, file.only_inner)?;
        } else {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::fs::write(&target, bytes).map_err(|error| format!("写临时文件失败：{error}"))?;
        }
    }
    Ok(())
}

/// 状态落盘并推给订阅端；已装状态从目录推导，不写状态文件。
fn record_status(
    tmp: &Path,
    spec: &PackageSpec,
    on_status: &mut (dyn FnMut(&PackageStatus) + Send),
    state: PackageState,
) {
    let (text, done, total, reason) = match &state {
        PackageState::Downloading { done, total } => ("downloading", *done, *total, None),
        PackageState::Verifying { done } => ("verifying", *done, spec.total_bytes, None),
        PackageState::Failed { reason } => ("failed", 0, spec.total_bytes, Some(reason.as_str())),
        PackageState::NotInstalled | PackageState::Installed { .. } => return,
    };
    write_status(tmp, text, done, total, reason);
    on_status(&package_status_with(spec, state));
}

fn version_dir(spec: &PackageSpec) -> String {
    let mut slug = String::new();
    for character in spec.version.chars() {
        if character.is_ascii_alphanumeric() || character == '-' || character == '_' {
            slug.push(character);
        } else {
            slug.push('-');
        }
    }
    slug
}

fn status_path(tmp: &Path) -> PathBuf {
    tmp.join("status.json")
}

fn write_status(tmp: &Path, state: &str, done: u64, total: u64, reason: Option<&str>) {
    drop(std::fs::create_dir_all(tmp));
    let value = StatusFile {
        state: state.to_owned(),
        done,
        total,
        reason: reason.map(str::to_owned),
    };
    if let Ok(text) = serde_json::to_string(&value) {
        drop(std::fs::write(status_path(tmp), text));
    }
}

fn read_status(path: &Path) -> StatusFile {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

const MAX_TGZ_ENTRIES: usize = 100_000;
const MAX_TGZ_UNPACKED_BYTES: u64 = 1 << 30;

/// 把 tgz 解到 `dest` 目录，只留单根目录里的内容，保留普通文件权限位。
/// 解完按 `expected` 逐文件核 sha256；失败由调用方当整包失败，不落最终目录。
/// `only_inner` 为真时只落清单列出的文件，tarball 里其它文档不写盘。
fn unpack_tgz(
    bytes: &[u8],
    dest: &Path,
    expected: &[PackageInnerFile],
    only_inner: bool,
) -> Result<(), String> {
    if expected.is_empty() {
        return Err("tgz 清单没有内层 sha256".to_owned());
    }
    let expected_files: std::collections::BTreeSet<PathBuf> = expected
        .iter()
        .map(|inner| PathBuf::from(&inner.target))
        .collect();
    let decoder = flate2::read::GzDecoder::new(bytes);
    let mut archive = tar::Archive::new(decoder);
    let entries = archive
        .entries()
        .map_err(|error| format!("tgz 打不开：{error}"))?;
    let mut root: Option<PathBuf> = None;
    let mut count = 0_usize;
    let mut total = 0_u64;
    let mut extracted = std::collections::BTreeSet::new();
    for entry in entries {
        let mut entry = entry.map_err(|error| format!("读 tgz 项失败：{error}"))?;
        let archive_type = entry.header().entry_type();
        if archive_type.is_pax_global_extensions()
            || archive_type.is_pax_local_extensions()
            || archive_type.is_gnu_longname()
            || archive_type.is_gnu_longlink()
            || archive_type.is_gnu_sparse()
        {
            continue;
        }
        count += 1;
        if count > MAX_TGZ_ENTRIES {
            return Err(format!("tgz 条目数超上限：{MAX_TGZ_ENTRIES}"));
        }
        let path = entry
            .path()
            .map_err(|error| format!("读 tgz 路径失败：{error}"))?
            .into_owned();
        let relative = strip_single_root(&path, &mut root)?;
        if relative.as_os_str().is_empty() {
            continue;
        }
        if only_inner && !expected_files.contains(&relative) {
            continue;
        }
        let target = dest.join(&relative);
        let kind = entry.header().entry_type();
        if kind.is_dir() {
            std::fs::create_dir_all(&target).map_err(|error| error.to_string())?;
            continue;
        }
        if kind.is_file() {
            extracted.insert(relative.clone());
            total = total.saturating_add(entry.header().size().unwrap_or(0));
            if total > MAX_TGZ_UNPACKED_BYTES {
                return Err(format!("tgz 解压总量超上限：{MAX_TGZ_UNPACKED_BYTES}"));
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            let mut file = std::fs::File::create(&target).map_err(|error| error.to_string())?;
            std::io::copy(&mut entry, &mut file).map_err(|error| error.to_string())?;
            let mode = entry.header().mode().unwrap_or(0o644) & 0o777;
            std::fs::set_permissions(&target, std::fs::Permissions::from_mode(mode))
                .map_err(|error| error.to_string())?;
        } else if kind.is_symlink() {
            let link = entry
                .link_name()
                .map_err(|error| format!("读符号链接失败：{error}"))?
                .ok_or_else(|| "tgz 的符号链接没有目标".to_owned())?;
            if link.is_absolute()
                || link
                    .components()
                    .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
            {
                return Err(format!("tgz 的符号链接指到包外：{}", link.display()));
            }
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
            }
            std::os::unix::fs::symlink(link, &target).map_err(|error| error.to_string())?;
        } else {
            return Err(format!("tgz 有不支持的项类型：{}", path.display()));
        }
    }
    for inner in expected {
        if inner.target.is_empty()
            || Path::new(&inner.target)
                .components()
                .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
        {
            return Err(format!("tgz 内层路径不合法：{}", inner.target));
        }
        let path = dest.join(&inner.target);
        let bytes = std::fs::read(&path)
            .map_err(|error| format!("tgz 缺内层文件：{}（{error}）", inner.target))?;
        let actual = hex(digest(&SHA256, &bytes).as_ref());
        if actual != inner.sha256 {
            return Err(format!("tgz 内层 sha256 不符：{}", inner.target));
        }
    }
    // 逐文件核对：严格模式下解出来的普通文件必须和内层清单一一对应，多一个少一个都不收。
    if extracted != expected_files {
        return Err(format!(
            "tgz 内层清单和实际文件不一致：清单 {} 个，解开 {} 个",
            expected_files.len(),
            extracted.len()
        ));
    }
    Ok(())
}

/// 只允许一个顶层目录（kit 包是 `package/`），返回去掉顶层后的相对路径。
fn strip_single_root(path: &Path, root: &mut Option<PathBuf>) -> Result<PathBuf, String> {
    let mut components = path.components();
    let Some(Component::Normal(first)) = components.next() else {
        return Err(format!("tgz 路径不合法：{}", path.display()));
    };
    if let Some(root) = root {
        if root.as_os_str() != first {
            return Err(format!("tgz 有多个根目录：{}", path.display()));
        }
    } else {
        *root = Some(PathBuf::from(first));
    }
    let rest = components.as_path().to_path_buf();
    if rest.is_absolute()
        || rest
            .components()
            .any(|component| matches!(component, Component::ParentDir | Component::RootDir))
    {
        return Err(format!("tgz 路径不在根目录里：{}", path.display()));
    }
    Ok(rest)
}

/// 下载进度至少隔这么多字节回调一次（70MB 的包能看到多次进度，不是只在 1.0）。
const PROGRESS_STEP_BYTES: u64 = 1 << 20;

/// 流式下载并累计进度；字节只落在内存，既不加扩展属性也不碰已隔离文件。
async fn download<F: FnMut(u64)>(
    file: &PackageFile,
    base_done: u64,
    mut progress: F,
) -> Result<Vec<u8>, String> {
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(300))
        .build()
        .map_err(|error| error.to_string())?;
    let mut response = client
        .get(&file.url)
        .send()
        .await
        .map_err(|error| format!("下载失败：{}：{error}", file.url))?;
    if !response.status().is_success() {
        return Err(format!(
            "下载失败：{}：HTTP {}",
            file.url,
            response.status()
        ));
    }
    let mut bytes = Vec::with_capacity(file.size.min(64 << 20) as usize);
    let mut received = 0_u64;
    let mut last_report = 0_u64;
    loop {
        let chunk = response
            .chunk()
            .await
            .map_err(|error| format!("下载读取失败：{error}"))?;
        let Some(chunk) = chunk else { break };
        received += chunk.len() as u64;
        bytes.extend_from_slice(&chunk);
        if received.saturating_sub(last_report) >= PROGRESS_STEP_BYTES {
            last_report = received;
            progress(base_done.saturating_add(received));
        }
    }
    progress(base_done.saturating_add(received));
    Ok(bytes)
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// 任意已装版本目录（兼容升级/测试预置）；优先清单版本目录。
fn installed_version_dir(package_root: &Path, spec: &PackageSpec) -> Option<PathBuf> {
    let exact = package_root.join(version_dir(spec));
    // 空清单的 all() 恒真，必须先确认版本目录真的存在（测试清单可能没有文件）。
    if exact.is_dir() && spec.files.iter().all(|file| file_present(&exact, file)) {
        return Some(exact);
    }
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(package_root)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        // 暂存目录（.staging-*）和状态目录不算已装。
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .is_some_and(|name| name != "tmp" && !name.to_string_lossy().starts_with('.'))
        })
        .collect();
    dirs.sort();
    dirs.into_iter()
        .rev()
        .find(|dir| spec.files.iter().all(|file| file_present(dir, file)))
}

/// tgz 的 target 是目录，原样文件是文件；两者都不能只看 `is_file`。
fn file_present(root: &Path, file: &PackageFile) -> bool {
    let path = root.join(&file.target);
    match file.kind {
        PackageFileKind::Plain => path.is_file(),
        PackageFileKind::Tgz => path.is_dir(),
    }
}

/// 协议用的状态视图；安装卡和设置页读同一份。
pub fn status_view(status: &PackageStatus) -> crate::protocol::PackageStatusView {
    use crate::protocol::PackageStatusView;
    let (state, done, total, installed_at, reason) = match &status.state {
        PackageState::NotInstalled => (
            "not-installed".to_owned(),
            0,
            status.total_bytes,
            None,
            None,
        ),
        PackageState::Downloading { done, total } => {
            ("downloading".to_owned(), *done, *total, None, None)
        }
        PackageState::Verifying { done } => (
            "verifying".to_owned(),
            *done,
            status.total_bytes,
            None,
            None,
        ),
        PackageState::Installed { installed_at } => (
            "installed".to_owned(),
            0,
            status.total_bytes,
            Some(*installed_at),
            None,
        ),
        PackageState::Failed { reason } => (
            "failed".to_owned(),
            0,
            status.total_bytes,
            None,
            Some(reason.clone()),
        ),
    };
    PackageStatusView {
        id: status.id.clone(),
        name: status.name.clone(),
        version: status.version.clone(),
        source: status.source.clone(),
        license: status.license.clone(),
        state,
        done_bytes: done,
        total_bytes: total,
        unpacked_bytes: status.unpacked_bytes,
        installed_at,
        reason,
    }
}

/// 给 OCR 工具找已装版本目录。
pub fn installed_dir(data_dir: &Path, id: &str) -> Option<PathBuf> {
    let spec = find(id)?;
    installed_version_dir(&data_dir.join("packages").join(&spec.id), spec)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    fn spec(server: &MockServer, body: &[u8], sha: &str) -> PackageSpec {
        PackageSpec {
            id: "test-pkg".to_owned(),
            name: "测试包".to_owned(),
            version: "v1".to_owned(),
            purpose: "测试".to_owned(),
            source: "本地 mock".to_owned(),
            license: "Apache-2.0".to_owned(),
            total_bytes: body.len() as u64,
            unpacked_bytes: body.len() as u64,
            files: vec![PackageFile {
                url: format!("{}/file.bin", server.uri()),
                sha256: sha.to_owned(),
                size: body.len() as u64,
                target: "file.bin".to_owned(),
                version: "v1".to_owned(),
                kind: PackageFileKind::Plain,
                inner: Vec::new(),
                only_inner: false,
            }],
        }
    }

    /// 空清单（测试用）不能让 all() 恒真把不存在的版本目录当已装；
    /// 装完目录真的出现后才是已装。
    #[tokio::test]
    async fn empty_manifest_is_not_installed_before_a_version_dir_exists() {
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        let spec = PackageSpec {
            id: "empty-pkg".to_owned(),
            name: "空包".to_owned(),
            version: "v-empty".to_owned(),
            purpose: "测试".to_owned(),
            source: "测试".to_owned(),
            license: "Apache-2.0".to_owned(),
            total_bytes: 0,
            unpacked_bytes: 0,
            files: Vec::new(),
        };
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::NotInstalled
        ));
        installer.install_spec(&spec).await.expect("空清单也能装");
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::Installed { .. }
        ));
        assert!(installer.version_root(&spec).is_dir());
    }

    #[tokio::test]
    async fn install_verifies_sha_and_uninstall_only_removes_package_dir() {
        let server = MockServer::start().await;
        let body = b"hello ocr";
        let sha = hex(digest(&SHA256, body).as_ref());
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        let spec = spec(&server, body, &sha);
        installer.install_spec(&spec).await.expect("安装");
        assert!(installer.version_root(&spec).join("file.bin").is_file());
        let keep = dir.path().join("keep.txt");
        std::fs::write(&keep, "x").unwrap();
        // 卸载只认清单内 id；这里只验证删除包目录，不动包外文件。
        let ocr_dir = dir
            .path()
            .join("packages")
            .join("pp-ocrv6-small")
            .join("v1");
        std::fs::create_dir_all(&ocr_dir).unwrap();
        assert!(installer.uninstall("pp-ocrv6-small").unwrap());
        assert!(!dir.path().join("packages").join("pp-ocrv6-small").exists());
        assert!(keep.is_file());
    }

    #[tokio::test]
    async fn sha_mismatch_leaves_no_final_file_and_keeps_old_version() {
        let server = MockServer::start().await;
        let body = b"hello ocr";
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.to_vec()))
            .mount(&server)
            .await;
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        let spec = spec(&server, body, "00");
        let old = dir.path().join("packages").join("test-pkg").join("old");
        std::fs::create_dir_all(&old).unwrap();
        std::fs::write(old.join("old.bin"), "old").unwrap();
        let error = installer.install_spec(&spec).await.expect_err("sha 不符");
        assert!(error.contains("sha256"));
        assert!(!installer.version_root(&spec).join("file.bin").exists());
        // 失败删暂存目录，不落半包。
        assert!(
            !dir.path()
                .join("packages")
                .join("test-pkg")
                .join(".staging-v1")
                .exists()
        );
        assert!(old.join("old.bin").is_file());
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::Failed { .. }
        ));
    }

    fn tgz_bytes(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
        let mut tar_bytes = Vec::new();
        {
            let mut builder = tar::Builder::new(&mut tar_bytes);
            for (path, data, mode) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(*mode);
                header.set_cksum();
                builder
                    .append_data(&mut header, format!("package/{path}"), *data)
                    .unwrap();
            }
            builder.finish().unwrap();
        }
        let mut out = Vec::new();
        {
            use std::io::Write as _;
            let mut encoder =
                flate2::write::GzEncoder::new(&mut out, flate2::Compression::default());
            encoder.write_all(&tar_bytes).unwrap();
            encoder.finish().unwrap();
        }
        out
    }

    fn walk_files(dir: &Path, count: &mut usize, total: &mut u64) {
        for entry in std::fs::read_dir(dir).unwrap() {
            let entry = entry.unwrap();
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                walk_files(&entry.path(), count, total);
            } else {
                *count += 1;
                *total += meta.len();
            }
        }
    }

    fn tgz_spec(
        server: &MockServer,
        body: &[u8],
        sha: &str,
        inner: Vec<PackageInnerFile>,
        only_inner: bool,
    ) -> PackageSpec {
        PackageSpec {
            id: "test-tgz".to_owned(),
            name: "测试 tgz".to_owned(),
            version: "v1".to_owned(),
            purpose: "测试".to_owned(),
            source: "本地 mock".to_owned(),
            license: "MPL-2.0".to_owned(),
            total_bytes: body.len() as u64,
            unpacked_bytes: body.len() as u64,
            files: vec![PackageFile {
                url: format!("{}/kit.tgz", server.uri()),
                sha256: sha.to_owned(),
                size: body.len() as u64,
                target: "pack/kit".to_owned(),
                version: "v1".to_owned(),
                kind: PackageFileKind::Tgz,
                inner,
                only_inner,
            }],
        }
    }

    #[tokio::test]
    async fn tgz_install_preserves_exec_bit_and_verifies_inner_sha() {
        let server = MockServer::start().await;
        let script = b"#!/bin/sh\necho ok\n";
        let license = b"MPL-2.0";
        let body = tgz_bytes(&[("bin/dsoffice", script, 0o755), ("LICENSE", license, 0o644)]);
        let sha = hex(digest(&SHA256, &body).as_ref());
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let inner = vec![
            PackageInnerFile {
                target: "bin/dsoffice".to_owned(),
                sha256: hex(digest(&SHA256, script).as_ref()),
            },
            PackageInnerFile {
                target: "LICENSE".to_owned(),
                sha256: hex(digest(&SHA256, license).as_ref()),
            },
        ];
        let spec = tgz_spec(&server, &body, &sha, inner, false);
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        installer.install_spec(&spec).await.expect("tgz 安装");
        let root = installer.version_root(&spec);
        let bin = root.join("pack/kit/bin/dsoffice");
        assert!(bin.is_file());
        assert_eq!(
            std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777,
            0o755
        );
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::Installed { .. }
        ));
    }

    #[tokio::test]
    async fn tgz_inner_sha_mismatch_leaves_no_final_dir() {
        let server = MockServer::start().await;
        let body = tgz_bytes(&[("bin/dsoffice", b"x", 0o755)]);
        let sha = hex(digest(&SHA256, &body).as_ref());
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let inner = vec![PackageInnerFile {
            target: "bin/dsoffice".to_owned(),
            sha256: "00".repeat(32),
        }];
        let spec = tgz_spec(&server, &body, &sha, inner, false);
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        let error = installer
            .install_spec(&spec)
            .await
            .expect_err("内层 sha 不符");
        assert!(error.contains("内层 sha256"), "{error}");
        assert!(!installer.version_root(&spec).join("pack/kit").exists());
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::Failed { .. }
        ));
    }

    #[test]
    fn tgz_paths_outside_single_root_are_rejected() {
        let mut root = None;
        assert!(strip_single_root(Path::new("package/bin/x"), &mut root).is_ok());
        assert!(strip_single_root(Path::new("package/../evil"), &mut root).is_err());
        assert!(strip_single_root(Path::new("/abs"), &mut root).is_err());
        assert!(strip_single_root(Path::new("other/x"), &mut root).is_err());
    }

    #[test]
    #[ignore = "真包 69.7MB；AIOS_KIT_TGZ 指本地 tgz 手动跑"]
    fn real_kit_tgz_unpacks_with_exec_bit_and_inner_sha() {
        let Ok(path) = std::env::var("AIOS_KIT_TGZ") else {
            return;
        };
        let bytes = std::fs::read(path).expect("读 kit tgz");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("kit");
        let expected = office_preview_spec()
            .files
            .into_iter()
            .next()
            .expect("kit 文件")
            .inner;
        assert_eq!(expected.len(), 812);
        unpack_tgz(&bytes, &dest, &expected, false).expect("解真 kit 包");
        let bin = dest.join("bin/dsoffice");
        assert_eq!(
            std::fs::metadata(&bin).unwrap().permissions().mode() & 0o777,
            0o755
        );
        let mut count = 0_usize;
        let mut total = 0_u64;
        walk_files(&dest, &mut count, &mut total);
        assert_eq!(count, 812);
        assert_eq!(total, 161_395_852);
    }

    #[test]
    fn tgz_extra_file_not_in_inner_manifest_is_rejected() {
        let body = tgz_bytes(&[("bin/dsoffice", b"x", 0o755), ("extra.txt", b"y", 0o644)]);
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("kit");
        let expected = vec![PackageInnerFile {
            target: "bin/dsoffice".to_owned(),
            sha256: hex(digest(&SHA256, b"x").as_ref()),
        }];
        let error = unpack_tgz(&body, &dest, &expected, false).expect_err("多出文件");
        assert!(error.contains("清单和实际文件不一致"), "{error}");
    }

    #[test]
    fn tgz_only_inner_skips_bundled_docs_and_checks_listed_files() {
        let font = b"ttf";
        let license = b"OFL";
        let body = tgz_bytes(&[
            ("LiberationSans-Regular.ttf", font, 0o644),
            ("LICENSE", license, 0o644),
            ("README.md", b"docs", 0o644),
        ]);
        let expected = vec![
            PackageInnerFile {
                target: "LiberationSans-Regular.ttf".to_owned(),
                sha256: hex(digest(&SHA256, font).as_ref()),
            },
            PackageInnerFile {
                target: "LICENSE".to_owned(),
                sha256: hex(digest(&SHA256, license).as_ref()),
            },
        ];
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("liberation");
        unpack_tgz(&body, &dest, &expected, true).expect("只解字体和许可证");
        assert!(dest.join("LiberationSans-Regular.ttf").is_file());
        assert!(dest.join("LICENSE").is_file());
        assert!(!dest.join("README.md").exists(), "README 不应落盘");
    }

    #[tokio::test]
    async fn only_inner_install_skips_docs_and_lands_listed_files() {
        let server = MockServer::start().await;
        let font = b"ttf";
        let license = b"OFL";
        let body = tgz_bytes(&[
            ("LiberationSans-Regular.ttf", font, 0o644),
            ("LICENSE", license, 0o644),
            ("README.md", b"docs", 0o644),
        ]);
        let sha = hex(digest(&SHA256, &body).as_ref());
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let inner = vec![
            PackageInnerFile {
                target: "LiberationSans-Regular.ttf".to_owned(),
                sha256: hex(digest(&SHA256, font).as_ref()),
            },
            PackageInnerFile {
                target: "LICENSE".to_owned(),
                sha256: hex(digest(&SHA256, license).as_ref()),
            },
        ];
        let spec = tgz_spec(&server, &body, &sha, inner, true);
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        installer.install_spec(&spec).await.expect("tgz 安装");
        let root = installer.version_root(&spec);
        assert!(root.join("pack/kit/LiberationSans-Regular.ttf").is_file());
        assert!(root.join("pack/kit/LICENSE").is_file());
        assert!(!root.join("pack/kit/README.md").exists(), "README 不应落盘");
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::Installed { .. }
        ));
    }

    #[tokio::test]
    async fn only_inner_sha_mismatch_leaves_no_final_dir() {
        let server = MockServer::start().await;
        let body = tgz_bytes(&[("LiberationSans-Regular.ttf", b"x", 0o644)]);
        let sha = hex(digest(&SHA256, &body).as_ref());
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(body.clone()))
            .mount(&server)
            .await;
        let inner = vec![PackageInnerFile {
            target: "LiberationSans-Regular.ttf".to_owned(),
            sha256: "00".repeat(32),
        }];
        let spec = tgz_spec(&server, &body, &sha, inner, true);
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        let error = installer
            .install_spec(&spec)
            .await
            .expect_err("内层 sha 不符");
        assert!(error.contains("内层 sha256"), "{error}");
        assert!(!installer.version_root(&spec).join("pack/kit").exists());
        assert!(matches!(
            installer.status_for_spec(&spec).state,
            PackageState::Failed { .. }
        ));
    }

    #[test]
    #[ignore = "真包 2.4MB；AIOS_LIBERATION_TGZ 指本地 tgz 手动跑"]
    fn real_liberation_tgz_unpacks_twelve_fonts_and_license() {
        let Ok(path) = std::env::var("AIOS_LIBERATION_TGZ") else {
            return;
        };
        let bytes = std::fs::read(path).expect("读 Liberation tgz");
        let liberation = find("office-preview")
            .unwrap()
            .files
            .iter()
            .find(|file| file.target == "pack/fonts/liberation")
            .expect("Liberation 在清单里");
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("liberation");
        unpack_tgz(&bytes, &dest, &liberation.inner, liberation.only_inner)
            .expect("解真 Liberation 包");
        let mut count = 0_usize;
        let mut total = 0_u64;
        walk_files(&dest, &mut count, &mut total);
        assert_eq!(count, 13);
        assert_eq!(total, LIBERATION_UNPACKED_BYTES);
        assert!(dest.join("LICENSE").is_file());
        assert!(!dest.join("README.md").exists(), "README 不应落盘");
    }

    #[test]
    fn office_preview_manifest_pins_kit_fonts_and_licenses() {
        let spec = find("office-preview").expect("office-preview 在清单里");
        assert_eq!(spec.total_bytes, 75_223_913);
        assert_eq!(spec.unpacked_bytes, 168_835_719);
        assert_eq!(spec.license, "MPL-2.0 + OFL-1.1");
        assert!(spec.version.contains("liberation@2.1.5"));
        assert!(spec.source.contains("liberation-fonts"));
        let kit = &spec.files[0];
        assert_eq!(kit.url, KIT_TGZ_URL);
        assert_eq!(kit.sha256, KIT_TGZ_SHA256);
        assert_eq!(kit.size, KIT_TGZ_BYTES);
        assert_eq!(kit.kind, PackageFileKind::Tgz);
        assert_eq!(kit.inner.len(), 812);
        assert!(!kit.only_inner);
        assert_eq!(
            kit.inner
                .iter()
                .filter(|file| file.target == "bin/dsoffice")
                .count(),
            1
        );
        for inner in &kit.inner {
            assert!(!target_escapes(&inner.target), "{}", inner.target);
            assert_eq!(inner.sha256.len(), 64);
        }
        let google_fonts: Vec<_> = spec
            .files
            .iter()
            .filter(|file| {
                file.url
                    .starts_with("https://raw.githubusercontent.com/google/fonts/")
            })
            .collect();
        assert_eq!(google_fonts.len(), 10, "四体两套 + 两份许可证");
        for file in &google_fonts {
            assert_eq!(file.sha256.len(), 64);
            assert!(file.url.contains(FONTS_COMMIT), "{}", file.url);
            assert!(file.size > 0);
        }
        let liberation = spec
            .files
            .iter()
            .find(|file| file.target == "pack/fonts/liberation")
            .expect("Liberation 在清单里");
        assert_eq!(liberation.url, LIBERATION_TGZ_URL);
        assert_eq!(liberation.sha256, LIBERATION_TGZ_SHA256);
        assert_eq!(liberation.size, LIBERATION_TGZ_BYTES);
        assert_eq!(liberation.kind, PackageFileKind::Tgz);
        assert!(liberation.only_inner);
        assert_eq!(liberation.inner.len(), 13);
        assert_eq!(
            liberation
                .inner
                .iter()
                .filter(|file| file.target.ends_with(".ttf"))
                .count(),
            12
        );
        assert!(liberation.inner.iter().any(|file| file.target == "LICENSE"));
        for inner in &liberation.inner {
            assert!(!target_escapes(&inner.target), "{}", inner.target);
            assert_eq!(inner.sha256.len(), 64);
        }
        let google_font_bytes = google_fonts.iter().map(|file| file.size).sum::<u64>();
        assert_eq!(
            spec.unpacked_bytes,
            KIT_UNPACKED_BYTES + google_font_bytes + LIBERATION_UNPACKED_BYTES
        );
        assert_eq!(
            spec.files.iter().map(|file| file.size).sum::<u64>(),
            spec.total_bytes
        );
    }

    #[tokio::test]
    async fn install_reports_downloading_verifying_and_installed() {
        let server = MockServer::start().await;
        let first = b"first-file";
        let second = b"second-file";
        Mock::given(method("GET"))
            .and(path("/a.bin"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(first.to_vec()))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/b.bin"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(second.to_vec()))
            .mount(&server)
            .await;
        let spec = PackageSpec {
            id: "progress-pkg".to_owned(),
            name: "进度包".to_owned(),
            version: "v1".to_owned(),
            purpose: "测试".to_owned(),
            source: "mock".to_owned(),
            license: "Apache-2.0".to_owned(),
            total_bytes: (first.len() + second.len()) as u64,
            unpacked_bytes: 99,
            files: vec![
                PackageFile {
                    url: format!("{}/a.bin", server.uri()),
                    sha256: hex(digest(&SHA256, first).as_ref()),
                    size: first.len() as u64,
                    target: "a.bin".to_owned(),
                    version: "v1".to_owned(),
                    kind: PackageFileKind::Plain,
                    inner: Vec::new(),
                    only_inner: false,
                },
                PackageFile {
                    url: format!("{}/b.bin", server.uri()),
                    sha256: hex(digest(&SHA256, second).as_ref()),
                    size: second.len() as u64,
                    target: "b.bin".to_owned(),
                    version: "v1".to_owned(),
                    kind: PackageFileKind::Plain,
                    inner: Vec::new(),
                    only_inner: false,
                },
            ],
        };
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        let mut statuses = Vec::new();
        installer
            .install_spec_with_progress(&spec, &mut |status| statuses.push(status.state.clone()))
            .await
            .expect("安装");
        assert!(matches!(
            statuses.first(),
            Some(PackageState::Downloading { done: 0, .. })
        ));
        let downloading = statuses
            .iter()
            .filter(|state| matches!(state, PackageState::Downloading { .. }))
            .count();
        assert!(downloading >= 3, "进度太少：{statuses:?}");
        assert!(
            statuses
                .iter()
                .any(|state| matches!(state, PackageState::Verifying { .. }))
        );
        assert!(matches!(
            statuses.last(),
            Some(PackageState::Installed { installed_at }) if *installed_at > 0
        ));
        let status = installer.status_for_spec(&spec);
        assert_eq!(status.name, "进度包");
        assert_eq!(status.unpacked_bytes, 99);
    }

    #[test]
    fn manifest_is_pinned_and_rejects_unknown_ids() {
        let manifest = manifest();
        assert_eq!(manifest.len(), 2);
        let ocr = &manifest[0];
        assert!(
            ocr.files.iter().all(|file| file.url.contains("/resolve/")
                || file.url.contains("raw.githubusercontent.com"))
        );
        assert!(ocr.files.iter().all(|file| file.sha256.len() == 64));
        assert_eq!(ocr.license, "Apache-2.0");
        assert_eq!(
            ocr.files.iter().map(|file| file.size).sum::<u64>(),
            ocr.total_bytes
        );
        assert!(find("not-a-package").is_none());
    }

    #[test]
    fn unknown_package_cannot_be_uninstalled() {
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        assert!(installer.uninstall("evil").is_err());
    }

    #[tokio::test]
    #[ignore = "真下载 31MB；AIOS_INSTALL_REAL=1 手动跑"]
    async fn real_install_ocr_package_verifies_manifest() {
        if std::env::var("AIOS_INSTALL_REAL").as_deref() != Ok("1") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let installer = Installer::new(dir.path().to_path_buf());
        installer.install("pp-ocrv6-small").await.expect("真安装");
        assert!(matches!(
            installer.status("pp-ocrv6-small").state,
            PackageState::Installed { .. }
        ));
        let root = installer.version_root(find("pp-ocrv6-small").unwrap());
        for name in ["det.onnx", "rec.onnx", "dict.txt"] {
            assert!(root.join(name).is_file(), "缺 {name}");
        }
    }
}
