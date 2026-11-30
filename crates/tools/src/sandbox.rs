//! macOS 命令沙箱：把任务的世界拼成 seatbelt profile，用 sandbox-exec 包住命令（D197）。
//!
//! 世界的根来自任务的写集与 Office 根。读全部放开；写只落在根内；网络跟宿主走
//! （D198，沙箱不挡也不记）。根内的 `.git/hooks`、`.git/config`、shell 启动文件、
//! 开机项和 crontab 落盘位置照拒。

use std::path::{Path, PathBuf};
use std::process::Command;

/// 一条命令要用的沙箱：世界的根，可能为空（只读任务没有写根）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandSandbox {
    roots: Vec<PathBuf>,
}

impl CommandSandbox {
    pub fn new(roots: Vec<PathBuf>) -> Self {
        let mut seen = std::collections::BTreeSet::new();
        let roots = roots
            .into_iter()
            .map(|root| resolve(&root))
            .filter(|root| seen.insert(root.clone()))
            .collect();
        Self { roots }
    }

    /// 世界的根（写只放这些路径）。
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// 起命令的 `Command`：macOS 上套 `sandbox-exec`，其他平台原样起。
    pub fn command(&self, program: &str) -> Command {
        #[cfg(target_os = "macos")]
        {
            let mut command = Command::new("/usr/bin/sandbox-exec");
            command.arg("-p").arg(self.profile()).arg(program);
            command
        }
        #[cfg(not(target_os = "macos"))]
        {
            Command::new(program)
        }
    }

    /// 沙箱 profile。基础段照 Codex 的 seatbelt_base_policy.sbpl（39e7013）；
    /// 读写和网络段按 AIOS 的世界根拼。
    #[cfg(target_os = "macos")]
    pub fn profile(&self) -> String {
        let mut profile = String::from(
            "(version 1)\n\
             (deny default)\n\
             (allow process-exec)\n\
             (allow process-fork)\n\
             (allow signal (target same-sandbox))\n\
             (allow process-info* (target same-sandbox))\n\
             (allow file-read*)\n",
        );
        for root in &self.roots {
            profile.push_str(&format!("(allow file-write* (subpath {}))\n", quote(root)));
        }
        for path in denied_paths(&self.roots) {
            profile.push_str(&format!("(deny file-write* {})\n", path));
            profile.push_str(&format!("(deny file-write-unlink {})\n", path));
        }
        profile.push_str(
            "(allow file-write-data\n  (require-all\n    (path \"/dev/null\")\n    (vnode-type CHARACTER-DEVICE)))\n\
             (allow sysctl-read)\n\
             (allow sysctl-write (sysctl-name \"kern.grade_cputype\"))\n\
             (allow iokit-open (iokit-registry-entry-class \"RootDomainUserClient\"))\n\
             (allow mach-lookup (global-name \"com.apple.system.opendirectoryd.libinfo\"))\n\
             (allow ipc-posix-sem)\n\
             (allow ipc-posix-shm-read-data ipc-posix-shm-write-create ipc-posix-shm-write-unlink)\n\
             ; D198：网络跟用户自己的走，沙箱不挡也不记\n\
             (allow network-outbound)\n\
             (allow network-inbound)\n\
             (allow network-bind)\n",
        );
        profile
    }
}

/// 根内也不许长期留下的东西：git 钩子和配置、shell 启动文件、开机项、crontab 落盘位置。
#[cfg(target_os = "macos")]
fn denied_paths(roots: &[PathBuf]) -> Vec<String> {
    let mut denied = Vec::new();
    let mut push = |rule: String| {
        if !denied.contains(&rule) {
            denied.push(rule);
        }
    };
    for root in roots {
        for name in [
            ".zshrc",
            ".zshenv",
            ".zprofile",
            ".zlogin",
            ".bashrc",
            ".bash_profile",
            ".bash_login",
            ".profile",
        ] {
            push(format!("(literal {})", quote(&root.join(name))));
        }
        push(format!("(subpath {})", quote(&root.join(".git/hooks"))));
        push(format!("(literal {})", quote(&root.join(".git/config"))));
    }
    if let Some(home) = home_dir() {
        for name in [
            ".zshrc",
            ".zshenv",
            ".zprofile",
            ".zlogin",
            ".bashrc",
            ".bash_profile",
            ".bash_login",
            ".profile",
        ] {
            push(format!("(literal {})", quote(&home.join(name))));
        }
        push(format!(
            "(subpath {})",
            quote(&home.join("Library/LaunchAgents"))
        ));
    }
    for path in [
        "/usr/lib/cron/tabs",
        "/var/at/tabs",
        "/private/var/at/tabs",
        "/private/var/cron/tabs",
    ] {
        push(format!("(subpath {})", quote(Path::new(path))));
    }
    denied
}

#[cfg(target_os = "macos")]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// seatbelt 按解析后的 vnode 匹配；写根先解析符号链接（/var 是 /private/var 的链接）。
/// 路径还不存在时只解析已存在的祖先，保留末尾的名字。
fn resolve(path: &Path) -> PathBuf {
    if let Ok(resolved) = std::fs::canonicalize(path) {
        return resolved;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) if parent != path => resolve(parent).join(name),
        _ => path.to_path_buf(),
    }
}

#[cfg(target_os = "macos")]
fn quote(path: &Path) -> String {
    let text = path.to_string_lossy();
    let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{escaped}\"")
}
