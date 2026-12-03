//! 分享格式与来源记录的失败原因。

#[derive(Debug, thiserror::Error)]
pub enum ShareError {
    #[error("这个文件不是 .aios（zip 打不开）：{0}")]
    NotZip(String),
    #[error("清单读不出来：{0}")]
    Manifest(String),
    #[error("格式版本是 {found}，这里认 {supported}；整个文件没收，什么都没写")]
    UnsupportedFormat { found: u32, supported: u32 },
    #[error("清单里的文件不在包里：{0}")]
    MissingFile(String),
    #[error("包里的路径不合法：{0}")]
    UnsafePath(String),
    #[error("包里有重复的条目：{0}")]
    DuplicateEntry(String),
    #[error("包太大：{bytes} 字节，上限 {limit}")]
    TooLarge { bytes: usize, limit: usize },
    #[error("包解压后太大：累计超过 {limit} 字节；整个文件没收，什么都没写")]
    UnpackedTooLarge { limit: usize },
    #[error("包里的条目太多：{count} 个，上限 {limit} 个；整个文件没收，什么都没写")]
    TooManyEntries { count: usize, limit: usize },
    #[error("来源记录读不出来：{0}")]
    Corrupt(String),
    #[error("来源记录写不进去：{0}")]
    Store(String),
}

impl From<rusqlite::Error> for ShareError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Store(error.to_string())
    }
}
