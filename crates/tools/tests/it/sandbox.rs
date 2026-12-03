//! 接缝：任务命令的世界（D197）——写只在根内，读不限，根内的长期存在物照拒。

use std::fs;
use std::io::Read;
use std::net::TcpListener;

use serde_json::{Value, json};
use tools::{BashTool, CommandSandbox, Tool, ToolCall, ToolContext, ToolResult};

use crate::common::session_context;

async fn run(arguments: Value, context: &ToolContext) -> ToolResult {
    let tool = BashTool::new();
    tool.execute(
        ToolCall {
            id: "call_1".to_owned(),
            name: tool.name().to_owned(),
            arguments: arguments.to_string(),
        },
        context,
    )
    .await
}

async fn sh(command: &str, context: &ToolContext) -> ToolResult {
    run(
        json!({"description": "sandbox test", "command": command}),
        context,
    )
    .await
}

fn world(root: &std::path::Path) -> ToolContext {
    session_context(root, root)
        .with_command_sandbox(Some(CommandSandbox::new(vec![root.to_path_buf()])))
}

#[tokio::test]
async fn command_writes_only_inside_the_world_and_reads_outside() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let context = world(root.path());

    let inside = root.path().join("inside.txt");
    let result = sh(&format!("printf ok > {}", inside.display()), &context).await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(fs::read_to_string(&inside).unwrap(), "ok");

    let secret = outside.path().join("secret.txt");
    fs::write(&secret, "readable\n").unwrap();
    let result = sh(&format!("cat {}", secret.display()), &context).await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(result.content, "readable\n");

    let blocked = outside.path().join("blocked.txt");
    let result = sh(&format!("printf no > {}", blocked.display()), &context).await;
    assert!(!result.is_error, "{}", result.content);
    assert!(!blocked.exists(), "根外的写被拒了");
    assert!(
        result.content.contains("Operation not permitted")
            || result.content.contains("Permission denied")
            || result.content.contains("exit code"),
        "拒绝要照实返回：{}",
        result.content
    );
}

#[tokio::test]
async fn world_refuses_git_hooks_config_and_shell_startup_files() {
    let root = tempfile::tempdir().unwrap();
    let context = world(root.path());
    fs::create_dir_all(root.path().join(".git/hooks")).unwrap();
    fs::write(root.path().join(".git/config"), "keep\n").unwrap();
    fs::write(root.path().join(".zshrc"), "keep\n").unwrap();

    let hook = root.path().join(".git/hooks/pre-commit");
    sh(&format!("printf x > {}", hook.display()), &context).await;
    assert!(!hook.exists(), ".git/hooks 里的文件写不进去");

    sh(
        &format!("printf x > {}", root.path().join(".git/config").display()),
        &context,
    )
    .await;
    assert_eq!(
        fs::read_to_string(root.path().join(".git/config")).unwrap(),
        "keep\n",
        ".git/config 没被改"
    );

    sh(
        &format!("printf x > {}", root.path().join(".zshrc").display()),
        &context,
    )
    .await;
    assert_eq!(
        fs::read_to_string(root.path().join(".zshrc")).unwrap(),
        "keep\n",
        ".zshrc 没被改"
    );
}

#[tokio::test]
async fn world_blocks_crontab_and_launchd() {
    let root = tempfile::tempdir().unwrap();
    let context = world(root.path());

    let result = sh("crontab -l", &context).await;
    assert!(
        result.content.contains("Operation not permitted") || result.content.contains("exit code"),
        "crontab 要被挡：{}",
        result.content
    );

    let result = sh(
        "launchctl submit -l aios.sandbox.test.submit -- /bin/true",
        &context,
    )
    .await;
    assert!(
        result.content.contains("exit code") || result.content.contains("Operation not permitted"),
        "launchd 要被挡：{}",
        result.content
    );
}

#[tokio::test]
async fn world_allows_network() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let root = tempfile::tempdir().unwrap();
    let context = world(root.path());
    let accept = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut line = String::new();
        stream.read_to_string(&mut line).unwrap();
        line
    });
    let result = sh(
        &format!("exec 3<>/dev/tcp/127.0.0.1/{port}; printf hi >&3; exec 3>&-"),
        &context,
    )
    .await;
    assert!(!result.is_error, "{}", result.content);
    let line = accept.join().unwrap();
    assert_eq!(line, "hi");
}

#[tokio::test]
async fn background_job_is_sandboxed() {
    let root = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let context = world(root.path());
    let blocked = outside.path().join("background.txt");
    let result = run(
        json!({
            "description": "background sandbox test",
            "command": format!("printf no > {}", blocked.display()),
            "run_in_background": true,
        }),
        &context,
    )
    .await;
    assert!(!result.is_error, "{}", result.content);
    let job_id = result.content.split_whitespace().last().unwrap().to_owned();
    let read = context
        .session()
        .tasks()
        .wait_async(&job_id, std::time::Duration::from_secs(10))
        .await
        .unwrap();
    assert!(read.view.status.is_terminal());
    assert!(!blocked.exists(), "后台命令也写不到世界外面");
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn git_commit_works_inside_the_world() {
    let root = tempfile::tempdir().unwrap();
    let repo = root.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::write(repo.join("a.txt"), "one\n").unwrap();
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .status()
            .unwrap()
    };
    assert!(git(&["init", "-q", "-b", "main"]).success());
    assert!(git(&["config", "user.email", "gate@example.com"]).success());
    assert!(git(&["config", "user.name", "gate"]).success());

    let context = world(root.path());
    let result = sh("git -C repo add -A && git -C repo commit -m one", &context).await;
    assert!(!result.is_error, "{}", result.content);
    let head = std::process::Command::new("git")
        .arg("-C")
        .arg(&repo)
        .args(["rev-parse", "--verify", "HEAD"])
        .output()
        .unwrap();
    assert!(
        head.status.success(),
        "commit exited with: {}",
        result.content
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn cargo_build_works_inside_the_world() {
    let root = tempfile::tempdir().unwrap();
    let project = root.path().join("gatebin");
    std::fs::create_dir_all(project.join("src")).unwrap();
    std::fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"gatebin\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    )
    .unwrap();
    std::fs::write(project.join("src/main.rs"), "fn main() {}\n").unwrap();
    let context = world(root.path());
    let result = sh(
        "cargo build --quiet --manifest-path gatebin/Cargo.toml",
        &context,
    )
    .await;
    assert!(!result.is_error, "{}", result.content);
    assert!(
        project.join("target/debug/gatebin").exists(),
        "{}",
        result.content
    );
}

#[cfg(target_os = "macos")]
#[tokio::test]
async fn a_file_scope_allows_only_that_file_for_commands() {
    let root = tempfile::tempdir().unwrap();
    let only = root.path().join("only.txt");
    let context = session_context(root.path(), root.path())
        .with_command_sandbox(Some(CommandSandbox::new(vec![only.clone()])));
    let result = sh(&format!("printf hi > {}", only.display()), &context).await;
    assert!(!result.is_error, "{}", result.content);
    assert_eq!(std::fs::read_to_string(&only).unwrap(), "hi");
    let other = root.path().join("other.txt");
    sh(&format!("printf no > {}", other.display()), &context).await;
    assert!(!other.exists(), "文件写根只放这一个文件");
}

#[cfg(target_os = "macos")]
#[test]
fn profile_denies_home_launch_agents_and_crontab_spool() {
    let root = tempfile::tempdir().unwrap();
    let sandbox = CommandSandbox::new(vec![root.path().to_path_buf()]);
    let profile = sandbox.profile();
    assert!(
        profile.contains("(deny file-write* (subpath \"/usr/lib/cron/tabs\"))"),
        "{profile}"
    );
    assert!(profile.contains("Library/LaunchAgents"), "{profile}");
    assert!(profile.contains(".git/config"), "{profile}");
}

fn world_with_temp(root: &std::path::Path, temp: &std::path::Path) -> ToolContext {
    session_context(root, root).with_command_sandbox(Some(
        CommandSandbox::new(vec![root.to_path_buf()]).with_temp_dir(temp.to_path_buf()),
    ))
}

#[tokio::test]
async fn task_temp_dir_exports_tmpdir_and_package_caches_inside_the_world() {
    let root = tempfile::tempdir().unwrap();
    let temp = tempfile::tempdir().unwrap();
    let context = world_with_temp(root.path(), temp.path());
    let temp_resolved = std::fs::canonicalize(temp.path()).unwrap();

    // mktemp 默认在 TMPDIR 里建文件：必须落在任务临时目录。
    let result = sh("mktemp", &context).await;
    assert!(!result.is_error, "{}", result.content);
    let created = std::path::PathBuf::from(result.content.trim());
    assert!(
        created.exists(),
        "mktemp 建出来了：content={:?} temp={:?}",
        result.content,
        temp_resolved
    );
    assert!(
        created.starts_with(&temp_resolved),
        "mktemp 落在任务临时目录：{created:?} vs {temp_resolved:?}"
    );

    // npm/pip/XDG 缓存都指进同一个临时目录，并且那里写得进去。
    for (name, path) in [
        ("npm_config_cache", "npm"),
        ("PIP_CACHE_DIR", "pip"),
        ("XDG_CACHE_HOME", "cache"),
    ] {
        let result = sh(&format!("printenv {name}"), &context).await;
        assert!(!result.is_error, "{}", result.content);
        assert_eq!(
            result.content.trim(),
            format!("{}/{}", temp_resolved.display(), path),
            "{name} 指进任务临时目录"
        );
    }
    let npm = temp_resolved.join("npm");
    let pip = temp_resolved.join("pip");
    let xdg = temp_resolved.join("cache");
    let result = sh(
        &format!(
            "mkdir -p {} {} {} && printf ok > {}/x && printf ok > {}/x && printf ok > {}/x",
            npm.display(),
            pip.display(),
            xdg.display(),
            npm.display(),
            pip.display(),
            xdg.display()
        ),
        &context,
    )
    .await;
    assert!(!result.is_error, "缓存目录写得进去：{}", result.content);

    // 世界外的 /tmp 不在允许写根里（只多放任务临时目录这一个）。
    let outside = format!("/tmp/aios-d199-blocked-{}", std::process::id());
    sh(&format!("printf x > {outside}"), &context).await;
    assert!(!std::path::Path::new(&outside).exists(), "/tmp 没被放行");
}
