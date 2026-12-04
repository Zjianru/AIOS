//! 不是密钥的设置（`<数据目录>/settings.json`）。Keyring 只放连接和 key。
//!
//! 现有：上一次的模型选择（新会话默认用；story 2「新会话默认用我上一次选的」）。
//! 起同一个文件还放模型/执行/插件/看图设置。

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 设置文件名（数据目录下）。
pub const SETTINGS_FILE: &str = "settings.json";

/// 不是密钥的设置。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Settings {
    /// 上一次的模型选择。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "lastSelection"
    )]
    pub last_selection: Option<session::ModelSelection>,
    /// 屏蔽的模型规则（通配；空表 = 都不屏蔽）。改了立即生效。
    #[serde(default, rename = "disabledModels")]
    pub disabled_models: Vec<String>,
    /// 执行域的设置；文件里缺这一节按默认值读。
    #[serde(default)]
    pub exec: ExecSettings,
    /// 插件开关；文件里缺这一节按默认全关读。
    #[serde(default)]
    pub plugins: PluginsSettings,
    /// 看图设置；文件里缺这一节按空链/关读。
    #[serde(default)]
    pub vision: vision::VisionSettings,
    /// 联网搜索服务商；缺节按「没选、没有地址/认证」读。
    #[serde(default)]
    pub web_search: WebSearchSettings,
    /// 系统通知开关（本轮只做设置/协议，不真发）。
    #[serde(default)]
    pub notifications: NotificationSettings,
    /// 后台用的模型（压缩跟对话或指定；做梦跟 Kind 或指定）。缺节按「都跟着」读。
    #[serde(default)]
    pub background: BackgroundSettings,
}

/// 后台用的模型：压缩默认跟这段对话，做梦默认跟 Kind；指定时存连接/模型/档。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundSettings {
    #[serde(default)]
    pub compaction: BackgroundChoice,
    #[serde(default)]
    pub dream: BackgroundChoice,
}

/// 跟谁：follow = 跟这段对话 / Kind 现在的选择；model = 指定的连接+模型+档。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BackgroundMode {
    #[default]
    Follow,
    Model,
}

impl BackgroundMode {
    /// 设置/协议里的规范字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Follow => "follow",
            Self::Model => "model",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "follow" => Some(Self::Follow),
            "model" => Some(Self::Model),
            _ => None,
        }
    }
}

/// 一个后台用途的选择；follow 时三个字段都没有。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackgroundChoice {
    #[serde(default)]
    pub mode: BackgroundMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// 联网搜索的设置：可开多家、优先顺序、调度；地址/Basic 用户名可覆盖；密码只进 Keyring。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WebSearchSettings {
    /// 开着的服务商 id（顺序不表示优先，优先看 priority）。
    #[serde(default)]
    pub enabled: Vec<String>,
    /// 优先顺序；不在 enabled 里的忽略。
    #[serde(default)]
    pub priority: Vec<String>,
    /// 没点名时怎么挑、每家取几条。
    #[serde(default)]
    pub schedule: WebSearchSchedule,
    /// 每家自己的根地址（用户可改；空 = 用内置默认）。
    #[serde(default)]
    pub hosts: std::collections::BTreeMap<String, String>,
    /// SearXNG Basic 认证的用户名（密码只存 Keyring）。
    #[serde(default)]
    pub auth: std::collections::BTreeMap<String, WebSearchAuth>,
    /// 每家的最近失败/冷却（跨设置页/进程保留）。
    #[serde(default)]
    pub health: std::collections::BTreeMap<String, WebSearchHealth>,
    /// 旧版单选字段：只用于迁移，写回时不再出现。
    #[serde(default, rename = "selected", skip_serializing)]
    pub legacy_selected: Option<String>,
}

impl Default for WebSearchSettings {
    fn default() -> Self {
        Self {
            enabled: Vec::new(),
            priority: Vec::new(),
            schedule: WebSearchSchedule::default(),
            hosts: std::collections::BTreeMap::new(),
            auth: std::collections::BTreeMap::new(),
            health: std::collections::BTreeMap::new(),
            legacy_selected: None,
        }
    }
}

impl WebSearchSettings {
    /// 旧数据（selected 一家）迁到 enabled/priority；清掉未知/重复 id，补齐优先顺序。
    pub(crate) fn normalize(&mut self) {
        if self.enabled.is_empty()
            && let Some(selected) = self.legacy_selected.take()
        {
            self.enabled.push(selected);
        }
        self.legacy_selected = None;
        self.enabled.retain(|id| !id.trim().is_empty());
        self.enabled.sort();
        self.enabled.dedup();
        self.priority.retain(|id| self.enabled.contains(id));
        let mut seen = std::collections::BTreeSet::new();
        self.priority.retain(|id| seen.insert(id.clone()));
        for id in &self.enabled {
            if !seen.contains(id) {
                self.priority.push(id.clone());
                seen.insert(id.clone());
            }
        }
        if !matches!(self.schedule.per_provider, 3 | 5 | 10) {
            self.schedule.per_provider = 5;
        }
    }
}

/// 一家搜索服务商的健康状态（持久化在设置里，页面不显示正文）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WebSearchHealth {
    #[serde(default)]
    pub failures: u32,
    #[serde(default)]
    pub cooldown_until: u64,
    #[serde(default)]
    pub last_failure: Option<String>,
}

/// 没点名时每家取几条；用哪家照 priority 顺序（D152/D188）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WebSearchSchedule {
    #[serde(default = "default_per_provider")]
    pub per_provider: u8,
}

impl Default for WebSearchSchedule {
    fn default() -> Self {
        Self {
            per_provider: default_per_provider(),
        }
    }
}

fn default_per_provider() -> u8 {
    5
}

/// 一家搜索服务商的非密钥认证信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WebSearchAuth {
    #[serde(default)]
    pub user: String,
}

/// 通知设置：总开关默认关；要你决定默认 true；只要知道默认 false。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSettings {
    #[serde(default)]
    pub system: bool,
    #[serde(default = "default_true")]
    pub decide: bool,
    #[serde(default)]
    pub know: bool,
    /// unasked|asking|granted|denied|unsupported；默认 unasked。旧文件按 unasked。
    #[serde(default = "default_permission")]
    pub permission: String,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            system: false,
            decide: true,
            know: false,
            permission: default_permission(),
        }
    }
}

fn default_permission() -> String {
    "unasked".to_owned()
}

fn default_true() -> bool {
    true
}

/// 插件开关：官方插件默认全关。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct PluginsSettings {
    /// Office 插件。
    #[serde(default)]
    pub office: bool,
}

/// 席位的默认值（D66）。
pub const DEFAULT_SEATS: u8 = 3;
/// 席位下限。
pub const MIN_SEATS: u8 = 1;
/// 席位上限，照 DSH 的 maxWorkers。
pub const MAX_SEATS: u8 = 16;

/// 执行域的设置（设置 › 执行）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecSettings {
    /// 全局暂停：打开时新的 Attempt 排队，在跑的一轮跑完；relay/notice 照送。
    /// 关掉后新任务按排队顺序接着走（不取消、不清队）。
    #[serde(default)]
    pub paused: bool,
    /// 同时执行的 ThinAgent 上限（1–16）。缺省 3。
    #[serde(default = "default_seats")]
    pub seats: u8,
    /// 默认角色的 bash 开关：写任务的 ThinAgent 能不能跑命令（D85）。缺省关。
    ///
    /// 任务创建时读这里的值冻结进任务行；之后改开关不影响已派的任务。
    #[serde(default)]
    pub bash: bool,
    #[serde(default = "default_yellow_pct")]
    pub yellow_pct: u8,
    #[serde(default = "default_red_pct")]
    pub red_pct: u8,
    #[serde(default = "default_color")]
    pub color: bool,
    #[serde(default)]
    pub notify: bool,
}

fn default_yellow_pct() -> u8 {
    33
}
fn default_red_pct() -> u8 {
    67
}
fn default_color() -> bool {
    true
}

impl Default for ExecSettings {
    fn default() -> Self {
        Self {
            paused: false,
            seats: DEFAULT_SEATS,
            bash: false,
            yellow_pct: 33,
            red_pct: 67,
            color: true,
            notify: false,
        }
    }
}

impl ExecSettings {
    /// 生效的席位数：手改文件写出 0 或 17 时夹回 1–16，不让人为的坏值把准入卡死。
    pub fn seat_limit(&self) -> usize {
        usize::from(self.seats.clamp(MIN_SEATS, MAX_SEATS))
    }
}

fn default_seats() -> u8 {
    DEFAULT_SEATS
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            last_selection: None,
            disabled_models: Vec::new(),
            exec: ExecSettings::default(),
            plugins: PluginsSettings::default(),
            vision: vision::VisionSettings::default(),
            web_search: WebSearchSettings::default(),
            notifications: NotificationSettings::default(),
            background: BackgroundSettings::default(),
        }
    }
}

/// 设置文件路径。
pub fn path(data_dir: &Path) -> PathBuf {
    data_dir.join(SETTINGS_FILE)
}

/// 这条对话现在用的连接/模型/档：会话日志里最后一条 session/model，
/// 没有就用 settings.json 的上次选择。查询工具和设置动作共用这一份口径。
pub(crate) fn current_selection(
    data_dir: &Path,
    events: &[session::Event],
) -> Option<session::ModelSelection> {
    session::last_model_selection(events).or_else(|| load(data_dir).last_selection)
}

/// 带检查的读法结果（屏蔽表和写入口用）。
pub(crate) enum Read {
    /// 读到：文件存在且能解析，或者文件不存在/空文件（按空设置算）。
    Known(Settings),
    /// 文件存在但读不出来；last 是这个进程上次读到的屏蔽表。
    Unreadable {
        last: Option<Vec<String>>,
        /// 原因（含 settings.json 路径）：只进失败块/诊断，不上页面。
        reason: String,
    },
}

/// 宽松读设置：文件不存在/读不出/坏 JSON 都按默认值（设置丢了不阻塞启动；与根会话状态
/// 文件的严格报错不同——这里不是恢复链的硬事实）。
///
/// 只给「上次选择」这类不守门的字段用；屏蔽表和写入口用 read。
pub fn load(data_dir: &Path) -> Settings {
    read_file(data_dir).unwrap_or_default()
}

/// 带检查地读设置（照 Magpie LoadChecked）：文件不存在/空文件 = 空设置；
/// 存在但读不出来 = 错误，附带这个进程上次读到的屏蔽表。
///
/// 读成功（含文件不存在）时记下 disabledModels，坏文件时屏蔽表沿用它；
/// 从没读到过就是 last = None，调用方不能把它当成「什么都没屏蔽」。
pub(crate) fn read(data_dir: &Path) -> Read {
    match read_file(data_dir) {
        Ok(settings) => {
            remember_last(data_dir, &settings.disabled_models);
            Read::Known(settings)
        }
        Err(reason) => Read::Unreadable {
            last: last_disabled(data_dir),
            reason,
        },
    }
}

/// 写入口的读法：文件存在但读不出来就报原因（SETTINGS_UNREADABLE），不写。
pub(crate) fn load_for_write(data_dir: &Path) -> Result<Settings, String> {
    match read(data_dir) {
        Read::Known(settings) => Ok(settings),
        Read::Unreadable { reason, .. } => Err(reason),
    }
}

/// 上次读到的屏蔽表（进程级，按 settings.json 路径分开）。
///
/// 只在读到文件（含不存在/空文件）或写成功时更新；坏文件沿用它。按路径分开，
/// 换数据目录或一个进程里开多个宿主时不会串用别人的表。
static LAST_DISABLED: LazyLock<Mutex<HashMap<PathBuf, Vec<String>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

fn remember_last(data_dir: &Path, models: &[String]) {
    LAST_DISABLED
        .lock()
        .expect("上次读到的屏蔽表锁被毒化")
        .insert(path(data_dir), models.to_vec());
}

fn last_disabled(data_dir: &Path) -> Option<Vec<String>> {
    LAST_DISABLED
        .lock()
        .expect("上次读到的屏蔽表锁被毒化")
        .get(&path(data_dir))
        .cloned()
}

/// 读文件并解析：不存在/空文件是空设置；读错误/坏 JSON 是 Err(含路径的原因)。
fn read_file(data_dir: &Path) -> Result<Settings, String> {
    let target = path(data_dir);
    match std::fs::read(&target) {
        Ok(bytes) => {
            if bytes.iter().all(u8::is_ascii_whitespace) {
                return Ok(Settings::default());
            }
            let mut settings: Settings = serde_json::from_slice(&bytes)
                .map_err(|error| format!("{}：{error}", target.display()))?;
            settings.web_search.normalize();
            Ok(settings)
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Settings::default()),
        Err(error) => Err(format!("{}：{error}", target.display())),
    }
}

/// 持锁读改写的错误：读不出来和写不进去分开，调用方照原来的错误码映射。
pub enum UpdateError {
    Unreadable(String),
    Invalid(String),
}

/// 进程内唯一的「读、改、写」入口：同一个 settings.json 的并发读改写串行化，
/// 不会互相覆盖（health 连败计数、各设置写入都走这里）。
pub fn update_checked<T>(
    data_dir: &Path,
    change: impl FnOnce(&mut Settings) -> T,
) -> Result<T, UpdateError> {
    static WRITE_LOCK: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
    let _guard = WRITE_LOCK
        .lock()
        .map_err(|reason| UpdateError::Invalid(format!("settings 写锁被毒化：{reason}")))?;
    let mut settings = load_for_write(data_dir).map_err(UpdateError::Unreadable)?;
    let before = settings.clone();
    let outcome = change(&mut settings);
    save(data_dir, &settings).map_err(UpdateError::Invalid)?;
    log_settings_change(data_dir, &before, &settings);
    Ok(outcome)
}

/// E1：设置的写入口只把变了的键名记进运维日志，不记值。
fn log_settings_change(data_dir: &Path, before: &Settings, after: &Settings) {
    let keys = changed_setting_keys(before, after);
    if keys.is_empty() {
        return;
    }
    let line = serde_json::json!({
        "at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_millis())
            .unwrap_or(0),
        "keys": keys,
    });
    let dir = data_dir.join("logs");
    let _ = std::fs::create_dir_all(&dir);
    use std::io::Write;
    if let Ok(mut file) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("settings.jsonl"))
    {
        let _ = writeln!(file, "{line}");
    }
    // 能力就绪的归因：设置键名 + 会让哪些工具开出；下一步工具表新增时由监控取走。
    // 只有影响「能不能开工」的字段才算能力就绪；health/schedule 变了不改工具条件。
    let web_keys: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|key| {
            matches!(
                *key,
                "web_search"
                    | "web_search.enabled"
                    | "web_search.priority"
                    | "web_search.hosts"
                    | "web_search.auth"
            )
        })
        .collect();
    if !web_keys.is_empty() {
        monitor::trace::note_capability_ready(
            &web_keys.join(","),
            tools::capabilities::tools_for(tools::capabilities::WEB),
        );
    }
    if keys.iter().any(|key| key == "plugins") {
        monitor::trace::note_capability_ready("plugins", &["office_read", "office_create"]);
    }
    // 判断事件：同一处进 ops 频道；只记键名，不记值（设置写入口 的口径）。
    monitor::emit_ops(
        "aios.settings.changed",
        monitor::Severity::Info,
        vec![(
            "aios.settings.keys".to_owned(),
            serde_json::json!(keys.clone()),
        )],
        serde_json::json!({
            "cause": "设置写入口",
            "result": "只记改动键名，不记值"
        }),
    );
}

/// 变化的设置键：顶层节变了就逐字段比，只回「节.字段」；数组/标量回节名。
fn changed_setting_keys(before: &Settings, after: &Settings) -> Vec<String> {
    let Ok(before) = serde_json::to_value(before) else {
        return Vec::new();
    };
    let Ok(after) = serde_json::to_value(after) else {
        return Vec::new();
    };
    let (Some(before), Some(after)) = (before.as_object(), after.as_object()) else {
        return Vec::new();
    };
    let mut keys = Vec::new();
    for (key, value) in after {
        let old = before.get(key);
        if old == Some(value) {
            continue;
        }
        if let (Some(old), Some(new)) = (old.and_then(Value::as_object), value.as_object()) {
            for (field, field_value) in new {
                if old.get(field) != Some(field_value) {
                    keys.push(format!("{key}.{field}"));
                }
            }
            for field in old.keys() {
                if !new.contains_key(field) {
                    keys.push(format!("{key}.{field}"));
                }
            }
        } else {
            keys.push(key.clone());
        }
    }
    for key in before.keys() {
        if !after.contains_key(key) {
            keys.push(key.clone());
        }
    }
    keys.sort();
    keys.dedup();
    keys
}

pub fn update<T>(data_dir: &Path, change: impl FnOnce(&mut Settings) -> T) -> Result<T, String> {
    update_checked(data_dir, change).map_err(|error| match error {
        UpdateError::Unreadable(reason) | UpdateError::Invalid(reason) => reason,
    })
}

/// 原子写设置：临时文件 + fsync + rename + 目录 fsync，失败向上返回（credentials::atomic）。
pub fn save(data_dir: &Path, settings: &Settings) -> Result<(), String> {
    let mut settings = settings.clone();
    settings.web_search.normalize();
    let mut json = serde_json::to_vec(&settings).map_err(|error| error.to_string())?;
    json.push(b'\n');
    credentials::atomic::write(
        &path(data_dir),
        &json,
        credentials::atomic::TargetKind::Shared,
    )
    .map_err(|error| error.to_string())?;
    // 写成功也是「读到了」：文件里就是这份内容，坏了时沿用它。
    remember_last(data_dir, &settings.disabled_models);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn selection() -> session::ModelSelection {
        session::ModelSelection {
            connection: "minimax-cn".to_owned(),
            model: "MiniMax-M3.1-Flash".to_owned(),
            effort_wanted: "low".to_owned(),
        }
    }

    #[test]
    fn settings_writes_log_key_names_without_values() {
        let dir = tempfile::tempdir().expect("dir");
        let monitor = monitor::Monitor::open(dir.path()).expect("监控");
        super::update(dir.path(), |settings| settings.exec.seats = 5).expect("写设置");
        monitor.shutdown();
        let log =
            std::fs::read_to_string(dir.path().join("logs/settings.jsonl")).expect("设置改动日志");
        let line = log.lines().last().expect("一行日志");
        let value: serde_json::Value = serde_json::from_str(line).expect("日志是 JSON");
        assert_eq!(
            value["keys"],
            serde_json::json!(["exec.seats"]),
            "只记变了的键名：{line}"
        );
        assert!(value.get("values").is_none(), "不记值：{line}");
        assert!(!line.contains("\"5\""), "不写值：{line}");
        assert!(!line.contains(":5"), "不写值：{line}");

        // 判断事件：同一个写入口进 ops 频道，事件只有键名、没有值。
        let mut ops_line = None;
        for entry in std::fs::read_dir(dir.path().join("monitor")).expect("监控目录") {
            let path = entry.expect("项").path();
            if path.extension().is_none_or(|ext| ext != "jsonl") {
                continue;
            }
            let text = std::fs::read_to_string(&path).expect("读监控");
            for line in text.lines() {
                let record: serde_json::Value = serde_json::from_str(line).expect("监控 JSON");
                if record["attributes"]["telemetry.op"] == "aios.settings.changed" {
                    ops_line = Some(record);
                }
            }
        }
        let record = ops_line.expect("设置改动 ops 事件");
        assert_eq!(
            record["attributes"]["aios.settings.keys"],
            serde_json::json!(["exec.seats"])
        );
        let text = record.to_string();
        assert!(!text.contains("\"5\""), "ops 事件不写值：{text}");
        assert!(!text.contains(":5"), "ops 事件不写值：{text}");
    }

    #[test]
    fn missing_settings_read_as_default() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(load(dir.path()), Settings::default());
    }

    #[test]
    fn missing_exec_settings_read_as_not_paused() {
        let dir = tempfile::tempdir().expect("dir");
        // 旧设置文件没有 exec 这一节：按默认值读（不暂停）。
        std::fs::write(path(dir.path()), br#"{"disabledModels":[]}"#).expect("write");
        let settings = load(dir.path());
        assert!(!settings.exec.paused);
        assert_eq!(settings.exec.seats, 3, "缺 exec 节按默认 3 个席位");
    }

    #[test]
    fn exec_paused_round_trips() {
        let dir = tempfile::tempdir().expect("dir");
        let mut settings = Settings {
            exec: ExecSettings {
                paused: true,
                ..ExecSettings::default()
            },
            ..Settings::default()
        };
        save(dir.path(), &settings).expect("save");
        assert!(load(dir.path()).exec.paused);
        let text = std::fs::read_to_string(path(dir.path())).expect("read");
        assert!(text.contains(r#""paused":true"#), "{text}");
        assert!(text.contains(r#""seats":3"#), "{text}");
        settings.exec.paused = false;
        save(dir.path(), &settings).expect("save");
        assert!(!load(dir.path()).exec.paused);
    }

    #[test]
    fn exec_seats_default_to_three_and_round_trip() {
        let dir = tempfile::tempdir().expect("dir");
        assert_eq!(Settings::default().exec.seats, 3);
        // 旧文件只有 exec.paused：席位数按默认读。
        std::fs::write(path(dir.path()), br#"{"exec":{"paused":true}}"#).expect("write");
        assert_eq!(load(dir.path()).exec.seats, 3);
        // 1–16 的两端都能落盘、读回。
        for seats in [1_u8, 16] {
            let mut settings = load(dir.path());
            settings.exec.seats = seats;
            save(dir.path(), &settings).expect("save");
            assert_eq!(load(dir.path()).exec.seats, seats);
        }
    }

    #[test]
    fn last_selection_round_trips_atomically() {
        let dir = tempfile::tempdir().expect("dir");
        let settings = Settings {
            last_selection: Some(selection()),
            ..Settings::default()
        };
        save(dir.path(), &settings).expect("save");
        assert_eq!(load(dir.path()), settings);
        assert!(!path(dir.path()).with_extension("json.tmp").exists());
        // 坏文件按默认值读（不阻塞启动）。
        std::fs::write(path(dir.path()), b"{not json").expect("write");
        assert_eq!(load(dir.path()), Settings::default());
    }
}
