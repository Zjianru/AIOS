//! 本机运维日志的形状与写线程。
//!
//! 每个进程按天一个 JSONL 文件：<数据目录>/monitor/YYYY-MM-DD-<pid>-<nonce>.jsonl。
//! 入队不阻塞；队列满丢新来的并计数，下一条写入前先写一条 gap；写线程每条 flush。
//! 过本地零点换新文件；冷文件由后台线程压成 .jsonl.zst（level 3，不中断写入）。
//! 写失败时写线程停掉、stderr 报一次；业务不受影响。退出时写 shutdown 并排空。

pub mod compress;
pub mod trace;

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender, SyncSender, TrySendError, channel, sync_channel};
use std::sync::{Arc, LazyLock, Mutex, RwLock};
use std::thread::JoinHandle;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

pub use trace::{
    SessionTrace, TraceFields, forget_session_trace, register_session_trace, span_id_for_call,
    span_id_for_turn, trace_id_for_attempt, trace_id_for_turn,
};

/// 队列上限（T011.7 写进开发规范）。
pub const DEFAULT_QUEUE_CAPACITY: usize = 4096;

/// 花费只在服务侧算一次（用户单价/目录价都在那边），监控只拿算好的美元数。
/// 参数：连接 id、模型、用量 JSON。返回 None = 未知价格，不写字段。
pub type UsageCostFn = Arc<dyn Fn(&str, &str, &Value) -> Option<f64> + Send + Sync>;

static USAGE_COST: LazyLock<Mutex<Option<UsageCostFn>>> = LazyLock::new(|| Mutex::new(None));

/// 装上/清掉内核算花费的钩子；每条模型请求记录会带 aios.cost.usd（未知不带）。
pub fn set_usage_cost_fn(cost: Option<UsageCostFn>) {
    *USAGE_COST.lock().expect("usage cost 锁被毒化") = cost;
}

pub(crate) fn usage_cost(provider: &str, model: &str, usage: &Value) -> Option<f64> {
    let cost = USAGE_COST
        .lock()
        .expect("usage cost 锁被毒化")
        .as_ref()
        .cloned()?;
    cost(provider, model, usage)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Channel {
    /// 会话日志的副本。
    Ledger,
    /// 日志之外的运行信号。
    Ops,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Info,
    Warn,
    Error,
}

/// ledger 记录里的源事件信封：会话 id + 去掉 data 的事件外壳。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SourceEvent {
    #[serde(rename = "sessionId")]
    pub session_id: String,
    pub event: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    pub channel: Channel,
    /// unix 毫秒。
    pub time: u64,
    pub severity: Severity,
    pub attributes: Map<String, Value>,
    pub body: Value,
    #[serde(
        rename = "sourceEvent",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub source_event: Option<SourceEvent>,
}

impl Record {
    pub fn new(
        channel: Channel,
        severity: Severity,
        attributes: Map<String, Value>,
        body: Value,
    ) -> Self {
        Self {
            channel,
            time: now_ms(),
            severity,
            attributes,
            body,
            source_event: None,
        }
    }

    /// 一条 ops 记录：attributes 里带 telemetry.op。
    pub fn ops(op: &str, severity: Severity, body: Value) -> Self {
        let mut attributes = Map::new();
        attributes.insert("telemetry.op".to_owned(), Value::String(op.to_owned()));
        Self::new(Channel::Ops, severity, attributes, body)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum MonitorError {
    #[error("监控文件不可用：{0}")]
    Io(#[from] std::io::Error),
    #[error("监控记录序列化失败：{0}")]
    Json(#[from] serde_json::Error),
}

/// 写线程看的时间源；测试拨表用。
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
    /// 本地日期 YYYY-MM-DD。
    fn local_date(&self) -> String;
}

/// 生产时钟。
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        now_ms()
    }

    fn local_date(&self) -> String {
        chrono::Local::now().format("%Y-%m-%d").to_string()
    }
}

enum Message {
    Record(Record),
    Shutdown,
}

enum CompressRequest {
    Paths(Vec<PathBuf>),
    Stop,
}

trait LineSink: Send {
    fn write_line(&mut self, line: &str) -> std::io::Result<()>;
    fn flush(&mut self) -> std::io::Result<()>;
}

struct FileSink {
    file: File,
}

impl LineSink for FileSink {
    fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

/// 过本地零点换文件的 sink；换出来的旧文件交给压缩线程。
struct RotatingSink {
    dir: PathBuf,
    date: String,
    file: File,
    path: PathBuf,
    nonce: String,
    pid: u32,
    clock: Arc<dyn Clock>,
    current: Arc<RwLock<PathBuf>>,
    compressor: Sender<CompressRequest>,
}

impl RotatingSink {
    fn open(
        dir: PathBuf,
        nonce: String,
        pid: u32,
        clock: Arc<dyn Clock>,
        current: Arc<RwLock<PathBuf>>,
        compressor: Sender<CompressRequest>,
    ) -> std::io::Result<Self> {
        let date = clock.local_date();
        let path = dir.join(format!("{date}-{pid}-{nonce}.jsonl"));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        if let Ok(mut guard) = current.write() {
            *guard = path.clone();
        }
        Ok(Self {
            dir,
            date,
            file,
            path,
            nonce,
            pid,
            clock,
            current,
            compressor,
        })
    }

    fn rotate_if_needed(&mut self) -> std::io::Result<()> {
        let date = self.clock.local_date();
        if date == self.date {
            return Ok(());
        }
        self.file.flush()?;
        let old = self.path.clone();
        let path = self
            .dir
            .join(format!("{date}-{}-{}.jsonl", self.pid, self.nonce));
        let file = OpenOptions::new().create(true).append(true).open(&path)?;
        self.date = date;
        self.path = path.clone();
        self.file = file;
        if let Ok(mut guard) = self.current.write() {
            *guard = path;
        }
        let _ = self.compressor.send(CompressRequest::Paths(vec![old]));
        Ok(())
    }
}

impl LineSink for RotatingSink {
    fn write_line(&mut self, line: &str) -> std::io::Result<()> {
        self.rotate_if_needed()?;
        self.file.write_all(line.as_bytes())?;
        self.file.write_all(b"\n")
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// 写一条记录：序列化成一行 JSON，写完立即 flush。
fn write_record(sink: &mut dyn LineSink, record: &Record) -> Result<(), MonitorError> {
    let line = serde_json::to_string(record)?;
    sink.write_line(&line)?;
    sink.flush()?;
    Ok(())
}

/// 队列满丢掉的条数：下一条记录之前先写一条 gap，然后清零。
fn pending_gap(dropped: &AtomicU64) -> Option<Record> {
    let dropped_count = dropped.swap(0, Ordering::SeqCst);
    (dropped_count > 0)
        .then(|| Record::ops("gap", Severity::Warn, json!({ "dropped": dropped_count })))
}

/// 写线程：records 逐条写；所有记录在写入前统一脱敏（ledger/ops/gap/shutdown），
/// 写失败停掉并在标准错误报一次（业务不受影响）；退出时写 shutdown 记录并排空队列。
fn run_writer(
    mut sink: Box<dyn LineSink>,
    rx: Receiver<Message>,
    dropped: Arc<AtomicU64>,
    redactor: Redactor,
) {
    loop {
        match rx.recv() {
            Ok(Message::Record(record)) => {
                if let Some(gap) = pending_gap(&dropped)
                    && let Err(error) = write_emitted(&mut *sink, gap, &redactor)
                {
                    eprintln!("monitor: 写监控失败，停止记录：{error}");
                    break;
                }
                if let Err(error) = write_emitted(&mut *sink, record, &redactor) {
                    eprintln!("monitor: 写监控失败，停止记录：{error}");
                    break;
                }
            }
            Ok(Message::Shutdown) => {
                if let Some(gap) = pending_gap(&dropped)
                    && let Err(error) = write_emitted(&mut *sink, gap, &redactor)
                {
                    eprintln!("monitor: 写监控失败，停止记录：{error}");
                    break;
                }
                let shutdown = Record::ops("shutdown", Severity::Info, json!({}));
                if let Err(error) = write_emitted(&mut *sink, shutdown, &redactor) {
                    eprintln!("monitor: 写监控失败，停止记录：{error}");
                }
                break;
            }
            Err(_) => {
                if let Some(gap) = pending_gap(&dropped) {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "sink 已出错时补写 gap 失败没有别的上报通道"
                    )]
                    let _ = write_emitted(&mut *sink, gap, &redactor);
                }
                break;
            }
        }
    }
}

/// 压缩线程：逐条处理请求；失败只补一条 ops 错误，不影响写入。
fn run_compressor(rx: Receiver<CompressRequest>, tx: SyncSender<Message>, redactor: Redactor) {
    while let Ok(request) = rx.recv() {
        match request {
            CompressRequest::Stop => break,
            CompressRequest::Paths(paths) => {
                for path in paths {
                    match compress::compress_file(&path, |_| {}) {
                        Ok(
                            compress::Outcome::Compressed
                            | compress::Outcome::SourceChanged
                            | compress::Outcome::TargetExists,
                        ) => {}
                        Err(error) => {
                            let record = Record::ops(
                                "aios.monitor.compress_failed",
                                Severity::Warn,
                                json!({
                                    "path": path.display().to_string(),
                                    "error": error,
                                    "result": "源文件保留，写入继续"
                                }),
                            );
                            let mut redacted = record;
                            if redactor.redact(&mut redacted).is_ok() {
                                let _ = tx.try_send(Message::Record(redacted));
                            }
                        }
                    }
                }
            }
        }
    }
}

/// 所有记录交给后端前的唯一出口：先脱敏，再写（脱敏失败的原记录扣下，
/// 只写一条不含原文的 redact-failed ops）。
fn write_emitted(
    sink: &mut dyn LineSink,
    record: Record,
    redactor: &Redactor,
) -> Result<(), MonitorError> {
    let mut record = record;
    match redactor.redact(&mut record) {
        Ok(()) => write_record(sink, &record),
        Err(_) => {
            // T012.8 K5（票面）：只记 event.type/event.seq（不记 channel/time，也不记正文）。
            let mut body = json!({});
            if let Some(source) = &record.source_event
                && let Some(event) = source.event.as_object()
            {
                if let Some(kind) = event.get("type").and_then(serde_json::Value::as_str) {
                    body["eventType"] = serde_json::json!(kind);
                }
                if let Some(seq) = event.get("seq").and_then(serde_json::Value::as_u64) {
                    body["eventSeq"] = serde_json::json!(seq);
                }
            }
            let failed = Record::ops("redact-failed", Severity::Warn, body);
            match redactor.redact(&mut failed.clone()) {
                Ok(()) => write_record(sink, &failed),
                Err(_) => Ok(()),
            }
        }
    }
}

/// 一个进程的监控记录器（Clone 共享同一个队列；只有持 join 的那一份负责退出排空）。
struct Shared {
    tx: SyncSender<Message>,
    dropped: Arc<AtomicU64>,
    dir: PathBuf,
    path: Arc<RwLock<PathBuf>>,
    redactor: Redactor,
    compressor: Sender<CompressRequest>,
}

pub struct Monitor {
    shared: Arc<Shared>,
    join: Mutex<Option<JoinHandle<()>>>,
    compressor_join: Mutex<Option<JoinHandle<()>>>,
}

impl Clone for Monitor {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
            join: Mutex::new(None),
            compressor_join: Mutex::new(None),
        }
    }
}

impl std::fmt::Debug for Monitor {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Monitor")
            .field("path", &self.path())
            .finish_non_exhaustive()
    }
}

/// 进程内唯一的 ops 出口；服务里的判断事件（调度/设置）走这里。
static OPS_SINK: LazyLock<Mutex<Option<Monitor>>> = LazyLock::new(|| Mutex::new(None));

/// 直接记一条 ops（服务入口用）；没有监控时静默丢弃。
pub fn emit_ops(
    op: &str,
    severity: Severity,
    attributes: impl IntoIterator<Item = (String, Value)>,
    body: Value,
) -> bool {
    let Some(monitor) = OPS_SINK.lock().expect("ops 出口锁被毒化").clone() else {
        return false;
    };
    let mut record = Record::ops(op, severity, body);
    for (key, value) in attributes {
        record.attributes.insert(key, value);
    }
    monitor.record(record)
}

static INSTANCE_COUNTER: AtomicU64 = AtomicU64::new(0);

impl Monitor {
    pub fn open(data_dir: &Path) -> Result<Self, MonitorError> {
        Self::open_with_capacity(data_dir, DEFAULT_QUEUE_CAPACITY)
    }

    pub fn open_with_capacity(data_dir: &Path, capacity: usize) -> Result<Self, MonitorError> {
        Self::open_with_clock(data_dir, capacity, Arc::new(SystemClock))
    }

    /// 测试拨表用：日期由 clock 给。
    pub fn open_with_clock(
        data_dir: &Path,
        capacity: usize,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, MonitorError> {
        let dir = data_dir.join("monitor");
        std::fs::create_dir_all(&dir)?;
        let nonce = format!(
            "{}-{}",
            now_ms(),
            INSTANCE_COUNTER.fetch_add(1, Ordering::SeqCst)
        );
        let pid = std::process::id();
        let (tx, rx) = sync_channel(capacity.max(1));
        let (compress_tx, compress_rx) = channel();
        let dropped = Arc::new(AtomicU64::new(0));
        let redactor = Redactor::new(Vec::new());
        let path = Arc::new(RwLock::new(
            dir.join(format!("{}-{pid}-{nonce}.jsonl", clock.local_date())),
        ));
        let sink = RotatingSink::open(
            dir.clone(),
            nonce,
            pid,
            Arc::clone(&clock),
            Arc::clone(&path),
            compress_tx.clone(),
        )?;
        let compressor_redactor = redactor.clone();
        let compressor_tx = tx.clone();
        let compressor_join = std::thread::Builder::new()
            .name("aios-monitor-compress".to_owned())
            .spawn(move || run_compressor(compress_rx, compressor_tx, compressor_redactor))
            .map_err(MonitorError::Io)?;
        let join = std::thread::Builder::new()
            .name("aios-monitor".to_owned())
            .spawn({
                let dropped = Arc::clone(&dropped);
                let redactor = redactor.clone();
                move || run_writer(Box::new(sink), rx, dropped, redactor)
            })
            .map_err(MonitorError::Io)?;
        let monitor = Self {
            shared: Arc::new(Shared {
                tx,
                dropped,
                dir: dir.clone(),
                path: Arc::clone(&path),
                redactor,
                compressor: compress_tx,
            }),
            join: Mutex::new(Some(join)),
            compressor_join: Mutex::new(Some(compressor_join)),
        };
        // 启动时把昨天及更早的、或明显放冷的当天文件排进压缩线程；当前文件不动。
        let current = monitor.path();
        let candidates =
            compress::startup_candidates(&dir, &current, &clock.local_date(), std::process::id());
        if !candidates.is_empty() {
            let _ = monitor
                .shared
                .compressor
                .send(CompressRequest::Paths(candidates));
        }
        *OPS_SINK.lock().expect("ops 出口锁被毒化") = Some(monitor.clone());
        Ok(monitor)
    }

    /// 当前明文文件（过零点会变）。
    pub fn path(&self) -> PathBuf {
        self.shared
            .path
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default()
    }

    pub fn dir(&self) -> &Path {
        &self.shared.dir
    }

    /// 队列满丢掉的累计条数（gap 计数清零前）。
    pub fn dropped_count(&self) -> u64 {
        self.shared.dropped.load(Ordering::SeqCst)
    }

    /// 监控目录里所有文件（含 .zst）的字节数。
    pub fn dir_size_bytes(&self) -> u64 {
        let Ok(entries) = std::fs::read_dir(&self.shared.dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter_map(|entry| entry.metadata().ok())
            .filter(|metadata| metadata.is_file())
            .map(|metadata| metadata.len())
            .sum()
    }

    /// F1：更新进程当前持有的 key 列表（来自 Keyring；由 cli 装配在启动/设置保存/recheck 时刷新）。
    pub fn set_secrets(&self, secrets: Vec<String>) {
        self.shared.redactor.set_secrets(secrets);
    }

    /// F1：会话「追加之后」的钩子工厂。生产（cli serve）和测试用同一个装配入口。
    pub fn append_hook_factory(&self) -> session::AppendHookFactory {
        let monitor = self.clone();
        Arc::new(move |id: &session::SessionId| {
            let monitor = monitor.clone();
            let session_id = id.as_str().to_owned();
            Arc::new(move |events: &[session::Event]| {
                monitor.record_session_events(&session_id, events);
            }) as session::AppendHook
        })
    }

    /// 一批会话事件：先一条 ledger，再由 trace 模块按判断类型补 ops。
    pub fn record_session_events(&self, session_id: &str, events: &[session::Event]) {
        for event in events {
            let _ = self.record(ledger_record(session_id, event));
            for extra in trace::decision_records(session_id, event) {
                let _ = self.record(extra);
            }
        }
    }

    /// 入队；队列满时丢新来的、计数并返回 false（业务不受影响）。
    pub fn record(&self, record: Record) -> bool {
        match self.shared.tx.try_send(Message::Record(record)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) => {
                self.shared.dropped.fetch_add(1, Ordering::SeqCst);
                false
            }
            Err(TrySendError::Disconnected(_)) => false,
        }
    }

    /// 退出：写 shutdown 并排空队列；压缩线程收尾。
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let Ok(mut guard) = self.join.lock() else {
            return;
        };
        if let Some(join) = guard.take() {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "关闭通知可能因线程先退出而失败；join 仍照常做"
            )]
            let _ = self.shared.tx.send(Message::Shutdown);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "后台线程已退出时 join 返回错误；关闭流程继续"
            )]
            let _ = join.join();
        }
        let Ok(mut guard) = self.compressor_join.lock() else {
            return;
        };
        if let Some(join) = guard.take() {
            let _ = self.shared.compressor.send(CompressRequest::Stop);
            let _ = join.join();
        }
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        self.stop();
    }
}

/// T011.2：把一条会话事件写成 ledger 记录。
///
/// body 是事件副本（脱敏在 T011.3 做）；sourceEvent 是会话 id + 去掉 data 的事件信封。
pub fn ledger_record(session_id: &str, event: &session::Event) -> Record {
    trace::observe(session_id, event);
    let body = serde_json::to_value(event).unwrap_or(Value::Null);
    let mut envelope = body.clone();
    if let Some(object) = envelope.as_object_mut() {
        object.remove("data");
    }
    let mut attributes = Map::new();
    attributes.insert(
        "session.id".to_owned(),
        Value::String(session_id.to_owned()),
    );
    attributes.insert(
        "event.type".to_owned(),
        envelope
            .get("type")
            .cloned()
            .unwrap_or_else(|| Value::String(String::new())),
    );
    attributes.insert("event.seq".to_owned(), json!(event.seq));
    trace::enrich(session_id, event, &mut attributes);
    Record {
        channel: Channel::Ledger,
        time: event.time,
        severity: severity_of(&event.kind),
        attributes,
        body,
        source_event: Some(SourceEvent {
            session_id: session_id.to_owned(),
            event: envelope,
        }),
    }
}

/// T011.2（照 DSH severityOf）：工具结果出错、一轮以出错结束为 error，其余 info。
fn severity_of(kind: &session::EventKind) -> Severity {
    match kind {
        session::EventKind::ToolResult { error: Some(_), .. } => Severity::Error,
        session::EventKind::TurnEnd {
            reason: session::TurnEndReason::Error { .. },
            ..
        } => Severity::Error,
        _ => Severity::Info,
    }
}

/// T011.3/F1：脱敏规则（只改副本；key 不落盘，只在内存里匹配）。
#[derive(Debug, Clone)]
struct Redactor {
    secrets: Arc<RwLock<Vec<String>>>,
}

#[derive(Debug, thiserror::Error)]
enum RedactError {
    #[error("监控记录嵌套过深，脱敏放弃")]
    TooDeep,
}

impl Redactor {
    fn new(secrets: Vec<String>) -> Self {
        Self {
            secrets: Arc::new(RwLock::new(secrets)),
        }
    }

    /// F1：Keyring 的 key 在进程生命期内会变；这里原地替换，写线程下一条起生效。
    fn set_secrets(&self, secrets: Vec<String>) {
        if let Ok(mut guard) = self.secrets.write() {
            *guard = secrets;
        }
    }

    /// 推理帧/思考块文本 → [推理已略去，N 字]；任意字符串里的 key → [已脱敏]。
    /// 只改副本；出错（嵌套过深）时由调用方扣下该条。
    fn redact(&self, record: &mut Record) -> Result<(), RedactError> {
        let secrets = self
            .secrets
            .read()
            .map(|guard| guard.clone())
            .unwrap_or_default();
        redact_value(&mut record.body, &secrets, 0)?;
        for value in record.attributes.values_mut() {
            redact_value(value, &secrets, 0)?;
        }
        if let Some(source) = &mut record.source_event {
            redact_value(&mut source.event, &secrets, 0)?;
        }
        Ok(())
    }
}

/// 记录嵌套上限：超了就不脱敏、扣下该条。
const MAX_REDACT_DEPTH: usize = 64;

const REASONING_PLACEHOLDER: &str = "[推理已略去，{n} 字]";
const SECRET_PLACEHOLDER: &str = "[已脱敏]";

fn reasoning_placeholder(characters: usize) -> String {
    REASONING_PLACEHOLDER.replace("{n}", &characters.to_string())
}

fn redact_value(value: &mut Value, secrets: &[String], depth: usize) -> Result<(), RedactError> {
    if depth > MAX_REDACT_DEPTH {
        return Err(RedactError::TooDeep);
    }
    match value {
        Value::Object(map) => {
            if map.get("type").and_then(Value::as_str) == Some("reasoning-chunks")
                && let Some(Value::Array(texts)) = map.get_mut("texts")
            {
                let characters: usize = texts
                    .iter()
                    .filter_map(Value::as_str)
                    .map(|text| text.chars().count())
                    .sum();
                *texts = vec![Value::String(reasoning_placeholder(characters))];
            }
            if map.get("type").and_then(Value::as_str) == Some("reasoning")
                && let Some(Value::String(text)) = map.get_mut("text")
            {
                let characters = text.chars().count();
                *text = reasoning_placeholder(characters);
            }
            for item in map.values_mut() {
                redact_value(item, secrets, depth + 1)?;
            }
        }
        Value::Array(items) => {
            for item in items.iter_mut() {
                redact_value(item, secrets, depth + 1)?;
            }
        }
        Value::String(text) => {
            for secret in secrets {
                if !secret.is_empty() && text.contains(secret.as_str()) {
                    *text = text.replace(secret.as_str(), SECRET_PLACEHOLDER);
                }
            }
        }
        _ => {}
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn read_lines(path: &Path) -> Vec<Value> {
        std::fs::read_to_string(path)
            .expect("读监控文件")
            .lines()
            .map(|line| serde_json::from_str(line).expect("监控行是 JSON"))
            .collect()
    }

    fn file_sink(path: &Path) -> FileSink {
        FileSink {
            file: OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .expect("打开测试文件"),
        }
    }

    struct FailingSink {
        attempts: Arc<AtomicUsize>,
    }

    impl LineSink for FailingSink {
        fn write_line(&mut self, _line: &str) -> std::io::Result<()> {
            self.attempts.fetch_add(1, Ordering::SeqCst);
            Err(std::io::Error::other("磁盘满了"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn record_shape_file_location_and_shutdown() {
        let dir = tempfile::tempdir().expect("临时目录");
        let monitor = Monitor::open(dir.path()).expect("打开监控");
        let path = monitor.path();
        assert!(
            path.starts_with(dir.path().join("monitor")),
            "文件在 <数据目录>/monitor 下"
        );
        let name = path.file_name().unwrap().to_string_lossy().to_owned();
        assert!(name.ends_with(".jsonl"), "文件是 jsonl：{name}");
        assert_eq!(&name[10..11], "-", "文件名以本地日期开头：{name}");
        assert!(
            name.contains(&format!("-{}-", std::process::id())),
            "文件名带 pid：{name}"
        );

        let mut attributes = Map::new();
        attributes.insert("session.id".to_owned(), json!("s1"));
        attributes.insert("event.type".to_owned(), json!("turn/start"));
        let mut record = Record::new(
            Channel::Ledger,
            Severity::Info,
            attributes,
            json!({"turn": 1}),
        );
        record.source_event = Some(SourceEvent {
            session_id: "s1".to_owned(),
            event: json!({"type": "turn/start", "seq": 1, "time": 2}),
        });
        assert!(monitor.record(record));
        assert!(monitor.record(Record::ops(
            "api-call",
            Severity::Warn,
            json!({"method": "send"})
        )));
        for index in 0..5 {
            assert!(monitor.record(Record::ops(
                "stream-open",
                Severity::Info,
                json!({"index": index})
            )));
        }
        monitor.shutdown();

        let lines = read_lines(&path);
        assert_eq!(lines.len(), 8, "2 条 + 5 条 + shutdown");
        let first = &lines[0];
        assert_eq!(first["channel"], "ledger");
        assert!(first["time"].as_u64().unwrap() > 0);
        assert_eq!(first["severity"], "info");
        assert_eq!(first["attributes"]["session.id"], "s1");
        assert_eq!(first["sourceEvent"]["sessionId"], "s1");
        assert_eq!(first["sourceEvent"]["event"]["type"], "turn/start");
        assert_eq!(lines[1]["channel"], "ops");
        assert_eq!(lines[1]["attributes"]["telemetry.op"], "api-call");
        assert_eq!(lines[1]["severity"], "warn");
        for (index, line) in lines.iter().enumerate().take(7).skip(2) {
            assert_eq!(line["body"]["index"], index - 2, "记录顺序保持");
        }
        assert_eq!(
            lines[7]["attributes"]["telemetry.op"], "shutdown",
            "退出写 shutdown"
        );
    }

    #[test]
    fn gap_records_dropped_count_before_next_record() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("monitor.jsonl");
        let mut sink = file_sink(&path);
        let dropped = AtomicU64::new(3);
        let gap = pending_gap(&dropped).expect("gap");
        write_record(&mut sink, &gap).expect("写 gap");
        write_record(
            &mut sink,
            &Record::ops("stream-open", Severity::Info, json!({"ok": true})),
        )
        .expect("写下一条");
        sink.flush().expect("flush");
        let lines = read_lines(&path);
        assert_eq!(lines.len(), 2, "gap 在下一条之前先写");
        assert_eq!(lines[0]["attributes"]["telemetry.op"], "gap");
        assert_eq!(lines[0]["severity"], "warn");
        assert_eq!(lines[0]["body"]["dropped"], 3);
        assert_eq!(lines[1]["attributes"]["telemetry.op"], "stream-open");
        assert_eq!(dropped.load(Ordering::SeqCst), 0, "gap 写完后计数清零");
        assert_eq!(lines.len() - 1 + 3, 4);
    }

    #[test]
    fn write_failure_stops_writer_after_one_attempt() {
        let (tx, rx) = sync_channel(8);
        tx.send(Message::Record(Record::ops(
            "process-start",
            Severity::Info,
            json!({}),
        )))
        .unwrap();
        tx.send(Message::Record(Record::ops(
            "shutdown",
            Severity::Info,
            json!({}),
        )))
        .unwrap();
        let attempts = Arc::new(AtomicUsize::new(0));
        let sink = FailingSink {
            attempts: Arc::clone(&attempts),
        };
        let handle = std::thread::spawn(move || {
            run_writer(
                Box::new(sink),
                rx,
                Arc::new(AtomicU64::new(0)),
                Redactor::new(Vec::new()),
            );
        });
        handle.join().expect("写线程应停下而不是 panic");
        assert_eq!(attempts.load(Ordering::SeqCst), 1, "写失败后不再尝试第二条");
    }

    struct FixedClock {
        ms: AtomicU64,
        date: Mutex<String>,
    }

    impl FixedClock {
        fn new(ms: u64, date: &str) -> Self {
            Self {
                ms: AtomicU64::new(ms),
                date: Mutex::new(date.to_owned()),
            }
        }

        fn set(&self, ms: u64, date: &str) {
            self.ms.store(ms, Ordering::SeqCst);
            *self.date.lock().expect("日期锁") = date.to_owned();
        }
    }

    impl Clock for FixedClock {
        fn now_ms(&self) -> u64 {
            self.ms.load(Ordering::SeqCst)
        }

        fn local_date(&self) -> String {
            self.date.lock().expect("日期锁").clone()
        }
    }

    fn wait_until(mut check: impl FnMut() -> bool) {
        for _ in 0..200 {
            if check() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("等压缩超时");
    }

    #[test]
    fn midnight_rotation_writes_new_file_and_compresses_old_one() {
        let dir = tempfile::tempdir().expect("临时目录");
        let clock = Arc::new(FixedClock::new(1_000, "2026-11-30"));
        let monitor = Monitor::open_with_clock(dir.path(), 128, clock.clone()).expect("打开监控");
        assert!(monitor.record(Record::ops("before", Severity::Info, json!({}))));
        let old = monitor.path();
        wait_until(|| {
            std::fs::read_to_string(&old)
                .map(|text| text.contains("\"before\""))
                .unwrap_or(false)
        });
        clock.set(2_000, "2026-12-01");
        assert!(monitor.record(Record::ops("after", Severity::Info, json!({}))));
        wait_until(|| monitor.path() != old);
        let new = monitor.path();
        assert!(
            new.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("2026-12-01-")
        );
        let old_zst = PathBuf::from(format!("{}.zst", old.display()));
        // 压缩是先发布 .zst、再删源文件两步；只等 .zst 出现，负载下会读到两步之间，
        // 误判「源文件已删」。等完成态（.zst 在且源文件没了）再断言。
        wait_until(|| old_zst.exists() && !old.exists());
        assert!(!old.exists(), "源文件删掉");
        let bytes = std::fs::read(&new).expect("新文件");
        assert!(String::from_utf8_lossy(&bytes).contains("\"after\""));
        let raw =
            zstd::stream::decode_all(File::open(&old_zst).expect("旧压缩文件")).expect("解压");
        let text = String::from_utf8(raw).expect("utf8");
        assert!(text.contains("\"before\""), "旧文件内容：{text:?}");
        monitor.shutdown();
    }

    #[test]
    fn compression_failure_records_one_ops_error_and_leaves_source() {
        let dir = tempfile::tempdir().expect("临时目录");
        let path = dir.path().join("2026-11-30-1-1.jsonl");
        std::fs::write(&path, "{\"a\":1}\n").expect("写源文件");
        // 临时文件位置被目录占住：压缩必然失败。
        std::fs::create_dir(PathBuf::from(format!("{}.zst.tmp", path.display())))
            .expect("占位目录");
        let (tx, rx) = sync_channel(8);
        let (request_tx, request_rx) = channel();
        let handle = std::thread::spawn(move || {
            run_compressor(request_rx, tx, Redactor::new(Vec::new()));
        });
        request_tx
            .send(CompressRequest::Paths(vec![path.clone()]))
            .expect("排压缩");
        request_tx.send(CompressRequest::Stop).expect("停");
        handle.join().expect("压缩线程");
        let mut errors = 0;
        while let Ok(message) = rx.try_recv() {
            if let Message::Record(record) = message {
                assert_eq!(
                    record.attributes["telemetry.op"],
                    "aios.monitor.compress_failed"
                );
                errors += 1;
            }
        }
        assert_eq!(errors, 1, "失败只记一条 ops 错误");
        assert!(path.exists(), "源文件保留，写入不受影响");
    }
}
