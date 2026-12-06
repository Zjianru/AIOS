//!  接缝二：派给角色的任务按冻结的那一版装配（角色块/技能/工具表/模型），
//! 改版不影响已在跑的任务；停用后任务待安排写原因。

use super::*;

use model::{DeepSeekConfig, Effort};
use service::{ActionDescribeRequest, ModelFactory};

const TITLE_V1: &str = "角色装配第一件";
const TITLE_V2: &str = "角色装配第二件";
const TITLE_DISABLED: &str = "停用后的任务";

fn skill_content() -> &'static str {
    "---\nname: demo\ndescription: 演示技能：核对资料。\n---\n\n# Demo\n\n先看一手来源。\n"
}

fn role_profile(name: &str, how: &str) -> team::RoleProfile {
    team::RoleProfile {
        name: name.to_owned(),
        color: String::new(),
        summary: "核对公开资料".to_owned(),
        responsible: "负责把公开资料核对成结论".to_owned(),
        how: how.to_owned(),
        self_check: "每条结论带来源".to_owned(),
        not_do: "不编造数据".to_owned(),
        skills: vec!["demo".to_owned()],
        model: Some(team::RoleModel {
            connection: "deepseek".to_owned(),
            model: "role-model".to_owned(),
            effort: Some("high".to_owned()),
        }),
        write_files: false,
        run_commands: false,
        knowledge: vec![
            team::KnowledgeRef {
                material_id: "material-carry".to_owned(),
                mode: team::KnowledgeMode::Carry,
            },
            team::KnowledgeRef {
                material_id: "material-look".to_owned(),
                mode: team::KnowledgeMode::Look,
            },
        ],
        experience: Vec::new(),
    }
}

fn new_role(name: &str, how: &str) -> team::NewRole {
    team::NewRole {
        project_id: None,
        profile: role_profile(name, how),
        reason: "招一个帮我核对资料的人".to_owned(),
    }
}

fn role_model_row(id: &str) -> credentials::ModelRow {
    credentials::ModelRow {
        id: id.to_owned(),
        name: None,
        context_window: None,
        max_tokens: None,
        price_input: None,
        price_output: None,
        price_cache_read: None,
        price_cache_write: None,
        input: None,
        reasoning_kind: None,
        efforts: None,
        effort_table: None,
        overrides_by: Default::default(),
    }
}

/// 角色的连接/模型在 Keyring 里真实存在：开跑前按同一份可用事实核。
fn save_role_model_connection(data: &Path) {
    let identity = data.join("identity.txt");
    let keyring = credentials::Keyring::open(data, Some(&identity)).expect("keyring");
    keyring
        .save_connection(credentials::NewConnection {
            id: "deepseek".to_owned(),
            name: "DeepSeek".to_owned(),
            model: "role-model".to_owned(),
            endpoint: "https://example.invalid".to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("deepseek".to_owned()),
            models: Some(vec![role_model_row("role-model")]),
            auth_header: None,
        })
        .expect("保存角色模型连接");
}

fn has_tool(body: &str, name: &str) -> bool {
    body.contains(&format!("\"name\":\"{name}\""))
}

async fn dispatch_with_role(
    host: &RootHost,
    router: &Router,
    data: &Path,
    request_id: &str,
    call_id: &str,
    title: &str,
    role_id: &str,
    write_scope: &Path,
) -> Task {
    let args = serde_json::json!({
        "title": title,
        "quote": title,
        "requirement": title,
        "dod": "有答案",
        "cwd": write_scope.parent().expect("父目录").to_string_lossy(),
        "write_scope": write_scope.to_string_lossy(),
        "role": role_id,
    });
    router.push_kind(crate::common::tool_use_sse(
        0,
        call_id,
        "task_accept",
        &args.to_string(),
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    let message = format!("{title}，写到 {}", write_scope.display());
    host.dispatch(Call::Send(send(host, request_id, &message)))
        .await
        .expect("发送");
    let store = tasks_store(data);
    wait_until("任务出现在库里", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == title))
    })
    .await;
    store
        .all_tasks()
        .expect("任务")
        .into_iter()
        .find(|task| task.title == title)
        .expect("刚受理的任务")
}

fn bodies_for(router: &Router, title: &str) -> Vec<String> {
    router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains(title))
        .collect()
}

#[tokio::test]
async fn a_role_task_assembles_the_frozen_version_and_a_new_dispatch_uses_the_new_one() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    // 技能只装原件一条；角色技能列表里只有 demo，装配后目录不该出现别的。
    let skill_dir = data.path().join("skills").join("demo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), skill_content()).unwrap();
    // 默认角色开 bash；角色这一版两项都关，任务里冻结的 bash 也要被角色收窄。
    std::fs::write(
        data.path().join(service::settings::SETTINGS_FILE),
        r#"{"exec":{"bash":true}}"#,
    )
    .unwrap();
    save_role_model_connection(data.path());
    let role_store = team::RoleStore::open(data.path().join(team::TEAM_DB_FILE)).unwrap();
    let receipt = role_store
        .onboard("role-assembly-1", new_role("小禾", "先找一手页面"), 1_000)
        .unwrap();
    let base_url = server.uri();
    let data_dir = data.path().to_path_buf();
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.model_factory = Some(std::sync::Arc::new(
            move |selection: Option<&session::ModelSelection>| {
                let model = selection
                    .map(|selection| selection.model.clone())
                    .unwrap_or_else(|| "deepseek-flash".to_owned());
                let config = DeepSeekConfig {
                    provider: "deepseek".to_owned(),
                    base_url: base_url.clone(),
                    model,
                    max_tokens: 2048,
                    context_window: DEFAULT_CONTEXT_WINDOW,
                    effort: Effort::new("high"),
                    tool_update: Some(model::ToolUpdate::AdditionOnly),
                    supports_images: false,
                };
                Ok((
                    "deepseek".to_owned(),
                    config,
                    Some(crate::common::test_credential(&data_dir)),
                ))
            },
        ));
    })
    .await;
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    router.push_thin_for_title(
        TITLE_V1,
        report_sse(1, "call-role-report", "ready", "做完了", None),
    );
    router.push_thin_for_title(TITLE_V1, crate::common::text_sse("done"));

    let scope1 = cwd.path().join("out-1.txt");
    let task1 = dispatch_with_role(
        &host,
        &router,
        data.path(),
        "kind-role-1",
        "call-role-1",
        TITLE_V1,
        &receipt.role_id,
        &scope1,
    )
    .await;
    // 任务只记角色 id；还没开跑时「谁做」只写名字，用哪一版等接手时解析。
    assert_eq!(
        task1.role.as_ref().map(tasks::TaskRole::label),
        Some("小禾".to_owned())
    );
    assert_eq!(task1.role.as_ref().and_then(|role| role.version), None);
    // 没写明时按角色那一版冻结；任务头记来源 role（三项）。
    assert_eq!(task1.model.model, "role-model");
    let sources = task1.model_sources.as_ref().expect("角色模型也要记来源");
    assert_eq!(sources.connection, tasks::ModelSource::Role);
    assert_eq!(sources.model, tasks::ModelSource::Role);
    assert_eq!(sources.effort, tasks::ModelSource::Role);

    runtime.set_pump_paused(false);
    wait_until("第一件任务发出第一次请求", || {
        !bodies_for(&router, TITLE_V1).is_empty()
    })
    .await;
    let first = bodies_for(&router, TITLE_V1).remove(0);
    assert!(
        first.contains("负责什么：负责把公开资料核对成结论"),
        "身份块要有这一版四栏：{first}"
    );
    assert!(first.contains("怎么做：先找一手页面"), "{first}");
    assert!(
        first.contains("material-carry"),
        "带着的资料 id 要进身份块：{first}"
    );
    assert!(
        !first.contains("material-look"),
        "只「查」的资料不该进身份块：{first}"
    );
    assert!(
        first.contains("- \u{60}demo\u{60}:"),
        "技能目录只列角色配的 demo：{first}"
    );
    assert!(
        !first.contains("- \u{60}web\u{60}:") && !first.contains("- \u{60}aios-tasks\u{60}:"),
        "角色没配的技能不该进目录：{first}"
    );
    assert!(
        !has_tool(&first, "write"),
        "角色没开写文件，不给 write：{first}"
    );
    assert!(
        !has_tool(&first, "edit"),
        "角色没开写文件，不给 edit：{first}"
    );
    assert!(
        !has_tool(&first, "bash"),
        "角色没开跑命令，不给 bash：{first}"
    );
    assert!(
        !has_tool(&first, "job_output"),
        "角色没开跑命令，不给后台任务：{first}"
    );
    assert!(has_tool(&first, "read"), "任务给的只读工具照旧：{first}");
    assert!(
        first.contains("\"model\":\"role-model\""),
        "模型按角色这一版：{first}"
    );

    // 读口给同一份谁做事实。
    let response = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: None,
            task_id: task1.id.as_str().to_owned(),
            before_seq: None,
        }))
        .await
        .expect("读任务");
    let Response::TaskRead(read) = response else {
        panic!("TaskRead 响应形状不对");
    };
    let role = read.task.role.expect("任务读口要有角色");
    assert_eq!(role.name, "小禾");
    assert_eq!(role.version, Some(1));
    assert!(!role.draft);

    // 改档升到第 2 版：第一件仍用第 1 版；下一件派出去用新版。
    role_store
        .update(
            "role-assembly-update",
            &receipt.role_id,
            1,
            team::RoleUpdate {
                profile: role_profile("小禾", "先看二手来源再回头核一手"),
                change: team::ChangeRecord {
                    summary: "换了做法".to_owned(),
                    reason: "上次漏了二手来源".to_owned(),
                    decided_by: team::DecidedBy::User,
                },
            },
            2_000,
        )
        .unwrap();
    assert_eq!(
        role_store
            .current_version(&receipt.role_id)
            .unwrap()
            .unwrap()
            .version,
        2
    );
    let stored1 = tasks_store(data.path()).task(&task1.id).unwrap().unwrap();
    assert_eq!(
        stored1.role.as_ref().and_then(|role| role.version),
        None,
        "任务行不写版本，改档不往任务行上冻"
    );
    assert_eq!(
        stored1
            .latest_attempt()
            .and_then(|attempt| attempt.role.as_ref())
            .and_then(|role| role.version),
        Some(1),
        "这次 Attempt 记下开跑时用的第 1 版（D26）"
    );

    router.push_thin_for_title(
        TITLE_V2,
        report_sse(1, "call-role-report-2", "ready", "也做完了", None),
    );
    router.push_thin_for_title(TITLE_V2, crate::common::text_sse("done"));
    let scope2 = cwd.path().join("out-2.txt");
    let task2 = dispatch_with_role(
        &host,
        &router,
        data.path(),
        "kind-role-2",
        "call-role-2",
        TITLE_V2,
        &receipt.role_id,
        &scope2,
    )
    .await;
    assert_eq!(
        task2.role.as_ref().and_then(|role| role.version),
        None,
        "新派的任务也只记角色 id"
    );
    wait_until("第二件任务按第 2 版装配", || {
        bodies_for(&router, TITLE_V2)
            .iter()
            .any(|body| body.contains("先看二手来源再回头核一手"))
    })
    .await;

    // 停用：新任务仍能受理时冻结了版本；起跑前角色停了 → 待安排，写原因，不换人。
    runtime.set_pump_paused(true);
    let scope3 = cwd.path().join("out-3.txt");
    let task3 = dispatch_with_role(
        &host,
        &router,
        data.path(),
        "kind-role-3",
        "call-role-3",
        TITLE_DISABLED,
        &receipt.role_id,
        &scope3,
    )
    .await;
    role_store
        .set_status(&receipt.role_id, team::RoleStatus::Disabled, 3_000)
        .unwrap();
    runtime.set_pump_paused(false);
    let store = tasks_store(data.path());
    wait_until("停用后的任务待安排并写原因", || {
        store.task(&task3.id).ok().flatten().is_some_and(|task| {
            task.missing
                .iter()
                .any(|item| item.as_str().contains("停用了"))
                || task.latest_report().is_some_and(|report| {
                    report.state == tasks::ReportState::Blocked && report.summary.contains("停用了")
                })
        })
    })
    .await;
    let stored3 = store.task(&task3.id).unwrap().unwrap();
    let reason = stored3
        .missing
        .iter()
        .map(tasks::MissingItem::as_str)
        .collect::<Vec<_>>()
        .join("；");
    assert!(
        reason.contains("停用了")
            || stored3
                .latest_report()
                .is_some_and(|report| report.summary.contains("停用了")),
        "待安排要写停用原因：{reason}"
    );
    assert_eq!(
        stored3.role.as_ref().map(|role| role.name.as_str()),
        Some("小禾"),
        "停用不换人"
    );
    assert!(
        bodies_for(&router, TITLE_DISABLED).is_empty(),
        "停用的角色不该开出 ThinAgent 会话"
    );
}

#[tokio::test]
async fn a_graph_confirmation_card_shows_who_does_each_step() {
    let fixture = Fixture::new_with_actions().await;
    let role_store = team::RoleStore::open(fixture.data().join(team::TEAM_DB_FILE)).unwrap();
    let receipt = role_store
        .onboard("role-graph-card", new_role("小禾", "先找一手页面"), 1_000)
        .unwrap();
    let args = serde_json::json!({
        "title": "两步",
        "quote": "派个图",
        "requirement": "按顺序做两步",
        "dod": "两步都做完",
        "subtasks": [
            {"title": "第一步", "requirement": "先查", "dod": "查完", "role": receipt.role_id},
            {"title": "第二步", "requirement": "再写", "dod": "写完", "role": receipt.role_id}
        ],
        "estimate_cost_usd": 0.05,
        "estimate_minutes": 10,
    });
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-graph-role",
        "task_graph_propose",
        &args.to_string(),
    ));
    fixture
        .router
        .push_kind(crate::common::text_sse("图建好了"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-graph-role", "派个图")))
        .await
        .expect("发送");
    let store = tasks_store(fixture.data());
    wait_until("任务图落到库里", || {
        store.all_tasks().is_ok_and(|tasks| {
            tasks
                .iter()
                .any(|task| task.title == "两步" && task.arrangement.is_some())
        })
    })
    .await;
    let root = store
        .all_tasks()
        .unwrap()
        .into_iter()
        .find(|task| task.title == "两步")
        .unwrap();
    let response = fixture
        .host
        .dispatch(Call::ActionDescribe(ActionDescribeRequest {
            action: "start_task_graph".to_owned(),
            details: serde_json::json!({ "task_id": root.id }),
        }))
        .await
        .expect("看确认卡");
    let Response::ActionDescribe(describe) = response else {
        panic!("ActionDescribe 响应形状不对");
    };
    let rendered = describe
        .facts
        .iter()
        .map(|fact| format!("{}={}", fact.name, fact.value))
        .collect::<Vec<_>>()
        .join("；");
    // 图确认卡上还没开跑，只写名字；用哪一版等接手时解析。
    assert!(rendered.contains("谁做：小禾"), "{rendered}");
    assert!(rendered.contains("1. 第一步"), "{rendered}");
    assert!(rendered.contains("2. 第二步"), "{rendered}");
    // 这一轮 Kind 还在收尾时测试就结束了会报 leaky；等它把第二段脚本跑完。
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
}

/// 同一件任务被接着做（新 Attempt）时，用改档后的当前版；旧 Attempt 仍记旧版。
#[tokio::test]
async fn a_revised_role_is_used_by_the_next_attempt_of_the_same_task() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let skill_dir = data.path().join("skills").join("demo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), skill_content()).unwrap();
    save_role_model_connection(data.path());
    let role_store = team::RoleStore::open(data.path().join(team::TEAM_DB_FILE)).unwrap();
    let receipt = role_store
        .onboard("role-attempt-v1", new_role("小禾", "先找一手页面"), 1_000)
        .unwrap();
    let base_url = server.uri();
    let data_dir = data.path().to_path_buf();
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.model_factory = Some(std::sync::Arc::new(
            move |selection: Option<&session::ModelSelection>| {
                let model = selection
                    .map(|selection| selection.model.clone())
                    .unwrap_or_else(|| "deepseek-flash".to_owned());
                let config = DeepSeekConfig {
                    provider: "deepseek".to_owned(),
                    base_url: base_url.clone(),
                    model,
                    max_tokens: 2048,
                    context_window: DEFAULT_CONTEXT_WINDOW,
                    effort: Effort::new("high"),
                    tool_update: Some(model::ToolUpdate::AdditionOnly),
                    supports_images: false,
                };
                Ok((
                    "deepseek".to_owned(),
                    config,
                    Some(crate::common::test_credential(&data_dir)),
                ))
            },
        ));
    })
    .await;
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    let title = "改档后同一件任务";
    router.push_thin_for_title(
        title,
        report_sse(
            1,
            "call-attempt-blocked",
            "blocked",
            "卡在做法上",
            Some("先做哪一件？"),
        ),
    );
    router.push_thin_for_title(title, crate::common::text_sse("等你说。"));
    let scope = cwd.path().join("attempt-out.txt");
    let task = dispatch_with_role(
        &host,
        &router,
        data.path(),
        "kind-attempt-1",
        "call-attempt-1",
        title,
        &receipt.role_id,
        &scope,
    )
    .await;
    runtime.set_pump_paused(false);
    let store = tasks_store(data.path());
    wait_until("第一轮报 blocked 并收尾", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.latest_attempt()
                .is_some_and(|attempt| attempt.ended_at.is_some())
                && task
                    .latest_report()
                    .is_some_and(|report| report.state == tasks::ReportState::Blocked)
        })
    })
    .await;
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored
            .latest_attempt()
            .and_then(|attempt| attempt.role.as_ref())
            .and_then(|role| role.version),
        Some(1),
        "第一次接手记第 1 版"
    );
    assert!(
        bodies_for(&router, title)
            .iter()
            .any(|body| body.contains("怎么做：先找一手页面")),
        "第一轮的角色块是第 1 版"
    );

    role_store
        .update(
            "role-attempt-update",
            &receipt.role_id,
            1,
            team::RoleUpdate {
                profile: role_profile("小禾", "先看二手来源再回头核一手"),
                change: team::ChangeRecord {
                    summary: "换了做法".to_owned(),
                    reason: "上次漏了二手来源".to_owned(),
                    decided_by: team::DecidedBy::User,
                },
            },
            2_000,
        )
        .unwrap();
    router.push_thin_for_title(
        title,
        report_sse(2, "call-attempt-2", "ready", "按新版做完了", None),
    );
    router.push_thin_for_title(title, crate::common::text_sse("done"));

    // 同一任务接着做：开新 Attempt；席位/收尾没让出来时重试，不睡固定时长。
    let mut continued = false;
    for _ in 0..100 {
        match host
            .dispatch(Call::TaskContinue(service::TaskContinueRequest {
                task_id: task.id.as_str().to_owned(),
                note: None,
            }))
            .await
        {
            Ok(_) => {
                continued = true;
                break;
            }
            Err(error) if error.to_string().contains("没有空位或会话还在收尾") => {
                tokio::task::yield_now().await;
            }
            Err(error) => panic!("接着做：{error}"),
        }
    }
    assert!(continued, "同一任务一直接不上");
    wait_until("新 Attempt 按第 2 版装配", || {
        bodies_for(&router, title)
            .iter()
            .any(|body| body.contains("怎么做：先看二手来源再回头核一手"))
    })
    .await;
    wait_until("新 Attempt 收尾", || {
        store.task(&task.id).ok().flatten().is_some_and(|task| {
            task.runs.iter().flat_map(|run| run.attempts.iter()).count() >= 2
                && task
                    .latest_attempt()
                    .is_some_and(|attempt| attempt.ended_at.is_some())
        })
    })
    .await;
    let stored = store.task(&task.id).unwrap().unwrap();
    let attempts: Vec<&tasks::Attempt> = stored
        .runs
        .iter()
        .flat_map(|run| run.attempts.iter())
        .collect();
    assert_eq!(attempts.len(), 2, "同一任务两个 Attempt");
    assert_eq!(
        attempts[0].role.as_ref().and_then(|role| role.version),
        Some(1),
        "旧 Attempt 仍记第 1 版"
    );
    assert_eq!(
        attempts[1].role.as_ref().and_then(|role| role.version),
        Some(2),
        "新 Attempt 记第 2 版"
    );
    assert_eq!(stored.role_version_in_use(), Some(2));
    let response = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: None,
            task_id: task.id.as_str().to_owned(),
            before_seq: None,
        }))
        .await
        .expect("读任务");
    let Response::TaskRead(read) = response else {
        panic!("TaskRead 响应形状不对");
    };
    assert_eq!(
        read.task.role.expect("任务读口要有角色").version,
        Some(2),
        "任务卡写最近一次接手用的那一版"
    );
}

/// 在跑的一个 Attempt 里改档：后续请求的系统提示、工具表和消息前缀一个字不改。
#[tokio::test]
async fn a_running_attempt_keeps_its_request_prefix_after_a_revision() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let skill_dir = data.path().join("skills").join("demo");
    std::fs::create_dir_all(&skill_dir).unwrap();
    std::fs::write(skill_dir.join("SKILL.md"), skill_content()).unwrap();
    save_role_model_connection(data.path());
    let role_store = team::RoleStore::open(data.path().join(team::TEAM_DB_FILE)).unwrap();
    let receipt = role_store
        .onboard("role-prefix-v1", new_role("小禾", "先找一手页面"), 1_000)
        .unwrap();
    let base_url = server.uri();
    let data_dir = data.path().to_path_buf();
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.model_factory = Some(std::sync::Arc::new(
            move |selection: Option<&session::ModelSelection>| {
                let model = selection
                    .map(|selection| selection.model.clone())
                    .unwrap_or_else(|| "deepseek-flash".to_owned());
                let config = DeepSeekConfig {
                    provider: "deepseek".to_owned(),
                    base_url: base_url.clone(),
                    model,
                    max_tokens: 2048,
                    context_window: DEFAULT_CONTEXT_WINDOW,
                    effort: Effort::new("high"),
                    tool_update: Some(model::ToolUpdate::AdditionOnly),
                    supports_images: false,
                };
                Ok((
                    "deepseek".to_owned(),
                    config,
                    Some(crate::common::test_credential(&data_dir)),
                ))
            },
        ));
    })
    .await;
    let title = "在跑时改档";
    router.set_thin_delay(Duration::from_secs(1));
    router.push_thin_for_title(
        title,
        crate::common::tool_use_sse(
            1,
            "call-prefix-todo",
            "todo_write",
            &serde_json::json!({"todos": [{"content": "先看一眼", "status": "pending"}]})
                .to_string(),
        ),
    );
    router.push_thin_for_title(
        title,
        report_sse(2, "call-prefix-report", "ready", "做完了", None),
    );
    let scope = cwd.path().join("prefix-out.txt");
    let task = dispatch_with_role(
        &host,
        &router,
        data.path(),
        "kind-prefix-1",
        "call-prefix-1",
        title,
        &receipt.role_id,
        &scope,
    )
    .await;
    wait_until("第一次请求到达", || {
        !bodies_for(&router, title).is_empty()
    })
    .await;
    let first = bodies_for(&router, title).remove(0);
    assert!(first.contains("怎么做：先找一手页面"), "{first}");

    // 响应还在延迟里：这时改档；同一个 Attempt 的下一请求不该看到新版。
    role_store
        .update(
            "role-prefix-update",
            &receipt.role_id,
            1,
            team::RoleUpdate {
                profile: role_profile("小禾", "先看二手来源再回头核一手"),
                change: team::ChangeRecord {
                    summary: "换了做法".to_owned(),
                    reason: "上次漏了二手来源".to_owned(),
                    decided_by: team::DecidedBy::User,
                },
            },
            2_000,
        )
        .unwrap();
    wait_until("第二次请求到达", || {
        bodies_for(&router, title).len() >= 2
    })
    .await;
    let second = bodies_for(&router, title).remove(1);
    assert!(
        !second.contains("先看二手来源再回头核一手"),
        "同一个 Attempt 不换上一步没发出的新版：{second}"
    );
    let first_json: serde_json::Value = serde_json::from_str(&first).expect("第一次请求 JSON");
    let second_json: serde_json::Value = serde_json::from_str(&second).expect("第二次请求 JSON");
    assert_eq!(first_json["system"], second_json["system"], "系统提示不变");
    assert_eq!(first_json["tools"], second_json["tools"], "工具表不变");
    let first_messages = first_json["messages"].as_array().expect("messages");
    let second_messages = second_json["messages"].as_array().expect("messages");
    assert!(
        second_messages.len() >= first_messages.len(),
        "第二次请求带着前面全部消息"
    );
    assert_eq!(
        &second_messages[..first_messages.len()],
        first_messages.as_slice(),
        "已发消息前缀一个字不改"
    );
    wait_until("Attempt 收尾", || {
        tasks_store(data.path())
            .task(&task.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                task.latest_attempt()
                    .is_some_and(|attempt| attempt.ended_at.is_some())
            })
    })
    .await;
    let stored = tasks_store(data.path()).task(&task.id).unwrap().unwrap();
    assert_eq!(
        stored
            .latest_attempt()
            .and_then(|attempt| attempt.role.as_ref())
            .and_then(|role| role.version),
        Some(1),
        "这次 Attempt 仍记第 1 版"
    );
    router.clear_thin_delay();
}
/// 旧任务行没有 model_sources 时，角色模型优先：解析器、记账连接和会话统计都必须
/// 用同一份实际选中的连接；拿任务行的连接另算会让摘要/助手用量按另一条连接定价。
#[tokio::test]
async fn a_legacy_task_with_a_role_model_resolves_and_accounts_on_the_same_connection() {
    const TITLE: &str = "旧任务角色连接";
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    save_connection_with_window_and_price(data.path(), "conn-a", "legacy-a", 200_000, 1.0);
    save_connection_with_window_and_price(data.path(), "conn-b", "legacy-b", 2_000, 10.0);
    let role_store = team::RoleStore::open(data.path().join(team::TEAM_DB_FILE)).unwrap();
    let mut profile = role_profile("老角色", "照旧跑");
    profile.model = Some(team::RoleModel {
        connection: "conn-b".to_owned(),
        model: "legacy-b".to_owned(),
        effort: Some("high".to_owned()),
    });
    profile.skills = Vec::new();
    profile.knowledge = Vec::new();
    let receipt = role_store
        .onboard(
            "legacy-role-connection",
            team::NewRole {
                project_id: None,
                profile,
                reason: "旧任务沿用角色模型".to_owned(),
            },
            1_000,
        )
        .unwrap();
    let data_dir = data.path().to_path_buf();
    let base_url = server.uri();
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let factory_seen = std::sync::Arc::clone(&seen);
    let factory: ModelFactory = std::sync::Arc::new(move |wanted| {
        let selection = wanted.cloned().unwrap_or_else(|| session::ModelSelection {
            connection: "conn-a".to_owned(),
            model: "legacy-a".to_owned(),
            effort_wanted: "high".to_owned(),
        });
        factory_seen
            .lock()
            .unwrap()
            .push(format!("{}/{}", selection.connection, selection.model));
        if !matches!(selection.connection.as_str(), "conn-a" | "conn-b") {
            return Err(format!("意外的连接 {}", selection.connection));
        }
        Ok((
            selection.connection.clone(),
            DeepSeekConfig {
                provider: "custom".to_owned(),
                base_url: base_url.clone(),
                model: selection.model.clone(),
                max_tokens: 2_048,
                context_window: DEFAULT_CONTEXT_WINDOW,
                effort: Effort::new(selection.effort_wanted.clone()),
                tool_update: None,
                supports_images: false,
            },
            Some(crate::common::test_credential(&data_dir)),
        ))
    });
    let host = open_host_with(&server, data.path(), cwd.path(), |options| {
        options.identity = Some(data.path().join("identity.txt"));
        options.credentials = None;
        options.model_factory = Some(factory);
        options.config.compaction_retain_ratio = 0.16;
    })
    .await;
    let runtime = host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);
    let store = tasks_store(data.path());
    let task = store
        .create_task_once_with_role(
            NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: TITLE.to_owned(),
                requirement: "照旧跑".to_owned(),
                dod: "有结果".to_owned(),
                cwd: cwd.path().to_path_buf(),
                conversation: ConversationId::new("kind-legacy-role-connection"),
                model: ModelChoice {
                    connection: "conn-a".to_owned(),
                    model: "legacy-a".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: service::THIN_TOOLS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                flow: None,
            },
            tasks::TaskPolicy::default(),
            Vec::new(),
            Some(tasks::TaskRole {
                role_id: receipt.role_id.clone(),
                version: None,
                pinned: false,
                name: "老角色".to_owned(),
                snapshot: None,
            }),
            "legacy-role-connection",
            1_700_000_000_000,
        )
        .expect("建旧任务")
        .0;
    assert!(task.model_sources.is_none(), "旧任务行没有来源");

    router.push_thin_for_title(TITLE, crate::common::text_sse("第一轮"));
    runtime.set_pump_paused(false);
    wait_until("第一次请求", || !bodies_for(&router, TITLE).is_empty()).await;
    let first = bodies_for(&router, TITLE).remove(0);
    let first: serde_json::Value = serde_json::from_str(&first).expect("请求 JSON");
    assert_eq!(first["model"], "legacy-b", "按角色模型出站");
    assert!(
        seen.lock()
            .unwrap()
            .iter()
            .any(|item| item == "conn-b/legacy-b"),
        "解析器/工厂拿到的是角色模型：{:?}",
        seen.lock().unwrap()
    );

    // 第二轮塞一大段：conn-b 的窗口只有 2,000，越阈值后自动压缩两次；摘要跟对话
    // 连接走 conn-b，不能按任务行的 conn-a 解析或记账。
    router.push_thin_for_title(TITLE, crate::common::text_sse("压缩摘要一"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("中间"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("压缩摘要二"));
    router.push_thin_for_title(TITLE, crate::common::text_sse("又看过了"));
    host.dispatch(Call::TaskSay(service::TaskSayRequest {
        task_id: task.id.as_str().to_owned(),
        text: format!("再看看 {}", "x".repeat(400_000)),
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
    }))
    .await
    .expect("任务里说一句");
    let session_events = wait_until_summary(data.path(), &store, &task.id).await;
    let summaries: Vec<_> = session_events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::CompactionSummary {
                connection,
                model,
                usage,
                ..
            } => Some((connection.clone(), model.clone(), usage.clone())),
            _ => None,
        })
        .collect();
    assert!(!summaries.is_empty(), "窗口按 conn-b 解析后应触发压缩");
    for (connection, model, usage) in &summaries {
        assert_eq!(
            connection.as_deref(),
            Some("conn-b"),
            "摘要的解析和记账都用装配实际选中的连接"
        );
        assert_eq!(model, "legacy-b");
        assert!(usage.is_some(), "摘要请求报的用量要落日志");
    }

    let response = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: None,
            task_id: task.id.as_str().to_owned(),
            before_seq: None,
        }))
        .await
        .expect("读任务");
    let Response::TaskRead(read) = response else {
        panic!("TaskRead 响应");
    };
    let stats = read.stats.expect("任务统计");
    assert_eq!(stats.connection, "conn-b", "读面的连接也是实际选中的那条");
    assert_eq!(stats.model, "legacy-b");
    assert!(
        !stats.unpriced,
        "不下单价的连接不能把用量算成未知：{stats:?}"
    );

    // 独立字面价：每条已报用量都按 conn-b 的 10 美元/百万算；按任务行 conn-a 的
    // 1 美元/百万会差十倍。用量从事件里现取，不抄产品算出的数。
    let (input, output) = usage_totals(&session_events);
    let expected = (input as f64 + output as f64) * 10.0 / 1_000_000.0;
    assert!(
        (stats.cost_usd.expect("有价") - expected).abs() < 1e-9,
        "实际连接价：{} != {expected}",
        stats.cost_usd.unwrap()
    );
    host.shutdown().await;
}

fn save_connection_with_window_and_price(
    data: &Path,
    id: &str,
    model: &str,
    context_window: u64,
    price: f64,
) {
    let identity = data.join("identity.txt");
    let keyring = credentials::Keyring::open(data, Some(&identity)).expect("keyring");
    let mut row = role_model_row(model);
    row.context_window = Some(context_window);
    row.price_input = Some(price);
    row.price_output = Some(price);
    keyring
        .save_connection(credentials::NewConnection {
            id: id.to_owned(),
            name: id.to_owned(),
            model: model.to_owned(),
            endpoint: "https://example.invalid".to_owned(),
            api_key: "sk-test".to_owned(),
            preset: Some("custom".to_owned()),
            models: Some(vec![row]),
            auth_header: None,
        })
        .expect("保存连接");
}

async fn wait_until_summary(
    data_dir: &Path,
    store: &Store,
    task_id: &tasks::TaskId,
) -> Vec<session::Event> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        if let Some(task) = store.task(task_id).ok().flatten()
            && let Some(conversation) = task
                .latest_attempt()
                .and_then(|attempt| attempt.conversation.as_ref())
            && let Ok(session_id) = session::SessionId::parse(conversation.as_str())
            && let Ok(session) = session::SessionStore::open_read_only(data_dir, &session_id)
        {
            let events = session.events().to_vec();
            if events
                .iter()
                .any(|event| matches!(&event.kind, session::EventKind::CompactionSummary { .. }))
            {
                return events;
            }
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("等不到摘要"),
        }
    }
}

fn usage_totals(events: &[session::Event]) -> (u64, u64) {
    let mut input = 0_u64;
    let mut output = 0_u64;
    for event in events {
        let usage = match &event.kind {
            session::EventKind::AssistantMessage { usage, .. } => usage.as_ref(),
            session::EventKind::CompactionSummary { usage, .. } => usage.as_ref(),
            session::EventKind::BackgroundUsage { usage, .. } => Some(usage),
            _ => None,
        };
        if let Some(usage) = usage {
            input = input.saturating_add(usage.input_tokens.unwrap_or(0));
            output = output.saturating_add(usage.output_tokens.unwrap_or(0));
        }
    }
    (input, output)
}
