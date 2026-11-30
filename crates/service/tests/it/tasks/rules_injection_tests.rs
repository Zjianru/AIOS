//! 项目规则注入：任务 Attempt 只看自己项目的规则；Kind 只在项目页那一轮拿到该项目的规则。

use super::*;
use std::path::{Path, PathBuf};

async fn create_project(host: &RootHost, name: &str) -> String {
    let created = host
        .dispatch(Call::ProjectCreate(service::ProjectCreateRequest {
            name: name.to_owned(),
            goal: "做一件事".to_owned(),
            dir: None,
        }))
        .await
        .expect("建项目");
    let Response::ProjectCreate(created) = created else {
        panic!("不是 project_create");
    };
    created.project.id
}

/// 走和页面一样的 wire 形状写规则（Rule 类型不在 service 的公开面里）。
async fn save_rule(host: &RootHost, id: &str, scope: &str, text: &str) {
    let call: Call = serde_json::from_value(serde_json::json!({
        "method": "rule-save",
        "rule": {
            "id": id,
            "rev": 0,
            "scope": scope,
            "category": "动作",
            "target": "",
            "strictness": "ask",
            "text": text,
            "source": "用户",
        }
    }))
    .expect("rule-save 线上形状");
    host.dispatch(call).await.expect("写规则");
}

const GLOBAL_RULE: &str = "全局规则：回答先给结论";
const RULE_A: &str = "甲项目规则：只做甲的事";
const RULE_B: &str = "乙项目规则：只做乙的事";

async fn seed_rules(fixture: &Fixture) -> (String, String) {
    let project_a = create_project(&fixture.host, "甲项目").await;
    let project_b = create_project(&fixture.host, "乙项目").await;
    save_rule(&fixture.host, "GLOBAL-RULE", "global", GLOBAL_RULE).await;
    save_rule(
        &fixture.host,
        "PROJECT-A-RULE",
        &format!("project:{project_a}"),
        RULE_A,
    )
    .await;
    save_rule(
        &fixture.host,
        "PROJECT-B-RULE",
        &format!("project:{project_b}"),
        RULE_B,
    )
    .await;
    (project_a, project_b)
}

enum TaskProject {
    A,
    B,
    Personal,
}

/// 一个新夹具：写好三个项目的规则，派一个任务，返回它的第一次 ThinAgent 请求正文。
async fn first_thin_body_for(task_project: TaskProject) -> (Fixture, String) {
    let fixture = Fixture::new().await;
    let (project_a, project_b) = seed_rules(&fixture).await;
    let project = match task_project {
        TaskProject::A => Some(project_a),
        TaskProject::B => Some(project_b),
        TaskProject::Personal => None,
    };
    let title = "查一下";
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("做完了"));
    let mut args = serde_json::json!({
        "title": title,
        "requirement": "找答案",
        "dod": "有答案",
        "cwd": fixture.cwd.path().to_string_lossy(),
    });
    if let Some(project) = project {
        args["project"] = serde_json::json!(project);
    }
    let _ = fixture.accept_args(true, args, 0).await;
    fixture
        .host
        .task_runtime()
        .expect("任务运行时")
        .set_pump_paused(false);
    wait_until("ThinAgent 第一次请求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains("找答案"))
    })
    .await;
    let body = fixture
        .router
        .bodies(true)
        .into_iter()
        .find(|body| body.contains("找答案"))
        .expect("ThinAgent 请求");
    (fixture, body)
}

#[tokio::test]
async fn task_attempt_sees_global_and_its_own_project_rules_only() {
    // 甲项目任务：全局 + 甲，不带乙。
    let (fixture, body) = first_thin_body_for(TaskProject::A).await;
    assert!(body.contains(GLOBAL_RULE), "任务要看到全局规则");
    assert!(body.contains(RULE_A), "甲任务要看到甲项目规则");
    assert!(!body.contains(RULE_B), "甲任务不能看到乙项目规则");
    // 生成的 user-global 规则文件里没有项目规则（迁移效果）。
    let global = std::fs::read_to_string(fixture.data().join("rules/AGENTS.md"))
        .expect("有全局规则就有全局规则文件");
    assert!(global.contains(GLOBAL_RULE), "{global}");
    assert!(!global.contains(RULE_A), "{global}");
    drop(fixture);

    // 乙项目任务：全局 + 乙，不带甲。
    let (fixture, body) = first_thin_body_for(TaskProject::B).await;
    assert!(body.contains(GLOBAL_RULE), "任务要看到全局规则");
    assert!(body.contains(RULE_B), "乙任务要看到乙项目规则");
    assert!(!body.contains(RULE_A), "乙任务不能看到甲项目规则");
    drop(fixture);

    // 没挂项目的任务：只有全局规则，两个项目的规则都看不到。
    let (fixture, body) = first_thin_body_for(TaskProject::Personal).await;
    assert!(body.contains(GLOBAL_RULE), "个人任务也守全局规则");
    assert!(!body.contains(RULE_A), "个人任务不能看到甲项目规则");
    assert!(!body.contains(RULE_B), "个人任务不能看到乙项目规则");
    drop(fixture);
}

#[tokio::test]
async fn kind_gets_a_projects_rules_only_on_the_turn_from_its_project_page() {
    let fixture = Fixture::new().await;
    let (project_a, project_b) = seed_rules(&fixture).await;

    // 普通 Kind 轮：不带页面来源，不注入任何项目规则。
    fixture.router.push_kind(crate::common::text_sse("在"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-plain", "你好")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    let plain = fixture.router.bodies(false).pop().expect("普通轮请求");
    assert!(!plain.contains(RULE_A), "普通轮不能注入甲项目规则");
    assert!(!plain.contains(RULE_B), "普通轮不能注入乙项目规则");
    assert!(
        !plain.contains("[page-context project:"),
        "普通轮没有项目页来源"
    );

    // 从甲项目页来的那一轮：带甲的规则、不带乙的；只注入一份。
    fixture.router.push_kind(crate::common::text_sse("看过了"));
    let mut from_a = send(&fixture.host, "kind-project-a", "这个项目有什么规则？");
    from_a.source = Some(service::SendPageSource {
        path: format!("project:{project_a}"),
        title: "项目 · 甲项目".to_owned(),
        group: "project".to_owned(),
    });
    fixture
        .host
        .dispatch(Call::Send(from_a))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 2).await;
    let body_a = fixture.router.bodies(false).pop().expect("甲项目页请求");
    assert!(
        body_a.contains(&format!("<project-rules project:{project_a}>")),
        "项目页那一轮要带项目规则块"
    );
    assert!(body_a.contains(RULE_A), "甲项目页那一轮要看到甲的规则");
    assert!(!body_a.contains(RULE_B), "甲项目页那一轮不能看到乙的规则");
    assert_eq!(body_a.matches(RULE_A).count(), 1, "只注入这一份");

    // 从乙项目页来的那一轮：带乙的规则；甲规则只在历史里出现过一次，不再新注入。
    fixture
        .router
        .push_kind(crate::common::text_sse("也看过了"));
    let mut from_b = send(&fixture.host, "kind-project-b", "这个项目有什么规则？");
    from_b.source = Some(service::SendPageSource {
        path: format!("project:{project_b}"),
        title: "项目 · 乙项目".to_owned(),
        group: "project".to_owned(),
    });
    fixture
        .host
        .dispatch(Call::Send(from_b))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 3).await;
    let body_b = fixture.router.bodies(false).pop().expect("乙项目页请求");
    assert!(body_b.contains(RULE_B), "乙项目页那一轮要看到乙的规则");
    assert_eq!(
        body_b.matches(RULE_A).count(),
        1,
        "甲规则只在历史里，不在乙这一轮新注入"
    );
    assert_eq!(body_b.matches(RULE_B).count(), 1, "乙规则只注入一份");
}

fn write_skill_sentinel(data: &Path) {
    let dir = data.join("skills-home/sentinel-skill");
    std::fs::create_dir_all(&dir).expect("skill dir");
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: sentinel-skill\ndescription: SENTINEL_SKILL_DESC\n---\n\nSENTINEL_SKILL_BODY\n",
    )
    .expect("skill file");
}

fn seed_repo(root: &Path) -> PathBuf {
    let repo = root.join("repo");
    std::fs::create_dir_all(repo.join(".git")).expect("git marker");
    std::fs::create_dir_all(repo.join("work")).expect("work dir");
    std::fs::write(repo.join("AGENTS.md"), "REPO_ROOT_AGENTS_SENTINEL").expect("root agents");
    std::fs::write(repo.join("work/AGENTS.md"), "WORK_ROOT_AGENTS_SENTINEL").expect("work agents");
    repo.join("work")
}

/// 个人任务的指令发现只到自己的工作目录：仓库根的 AGENTS.md 不进；用户技能目录也不进。
#[tokio::test]
async fn a_personal_task_reads_only_instructions_inside_its_work_root() {
    let fixture = Fixture::new().await;
    let work = seed_repo(fixture.cwd.path());
    write_skill_sentinel(fixture.data());
    let title = "看工作目录";
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("看完了"));
    let args = serde_json::json!({
        "title": title,
        "requirement": "看这个目录",
        "dod": "看完了",
        "cwd": work.to_string_lossy(),
    });
    let task = fixture.accept_args(true, args, 0).await;
    fixture
        .host
        .task_runtime()
        .expect("任务运行时")
        .set_pump_paused(false);
    wait_until("个人任务第一次请求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains("看这个目录"))
    })
    .await;
    let body = fixture
        .router
        .bodies(true)
        .into_iter()
        .find(|body| body.contains("看这个目录"))
        .expect("ThinAgent 请求");
    assert!(
        body.contains("WORK_ROOT_AGENTS_SENTINEL"),
        "工作目录自己的 AGENTS.md 要在：{body}"
    );
    assert!(
        !body.contains("REPO_ROOT_AGENTS_SENTINEL"),
        "工作根外的 AGENTS.md 不能进个人任务：{body}"
    );
    assert!(
        !body.contains("sentinel-skill"),
        "个人任务不读用户技能目录：{body}"
    );
    assert_eq!(
        std::fs::canonicalize(&task.cwd).expect("cwd"),
        std::fs::canonicalize(&work).expect("work"),
        "任务目录就是用户点的那个"
    );
}

/// 挂了项目的任务照旧读项目根到 cwd 的指令，也读用户技能目录（D191 只排除个人任务）。
#[tokio::test]
async fn a_project_task_keeps_user_skills_and_the_repo_root_instructions() {
    let fixture = Fixture::new().await;
    let work = seed_repo(fixture.cwd.path());
    write_skill_sentinel(fixture.data());
    let project = create_project(&fixture.host, "甲项目").await;
    let title = "看项目目录";
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("看完了"));
    let args = serde_json::json!({
        "title": title,
        "requirement": "看这个项目目录",
        "dod": "看完了",
        "cwd": work.to_string_lossy(),
        "project": project,
    });
    fixture.accept_args(true, args, 0).await;
    fixture
        .host
        .task_runtime()
        .expect("任务运行时")
        .set_pump_paused(false);
    wait_until("项目任务第一次请求", || {
        fixture
            .router
            .bodies(true)
            .iter()
            .any(|body| body.contains("看这个项目目录"))
    })
    .await;
    let body = fixture
        .router
        .bodies(true)
        .into_iter()
        .find(|body| body.contains("看这个项目目录"))
        .expect("ThinAgent 请求");
    assert!(
        body.contains("WORK_ROOT_AGENTS_SENTINEL"),
        "自己的 AGENTS.md 要在：{body}"
    );
    assert!(
        body.contains("REPO_ROOT_AGENTS_SENTINEL"),
        "项目任务照旧能读项目根的 AGENTS.md：{body}"
    );
    assert!(
        body.contains("sentinel-skill"),
        "项目任务照旧读用户技能目录：{body}"
    );
}

/// 没给起点的任务用自己的空目录，不用 Kind 的主目录；~ 照 shell 展开。
#[tokio::test]
async fn a_task_without_a_cwd_gets_its_own_empty_directory_and_tilde_expands() {
    let fixture = Fixture::new().await;
    let title = "自己找答案";
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("做完了"));
    let args = serde_json::json!({
        "title": title,
        "requirement": "找答案",
        "dod": "有答案",
    });
    let task = fixture.accept_args(true, args, 0).await;
    let home = std::env::var_os("HOME").map(PathBuf::from).expect("HOME");
    assert_ne!(task.cwd, home, "不能落到 Kind 的主目录");
    assert!(
        task.cwd.starts_with(fixture.data().join("tasks")),
        "自己的空目录在数据目录下：{}",
        task.cwd.display()
    );
    assert_eq!(
        task.cwd_source.as_deref(),
        Some("task"),
        "目录来源记成任务自己的目录"
    );
    assert_eq!(
        std::fs::read_dir(&task.cwd).expect("任务目录").count(),
        0,
        "第一次用时是空的"
    );

    // 第二件：cwd 写 ~，照 shell 展开到主目录。
    let fixture = Fixture::new().await;
    let title = "看主目录";
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("看完了"));
    let args = serde_json::json!({
        "title": title,
        "requirement": "看主目录",
        "dod": "看完了",
        "cwd": "~",
    });
    let task = fixture.accept_args(true, args, 0).await;
    assert_eq!(
        std::fs::canonicalize(&task.cwd).expect("cwd"),
        std::fs::canonicalize(&home).expect("home"),
        "~ 展开成主目录"
    );
}
