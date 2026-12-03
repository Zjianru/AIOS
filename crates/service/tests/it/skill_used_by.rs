//! 能力「谁在用」：从角色当前版技能和流程当前版步骤技能推，不另存。
//!
//! 角色改名读新名、换版后旧技能不再出现；流程只认当前版；Kind 和页面是同一份。

use std::path::Path;

use serde_json::json;
use service::{
    Call, Response, RootHost, SkillListRequest, SkillListResponse, SkillReadRequest,
    SkillUsedByView, TeamActionRequest, TeamDecidedBy, TeamRoleStatus,
};
use tempfile::tempdir;

fn write_skill(data: &Path, id: &str) {
    let dir = data.join("skills").join(id);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        format!("---\nname: {id}\ndescription: {id} 的说明\n---\n\n# {id}\n"),
    )
    .unwrap();
}

async fn list(host: &RootHost) -> SkillListResponse {
    let response = host
        .dispatch(Call::SkillList(SkillListRequest {}))
        .await
        .unwrap();
    let Response::SkillList(list) = response else {
        panic!("skill-list 没回 SkillList");
    };
    list
}

fn used_by(list: &SkillListResponse, skill_id: &str) -> SkillUsedByView {
    list.skills
        .iter()
        .find(|row| row.id == skill_id)
        .unwrap_or_else(|| panic!("列表里没有 {skill_id}"))
        .used_by
        .clone()
}

async fn onboard(host: &RootHost, name: &str, skills: &[&str], request_id: &str) -> String {
    let response = host
        .dispatch(Call::TeamAction(TeamActionRequest {
            action: "onboard".to_owned(),
            request_id: request_id.to_owned(),
            name: name.to_owned(),
            summary: "核对资料".to_owned(),
            responsible: "负责核对".to_owned(),
            how: "先找一手来源".to_owned(),
            self_check: "每条带来源".to_owned(),
            not_do: "不编造".to_owned(),
            skills: skills.iter().map(|skill| (*skill).to_owned()).collect(),
            project_id: None,
            original_words: "招一个核对资料的人".to_owned(),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamAction(response) = response else {
        panic!("team-action 没回 TeamAction");
    };
    response.role_id
}

async fn revise(
    host: &RootHost,
    role_id: &str,
    expected_version: u32,
    name: &str,
    skills: &[&str],
    request_id: &str,
) {
    let response = host
        .dispatch(Call::TeamAction(TeamActionRequest {
            action: "update".to_owned(),
            request_id: request_id.to_owned(),
            role_id: Some(role_id.to_owned()),
            expected_version: Some(expected_version),
            name: name.to_owned(),
            summary: "核对资料".to_owned(),
            responsible: "负责核对".to_owned(),
            how: "先找一手来源".to_owned(),
            self_check: "每条带来源".to_owned(),
            not_do: "不编造".to_owned(),
            skills: skills.iter().map(|skill| (*skill).to_owned()).collect(),
            project_id: None,
            change_summary: Some("e2e 改档".to_owned()),
            change_reason: Some("用户要在能力页看到新名字".to_owned()),
            decided_by: Some(TeamDecidedBy::User),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamAction(response) = response else {
        panic!("team-action 没回 TeamAction");
    };
    assert_eq!(response.version, expected_version + 1);
}

async fn set_status(host: &RootHost, role_id: &str, status: TeamRoleStatus, request_id: &str) {
    let response = host
        .dispatch(Call::TeamAction(TeamActionRequest {
            action: "set-status".to_owned(),
            request_id: request_id.to_owned(),
            role_id: Some(role_id.to_owned()),
            status: Some(status),
            ..Default::default()
        }))
        .await
        .unwrap();
    let Response::TeamAction(response) = response else {
        panic!("team-action 没回 TeamAction");
    };
    assert_eq!(response.status, Some(status));
}

fn flow_graph(name: &str, skills: &[&str]) -> serde_json::Value {
    json!({
        "lines": [{"id": "s1", "index": 1, "name": "一件事", "what": "", "color": "#1AA3BA"}],
        "nodes": [
            {"id": "start", "kind": "start", "name": "起点", "lines": ["s1"], "start": "manual", "goal": "核对定价", "goalBy": "kind"},
            {"id": "a", "kind": "station", "name": name, "lines": ["s1"], "skills": skills, "give": "条目"},
            {"id": "end", "kind": "end", "name": "终点", "lines": ["s1"], "result": [{"name": "对比表"}]}
        ],
        "edges": [
            {"id": "e1", "source": "start", "target": "a", "lineId": "s1"},
            {"id": "e2", "source": "a", "target": "end", "lineId": "s1"}
        ]
    })
}

async fn create_flow(
    host: &RootHost,
    name: &str,
    step: &str,
    skills: &[&str],
    request_id: &str,
) -> String {
    let response = host
        .dispatch(Call::FlowAction(
            serde_json::from_value(json!({
                "method": "flow-action",
                "action": "create",
                "requestId": request_id,
                "name": name,
                "graph": flow_graph(step, skills)
            }))
            .unwrap(),
        ))
        .await
        .unwrap();
    let Response::FlowAction(response) = response else {
        panic!("flow-action 没回 FlowAction");
    };
    response.flow_id
}

async fn save_flow(
    host: &RootHost,
    flow_id: &str,
    expected_version: u32,
    name: &str,
    step: &str,
    skills: &[&str],
    request_id: &str,
) {
    let response = host
        .dispatch(Call::FlowAction(
            serde_json::from_value(json!({
                "method": "flow-action",
                "action": "save",
                "requestId": request_id,
                "flowId": flow_id,
                "expectedVersion": expected_version,
                "name": name,
                "note": "e2e 改一步",
                "graph": flow_graph(step, skills)
            }))
            .unwrap(),
        ))
        .await
        .unwrap();
    let Response::FlowAction(response) = response else {
        panic!("flow-action 没回 FlowAction");
    };
    assert_eq!(response.version, expected_version + 1);
}

#[tokio::test]
async fn used_by_follows_role_and_flow_current_versions_and_never_stores_a_copy() {
    let dir = tempdir().unwrap();
    let data = dir.path().join("data");
    write_skill(&data, "demo");
    write_skill(&data, "demo-two");
    // Kind 自带、默认角色带的 heldBy：目录叫 aios-guide 就会被认成 Kind 用的。
    write_skill(&data, "aios-guide");
    let host = RootHost::open(crate::common::options(&data), 1_000).await;

    let before = list(&host).await;
    assert!(
        used_by(&before, "demo").roles.is_empty() && used_by(&before, "demo").steps.is_empty(),
        "没人配就是空的"
    );
    assert!(
        !data.join(team::TEAM_DB_FILE).exists() && !data.join(flows::FLOWS_DB_FILE).exists(),
        "只是读能力页，不该顺手建团队/流程库"
    );
    let guide = before
        .skills
        .iter()
        .find(|row| row.id == "aios-guide")
        .expect("aios-guide 在列表里");
    assert_eq!(guide.held_by.as_deref(), Some("Kind"));
    assert!(guide.used_by.roles.is_empty() && guide.used_by.steps.is_empty());

    let role_id = onboard(&host, "小禾", &["demo"], "req-used-by-role").await;
    let listed = list(&host).await;
    let demo = used_by(&listed, "demo");
    assert_eq!(demo.roles.len(), 1);
    assert_eq!(demo.roles[0].role_id, role_id);
    assert_eq!(demo.roles[0].role_name, "小禾");
    assert!(demo.steps.is_empty(), "还没建流程");

    // 流程当前版的那一步；能力详情和列表是同一份。
    let flow_id = create_flow(&host, "定价流程", "收集", &["demo"], "req-used-by-flow").await;
    let listed = list(&host).await;
    let demo = used_by(&listed, "demo");
    assert_eq!(demo.steps.len(), 1);
    assert_eq!(demo.steps[0].flow_id, flow_id);
    assert_eq!(demo.steps[0].flow_name, "定价流程");
    assert_eq!(demo.steps[0].step_id, "a");
    assert_eq!(demo.steps[0].step_name, "收集");
    let read = host
        .dispatch(Call::SkillRead(SkillReadRequest {
            skill_id: "demo".to_owned(),
            place: None,
            version: None,
        }))
        .await
        .unwrap();
    let Response::SkillRead(read) = read else {
        panic!("skill-read 没回 SkillRead");
    };
    assert_eq!(read.skill.used_by, demo, "页面详情和列表同一份");

    // 角色改名：同一版还是它，名字跟着变。
    revise(
        &host,
        &role_id,
        1,
        "小禾改",
        &["demo"],
        "req-used-by-rename",
    )
    .await;
    let listed = list(&host).await;
    let demo = used_by(&listed, "demo");
    assert_eq!(demo.roles[0].role_name, "小禾改", "改名后读新名");

    // 停用的角色照列（档案还在），带状态让页面能跟「停用了」；重新启用回来。
    set_status(
        &host,
        &role_id,
        TeamRoleStatus::Disabled,
        "req-used-by-disable",
    )
    .await;
    let listed = list(&host).await;
    let demo = used_by(&listed, "demo");
    assert_eq!(demo.roles[0].status, Some(TeamRoleStatus::Disabled));
    assert_eq!(demo.roles[0].role_name, "小禾改");
    set_status(
        &host,
        &role_id,
        TeamRoleStatus::Active,
        "req-used-by-enable",
    )
    .await;
    let listed = list(&host).await;
    assert_eq!(
        used_by(&listed, "demo").roles[0].status,
        Some(TeamRoleStatus::Active),
        "重新启用后状态跟着回来"
    );

    // 角色新版不再配 demo：谁在用里就不再出它，旧版不算。
    revise(&host, &role_id, 2, "小禾改", &[], "req-used-by-drop").await;
    let listed = list(&host).await;
    let demo = used_by(&listed, "demo");
    assert!(demo.roles.is_empty(), "只认当前版：{demo:?}");

    // 流程新版去掉那一步的技能：步骤也不再算；流程名改了读新名。
    save_flow(
        &host,
        &flow_id,
        1,
        "定价流程改",
        "收集",
        &[],
        "req-used-by-flow-save",
    )
    .await;
    let listed = list(&host).await;
    let demo = used_by(&listed, "demo");
    assert!(demo.steps.is_empty(), "只认流程当前版：{demo:?}");

    // 换到 demo-two：新技能的「谁在用」里能看到改过名字的流程和步骤。
    save_flow(
        &host,
        &flow_id,
        2,
        "定价流程改",
        "收集",
        &["demo-two"],
        "req-used-by-flow-two",
    )
    .await;
    let listed = list(&host).await;
    let two = used_by(&listed, "demo-two");
    assert_eq!(two.steps.len(), 1);
    assert_eq!(two.steps[0].flow_name, "定价流程改");
    assert_eq!(two.steps[0].step_name, "收集");
}
