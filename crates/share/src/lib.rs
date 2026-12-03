//! 分享文件的格式与导入来源记录：一个 `.aios` 是 zip，清单和文件分开放。
//!
//! 这里只做格式和存储；流程/角色/技能的事实仍由各自域读写，服务层负责挑东西、
//! 落库和撤销。格式版本对不上整份拒收，zip 里的路径先校验再使用。

mod archive;
mod error;
mod model;
mod store;

pub use archive::{Archive, read_archive, write_archive};
pub use error::ShareError;
pub use model::{
    FORMAT, FORMAT_VERSION, ImportMode, ItemKind, ItemRef, Manifest, ManifestItem, Need,
    ShareBatch, ShareBatchItem, ShareItem,
};
pub use store::{SHARE_DB_FILE, ShareStore};
