//! macOS 实现：kqueue 事件线程 + p_puniqueid 定点扫表 + 按 uniqueid 核对后收进程。

use std::collections::HashSet;
use std::os::raw::c_int;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// 一个被跟踪的进程（pid + 命令，交付事实用）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackedProcess {
    pub pid: u32,
    pub command: String,
}

/// 一次收进程的结果：杀掉的、没杀掉的。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ReapReport {
    pub killed: Vec<TrackedProcess>,
    pub leftovers: Vec<TrackedProcess>,
}

/// 跟踪一个进程组根的后代；根退出后仍继续跟踪已经记到的后代。
pub struct Tracker {
    inner: Arc<Inner>,
}

struct Inner {
    kq: c_int,
    state: Mutex<State>,
    stopping: AtomicBool,
}

struct State {
    /// 见过的 uniqueid（包括已死的中间进程）：扫表靠它把后代链接起来。
    seen: HashSet<u64>,
    /// 还活着、要收的后代（根活着时也在里面）。
    tracked: Vec<Tracked>,
    root: c_int,
    root_gone: bool,
    /// 根退出后补扫一次，保证刚 fork 出来的后代也被记到。
    scan_after_root_exit: bool,
    finished: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Tracked {
    pid: c_int,
    uid: u64,
}

impl Tracker {
    /// 给进程组的根挂跟踪。读不到根的 uniqueid（已经退出）返回 None。
    pub fn begin(root: u32) -> Option<Tracker> {
        let root = c_int::try_from(root).ok()?;
        let info = sys::uniq(root)?;
        let kq = sys::create_kqueue()?;
        sys::watch(kq, root);
        let inner = Arc::new(Inner {
            kq,
            state: Mutex::new(State {
                seen: HashSet::from([info.uniqueid]),
                tracked: vec![Tracked {
                    pid: root,
                    uid: info.uniqueid,
                }],
                root,
                root_gone: false,
                scan_after_root_exit: false,
                finished: false,
            }),
            stopping: AtomicBool::new(false),
        });
        {
            let mut state = inner.state.lock().expect("procwatch 状态锁被毒化");
            state.scan(kq);
        }
        let running = Arc::clone(&inner);
        std::thread::Builder::new()
            .name("procwatch".to_owned())
            .spawn(move || run(running))
            .ok()?;
        Some(Tracker { inner })
    }

    /// 冻结、扫表、按 uniqueid 核对、SIGKILL；返回杀掉的和没杀掉的。
    ///
    /// 只在任务结束/停下时调；还在跑的后台任务不能调，否则会连它的进程一起收。
    pub fn reap(&self) -> ReapReport {
        self.inner.reap()
    }

    /// 没有要跟踪的进程了（可以清理）。
    pub fn is_finished(&self) -> bool {
        self.inner
            .state
            .lock()
            .expect("procwatch 状态锁被毒化")
            .finished
    }
}

impl Drop for Tracker {
    fn drop(&mut self) {
        let _ = self.inner.reap();
        self.inner.stopping.store(true, Ordering::SeqCst);
        // 事件线程在 200ms 内看到停止、关掉 kqueue 后退出；这里不 join，不挡收尾。
    }
}

impl Inner {
    fn reap(&self) -> ReapReport {
        let mut state = self.state.lock().expect("procwatch 状态锁被毒化");
        if state.tracked.is_empty() {
            state.finished = true;
            self.stopping.store(true, Ordering::SeqCst);
            return ReapReport::default();
        }
        let mut frozen: HashSet<c_int> = HashSet::new();
        // 冻结 → 扫表 → 再冻结，直到没有新后代：冻结的进程不能再 fork，集合闭合。
        loop {
            let current = state.tracked.clone();
            for tracked in current {
                if frozen.contains(&tracked.pid) {
                    continue;
                }
                if !sys::uid_matches(tracked.pid, tracked.uid) {
                    state.remove(tracked.pid);
                    continue;
                }
                if sys::signal(tracked.pid, sys::SIGSTOP) {
                    // 冻结后再核一次；不一致说明 pid 在两步之间被复用，放行，不误杀。
                    if sys::uid_matches(tracked.pid, tracked.uid) {
                        frozen.insert(tracked.pid);
                    } else {
                        sys::signal(tracked.pid, sys::SIGCONT);
                        state.remove(tracked.pid);
                    }
                } else {
                    state.remove(tracked.pid);
                }
            }
            let before = state.tracked.len();
            state.scan(self.kq);
            state.drop_dead();
            if state.tracked.len() == before {
                break;
            }
        }

        let mut killed = Vec::new();
        let mut leftovers = Vec::new();
        for tracked in state.tracked.clone() {
            let command = sys::command(tracked.pid);
            if !sys::uid_matches(tracked.pid, tracked.uid) {
                // 已经退出，或 pid 被复用：不是我们的进程，不碰。
                continue;
            }
            if sys::signal(tracked.pid, sys::SIGKILL) {
                killed.push(TrackedProcess {
                    pid: tracked.pid as u32,
                    command,
                });
            } else {
                leftovers.push(TrackedProcess {
                    pid: tracked.pid as u32,
                    command,
                });
            }
        }
        // SIGKILL 之后等身份消失；还认得出来的才算没收掉。
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            let alive: Vec<Tracked> = state
                .tracked
                .iter()
                .copied()
                .filter(|tracked| sys::uid_matches(tracked.pid, tracked.uid))
                .collect();
            if alive.is_empty() {
                break;
            }
            if Instant::now() >= deadline {
                for tracked in alive {
                    let process = TrackedProcess {
                        pid: tracked.pid as u32,
                        command: sys::command(tracked.pid),
                    };
                    if !leftovers.iter().any(|left| left.pid == process.pid) {
                        leftovers.push(process);
                    }
                }
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        state.tracked.clear();
        state.finished = true;
        self.stopping.store(true, Ordering::SeqCst);
        ReapReport { killed, leftovers }
    }
}

impl State {
    /// 定点扫表：先把跟踪中进程的直接孩子收进来，再全表找 p_puniqueid 在 seen 里的。
    fn scan(&mut self, kq: c_int) {
        if self.seen.is_empty() {
            return;
        }
        let tracked: Vec<c_int> = self.tracked.iter().map(|tracked| tracked.pid).collect();
        for pid in tracked {
            for child in sys::child_pids(pid) {
                self.add_if_new(child, kq);
            }
        }
        loop {
            let mut grew = false;
            for pid in sys::all_pids() {
                if self.add_if_new(pid, kq) {
                    grew = true;
                }
            }
            if !grew {
                break;
            }
        }
    }

    /// p_puniqueid 在 seen 里且自己的 uniqueid 没见过：记下来并挂 NOTE_FORK|NOTE_EXIT。
    fn add_if_new(&mut self, pid: c_int, kq: c_int) -> bool {
        if pid <= 1 || pid == sys::my_pid() {
            return false;
        }
        let Some(info) = sys::uniq(pid) else {
            return false;
        };
        if !self.seen.contains(&info.puniqueid) {
            return false;
        }
        if !self.seen.insert(info.uniqueid) {
            return false;
        }
        self.tracked.push(Tracked {
            pid,
            uid: info.uniqueid,
        });
        sys::watch(kq, pid);
        true
    }

    fn on_exit(&mut self, pid: c_int) {
        self.remove(pid);
        if pid == self.root {
            self.root_gone = true;
            self.scan_after_root_exit = true;
        }
    }

    fn remove(&mut self, pid: c_int) {
        self.tracked.retain(|tracked| tracked.pid != pid);
    }

    fn drop_dead(&mut self) {
        let live: Vec<Tracked> = self
            .tracked
            .iter()
            .copied()
            .filter(|tracked| sys::uid_matches(tracked.pid, tracked.uid))
            .collect();
        self.tracked = live;
    }

    /// 根没了、记到的后代也都退出：跟踪结束。
    fn finish_if_done(&mut self) -> bool {
        if self.root_gone && self.tracked.is_empty() {
            self.finished = true;
        }
        self.finished
    }
}

/// 事件线程：等 fork/exit；一批事件后扫一遍，根退出后补扫一次再判结束。
fn run(inner: Arc<Inner>) {
    while !inner.stopping.load(Ordering::SeqCst) {
        let mut forked = false;
        for event in sys::wait_events(inner.kq, 200) {
            let mut state = inner.state.lock().expect("procwatch 状态锁被毒化");
            if event.exit {
                state.on_exit(event.pid);
            }
            if event.fork {
                forked = true;
            }
        }
        let done = {
            let mut state = inner.state.lock().expect("procwatch 状态锁被毒化");
            if forked || state.scan_after_root_exit {
                state.scan_after_root_exit = false;
                state.scan(inner.kq);
            }
            state.finish_if_done()
        };
        if done {
            break;
        }
    }
    sys::close_fd(inner.kq);
}

/// FFI 全在这里；公开接口都是安全函数。
#[expect(unsafe_code)]
mod sys {
    use std::ffi::c_void;
    use std::os::raw::{c_int, c_uint};

    pub const SIGCONT: c_int = 18;
    pub const SIGKILL: c_int = 9;
    pub const SIGSTOP: c_int = 19;

    const PROC_PIDUNIQIDENTIFIERINFO: c_int = 17;
    const PROC_PIDPATHINFO_MAXSIZE: usize = 4096;
    const EVFILT_PROC: i16 = -5;
    const EV_ADD: u16 = 0x0001;
    const EV_CLEAR: u16 = 0x0020;
    const NOTE_FORK: u32 = 0x4000_0000;
    const NOTE_EXIT: u32 = 0x8000_0000;
    const CTL_KERN: c_int = 1;
    const KERN_PROCARGS2: c_int = 49;

    #[repr(C)]
    #[derive(Clone, Copy)]
    pub struct Uniq {
        pub uuid: [u8; 16],
        pub uniqueid: u64,
        pub puniqueid: u64,
        idversion: i32,
        orig_ppidversion: i32,
        reserve2: u64,
        reserve3: u64,
    }

    const _: () = assert!(std::mem::size_of::<Uniq>() == 56);

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Kevent {
        ident: usize,
        filter: i16,
        flags: u16,
        fflags: u32,
        data: isize,
        udata: *mut c_void,
    }

    #[repr(C)]
    struct Timespec {
        tv_sec: i64,
        tv_nsec: i64,
    }

    #[derive(Debug)]
    pub struct ProcEvent {
        pub pid: c_int,
        pub fork: bool,
        pub exit: bool,
    }

    #[link(name = "proc")]
    unsafe extern "C" {
        fn proc_pidinfo(
            pid: c_int,
            flavor: c_int,
            arg: u64,
            buffer: *mut c_void,
            size: c_int,
        ) -> c_int;
        fn proc_listallpids(buffer: *mut c_void, size: c_int) -> c_int;
        fn proc_listchildpids(ppid: c_int, buffer: *mut c_void, size: c_int) -> c_int;
        fn proc_pidpath(pid: c_int, buffer: *mut c_void, size: u32) -> c_int;
    }

    unsafe extern "C" {
        fn kqueue() -> c_int;
        fn kevent(
            kq: c_int,
            changes: *const Kevent,
            nchanges: c_int,
            events: *mut Kevent,
            nevents: c_int,
            timeout: *const Timespec,
        ) -> c_int;
        fn kill(pid: c_int, sig: c_int) -> c_int;
        fn getpid() -> c_int;
        fn close(fd: c_int) -> c_int;
        fn sysctl(
            name: *const c_int,
            namelen: c_uint,
            oldp: *mut c_void,
            oldlenp: *mut usize,
            newp: *mut c_void,
            newlen: usize,
        ) -> c_int;
    }

    pub fn my_pid() -> c_int {
        // SAFETY: getpid 没有前置条件。
        unsafe { getpid() }
    }

    pub fn create_kqueue() -> Option<c_int> {
        // SAFETY: kqueue 没有参数；失败返回 -1。
        let fd = unsafe { kqueue() };
        (fd >= 0).then_some(fd)
    }

    pub fn close_fd(fd: c_int) {
        // SAFETY: fd 由 create_kqueue 创建，只由拥有它的事件线程关一次。
        unsafe {
            close(fd);
        }
    }

    pub fn watch(kq: c_int, pid: c_int) {
        let change = Kevent {
            ident: pid as usize,
            filter: EVFILT_PROC,
            flags: EV_ADD | EV_CLEAR,
            fflags: NOTE_FORK | NOTE_EXIT,
            data: 0,
            udata: std::ptr::null_mut(),
        };
        let zero = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        // SAFETY: change 指向一个有效 Kevent；ESRCH（进程已退）是预期失败，忽略。
        unsafe {
            kevent(kq, &change, 1, std::ptr::null_mut(), 0, &zero);
        }
    }

    /// 等一批事件（最多 timeout 毫秒）；只关心 EVFILT_PROC。
    pub fn wait_events(kq: c_int, timeout_ms: i64) -> Vec<ProcEvent> {
        let mut events = [Kevent {
            ident: 0,
            filter: 0,
            flags: 0,
            fflags: 0,
            data: 0,
            udata: std::ptr::null_mut(),
        }; 64];
        let timeout = Timespec {
            tv_sec: timeout_ms / 1000,
            tv_nsec: (timeout_ms % 1000) * 1_000_000,
        };
        // SAFETY: events 是有效数组；timeout 指向有效 Timespec。
        let count = unsafe { kevent(kq, std::ptr::null(), 0, events.as_mut_ptr(), 64, &timeout) };
        if count <= 0 {
            return Vec::new();
        }
        events[..count as usize]
            .iter()
            .filter(|event| event.filter == EVFILT_PROC)
            .map(|event| ProcEvent {
                pid: event.ident as c_int,
                fork: event.fflags & NOTE_FORK != 0,
                exit: event.fflags & NOTE_EXIT != 0,
            })
            .collect()
    }

    pub fn uniq(pid: c_int) -> Option<Uniq> {
        let mut info = Uniq {
            uuid: [0; 16],
            uniqueid: 0,
            puniqueid: 0,
            idversion: 0,
            orig_ppidversion: 0,
            reserve2: 0,
            reserve3: 0,
        };
        // SAFETY: buffer 指向 Uniq，size 是它的实际大小；返回值等于大小才算读全。
        let read = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDUNIQIDENTIFIERINFO,
                0,
                (&mut info as *mut Uniq).cast(),
                std::mem::size_of::<Uniq>() as c_int,
            )
        };
        (read == std::mem::size_of::<Uniq>() as c_int).then_some(info)
    }

    pub fn uid_matches(pid: c_int, uid: u64) -> bool {
        uniq(pid).is_some_and(|info| info.uniqueid == uid)
    }

    pub fn all_pids() -> Vec<c_int> {
        // SAFETY: 传空 buffer 是查数量；之后按返回数量分配。
        let capacity = unsafe { proc_listallpids(std::ptr::null_mut(), 0) };
        if capacity <= 0 {
            return Vec::new();
        }
        let mut pids = vec![0 as c_int; capacity as usize + 64];
        let bytes =
            c_int::try_from(pids.len() * std::mem::size_of::<c_int>()).unwrap_or(c_int::MAX);
        // SAFETY: buffer 长度是 bytes；返回值是写进去的 pid 个数。
        let count = unsafe { proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
        if count <= 0 {
            return Vec::new();
        }
        pids.truncate((count as usize).min(pids.len()));
        pids
    }

    pub fn child_pids(pid: c_int) -> Vec<c_int> {
        let mut pids = [0 as c_int; 256];
        // SAFETY: buffer 是有效的 256 个 c_int。
        let count = unsafe {
            proc_listchildpids(
                pid,
                pids.as_mut_ptr().cast(),
                std::mem::size_of_val(&pids) as c_int,
            )
        };
        if count <= 0 {
            return Vec::new();
        }
        pids[..(count as usize).min(pids.len())].to_vec()
    }

    pub fn signal(pid: c_int, sig: c_int) -> bool {
        // SAFETY: 信号发给一个已经按 uniqueid 核对过的 pid。
        unsafe { kill(pid, sig) == 0 }
    }

    /// 进程命令：KERN_PROCARGS2 读 argv，拼成一行；读不到退回可执行路径。
    pub fn command(pid: c_int) -> String {
        if let Some(text) = command_line(pid) {
            return truncate(text, 300);
        }
        path(pid)
            .map(|path| truncate(path, 300))
            .unwrap_or_default()
    }

    fn command_line(pid: c_int) -> Option<String> {
        let name = [CTL_KERN, KERN_PROCARGS2, pid];
        let mut size: usize = 0;
        // SAFETY: 第一条只查大小；oldp 为空。
        let probe = unsafe {
            sysctl(
                name.as_ptr(),
                3,
                std::ptr::null_mut(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if probe != 0 || size == 0 || size > 1 << 20 {
            return None;
        }
        let mut buffer = vec![0u8; size];
        // SAFETY: buffer 是 size 字节；oldlenp 指向 size。
        let read = unsafe {
            sysctl(
                name.as_ptr(),
                3,
                buffer.as_mut_ptr().cast(),
                &mut size,
                std::ptr::null_mut(),
                0,
            )
        };
        if read != 0 || size < 8 {
            return None;
        }
        buffer.truncate(size);
        let argc = i32::from_ne_bytes(buffer[0..4].try_into().ok()?) as usize;
        if argc == 0 {
            return None;
        }
        // 头部是 argc，然后是 exec path（NUL 结尾），再补齐 NUL，才是 argv。
        let mut offset = 4;
        while offset < buffer.len() && buffer[offset] != 0 {
            offset += 1;
        }
        while offset < buffer.len() && buffer[offset] == 0 {
            offset += 1;
        }
        let mut args = Vec::with_capacity(argc.min(32));
        while args.len() < argc && offset < buffer.len() {
            let start = offset;
            while offset < buffer.len() && buffer[offset] != 0 {
                offset += 1;
            }
            let arg = String::from_utf8_lossy(&buffer[start..offset]).into_owned();
            args.push(arg);
            while offset < buffer.len() && buffer[offset] == 0 {
                offset += 1;
            }
        }
        let text = args.join(" ");
        (!text.trim().is_empty()).then_some(text)
    }

    fn path(pid: c_int) -> Option<String> {
        let mut buffer = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
        // SAFETY: buffer 是 4096 字节；返回值是路径长度，0 表示失败。
        let read = unsafe {
            proc_pidpath(
                pid,
                buffer.as_mut_ptr().cast(),
                PROC_PIDPATHINFO_MAXSIZE as u32,
            )
        };
        if read <= 0 {
            return None;
        }
        buffer.truncate(read as usize);
        let text = String::from_utf8_lossy(&buffer)
            .trim_end_matches('\0')
            .to_owned();
        (!text.is_empty()).then_some(text)
    }

    fn truncate(text: String, chars: usize) -> String {
        if text.chars().count() <= chars {
            return text;
        }
        let mut cut: String = text.chars().take(chars).collect();
        cut.push('…');
        cut
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};

    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("procwatch-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn wait_pid_file(path: &std::path::Path) -> u32 {
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(path)
                && let Ok(pid) = text.trim().parse()
            {
                return pid;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("pid 文件没写出来：{}", path.display());
    }

    fn spawn_root(command: &str) -> std::process::Child {
        Command::new("bash")
            .arg("-c")
            .arg(command)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .expect("起 bash")
    }

    #[test]
    fn begin_refuses_a_pid_that_does_not_exist() {
        assert!(Tracker::begin(999_999_999).is_none());
    }

    #[test]
    fn tracks_and_reaps_a_setsid_descendant_after_the_root_exits() {
        let dir = scratch("setsid");
        let pid_file = dir.join("pids");
        let command = format!(
            "sleep 300 >/dev/null 2>&1 & echo $! > {file}; python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! >> {file}",
            file = pid_file.display()
        );
        let mut root = spawn_root(&command);
        let tracker = Tracker::begin(root.id()).expect("根还在，读得到 uniqueid");
        assert!(root.wait().unwrap().success());
        let pids: Vec<u32> = std::fs::read_to_string(&pid_file)
            .unwrap()
            .lines()
            .filter_map(|line| line.trim().parse().ok())
            .collect();
        assert_eq!(pids.len(), 2, "两个后代都要有 pid");
        let report = tracker.reap();
        assert!(report.leftovers.is_empty(), "{report:?}");
        for pid in &pids {
            assert!(
                report.killed.iter().any(|item| item.pid == *pid),
                "应杀掉 {pid}：{report:?}"
            );
        }
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn tracks_a_setsid_descendant_when_the_shell_exits_immediately() {
        let dir = scratch("fast");
        let pid_file = dir.join("pids");
        let command = format!(
            "python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! > {file}",
            file = pid_file.display()
        );
        let mut root = spawn_root(&command);
        let tracker = Tracker::begin(root.id()).expect("根还在，读得到 uniqueid");
        assert!(root.wait().unwrap().success());
        let pid = wait_pid_file(&pid_file);
        let report = tracker.reap();
        assert!(report.leftovers.is_empty(), "{report:?}");
        assert!(
            report.killed.iter().any(|item| item.pid == pid),
            "应杀掉 setsid 后代：{report:?}"
        );
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn does_not_kill_a_process_outside_the_tracked_tree() {
        let mut unrelated = Command::new("sleep")
            .arg("300")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("起无关进程");
        let dir = scratch("other");
        let pid_file = dir.join("pids");
        let command = format!(
            "sleep 300 >/dev/null 2>&1 & echo $! > {file}; python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! >> {file}",
            file = pid_file.display()
        );
        let mut root = spawn_root(&command);
        let tracker = Tracker::begin(root.id()).expect("根还在");
        assert!(root.wait().unwrap().success());
        let report = tracker.reap();
        assert!(report.leftovers.is_empty(), "{report:?}");
        assert!(
            unrelated.try_wait().unwrap().is_none(),
            "任务外面的进程被误杀"
        );
        unrelated.kill().unwrap();
        unrelated.wait().unwrap();
        drop(std::fs::remove_dir_all(&dir));
    }

    #[test]
    fn command_line_names_the_process() {
        let dir = scratch("cmd");
        let pid_file = dir.join("pids");
        let command = format!(
            "sleep 300 >/dev/null 2>&1 & echo $! > {file}; python3 -c 'import os,time; os.setsid(); time.sleep(300)' >/dev/null 2>&1 & echo $! >> {file}",
            file = pid_file.display()
        );
        let mut root = spawn_root(&command);
        let tracker = Tracker::begin(root.id()).expect("根还在");
        assert!(root.wait().unwrap().success());
        let report = tracker.reap();
        // sleep 进程可能在读 argv 前就成了僵尸（KERN_PROCARGS2 读不到，退回可执行路径）；
        // setsid 那个 python 的命令一定能读出来，拿它证明确实读了 argv。
        let names: Vec<&str> = report
            .killed
            .iter()
            .map(|item| item.command.as_str())
            .collect();
        assert!(
            names.iter().any(|name| name.contains("os.setsid")),
            "命令没读到：{report:?}"
        );
        assert!(
            names.iter().all(|name| !name.is_empty()),
            "每条都该有 pid 和命令：{report:?}"
        );
        drop(std::fs::remove_dir_all(&dir));
    }
}
