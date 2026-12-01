use super::*;

#[test]
fn protocol_version_is_62() {
    assert_eq!(
        PROTOCOL_VERSION, 62,
        "协议 62：能力页上游决定 skill-upstream-decide；61 是 skill-list / skill-read / skill-file-read；60 是 RewindRequest.taskId（任务对话的恢复连文件一起退）；59 是 RewindApplied.files（恢复文件后的照实说明），58 是 MonitorSnapshotResponse.personalRings（个人任务的环），57 是 file-reveal 请求/响应 + project_rings，56 是里程碑门检查事实（D183/D184），55 是联网搜索调度只留 perProvider，54 是监控排行行，53 是消息来源"
    );
}

#[test]
fn project_calls_use_the_specified_wire_methods() {
    let list: Call = serde_json::from_str(r#"{"method":"project_list"}"#).unwrap();
    assert!(matches!(list, Call::ProjectList(_)));
    let create: Call =
        serde_json::from_str(r#"{"method":"project_create","name":"甲","goal":"乙"}"#).unwrap();
    assert!(matches!(create, Call::ProjectCreate(_)));
    let update: Call =
        serde_json::from_str(r#"{"method":"project_update","id":"p1","name":"甲","goal":"乙"}"#)
            .unwrap();
    assert!(matches!(update, Call::ProjectUpdate(_)));
    let set: Call =
        serde_json::from_str(r#"{"method":"task_set_project","taskId":"t1","projectId":null}"#)
            .unwrap();
    assert!(matches!(set, Call::TaskSetProject(_)));
    let response = serde_json::to_value(Response::ProjectList(ProjectListResponse {
        projects: Vec::new(),
    }))
    .unwrap();
    assert_eq!(response["method"], "project_list");
}
