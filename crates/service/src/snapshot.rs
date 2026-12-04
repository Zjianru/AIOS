//! 任务的影子 git 快照与交付差异。
//!
//! GIT_DIR 放在任务自己的 AIOS 数据目录下（data/tasks/<id>/snapshot/<root hash>.git），
//! 工作树指向任务的世界的各个根；不碰项目自己的 .git。任务开始时拍一次；交付时用
//! 一次性 index `write-tree` + `commit-tree` 把当时的工作树定成「交付提交」，按报告 id
//! 记进 manifest，并用 `refs/aios/delivery/<报告 id>` 挂住（不然它会作为不可达对象被
//! git 自动清理删掉）。那一行数字、提醒行、交付记录和浮框都拿「开始快照 vs 交付提交」比，
//! 读的时候不碰工作树，命令改的也算；没有交付提交的旧报告照旧拿开始快照和当前工作树比。
//! 被 git 忽略的文件不进快照；Office 这类文件只记「改了」（不逐行比）。

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use tasks::{ReportId, Task};

/// 一个根的影子仓库。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RootSnapshot {
    pub root: PathBuf,
    pub git_dir: PathBuf,
    pub start: String,
}

/// 一个文件的差异；Office 这类只记改了，没有行数。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileDiff {
    pub path: String,
    pub additions: i64,
    pub deletions: i64,
    pub binary: bool,
    /// 开始快照里有、现在工作树里没有（被删掉）。
    pub deleted: bool,
    /// 开始快照里就有，现在整个内容被换掉（旧的行一条不剩）。
    pub overwritten: bool,
}

/// 开始快照和当前工作树的差异汇总。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DiffSummary {
    pub files: Vec<FileDiff>,
    /// 有一个根比不出来。files 可能为空或不全；调用方不能当「没有改动」，
    /// 也不能据此出删掉/覆盖的提醒行。
    pub failure: Option<String>,
}

impl DiffSummary {
    pub fn total_additions(&self) -> i64 {
        self.files.iter().map(|file| file.additions).sum()
    }

    pub fn total_deletions(&self) -> i64 {
        self.files.iter().map(|file| file.deletions).sum()
    }

    /// 交付记录/结果卡那一行：「改了 N 个文件 +a −b」；没有改动时给 None。
    /// Office/二进制没有行数：只有这种文件时写「改了 N 个文件」，不写 +0 −0。
    pub fn changed_line(&self) -> Option<String> {
        if self.files.is_empty() {
            return None;
        }
        let additions = self.total_additions();
        let deletions = self.total_deletions();
        if additions == 0 && deletions == 0 {
            return Some(format!("改了 {} 个文件", self.files.len()));
        }
        Some(format!(
            "改了 {} 个文件 +{additions} −{deletions}",
            self.files.len()
        ))
    }

    /// 结果卡/交付记录那一行：比不出来时先写「改动没比出来」；没有快照写「没有记录到改动的快照」。
    /// 这两句不能互相顶替：前者是出错，后者是没拍过。
    pub fn delivery_line(&self, has_start_snapshot: bool) -> String {
        if self.failure.is_some() {
            return "改动没比出来".to_owned();
        }
        if let Some(line) = self.changed_line() {
            return line;
        }
        if has_start_snapshot {
            "没有改动".to_owned()
        } else {
            "没有记录到改动的快照".to_owned()
        }
    }

    /// 结果卡提醒行的来源：开始快照里就有的文件被删掉、或整个内容被换掉。
    /// 新建、追加、局部修改都不算。比不出来时不知道删没删，返回空。
    pub fn removed_or_overwritten(&self) -> Vec<&FileDiff> {
        if self.failure.is_some() {
            return Vec::new();
        }
        self.files
            .iter()
            .filter(|file| file.deleted || file.overwritten)
            .collect()
    }
}

/// Office 这类二进制文件：只记改了，不比内容/行数。
fn office_like(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|ext| ext.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "docx" | "xlsx" | "pptx" | "pdf" | "odt" | "ods" | "odp" | "pages" | "numbers" | "key"
        )
    )
}

/// 需要工作树的 git（拍快照、比开始快照和当前工作树）。
fn git_command(git_dir: &Path, root: &Path) -> Command {
    let mut command = git_dir_command(git_dir);
    command.current_dir(root).env("GIT_WORK_TREE", root);
    command
}

/// 不需要工作树的 git（交付提交之间的 diff / `show`）：工作树临时不在也读得出来。
fn git_dir_command(git_dir: &Path) -> Command {
    let mut command = Command::new("git");
    // 中文/空格文件名原样输出，不按 core.quotePath 包成 "\346..."；
    // 交付差异的路径要和实际路径逐字对得上（Office 预览按扩展名认文件）。
    command.args(["-c", "core.quotePath=false"]);
    command
        .current_dir(git_dir)
        .env("GIT_DIR", git_dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "AIOS")
        .env("GIT_AUTHOR_EMAIL", "aios@localhost")
        .env("GIT_COMMITTER_NAME", "AIOS")
        .env("GIT_COMMITTER_EMAIL", "aios@localhost");
    command
}

/// 把根目录整个加进临时索引；世界里正被删/换的临时文件不让整次快照作废。
/// 失败再试一次（写者删文件的那一拍过去就好了）；两次都失败才算真失败。
fn add_all(git_dir: &Path, root: &Path, index: &Path) -> Result<(), String> {
    let mut last = String::new();
    for attempt in 0..2 {
        let mut add = git_command(git_dir, root);
        add.env("GIT_INDEX_FILE", index)
            .args(["add", "-A", "--ignore-errors", "--", "."]);
        match run(&mut add) {
            Ok(_) => return Ok(()),
            Err(error) => last = error,
        }
        if attempt == 0 {
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
    Err(last)
}

fn run(command: &mut Command) -> Result<String, String> {
    let output = command.output().map_err(|error| error.to_string())?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

/// 世界的各个根：写任务 = cwd + 写集目录 + Office 第二个根；只读任务没有根（没有快照）。
///
/// 写集可能只是一个文件（"target.py"）；文件由它所在的 cwd 覆盖，不单独当快照根，
/// 否则 git 的 current_dir 会落在文件上。同一个目录只拍一次（写集常常就是 cwd）。
pub fn roots(data_dir: &Path, task: &Task) -> Vec<PathBuf> {
    let Some(scope) = task.effective_write_scope() else {
        return Vec::new();
    };
    let mut roots = vec![task.effective_cwd().to_path_buf()];
    if scope.is_dir() && !same_root(&roots[0], &scope) {
        roots.push(scope);
    }
    let office = data_dir
        .join("library")
        .join("office")
        .join(task.id.as_str());
    if !roots.iter().any(|root| same_root(root, &office)) {
        roots.push(office);
    }
    roots
}

/// 两个世界根是不是同一处（存在时按 canonicalize 比，/var 与 /private/var 算同一个）。
fn same_root(left: &Path, right: &Path) -> bool {
    match (std::fs::canonicalize(left), std::fs::canonicalize(right)) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn root_hash(root: &Path) -> String {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    root.hash(&mut hasher);
    format!("{:016x}", hasher.finish())
}

/// 交付差异用的一次性 index 路径：不动快照自己的 index；同一任务并发跑也各有各的。
fn scratch_index(git_dir: &Path) -> PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    git_dir.join(format!(
        ".diff-index-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::SeqCst)
    ))
}

fn snapshot_dir(data_dir: &Path, task: &Task) -> PathBuf {
    data_dir
        .join("tasks")
        .join(task.id.as_str())
        .join("snapshot")
}

fn manifest_path(data_dir: &Path, task: &Task) -> PathBuf {
    snapshot_dir(data_dir, task).join("roots.json")
}

/// AIOS 自己的数据目录可能落在任务的世界里（任务 cwd 就是数据目录、或项目在数据目录下面）。
/// 那些文件是内核状态，不是任务的产物：快照不拍、恢复不碰，否则 git clean 会把会话日志、
/// 任务库一起删掉。用影子 git 的 info/exclude 标出来；git clean -fd 不删忽略文件。
fn write_excludes(git_dir: &Path, root: &Path, data_dir: &Path) {
    // 数据目录正好是世界的根时，按内核自己的落盘名字逐项排除；用户文件照旧进快照。
    const STATE: &[&str] = &[
        "sessions",
        "tasks.sqlite",
        "tasks.sqlite-wal",
        "tasks.sqlite-shm",
        "memory.sqlite",
        "memory.sqlite-wal",
        "memory.sqlite-shm",
        "calendar.sqlite",
        "calendar.sqlite-wal",
        "calendar.sqlite-shm",
        "monitor",
        "tasks",
        "library",
        "attachments",
        "jobs",
        "vision",
        "keyring.age",
        "keyring.lock",
        "identity.txt",
        "moved-identity.txt",
        "config.json",
        "settings.json",
        "rules",
        "rules.json",
        "packages",
        "skills",
        "skills-home",
        "agents-home",
        "user-work",
        "worktrees",
        "logs",
        "catalog",
        "spill",
        "test-home",
        "lock-ready",
    ];
    let root_c = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let data_c = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    let mut lines = Vec::new();
    if data_c == root_c {
        // 原子写用 <名>.tmp（共享）和 <名>.tmp-<pid>-<序号>（私有）落盘：写的那一刻它们在
        // 数据目录里，但不是任务的产物。从同一份 STATE 生成，免得 config/settings/rules
        // 再多留一个同类缺口。
        for name in STATE {
            lines.push(format!("/{name}"));
            lines.push(format!("/{name}.tmp"));
            lines.push(format!("/{name}.tmp-*"));
        }
    } else if let Ok(relative) = data_c.strip_prefix(&root_c) {
        // 数据目录在世界里面：整个目录都是内核状态。
        if let Some(relative) = relative.to_str().filter(|text| !text.is_empty()) {
            lines.push(format!("/{}", relative.trim_end_matches('/')));
        }
    }
    if lines.is_empty() {
        return;
    }
    let info = git_dir.join("info");
    if std::fs::create_dir_all(&info).is_err() {
        return;
    }
    drop(std::fs::write(
        info.join("exclude"),
        lines.join("\n") + "\n",
    ));
}

/// 每次写之前那一拍的记录（追加写）：轮号、时间和各根的 commit。
fn steps_path(data_dir: &Path, task: &Task) -> PathBuf {
    snapshot_dir(data_dir, task).join("steps.jsonl")
}

fn start_snapshot(root: &Path, git_dir: &Path, data_dir: Option<&Path>) -> Result<String, String> {
    if !git_dir.exists() {
        std::fs::create_dir_all(git_dir).map_err(|error| error.to_string())?;
        // --bare 与 GIT_WORK_TREE 同时给会被 git 拒；init 只给 GIT_DIR。
        let mut init = Command::new("git");
        init.env("GIT_DIR", git_dir)
            .args(["init", "--bare", "--quiet"]);
        run(&mut init)?;
    }
    if let Some(data_dir) = data_dir {
        write_excludes(git_dir, root, data_dir);
    }
    let index = git_dir.join("index");
    add_all(git_dir, root, &index)?;
    let mut commit = git_command(git_dir, root);
    commit.env("GIT_INDEX_FILE", &index).args([
        "commit",
        "--allow-empty",
        "--quiet",
        "-m",
        "task start snapshot",
    ]);
    // 没有改动的根：允许空提交，保证 start 一定是一个 commit。
    run(&mut commit)?;
    let mut rev = git_command(git_dir, root);
    rev.args(["rev-parse", "HEAD"]);
    run(&mut rev)
}

/// 任务开始：每个根拍一次快照，把 start commit 记进 manifest。
pub fn begin(data_dir: &Path, task: &Task) -> Result<Vec<RootSnapshot>, String> {
    let roots = roots(data_dir, task);
    if roots.is_empty() {
        return Ok(Vec::new());
    }
    let dir = snapshot_dir(data_dir, task);
    std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
    // Office 的第二个根通常到第一次 office_create 才出现；开始就建出来拍空快照，
    // 否则交付差异里看不到新生成的 xlsx。它在 data 目录下，由 AIOS 自己管。
    let office = data_dir
        .join("library")
        .join("office")
        .join(task.id.as_str());
    if roots.iter().any(|root| root == &office) {
        drop(std::fs::create_dir_all(&office));
    }
    let mut snapshots = Vec::new();
    for root in roots {
        if !root.exists() {
            continue;
        }
        let git_dir = dir.join(format!("{}.git", root_hash(&root)));
        let start = start_snapshot(&root, &git_dir, Some(data_dir))?;
        snapshots.push(RootSnapshot {
            root,
            git_dir,
            start,
        });
    }
    let manifest = serde_json::to_string_pretty(&serde_json::json!({
        "roots": snapshots.iter().map(|snapshot| serde_json::json!({
            "root": snapshot.root,
            "gitDir": snapshot.git_dir,
            "start": snapshot.start,
        })).collect::<Vec<_>>(),
    }))
    .map_err(|error| error.to_string())?;
    std::fs::write(manifest_path(data_dir, task), manifest).map_err(|error| error.to_string())?;
    Ok(snapshots)
}

/// 读 manifest：没有开始快照（只读任务、旧任务、快照失败）返回空。
pub fn load_manifest(data_dir: &Path, task: &Task) -> Vec<RootSnapshot> {
    let Ok(text) = std::fs::read_to_string(manifest_path(data_dir, task)) else {
        return Vec::new();
    };
    let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) else {
        return Vec::new();
    };
    value["roots"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(RootSnapshot {
                        root: PathBuf::from(row["root"].as_str()?),
                        git_dir: PathBuf::from(row["gitDir"].as_str()?),
                        start: row["start"].as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// manifest 里一份报告的交付提交：开始 commit、交付 commit、影子 git 目录。
#[derive(Debug, Clone, PartialEq, Eq)]
struct DeliveryRoot {
    root: PathBuf,
    git_dir: PathBuf,
    start: String,
    commit: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DeliveryRecord {
    roots: Vec<DeliveryRoot>,
    failure: Option<String>,
}

/// 读 manifest 里这份报告的交付提交；没有（旧报告、只读任务）返回 None。
fn load_delivery(data_dir: &Path, task: &Task, report_id: &ReportId) -> Option<DeliveryRecord> {
    let text = std::fs::read_to_string(manifest_path(data_dir, task)).ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    let entry = value.get("deliveries")?.get(report_id.as_str())?;
    let mut failure = entry
        .get("failure")
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned);
    let roots = entry.get("roots").and_then(serde_json::Value::as_array);
    if failure.is_none() && roots.is_none() {
        failure = Some(format!("报告 {report_id} 的交付提交记录不完整"));
    }
    let roots = roots
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    Some(DeliveryRoot {
                        root: PathBuf::from(row.get("root")?.as_str()?),
                        git_dir: PathBuf::from(row.get("gitDir")?.as_str()?),
                        start: row.get("start")?.as_str()?.to_owned(),
                        commit: row.get("commit")?.as_str()?.to_owned(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    Some(DeliveryRecord { roots, failure })
}

/// 把一份报告的交付提交写进 manifest（保留 roots 和别的报告）；先写临时文件再改名。
fn write_delivery(
    data_dir: &Path,
    task: &Task,
    report_id: &ReportId,
    roots: Vec<serde_json::Value>,
    failure: Option<String>,
) -> Result<(), String> {
    let path = manifest_path(data_dir, task);
    let text =
        std::fs::read_to_string(&path).map_err(|error| format!("{}：{error}", path.display()))?;
    let mut value: serde_json::Value =
        serde_json::from_str(&text).map_err(|error| format!("{}：{error}", path.display()))?;
    let object = value
        .as_object_mut()
        .ok_or_else(|| format!("{} 不是对象", path.display()))?;
    let deliveries = object
        .entry("deliveries")
        .or_insert_with(|| serde_json::json!({}));
    if !deliveries.is_object() {
        *deliveries = serde_json::json!({});
    }
    deliveries[report_id.as_str()] = serde_json::json!({
        "roots": roots,
        "failure": failure,
    });
    let text = serde_json::to_string_pretty(&value).map_err(|error| error.to_string())?;
    // report 和 relay 可能同时第一次拍同一份报告：临时文件不能同名，否则并发写会
    // 把 manifest 写坏；换个唯一名字再 rename，最后完整落盘的那份说了算。
    static TMP: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let tmp = path.with_file_name(format!(
        "roots.json.{}.{}.tmp",
        std::process::id(),
        TMP.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
    ));
    std::fs::write(&tmp, text).map_err(|error| format!("{}：{error}", tmp.display()))?;
    std::fs::rename(&tmp, &path).map_err(|error| format!("{}：{error}", path.display()))
}

/// 交付时把当时的工作树定成一份：一次性 index write-tree，再挂到开始 commit 上
/// commit-tree 成交付提交。同一报告只定一次（relay 重试读到已有记录就跳过）。
pub fn capture_delivery(data_dir: &Path, task: &Task, report_id: &ReportId) -> Result<(), String> {
    let snapshots = load_manifest(data_dir, task);
    if snapshots.is_empty() {
        return Ok(());
    }
    if load_delivery(data_dir, task, report_id).is_some() {
        return Ok(());
    }
    let mut roots = Vec::new();
    let mut failure: Option<String> = None;
    for snapshot in &snapshots {
        if !snapshot.root.exists() || !snapshot.git_dir.exists() {
            failure.get_or_insert_with(|| {
                format!(
                    "{} 的快照或工作树不在了，交付提交没定下来",
                    snapshot.root.display()
                )
            });
            continue;
        }
        match delivery_commit(snapshot, report_id) {
            Ok(commit) => roots.push(serde_json::json!({
                "root": snapshot.root,
                "gitDir": snapshot.git_dir,
                "start": snapshot.start,
                "commit": commit,
            })),
            Err(error) => {
                failure.get_or_insert(error);
            }
        }
    }
    write_delivery(data_dir, task, report_id, roots, failure)
}

/// 一个根的交付提交：当前工作树 → 一次性 index → tree → 以开始 commit 为父的 commit，
/// 再用 refs/aios/delivery/<报告 id> 把它挂住。
fn delivery_commit(snapshot: &RootSnapshot, report_id: &ReportId) -> Result<String, String> {
    let index = scratch_index(&snapshot.git_dir);
    drop(std::fs::remove_file(&index));
    let commit = (|| -> Result<String, String> {
        add_all(&snapshot.git_dir, &snapshot.root, &index)?;
        let mut tree = git_command(&snapshot.git_dir, &snapshot.root);
        tree.env("GIT_INDEX_FILE", &index).args(["write-tree"]);
        let tree_id = run(&mut tree)?;
        let mut commit = git_dir_command(&snapshot.git_dir);
        commit.args([
            "commit-tree",
            &tree_id,
            "-p",
            &snapshot.start,
            "-m",
            &format!("task delivery {report_id}"),
        ]);
        let commit = run(&mut commit)?;
        // 交付提交的父是开始快照，不在 HEAD 链上：没有引用就是不可达对象，git 的
        // 自动清理会把两周前的它删掉，旧卡浮框就变成「改动没比出来」。按报告 id
        // 挂一条 ref，读侧照旧只认 manifest；这条 ref 只为让交付提交活下来。
        let mut reference = git_dir_command(&snapshot.git_dir);
        reference.args([
            "update-ref",
            &format!("refs/aios/delivery/{report_id}"),
            &commit,
        ]);
        run(&mut reference)?;
        Ok(commit)
    })();
    drop(std::fs::remove_file(&index));
    commit
}

/// 开始那一版有几行；读不到就返回 None（不猜）。只读影子 git，不碰工作树。
fn start_line_count(git_dir: &Path, start: &str, path: &Path) -> Option<i64> {
    let spec = format!("{start}:{}", path.to_string_lossy());
    let mut command = git_dir_command(git_dir);
    command.args(["show", &spec]);
    let output = command.output().ok()?;
    if !output.status.success() {
        return None;
    }
    if output.stdout.is_empty() {
        return Some(0);
    }
    let lines = output.stdout.split(|byte| *byte == b'\n').count();
    Some(if output.stdout.ends_with(b"\n") {
        lines.saturating_sub(1) as i64
    } else {
        lines as i64
    })
}

/// 交付差异（D197 ④、D181）：开始快照 vs 这份报告的交付提交；没有交付提交的旧报告
/// 照旧拿开始快照和当前工作树比。with_patch 只决定要不要逐行差异（浮框）；
/// 数字和提醒行永远是同一遍 name-status/numstat。有交付提交时只读影子 git。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DeliveryDiff {
    pub summary: DiffSummary,
    /// with_patch 时为浮框要的逐文件差异；否则 None。
    pub view: Option<crate::protocol::TaskDeliveryDiff>,
}

/// 这份报告在影子仓库里有没有交付提交的引用。ref 在而 manifest 里没有记录，
/// 说明记录没写进去；不能拿当前工作树冒充交付时的样子。
fn delivery_ref_exists(snapshot: &RootSnapshot, report_id: &ReportId) -> bool {
    if !snapshot.git_dir.exists() {
        return false;
    }
    let mut command = git_dir_command(&snapshot.git_dir);
    command.args([
        "rev-parse",
        "--verify",
        "--quiet",
        &format!("refs/aios/delivery/{report_id}"),
    ]);
    command.output().is_ok_and(|output| output.status.success())
}

pub fn delivery_diff(
    data_dir: &Path,
    task: &Task,
    report_id: Option<&ReportId>,
    with_patch: bool,
) -> DeliveryDiff {
    let mut summary = DiffSummary::default();
    let mut view_files = Vec::new();
    let delivery = report_id.and_then(|id| load_delivery(data_dir, task, id));
    if let Some(record) = delivery {
        if let Some(failure) = record.failure {
            summary.failure = Some(failure);
        } else {
            for root in &record.roots {
                if !root.git_dir.exists() {
                    summary.failure = Some(format!(
                        "{} 的影子快照不在了，比不出来",
                        root.root.display()
                    ));
                    continue;
                }
                match compare_root_at_commit(root, with_patch) {
                    Ok(diff) => {
                        summary.files.extend(diff.files);
                        view_files.extend(diff.view_files);
                    }
                    Err(error) => summary.failure = Some(error),
                }
            }
        }
    } else if let Some(report_id) = report_id
        && load_manifest(data_dir, task)
            .iter()
            .any(|snapshot| delivery_ref_exists(snapshot, report_id))
    {
        // 交付提交的引用在、manifest 里却没有这份报告的记录：记录没写进去（或写到
        // 一半进程停了）。这时没有交付提交可读，不能拿当前工作树冒充交付时的样子。
        summary.failure = Some(format!("报告 {report_id} 的交付记录没写进去，比不出来"));
    } else {
        // 旧报告没有交付提交：照旧拿开始快照和当前工作树比（读的时候碰工作树）。
        for snapshot in load_manifest(data_dir, task) {
            if !snapshot.root.exists() || !snapshot.git_dir.exists() {
                summary.failure = Some(format!(
                    "{} 的快照或工作树不在了，比不出来",
                    snapshot.root.display()
                ));
                continue;
            }
            match compare_root_worktree(&snapshot, with_patch) {
                Ok(diff) => {
                    summary.files.extend(diff.files);
                    view_files.extend(diff.view_files);
                }
                Err(error) => summary.failure = Some(error),
            }
        }
    }
    if summary.failure.is_some() {
        summary.files.clear();
        view_files.clear();
    }
    summary
        .files
        .sort_by(|left, right| left.path.cmp(&right.path));
    view_files.sort_by(|left, right| left.path.cmp(&right.path));
    let view = with_patch.then(|| crate::protocol::TaskDeliveryDiff {
        files: view_files,
        failure: summary.failure.clone(),
    });
    DeliveryDiff { summary, view }
}

struct RootDiff {
    files: Vec<FileDiff>,
    view_files: Vec<crate::protocol::TaskDeliveryDiffFile>,
}

/// 一个根的交付提交对比：两份 commit 之间，不读工作树，也不建 index。
fn compare_root_at_commit(root: &DeliveryRoot, with_patch: bool) -> Result<RootDiff, String> {
    // name-status 判「开始快照里有没有」；numstat 给 +/−。
    let mut statuses = git_dir_command(&root.git_dir);
    statuses.args([
        "diff",
        "--name-status",
        "--no-renames",
        &root.start,
        &root.commit,
        "--",
    ]);
    let status_text = run(&mut statuses)?;
    let mut command = git_dir_command(&root.git_dir);
    command.args(["diff", "--numstat", &root.start, &root.commit, "--"]);
    let output = run(&mut command)?;
    let patch = if with_patch {
        let mut command = git_dir_command(&root.git_dir);
        command.args([
            "diff",
            "--no-color",
            "--no-ext-diff",
            "--no-renames",
            "--unified=3",
            &root.start,
            &root.commit,
            "--",
        ]);
        Some(run(&mut command)?)
    } else {
        None
    };
    Ok(root_diff(
        &root.git_dir,
        &root.start,
        &status_text,
        &output,
        patch.as_deref(),
        with_patch,
    ))
}

/// 一个根的开始快照 vs 当前工作树（旧报告照旧现算）。
///
/// 直接 git diff <commit> 只看 index 里认识的路径：任务新建的文件（没 add 过）不会出现。
/// 这里用一份一次性的 index 把当前工作树 add 进来，再和开始 commit 比——新建、删掉、
/// 命令改的都在；用完删掉这份 index，不动快照自己的 index（恢复还要用它）。
fn compare_root_worktree(snapshot: &RootSnapshot, with_patch: bool) -> Result<RootDiff, String> {
    let index = scratch_index(&snapshot.git_dir);
    drop(std::fs::remove_file(&index));
    let compared = (|| -> Result<(String, String, Option<String>), String> {
        add_all(&snapshot.git_dir, &snapshot.root, &index)?;
        let mut statuses = git_command(&snapshot.git_dir, &snapshot.root);
        statuses.env("GIT_INDEX_FILE", &index).args([
            "diff",
            "--cached",
            "--name-status",
            "--no-renames",
            &snapshot.start,
            "--",
        ]);
        let status_text = run(&mut statuses)?;
        let mut command = git_command(&snapshot.git_dir, &snapshot.root);
        command.env("GIT_INDEX_FILE", &index).args([
            "diff",
            "--cached",
            "--numstat",
            &snapshot.start,
            "--",
        ]);
        let output = run(&mut command)?;
        let patch = if with_patch {
            let mut command = git_command(&snapshot.git_dir, &snapshot.root);
            command.env("GIT_INDEX_FILE", &index).args([
                "diff",
                "--cached",
                "--no-color",
                "--no-ext-diff",
                "--no-renames",
                "--unified=3",
                &snapshot.start,
                "--",
            ]);
            Some(run(&mut command)?)
        } else {
            None
        };
        Ok((status_text, output, patch))
    })();
    drop(std::fs::remove_file(&index));
    let (status_text, output, patch) = compared?;
    Ok(root_diff(
        &snapshot.git_dir,
        &snapshot.start,
        &status_text,
        &output,
        patch.as_deref(),
        with_patch,
    ))
}

/// 两份 commit 或开始快照 vs 工作树共用的解析：每个文件一行，Office 只标改了。
fn root_diff(
    git_dir: &Path,
    start: &str,
    status_text: &str,
    output: &str,
    patch: Option<&str>,
    with_patch: bool,
) -> RootDiff {
    let mut status_by_path = std::collections::HashMap::new();
    for line in status_text.lines() {
        let mut parts = line.split('\t');
        if let (Some(status), Some(path)) = (parts.next(), parts.next()) {
            status_by_path.insert(path.to_owned(), status.chars().next().unwrap_or('M'));
        }
    }
    let mut patches = patch.map(parse_patch).unwrap_or_default();
    let mut root = RootDiff {
        files: Vec::new(),
        view_files: Vec::new(),
    };
    for line in output.lines() {
        let mut parts = line.split('\t');
        let Some(additions) = parts.next() else {
            continue;
        };
        let Some(deletions) = parts.next() else {
            continue;
        };
        let Some(path) = parts.next() else { continue };
        let path = Path::new(path);
        let binary = additions == "-" || deletions == "-";
        let office = office_like(path);
        let status = status_by_path
            .get(path.to_string_lossy().as_ref())
            .copied()
            .unwrap_or('M');
        let lines_deleted = if binary || office {
            0
        } else {
            deletions.parse::<i64>().unwrap_or(0)
        };
        // 整个覆盖：开始那一版有几行，这次就删掉几行，且内容有增。
        let overwritten = status == 'M'
            && !binary
            && !office
            && lines_deleted > 0
            && additions != "0"
            && start_line_count(git_dir, start, path) == Some(lines_deleted);
        let file = FileDiff {
            path: path.to_string_lossy().into_owned(),
            additions: if binary || office {
                0
            } else {
                additions.parse().unwrap_or(0)
            },
            deletions: lines_deleted,
            binary: binary || office,
            deleted: status == 'D',
            overwritten,
        };
        if with_patch {
            let lines = if file.binary {
                Vec::new()
            } else {
                patches.remove(&file.path).unwrap_or_default()
            };
            root.view_files.push(crate::protocol::TaskDeliveryDiffFile {
                path: file.path.clone(),
                is_new: status == 'A',
                deleted: file.deleted,
                binary: file.binary,
                added: file.additions,
                removed: file.deletions,
                lines,
            });
        }
        root.files.push(file);
    }
    root
}

/// 把统一 diff 拆成每个文件的逐行差异；只给浮框画，不参与 +/− 和提醒行判断。
fn parse_patch(
    text: &str,
) -> std::collections::HashMap<String, Vec<crate::protocol::TaskDeliveryDiffLine>> {
    let mut files: std::collections::HashMap<String, Vec<crate::protocol::TaskDeliveryDiffLine>> =
        std::collections::HashMap::new();
    let mut current: Option<String> = None;
    let mut old_path: Option<String> = None;
    let mut old_line = 0i64;
    let mut new_line = 0i64;
    for raw in text.split('\n') {
        if raw.starts_with("diff --git ") {
            current = None;
            old_path = None;
            continue;
        }
        if let Some(rest) = raw.strip_prefix("--- ") {
            old_path = (rest != "/dev/null").then(|| patch_path(rest));
            continue;
        }
        if let Some(rest) = raw.strip_prefix("+++ ") {
            let path = if rest == "/dev/null" {
                old_path.clone()
            } else {
                Some(patch_path(rest))
            };
            if let Some(path) = path {
                files.entry(path.clone()).or_default();
                current = Some(path);
            }
            continue;
        }
        let Some(path) = current.as_ref() else {
            continue;
        };
        if raw.starts_with("@@ ") {
            if let Some((old, new)) = hunk_start(raw) {
                old_line = old;
                new_line = new;
            }
            files
                .entry(path.clone())
                .or_default()
                .push(diff_line("hunk", raw.to_owned(), None));
            continue;
        }
        if raw.starts_with('\\') {
            continue;
        }
        let Some(prefix) = raw.as_bytes().first().copied() else {
            continue;
        };
        let text = &raw[1..];
        let entry = files.entry(path.clone()).or_default();
        match prefix {
            b'+' => {
                entry.push(diff_line("add", text.to_owned(), Some(new_line)));
                new_line += 1;
            }
            b'-' => {
                entry.push(diff_line("del", text.to_owned(), Some(old_line)));
                old_line += 1;
            }
            b' ' => {
                entry.push(diff_line("ctx", text.to_owned(), Some(new_line)));
                old_line += 1;
                new_line += 1;
            }
            _ => {}
        }
    }
    files
}

fn diff_line(
    kind: &str,
    text: String,
    number: Option<i64>,
) -> crate::protocol::TaskDeliveryDiffLine {
    crate::protocol::TaskDeliveryDiffLine {
        kind: kind.to_owned(),
        text,
        number,
    }
}

fn hunk_start(header: &str) -> Option<(i64, i64)> {
    let mut parts = header.split(' ');
    parts.next()?;
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    Some((
        old.split(',').next()?.parse().ok()?,
        new.split(',').next()?.parse().ok()?,
    ))
}

fn patch_path(value: &str) -> String {
    let value = value.trim_end_matches('\t');
    let value = value
        .strip_prefix('"')
        .and_then(|inner| inner.strip_suffix('"'))
        .unwrap_or(value);
    value
        .strip_prefix("a/")
        .or_else(|| value.strip_prefix("b/"))
        .unwrap_or(value)
        .to_owned()
}

/// 写类工具/bash/后台 job 之前补拍一次，记下这一拍属于哪一轮。
/// 恢复（双 Esc）按「目标那一轮的第一拍」退回；交付差异仍以开始快照为准。
pub fn touch(data_dir: &Path, task: &Task, turn: u64) -> Result<(), String> {
    let mut roots = Vec::new();
    for snapshot in load_manifest(data_dir, task) {
        if !snapshot.root.exists() || !snapshot.git_dir.exists() {
            continue;
        }
        let commit = start_snapshot(&snapshot.root, &snapshot.git_dir, Some(data_dir))?;
        roots.push(serde_json::json!({
            "root": snapshot.root,
            "gitDir": snapshot.git_dir,
            "commit": commit,
        }));
    }
    if roots.is_empty() {
        return Ok(());
    }
    let at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or(0);
    let line = serde_json::json!({ "turn": turn, "at": at, "roots": roots }).to_string();
    let path = steps_path(data_dir, task);
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
        .map_err(|error| format!("{}：{error}", path.display()))?;
    writeln!(file, "{line}").map_err(|error| format!("{}：{error}", path.display()))
}

/// 一个根没退成的原因；部分失败照实带回给页面。
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RestoreReport {
    pub roots: usize,
    pub errors: Vec<String>,
}

/// 退到目标轮次之前：取这一轮或更晚的第一拍（第一拍的内容就是这一轮动手前的样子），
/// 把每个根 reset 回那个 commit，并清掉快照之后新加的非忽略文件；被忽略的文件不动。
pub fn restore_before_turn(
    data_dir: &Path,
    task: &Task,
    turn: u64,
) -> Result<RestoreReport, String> {
    let text = std::fs::read_to_string(steps_path(data_dir, task)).unwrap_or_default();
    let mut steps: Vec<serde_json::Value> = text
        .lines()
        .filter_map(|line| serde_json::from_str(line).ok())
        .collect();
    steps.retain(|step| {
        step["turn"]
            .as_u64()
            .is_some_and(|step_turn| step_turn >= turn)
    });
    steps.sort_by_key(|step| step["turn"].as_u64());
    let Some(step) = steps.first() else {
        return Ok(RestoreReport::default());
    };
    let mut report = RestoreReport::default();
    for root in step["roots"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let (Some(root_path), Some(git_dir), Some(commit)) = (
            root["root"].as_str(),
            root["gitDir"].as_str(),
            root["commit"].as_str(),
        ) else {
            report.errors.push("一拍里有一个根缺字段".to_owned());
            continue;
        };
        let root_path = Path::new(root_path);
        let git_dir = Path::new(git_dir);
        let index = git_dir.join("index");
        let mut reset = git_command(git_dir, root_path);
        reset
            .env("GIT_INDEX_FILE", &index)
            .args(["reset", "--hard", commit]);
        match run(&mut reset) {
            Ok(_) => report.roots += 1,
            Err(error) => {
                report
                    .errors
                    .push(format!("{}：{error}", root_path.display()));
                continue;
            }
        }
        let mut clean = git_command(git_dir, root_path);
        clean.env("GIT_INDEX_FILE", &index).args(["clean", "-fd"]);
        if let Err(error) = run(&mut clean) {
            report.errors.push(format!(
                "{} 的未跟踪文件没清掉：{error}",
                root_path.display()
            ));
        }
    }
    Ok(report)
}

/// 这个任务拍过开始快照没有（交付时区分「没有改动」和「快照没拍成」）。
pub fn has_start_snapshot(data_dir: &Path, task: &Task) -> bool {
    !load_manifest(data_dir, task).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_summary_formats_the_delivery_line_and_counts_office_as_changed_only() {
        let summary = DiffSummary {
            files: vec![
                FileDiff {
                    path: "a.txt".to_owned(),
                    additions: 2,
                    deletions: 1,
                    binary: false,
                    deleted: false,
                    overwritten: false,
                },
                FileDiff {
                    path: "book.xlsx".to_owned(),
                    additions: 0,
                    deletions: 0,
                    binary: true,
                    deleted: false,
                    overwritten: false,
                },
            ],
            ..DiffSummary::default()
        };
        assert_eq!(
            summary.changed_line().as_deref(),
            Some("改了 2 个文件 +2 −1")
        );
        assert!(office_like(Path::new("book.xlsx")));
        assert!(!office_like(Path::new("a.txt")));
        assert_eq!(
            DiffSummary {
                files: vec![FileDiff {
                    path: "水果表.xlsx".to_owned(),
                    additions: 0,
                    deletions: 0,
                    binary: true,
                    deleted: false,
                    overwritten: false,
                }],
                ..DiffSummary::default()
            }
            .changed_line()
            .as_deref(),
            Some("改了 1 个文件"),
            "Office/二进制只写改了，不写 +0 −0"
        );
        assert!(DiffSummary::default().changed_line().is_none());
    }

    #[test]
    fn restore_before_turn_brings_back_a_removed_directory_byte_for_byte() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let sub = root.path().join("sub");
        std::fs::create_dir_all(sub.join("nested")).unwrap();
        std::fs::write(sub.join("a.txt"), b"one\n").unwrap();
        std::fs::write(sub.join("nested/b.bin"), [0u8, 1, 2, 255]).unwrap();
        std::fs::write(sub.join(".gitignore"), b"ignored.txt\n").unwrap();
        std::fs::write(sub.join("ignored.txt"), b"not in snapshot\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "删了再退".to_owned(),
                    requirement: "删掉 sub 再恢复".to_owned(),
                    dod: "文件逐字节回来".to_owned(),
                    cwd: root.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("rewind-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some("sub".to_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        // 开始拍一次，这一轮动手前再拍一次。
        begin(data.path(), &task).expect("开始快照");
        touch(data.path(), &task, 1).expect("第一拍");
        std::fs::remove_dir_all(&sub).unwrap();
        let report = restore_before_turn(data.path(), &task, 1).expect("恢复");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(std::fs::read(sub.join("a.txt")).unwrap(), b"one\n");
        assert_eq!(
            std::fs::read(sub.join("nested/b.bin")).unwrap(),
            [0u8, 1, 2, 255]
        );
        assert!(
            !sub.join("ignored.txt").exists(),
            "被忽略的文件不进快照，恢复也不回来"
        );
        assert!(!root.path().join(".git").exists(), "不碰项目自己的 .git");
    }

    #[test]
    fn start_snapshot_uses_a_shadow_git_dir_and_mentions_command_edits() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(
            root.path().join("a.txt"),
            "one
",
        )
        .unwrap();
        std::fs::write(
            root.path().join(".gitignore"),
            "ignored.txt
",
        )
        .unwrap();
        let git_dir = data.path().join("shadow.git");
        let start = start_snapshot(root.path(), &git_dir, None).expect("开始快照");
        // 命令改的（echo >>）和写工具改的都从工作树差异里来。
        std::fs::write(
            root.path().join("a.txt"),
            "one
two
",
        )
        .unwrap();
        std::fs::write(
            root.path().join("ignored.txt"),
            "not tracked
",
        )
        .unwrap();
        let mut command = git_command(&git_dir, root.path());
        command.args(["diff", "--numstat", &start, "--"]);
        let diff = run(&mut command).expect("差异");
        assert!(diff.contains("a.txt"), "{diff}");
        assert!(
            !diff.contains("ignored.txt"),
            "被 git 忽略的文件不进快照：{diff}"
        );
        assert!(git_dir.exists(), "影子 git 在任务数据目录下");
        assert!(!root.path().join(".git").exists(), "不碰工作树自己的 .git");
    }

    #[test]
    fn diff_marks_files_removed_or_fully_rewritten_since_the_start_snapshot() {
        let data = tempfile::tempdir().unwrap();
        let base = tempfile::tempdir().unwrap();
        let cwd = base.path().join("cwd");
        let world = base.path().join("world");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&world).unwrap();
        std::fs::write(world.join("gone.txt"), "old\n").unwrap();
        std::fs::write(world.join("full.txt"), "one\ntwo\n").unwrap();
        std::fs::write(world.join("keep.txt"), "one\ntwo\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "提醒行".to_owned(),
                    requirement: "删、整篇覆盖、追加、新建".to_owned(),
                    dod: "只有前两样出提醒".to_owned(),
                    cwd: cwd.clone(),
                    conversation: tasks::ConversationId::new("attention-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some(world.to_string_lossy().into_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        begin(data.path(), &task).expect("开始快照");
        std::fs::remove_file(world.join("gone.txt")).unwrap();
        std::fs::write(world.join("full.txt"), "three\nfour\nfive\n").unwrap();
        std::fs::write(world.join("keep.txt"), "one\ntwo\nthree\n").unwrap();
        std::fs::write(world.join("new.txt"), "new\n").unwrap();
        let diff = delivery_diff(data.path(), &task, None, false).summary;
        let attention: Vec<&str> = diff
            .removed_or_overwritten()
            .iter()
            .map(|file| file.path.as_str())
            .collect();
        assert_eq!(attention, vec!["full.txt", "gone.txt"]);
    }

    #[test]
    fn diff_includes_a_file_created_after_the_start_snapshot() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("kept.txt"), "one\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "新建文件".to_owned(),
                    requirement: "命令新建一个文件".to_owned(),
                    dod: "差异里有它".to_owned(),
                    cwd: root.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("new-file-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    // 写集就是 cwd：只拍一次根，不重复算两遍。
                    write_scope: Some(root.path().to_string_lossy().into_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        begin(data.path(), &task).expect("开始快照");
        // 没在快照 index 里出现过的新文件也要算进交付差异（git diff <commit> 本身不会列它）。
        std::fs::write(root.path().join("created.txt"), "new\n").unwrap();
        let diff = delivery_diff(data.path(), &task, None, false).summary;
        assert_eq!(
            diff.files
                .iter()
                .map(|file| (file.path.as_str(), file.additions, file.deletions))
                .collect::<Vec<_>>(),
            vec![("created.txt", 1, 0)],
            "新文件只算一条：{diff:?}"
        );
    }

    #[test]
    fn diff_view_lists_each_changed_line_with_its_line_number() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("a.txt"), "one\ntwo\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "逐行差异".to_owned(),
                    requirement: "改 a.txt".to_owned(),
                    dod: "浮框看得到行".to_owned(),
                    cwd: root.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("diff-view-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some(root.path().to_string_lossy().into_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        begin(data.path(), &task).expect("开始快照");
        std::fs::write(root.path().join("a.txt"), "one\nchanged\n").unwrap();
        let view = delivery_diff(data.path(), &task, None, true)
            .view
            .expect("带 patch");
        assert!(view.failure.is_none(), "{view:?}");
        assert_eq!(view.files.len(), 1, "{view:?}");
        let file = &view.files[0];
        assert_eq!(
            (file.path.as_str(), file.added, file.removed),
            ("a.txt", 1, 1)
        );
        assert!(
            file.lines
                .iter()
                .any(|line| line.kind == "del" && line.text == "two" && line.number == Some(2)),
            "{:?}",
            file.lines
        );
        assert!(
            file.lines.iter().any(|line| {
                line.kind == "add" && line.text == "changed" && line.number == Some(2)
            }),
            "{:?}",
            file.lines
        );
        assert!(
            file.lines.iter().any(|line| line.kind == "hunk"),
            "浮框要看得出分块：{:?}",
            file.lines
        );
    }

    #[test]
    fn begin_with_a_file_scope_in_the_data_dir_takes_both_roots() {
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("hello.txt"), "hi\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "文件写集".to_owned(),
                    requirement: "改 hello.txt".to_owned(),
                    dod: "改了".to_owned(),
                    cwd: data.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("file-scope-data-dir"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some("hello.txt".to_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        let snapshots = begin(data.path(), &task).expect("开始快照");
        assert_eq!(snapshots.len(), 2, "{snapshots:?}");
        assert!(has_start_snapshot(data.path(), &task));
    }

    #[test]
    fn diff_paths_keep_non_ascii_names_verbatim() {
        let data = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "中文文件名".to_owned(),
                    requirement: "生成水果表".to_owned(),
                    dod: "差异里路径原样".to_owned(),
                    cwd: root.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("unicode-path-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some(root.path().to_string_lossy().into_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        begin(data.path(), &task).expect("开始快照");
        std::fs::write(root.path().join("水果表.xlsx"), b"xlsx").unwrap();
        let diff = delivery_diff(data.path(), &task, None, false).summary;
        assert_eq!(
            diff.files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            vec!["水果表.xlsx"],
            "中文路径不包引号/转义：{diff:?}"
        );
    }

    #[test]
    fn restore_never_touches_the_aios_data_dir_inside_the_world() {
        // 任务世界正好是整个 AIOS 数据目录：会话日志、任务库不能被快照/恢复当成任务产物。
        let data = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(data.path().join("sessions")).unwrap();
        std::fs::write(data.path().join("sessions/root.jsonl"), "session\n").unwrap();
        std::fs::write(data.path().join("tasks.sqlite"), "db").unwrap();
        std::fs::write(data.path().join("hello.txt"), "one\n").unwrap();
        std::fs::write(data.path().join("gone.txt"), "gone\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "世界就是数据目录".to_owned(),
                    requirement: "恢复别删会话".to_owned(),
                    dod: "会话还在".to_owned(),
                    cwd: data.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("data-dir-world-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some(data.path().to_string_lossy().into_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        begin(data.path(), &task).expect("开始快照");
        touch(data.path(), &task, 1).expect("这一拍");
        // 任务删用户文件、新建文件；同时内核自己在写会话日志。
        std::fs::remove_file(data.path().join("hello.txt")).unwrap();
        std::fs::remove_file(data.path().join("gone.txt")).unwrap();
        std::fs::write(data.path().join("created.txt"), "new\n").unwrap();
        std::fs::write(data.path().join("sessions/root.jsonl"), "session\nmore\n").unwrap();
        let report = restore_before_turn(data.path(), &task, 1).expect("恢复");
        assert!(report.errors.is_empty(), "{:?}", report.errors);
        assert_eq!(
            std::fs::read(data.path().join("hello.txt")).unwrap(),
            b"one\n"
        );
        assert_eq!(
            std::fs::read(data.path().join("gone.txt")).unwrap(),
            b"gone\n"
        );
        assert!(
            !data.path().join("created.txt").exists(),
            "任务新建的文件照样清掉"
        );
        assert_eq!(
            std::fs::read_to_string(data.path().join("sessions/root.jsonl")).unwrap(),
            "session\nmore\n",
            "内核自己的会话日志不被恢复改写/删掉"
        );
        assert_eq!(
            std::fs::read(data.path().join("tasks.sqlite")).unwrap(),
            b"db",
            "任务库不被恢复碰"
        );
    }

    #[test]
    fn snapshot_leaves_kernel_atomic_write_temp_names_out_of_the_data_dir_world() {
        // 数据目录就是世界的根：内核原子写留下的 <名>.tmp 与 <名>.tmp-<pid>-<seq>
        // 不是任务产物；用户自己的同名前缀文件照旧进快照。
        let data = tempfile::tempdir().unwrap();
        std::fs::write(data.path().join("keyring.age.tmp-1-0"), "secret\n").unwrap();
        std::fs::write(data.path().join("settings.json.tmp"), "{}\n").unwrap();
        std::fs::write(data.path().join("notes.tmp"), "mine\n").unwrap();
        let store = tasks::Store::open(data.path().join("tasks.db")).unwrap();
        let task = store
            .create_task_with(
                tasks::NewTask {
                    title: "临时名不进快照".to_owned(),
                    requirement: "原子写的临时名不是任务产物".to_owned(),
                    dod: "差异里只有 notes.tmp".to_owned(),
                    cwd: data.path().to_path_buf(),
                    conversation: tasks::ConversationId::new("atomic-temp-test"),
                    model: tasks::ModelChoice {
                        connection: "deepseek".to_owned(),
                        model: "deepseek-flash".to_owned(),
                        effort_wanted: "high".to_owned(),
                    },
                    tools: Vec::new(),
                    authorized: None,
                    quote: None,
                    quote_source: None,
                    kind_note: None,
                    project_id: None,
                    cwd_source: None,
                    flow: None,
                },
                tasks::TaskPolicy {
                    write_scope: Some(data.path().to_string_lossy().into_owned()),
                    worktree: false,
                    bash: true,
                },
                1_700_000_000_000,
            )
            .unwrap();
        begin(data.path(), &task).expect("开始快照");
        // 原子写的收尾：临时名被 rename 掉；用户的 notes.tmp 照旧算任务的改动。
        std::fs::remove_file(data.path().join("keyring.age.tmp-1-0")).unwrap();
        std::fs::remove_file(data.path().join("settings.json.tmp")).unwrap();
        std::fs::write(data.path().join("notes.tmp"), "mine\nmore\n").unwrap();
        let diff = delivery_diff(data.path(), &task, None, false).summary;
        assert_eq!(
            diff.files
                .iter()
                .map(|file| file.path.as_str())
                .collect::<Vec<_>>(),
            vec!["notes.tmp"],
            "内核原子写的临时名不算任务改动：{diff:?}"
        );
    }
}
