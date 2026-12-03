//! 团队读口与入职：真实角色库、项目名、team/changed 事件和重复请求。

use std::time::Duration;

use service::{
    ActionActRequest, ActionDescribeRequest, Call, ProjectCreateRequest, Response, RootHost,
    TASKS_DB_FILE, TeamActionRequest, TeamDecidedBy, TeamReadRequest, TeamRoleStatus,
};
use tasks::{
    ConversationId, ModelChoice, NewReport, NewTask, ReportOrigin, ReportState, Store, TaskPolicy,
    TaskRole,
};
use tempfile::tempdir;

fn draft(request_id: &str, name: &str, project_id: Option<String>) -> TeamActionRequest {
    TeamActionRequest {
        action: "onboard".to_owned(),
        request_id: request_id.to_owned(),
        name: name.to_owned(),
        color: String::new(),
        summary: "核对公开资料，写结论".to_owned(),
        responsible: "负责资料核对".to_owned(),
        how: "先找一手来源，再交叉核对".to_owned(),
        self_check: "每条结论都有出处".to_owned(),
        not_do: "不编造数据".to_owned(),
        skills: vec!["missing-skill".to_owned()],
        model: None,
        write_files: false,
        run_commands: false,
        knowledge: Vec::new(),
        project_id,
        role_id: None,
        original_words: "招一个帮我核对资料的人".to_owned(),
        ..Default::default()
    }
}

#[tokio::test]
async fn onboarding_writes_version_one_and_the_roster_reads_it_back() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let mut events = host.subscribe_events();

    let empty = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(empty) = empty else {
        panic!("team-read 没回 TeamRead");
    };
    assert!(empty.people.is_empty());

    let created = host
        .dispatch(Call::ProjectCreate(ProjectCreateRequest {
            name: "市场研究".to_owned(),
            goal: "看竞品".to_owned(),
            dir: None,
        }))
        .await
        .unwrap();
    let Response::ProjectCreate(project) = created else {
        panic!("project_create 没回 ProjectCreate");
    };
    let project_id = project.project.id;

    let response = host
        .dispatch(Call::TeamAction(draft(
            "req-1",
            "小禾",
            Some(project_id.clone()),
        )))
        .await
        .unwrap();
    let Response::TeamAction(response) = response else {
        panic!("team-action 没回 TeamAction");
    };
    assert_eq!(response.version, 1);
    assert_eq!(response.receipt.request_id, "req-1");
    assert_eq!(response.summary, "「小禾」入职了，第 1 版。");

    let event = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            match events.recv().await {
                Ok(event) if event.event_type == "team/changed" => break event,
                Ok(_) => continue,
                Err(error) => panic!("事件流断了：{error}"),
            }
        }
    })
    .await
    .expect("team/changed 没到");
    assert_eq!(event.data["roleId"], response.role_id);
    assert_eq!(
        event.data.as_object().map(serde_json::Map::len),
        Some(1),
        "team/changed 只带改了的 id"
    );

    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            project_id: Some(project_id.clone()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(read.people.len(), 1);
    let person = &read.people[0];
    assert_eq!(person.name, "小禾");
    assert_eq!(person.status, TeamRoleStatus::Active);
    assert_eq!(person.project_name.as_deref(), Some("市场研究"));
    assert_eq!(person.current_version, 1);
    assert_eq!(person.skills, vec!["missing-skill"], "删掉的技能照 id 留着");
    assert!(!person.working);

    let detail = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(response.role_id.clone()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(detail) = detail else {
        panic!("team-read 没回 TeamRead");
    };
    let role = detail.role.expect("带 roleId 要回角色详情");
    assert_eq!(role.versions.len(), 1);
    assert_eq!(
        role.versions[0].change.decided_by,
        TeamDecidedBy::Onboarding
    );
    assert_eq!(role.versions[0].change.reason, "招一个帮我核对资料的人");
    assert_eq!(role.versions[0].skills, vec!["missing-skill"]);
    assert_eq!(role.skill_facts.len(), 1, "当前版的技能一条事实");
    assert_eq!(role.skill_facts[0].skill, "missing-skill");
    assert_eq!(role.skill_facts[0].source, "能力页里没有");
    assert_eq!(
        role.skill_facts[0].problem.as_deref(),
        Some("能力页里没有这一条")
    );

    let retry = host
        .dispatch(Call::TeamAction(draft("req-1", "小禾", Some(project_id))))
        .await
        .unwrap();
    let Response::TeamAction(retry) = retry else {
        panic!("team-action 没回 TeamAction");
    };
    assert_eq!(retry.role_id, response.role_id, "同一个请求号只生效一次");
    assert_eq!(retry.version, response.version);

    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(read.people.len(), 1, "重复提交不能多出一个人");
}

#[tokio::test]
async fn a_project_filter_only_returns_that_projects_people_and_a_missing_role_is_reported() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;

    let created = host
        .dispatch(Call::ProjectCreate(ProjectCreateRequest {
            name: "市场研究".to_owned(),
            goal: "看竞品".to_owned(),
            dir: None,
        }))
        .await
        .unwrap();
    let Response::ProjectCreate(project) = created else {
        panic!("project_create 没回 ProjectCreate");
    };
    let project_id = project.project.id;

    host.dispatch(Call::TeamAction(draft(
        "req-a",
        "项目助手",
        Some(project_id.clone()),
    )))
    .await
    .unwrap();
    host.dispatch(Call::TeamAction(draft("req-b", "常驻助手", None)))
        .await
        .unwrap();

    let filtered = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            project_id: Some(project_id),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(filtered) = filtered else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(filtered.people.len(), 1);
    assert_eq!(filtered.people[0].name, "项目助手");

    let other = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            project_id: Some("project-nope".to_owned()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(other) = other else {
        panic!("team-read 没回 TeamRead");
    };
    assert!(other.people.is_empty());

    let missing = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some("role-nope".to_owned()),
            ..Default::default()
        }))
        .await;
    assert!(matches!(
        missing,
        Err(service::ServiceError::TeamUnavailable(_))
    ));
}

#[tokio::test]
async fn the_registered_h01_action_writes_the_same_first_version() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let mut options = crate::common::options(&data);
    options.actions = std::sync::Arc::new(service::ActionRegistry::settings(data.clone(), None));
    let host = RootHost::open(options, 1_000).await;
    let details = serde_json::to_value(draft("req-action", "行动型", None)).unwrap();

    let described = host
        .dispatch(Call::ActionDescribe(ActionDescribeRequest {
            action: "team_onboard".to_owned(),
            details: details.clone(),
        }))
        .await
        .unwrap();
    let Response::ActionDescribe(described) = described else {
        panic!("action-describe 没回 ActionDescribe");
    };
    assert!(
        described
            .facts
            .iter()
            .any(|fact| fact.name == "姓名" && fact.value == "行动型"),
        "卡上由程序填姓名：{:?}",
        described.facts
    );

    let acted = host
        .dispatch(Call::ActionAct(ActionActRequest {
            action: "team_onboard".to_owned(),
            details,
        }))
        .await
        .unwrap();
    let Response::ActionAct(acted) = acted else {
        panic!("action-act 没回 ActionAct");
    };
    assert_eq!(acted.data["version"], 1);
    assert_eq!(acted.data["receipt"]["requestId"], "req-action");

    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(read.people.len(), 1);
    assert_eq!(read.people[0].name, "行动型");
}

#[tokio::test]
async fn onboarding_card_does_not_show_empty_placeholders() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let mut options = crate::common::options(&data);
    options.actions = std::sync::Arc::new(service::ActionRegistry::settings(data.clone(), None));
    let host = RootHost::open(options, 1_000).await;
    let mut empty = draft("req-empty-card", "空卡", None);
    empty.responsible = String::new();
    empty.how = String::new();
    empty.self_check = String::new();
    empty.not_do = String::new();
    empty.skills = Vec::new();
    let details = serde_json::to_value(empty).unwrap();
    let described = host
        .dispatch(Call::ActionDescribe(ActionDescribeRequest {
            action: "team_onboard".to_owned(),
            details,
        }))
        .await
        .unwrap();
    let Response::ActionDescribe(described) = described else {
        panic!("action-describe 没回 ActionDescribe");
    };
    let values: Vec<&str> = described
        .facts
        .iter()
        .map(|fact| fact.value.as_str())
        .collect();
    assert!(
        values.iter().all(|value| !value.contains("（空）")),
        "卡片不写「（空）」：{values:?}"
    );
    assert!(
        described
            .facts
            .iter()
            .any(|fact| fact.name == "负责什么" && fact.value == "还没写"),
        "空的四栏写「还没写」：{:?}",
        described.facts
    );
}

#[tokio::test]
async fn roster_derives_working_and_recent_delivery_from_role_tasks() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let created = host
        .dispatch(Call::TeamAction(draft("req-roster", "小禾", None)))
        .await
        .unwrap();
    let Response::TeamAction(created) = created else {
        panic!("team-action 没回 TeamAction");
    };
    let store = Store::open(data.join(TASKS_DB_FILE)).unwrap();
    let task = |title: &str| NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "把资料核对完".to_owned(),
        dod: "有结论和出处".to_owned(),
        cwd: data.clone(),
        conversation: ConversationId::new("kind-roster"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    };
    let role = TaskRole {
        role_id: created.role_id.clone(),
        version: Some(1),
        pinned: true,
        name: "小禾".to_owned(),
        snapshot: None,
    };
    let (pending, _) = store
        .create_task_once_with_role(
            task("在做的事"),
            TaskPolicy::default(),
            Vec::new(),
            Some(role.clone()),
            "roster-pending",
            1_000,
        )
        .unwrap();

    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    let person = &read.people[0];
    assert!(person.working, "排队/在跑的任务算在做");
    assert_eq!(person.working_task.as_deref(), Some("在做的事"));
    assert!(person.recent.is_none(), "还没交过东西");

    let attempt = store.begin_attempt(&pending.id, 1_100).unwrap();
    let report = store
        .record_report(
            &pending.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Executor,
                summary: "交给你看".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_200,
        )
        .unwrap();
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    let person = &read.people[0];
    assert!(!person.working, "交了结果就不在「在做」");
    let recent = person.recent.as_ref().expect("最近交了什么");
    assert_eq!(recent.word, "在等你看");
    assert_eq!(recent.title, "在做的事");
    assert_eq!(recent.at, 1_200);

    store.accept(&pending.id, &report, 1_300).unwrap();
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    let recent = read.people[0].recent.as_ref().expect("最近交了什么");
    assert_eq!(recent.word, "通过");
    assert_eq!(recent.title, "在做的事");
}

fn role_task(cwd: &std::path::Path, title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "把资料核对完".to_owned(),
        dod: "有结论和出处".to_owned(),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-role-profile"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn graph_subtask(
    cwd: &std::path::Path,
    title: &str,
    after: Vec<usize>,
    milestone: bool,
) -> tasks::NewSubtask {
    tasks::NewSubtask {
        task: role_task(cwd, title),
        policy: TaskPolicy::default(),
        after,
        milestone,
        program_gate: Vec::new(),
    }
}

fn drain_launches(store: &Store, now: i64) {
    while let Some(claim) = store.claim_effect(tasks::EffectKind::Launch, now).unwrap() {
        store.complete_effect(&claim).unwrap();
    }
}

#[tokio::test]
async fn role_profile_derives_history_words_and_stats_from_role_tasks() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let created = host
        .dispatch(Call::TeamAction(draft("req-profile", "小禾", None)))
        .await
        .unwrap();
    let Response::TeamAction(created) = created else {
        panic!("team-action 没回 TeamAction");
    };
    let store = Store::open(data.join(TASKS_DB_FILE)).unwrap();
    let role = TaskRole {
        role_id: created.role_id.clone(),
        version: Some(1),
        pinned: true,
        name: "小禾".to_owned(),
        snapshot: None,
    };
    let root = store
        .create_graph_once_with_roles(
            tasks::NewGraph {
                root: role_task(&data, "核价"),
                subtasks: vec![
                    graph_subtask(&data, "查竞品", Vec::new(), false),
                    graph_subtask(&data, "独立核查", vec![0], true),
                ],
            },
            Vec::new(),
            &[Some(role.clone()), None],
            "call-role-profile",
            2_000,
        )
        .unwrap()
        .0;
    store.confirm_graph(&root.id, 2_001).unwrap();
    drain_launches(&store, 2_002);
    let children = store.children(&root.id).unwrap();
    let guarded = children
        .iter()
        .find(|task| task.title == "查竞品")
        .expect("被把关任务");
    let gate = children
        .iter()
        .find(|task| task.title == "独立核查")
        .expect("门");

    let attempt = store.begin_attempt(&guarded.id, 2_100).unwrap();
    store
        .record_report(
            &guarded.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "三家的价格和来源".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            2_101,
        )
        .unwrap();
    store
        .end_attempt(&guarded.id, attempt, 2_102, tasks::AttemptEnd::Reported)
        .unwrap();
    let guarded_now = store.task(&guarded.id).unwrap().unwrap();
    let latest = guarded_now.latest_report().cloned().unwrap();
    drain_launches(&store, 2_103);
    let candidate = tasks::GateCandidate {
        report_id: latest.id.clone(),
        requirement_version: latest.version,
    };
    let gate_attempt = store
        .begin_attempt_with(
            &gate.id,
            2_110,
            tasks::AttemptTrigger::GateRecheck {
                candidate: candidate.clone(),
            },
            vec![tasks::Handoff {
                report_id: latest.id.clone(),
                requirement_version: latest.version,
                summary: latest.summary.clone(),
            }],
        )
        .unwrap();
    store
        .record_report(
            &gate.id,
            gate_attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "核完了".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            2_111,
        )
        .unwrap();
    store
        .end_attempt(&gate.id, gate_attempt, 2_112, tasks::AttemptEnd::Reported)
        .unwrap();
    let gate_now = store.task(&gate.id).unwrap().unwrap();
    let gate_report = gate_now.latest_report().cloned().unwrap();
    store
        .judge_gate(
            &gate.id,
            &gate_report.id,
            tasks::GateConclusion::NeedsFix,
            Some("没比内存占用".to_owned()),
            2_120,
        )
        .unwrap();

    // 还有一件在做的：草稿/在跑的任务进「手上的事」，不进交付计数。
    store
        .create_task_once_with_role(
            role_task(&data, "在做的事"),
            TaskPolicy::default(),
            Vec::new(),
            Some(role),
            "call-role-pending",
            2_200,
        )
        .unwrap();

    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(created.role_id.clone()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    let role_view = read.role.expect("角色详情");
    assert!(role_view.joined_at > 0, "入职日取第 1 版的写入时间");
    let bounced = role_view
        .works
        .iter()
        .find(|work| work.title == "查竞品")
        .expect("履历里有被把关的那件");
    assert_eq!(bounced.word, "打回");
    assert_eq!(bounced.gives, "三家的价格和来源");
    assert_eq!(bounced.why.as_deref(), Some("没比内存占用"));
    assert_eq!(bounced.at, 2_120, "打回时间记判定时间");
    assert_eq!(bounced.requirement, "把资料核对完");
    assert_eq!(bounced.dod, "有结论和出处");
    assert_eq!(role_view.stats.done, 1);
    assert_eq!(role_view.stats.delivered, 0);
    assert_eq!(role_view.stats.bounced, 1);
    assert!(
        role_view.active.iter().any(|work| work.title == "在做的事"),
        "在做的任务进手上的事：{:?}",
        role_view.active
    );
    assert!(
        !role_view.works.iter().any(|work| work.title == "独立核查"),
        "门不是角色的活"
    );

    let roster = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(roster) = roster else {
        panic!("team-read 没回 TeamRead");
    };
    let person = &roster.people[0];
    assert!(
        person.working_task.is_some() || person.working,
        "名册有在做的"
    );
    let recent = person.recent.as_ref().expect("最近交了什么");
    assert_eq!(recent.word, "打回");
    assert_eq!(recent.summary, "三家的价格和来源");
}

#[tokio::test]
async fn revise_action_writes_a_version_and_rejects_a_stale_page() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let mut options = crate::common::options(&data);
    options.actions = std::sync::Arc::new(service::ActionRegistry::settings(data.clone(), None));
    let host = RootHost::open(options, 1_000).await;
    let created = host
        .dispatch(Call::TeamAction(draft("req-revise-onboard", "小禾", None)))
        .await
        .unwrap();
    let Response::TeamAction(created) = created else {
        panic!("team-action 没回 TeamAction");
    };
    let details = serde_json::json!({
        "requestId": "req-revise",
        "roleId": created.role_id,
        "expectedVersion": 1,
        "name": "小禾",
        "color": "",
        "summary": "核对公开资料，写结论",
        "responsible": "负责资料核对",
        "how": "先找一手来源，再交叉核对",
        "selfCheck": "每条结论都有出处",
        "notDo": "不编造数据",
        "skills": ["web"],
        "model": null,
        "writeFiles": true,
        "runCommands": false,
        "knowledge": [],
        "projectId": null,
        "changeSummary": "加了技能 web，打开写文件",
        "changeReason": "你说要它能查网页、写结论文件",
        "decidedBy": "kind-approved",
        "originalWords": ""
    });
    let described = host
        .dispatch(Call::ActionDescribe(ActionDescribeRequest {
            action: "team_revise".to_owned(),
            details: details.clone(),
        }))
        .await
        .unwrap();
    let Response::ActionDescribe(described) = described else {
        panic!("action-describe 没回 ActionDescribe");
    };
    let fact = |name: &str| {
        described
            .facts
            .iter()
            .find(|fact| fact.name == name)
            .map(|fact| fact.value.clone())
            .unwrap_or_default()
    };
    assert_eq!(fact("版本"), "第 1 版 → 第 2 版");
    assert_eq!(fact("技能"), "missing-skill → web");
    assert_eq!(fact("写文件"), "不能 → 能");
    assert_eq!(fact("谁定的"), "Kind 起草，你点头");

    let acted = host
        .dispatch(Call::ActionAct(ActionActRequest {
            action: "team_revise".to_owned(),
            details: details.clone(),
        }))
        .await
        .unwrap();
    let Response::ActionAct(acted) = acted else {
        panic!("action-act 没回 ActionAct");
    };
    assert_eq!(acted.data["version"], 2);
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(created.role_id.clone()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    let role = read.role.expect("角色详情");
    let changed = role.versions.last().expect("第 2 版");
    assert_eq!(changed.version, 2);
    assert_eq!(changed.change.decided_by, TeamDecidedBy::KindApproved);
    assert_eq!(changed.change.summary, "加了技能 web，打开写文件");
    assert_eq!(changed.change.reason, "你说要它能查网页、写结论文件");
    assert_eq!(changed.skills, vec!["web"]);
    assert!(changed.write_files);

    // 页面停在旧版本：同一份保存要被拒绝，正式版本不动。
    let stale = serde_json::json!({
        "requestId": "req-revise-stale",
        "roleId": created.role_id,
        "expectedVersion": 1,
        "name": "小禾",
        "color": "",
        "summary": "核对公开资料，写结论",
        "responsible": "负责资料核对",
        "how": "先找一手来源",
        "selfCheck": "每条结论都有出处",
        "notDo": "不编造数据",
        "skills": [],
        "model": null,
        "writeFiles": false,
        "runCommands": false,
        "knowledge": [],
        "projectId": null,
        "changeSummary": "把技能去掉",
        "changeReason": "页面停在旧版本",
        "originalWords": ""
    });
    let rejected = host
        .dispatch(Call::ActionAct(ActionActRequest {
            action: "team_revise".to_owned(),
            details: stale,
        }))
        .await;
    let message = rejected.expect_err("过期的保存要被拒绝").to_string();
    assert!(
        message.contains("第 2 版")
            && message.contains("第 1 版")
            && message.contains("草稿没保存"),
        "拒绝要说清版本和草稿：{message}"
    );
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(created.role_id),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(
        read.role.expect("角色详情").current_version,
        2,
        "过期写入不覆盖正式版本"
    );
}

#[tokio::test]
async fn revising_a_field_keeps_the_existing_experience() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let mut options = crate::common::options(&data);
    options.actions = std::sync::Arc::new(service::ActionRegistry::settings(data.clone(), None));
    let host = RootHost::open(options, 1_000).await;
    let created = host
        .dispatch(Call::TeamAction(draft("req-exp-onboard", "小禾", None)))
        .await
        .unwrap();
    let Response::TeamAction(created) = created else {
        panic!("team-action 没回 TeamAction");
    };
    let store = team::RoleStore::open(data.join(team::TEAM_DB_FILE)).unwrap();
    let current = store
        .current_version(&created.role_id)
        .unwrap()
        .expect("第 1 版");
    let mut profile = current.profile.clone();
    profile.experience = vec![team::ExperienceRef {
        task_id: "task-exp".to_owned(),
        task_version: 1,
        note: "先问最在意哪一项".to_owned(),
    }];
    store
        .update(
            "req-exp-seed",
            &created.role_id,
            1,
            team::RoleUpdate {
                profile,
                change: team::ChangeRecord {
                    summary: "记一条经验".to_owned(),
                    reason: "你同意记下".to_owned(),
                    decided_by: team::DecidedBy::KindApproved,
                },
            },
            2_000,
        )
        .unwrap();

    let details = serde_json::json!({
        "requestId": "req-exp-revise",
        "roleId": created.role_id,
        "expectedVersion": 2,
        "name": "小禾",
        "color": "",
        "summary": "核对公开资料，写结论",
        "responsible": "负责资料核对",
        "how": "先看二手来源再回到一手",
        "selfCheck": "每条结论都有出处",
        "notDo": "不编造数据",
        "skills": ["missing-skill"],
        "model": null,
        "writeFiles": false,
        "runCommands": false,
        "knowledge": [],
        "projectId": null,
        "changeSummary": "改了「怎么做」",
        "changeReason": "你说先看别人怎么讲",
        "decidedBy": "user",
        "originalWords": ""
    });
    let acted = host
        .dispatch(Call::ActionAct(ActionActRequest {
            action: "team_revise".to_owned(),
            details,
        }))
        .await
        .unwrap();
    let Response::ActionAct(acted) = acted else {
        panic!("action-act 没回 ActionAct");
    };
    assert_eq!(acted.data["version"], 3);
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(created.role_id),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    let role = read.role.expect("角色详情");
    let latest = role.versions.last().expect("第 3 版");
    assert_eq!(latest.experience.len(), 1, "改别的字段不能清掉经验");
    assert_eq!(latest.experience[0].note, "先问最在意哪一项");
}

#[tokio::test]
async fn set_status_action_uses_the_same_entry_as_the_command() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let mut options = crate::common::options(&data);
    options.actions = std::sync::Arc::new(service::ActionRegistry::settings(data.clone(), None));
    let host = RootHost::open(options, 1_000).await;
    let created = host
        .dispatch(Call::TeamAction(draft("req-status-onboard", "小禾", None)))
        .await
        .unwrap();
    let Response::TeamAction(created) = created else {
        panic!("team-action 没回 TeamAction");
    };
    let details = serde_json::json!({
        "requestId": "req-status",
        "roleId": created.role_id,
        "status": "disabled",
    });
    let described = host
        .dispatch(Call::ActionDescribe(ActionDescribeRequest {
            action: "team_set_status".to_owned(),
            details: details.clone(),
        }))
        .await
        .unwrap();
    let Response::ActionDescribe(described) = described else {
        panic!("action-describe 没回 ActionDescribe");
    };
    assert!(
        described
            .facts
            .iter()
            .any(|fact| fact.name == "状态" && fact.value == "在岗 → 停用"),
        "卡上由程序写状态：{:?}",
        described.facts
    );
    host.dispatch(Call::ActionAct(ActionActRequest {
        action: "team_set_status".to_owned(),
        details,
    }))
    .await
    .unwrap();
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(read.people[0].status, TeamRoleStatus::Disabled);
}

#[tokio::test]
async fn probation_stays_off_the_roster_until_onboarded_and_can_be_discarded() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;
    let mut trial = draft("req-probation", "小禾", None);
    trial.action = "probation".to_owned();
    let response = host.dispatch(Call::TeamAction(trial)).await.unwrap();
    let Response::TeamAction(response) = response else {
        panic!("team-action 没回 TeamAction");
    };
    assert_eq!(response.status, Some(TeamRoleStatus::Probation));
    assert_eq!(response.version, 0);
    let role_id = response.role_id;

    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert!(read.people.is_empty(), "试岗草稿不进名册");
    let detail = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(role_id.clone()),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamRead(detail) = detail else {
        panic!("team-read 没回 TeamRead");
    };
    let role = detail.role.expect("草稿角色详情");
    assert_eq!(role.status, TeamRoleStatus::Probation);
    assert!(role.versions.is_empty(), "草稿没有正式版本");

    let mut onboard = TeamActionRequest {
        action: "onboard-draft".to_owned(),
        request_id: "req-onboard-draft".to_owned(),
        role_id: Some(role_id.clone()),
        ..Default::default()
    };
    onboard.original_words = String::new();
    let onboarded = host.dispatch(Call::TeamAction(onboard)).await.unwrap();
    let Response::TeamAction(onboarded) = onboarded else {
        panic!("team-action 没回 TeamAction");
    };
    assert_eq!(onboarded.status, Some(TeamRoleStatus::Active));
    assert_eq!(onboarded.version, 1);
    let read = host
        .dispatch(Call::TeamRead(TeamReadRequest::default()))
        .await
        .unwrap();
    let Response::TeamRead(read) = read else {
        panic!("team-read 没回 TeamRead");
    };
    assert_eq!(read.people.len(), 1, "入职后进名册");
    assert_eq!(read.people[0].current_version, 1);

    let mut discard_trial = draft("req-discard-role", "阿木", None);
    discard_trial.action = "probation".to_owned();
    let discarded = host
        .dispatch(Call::TeamAction(discard_trial))
        .await
        .unwrap();
    let Response::TeamAction(discarded) = discarded else {
        panic!("team-action 没回 TeamAction");
    };
    let discard = TeamActionRequest {
        action: "discard-draft".to_owned(),
        request_id: "req-discard".to_owned(),
        role_id: Some(discarded.role_id.clone()),
        ..Default::default()
    };
    let response = host.dispatch(Call::TeamAction(discard)).await.unwrap();
    let Response::TeamAction(response) = response else {
        panic!("team-action 没回 TeamAction");
    };
    assert!(response.status.is_none());
    let detail = host
        .dispatch(Call::TeamRead(TeamReadRequest {
            role_id: Some(discarded.role_id),
            ..Default::default()
        }))
        .await;
    assert!(detail.is_err(), "丢掉的草稿按 id 读不到");
}
