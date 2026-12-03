//! 团队读口与入职：真实角色库、项目名、team/changed 事件和重复请求。

use std::time::Duration;

use service::{
    ActionActRequest, ActionDescribeRequest, Call, ProjectCreateRequest, Response, RootHost,
    TeamActionRequest, TeamDecidedBy, TeamReadRequest, TeamRoleStatus,
};
use tempfile::tempdir;

fn draft(request_id: &str, name: &str, project_id: Option<String>) -> TeamActionRequest {
    TeamActionRequest {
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
        original_words: "招一个帮我核对资料的人".to_owned(),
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
