use super::*;

#[test]
fn protocol_version_is_67() {
    assert_eq!(
        PROTOCOL_VERSION, 67,
        "协议 67：压缩后上下文（compaction/summary 加 context，只增可选字段；右栏/圆环在压缩完成瞬间变小）；66 是能力页最近用到（SkillUseView 加 taskTitle/projectName/result，只增可选字段）；65 是上下文事实（ContextUsage 加 compactAt/maxOutput/estimated + 八块逐项 sections，assistant/message 的 contextParts 同口径带 used/window）；64 是能力页导入/复制版写命令，63 是上游决定，62 是 skill-list/read/file-read，61 是 TaskDeliveryRequest.includeDiff + TaskDeliveryResponse.diff（结果卡浮框读快照的逐文件差异），60 是 RewindRequest.taskId（任务对话的恢复连文件一起退），59 是 RewindApplied.files（恢复文件后的照实说明），58 是 MonitorSnapshotResponse.personalRings（个人任务的环），57 是 file-reveal 请求/响应 + project_rings，56 是里程碑门检查事实（D183/D184），55 是联网搜索调度只留 perProvider，54 是监控排行行，53 是消息来源"
    );
}

/// 旧 ready 只有 used/window/blocks；新 ready 多带压缩点/输出预留/合计和逐项。
#[test]
fn context_usage_reads_old_ready_and_serializes_new_fields() {
    let old: ContextUsage = serde_json::from_value(serde_json::json!({
        "used": 100,
        "window": 1000,
        "blocks": null
    }))
    .expect("旧 ready 要读回");
    assert_eq!(old.used, 100);
    assert_eq!(old.window, 1000);
    assert_eq!(old.compact_at, None);
    assert_eq!(old.max_output, None);
    assert_eq!(old.estimated, None);

    let usage = ContextUsage {
        used: 410_000,
        window: 1_000_000,
        compact_at: Some(800_000),
        max_output: Some(64_000),
        estimated: Some(400_000),
        blocks: Some(ContextBlocksView {
            basic: 100,
            capability: 50,
            role: 20,
            memory: 30,
            material: 0,
            annotations: 0,
            history: 200,
            tool_results: 0,
        }),
        sections: Some(vec![ContextBlockView {
            key: "basic".to_owned(),
            tokens: 100,
            count: Some(1),
            note: None,
            items: vec![ContextBlockItemView {
                label: "系统提示".to_owned(),
                tokens: Some(100),
                note: None,
            }],
        }]),
    };
    let wire = serde_json::to_value(&usage).unwrap();
    assert_eq!(wire["compactAt"], 800_000);
    assert_eq!(wire["maxOutput"], 64_000);
    assert_eq!(wire["estimated"], 400_000);
    assert_eq!(wire["sections"][0]["key"], "basic");
    let back: ContextUsage = serde_json::from_value(wire).unwrap();
    assert_eq!(back, usage);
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
