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
    };
    let role = TaskRole {
        role_id: created.role_id.clone(),
        version: Some(1),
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
