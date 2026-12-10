use super::*;

#[test]
fn protocol_version_is_75() {
    assert_eq!(
        PROTOCOL_VERSION, 75,
        "协议 75：取消总任务图只增可选确认身份与结算——cancel_tasks 的 details 可带 scope（预览生成的受影响任务身份集合）；action-describe 请求可带 preview，响应加可选 details（原样交给 action-act 回传）；TaskReadHeader 和 Kind 的 TaskFact 加可选 cancellation（state / message：settling、cancelled、unconfirmed）；FlowInstanceView 用既有 stateText 显示收束中/未确认/已取消。旧输入不带 scope 仍只走原授权范围，旧取消记录不带结算照读，旧页忽略新字段。 协议 74：停这一轮只增按轮回执——cancel 请求加可选 turn、task-interrupt 请求加可选 turn/attempt（页面带看到的目标，旧调用按接纳点绑定），两个响应加可选 stop（TurnStopReceiptView：turn / settlement / message / jobs）。旧布尔 cancelled / interrupted 仍只表示接纳，旧响应缺 stop 照读，旧页忽略。 协议 73：WorkResponse 加 controls（每个总任务一条到线暂停控制摘要：rootTaskId / requestId（旧行缺省）/ cause / at / state / reason，默认空；旧页忽略；Kind 的 aios_query(work) 与页面共用同一份列表）。 协议 72：FailureCause 加 task-authorization-unavailable（任务授权暂时读不出来时这一轮以稳定原因失败，不归模型故障；只增枚举值，旧页忽略）。 协议 71：task-read 可选头部投影——TaskReadRequest 加 view（TaskReadView：\"header\"），TaskReadResponse 加 view（只在该投影带）；缺省仍是原完整读（task/events/lastSeq/stats/ledger、翻页和错误语义不变），显式 header 复用同一份 TaskReadHeader 和用量，不组装/传输事件页、会话统计和账本，events 空列表、stats 缺省、ledger 空形状，lastSeq 仍是真实日志末端；header 与 beforeSeq 互斥并报可读错误。只增可选字段，旧页忽略。 70：模型设置每轮取值——model-settings 加 resolvedModels（ResolvedModelRow：connection/model/resolution），available-models 每行加 resolution；ModelResolution 含 contextWindow/maxTokens/reasoning（kind/efforts/source）/effortTable（variants 的 name/body/headers、source）/images，每项带四选一来源 user/catalog/borrowed/default；只增可选，旧页忽略。 70 内再追加用户改设置：model-settings-update 写命令（ModelSettingsUpdateRequest/Response：requestId 幂等、changes 逐项改或 null 恢复、applied/restored/failed、改后的 resolution）；ModelRow 加 reasoningKind/efforts/effortTable（只增可选）；model-settings 和 session-model-select 加 cacheInvalidation（CacheInvalidationView：notice/fields/models），只在改推理类型/档位表/选的档时带；只增可选，旧页忽略。 70 内再追加读面补齐：ModelResolution 加 name（用户/目录/模型 id）、price（四格各带 user/catalog 来源，不借不默认）和 by（字段→you/kind，只列 user 来源），effortTable 加 edited（和按类型生成的默认表比改过几档）；ResolvedModelRow 加 restore（每项恢复后的值和来源，和写命令 null 恢复同一解析）；model-settings-update 加 expected（逐项打开时的值，对不上回 conflicts「已经变了」）和 by（you/kind，默认 you），回执加 conflicts；ModelRow 加 overridesBy（只增可选，没写按 you 读）。 69 是团队页首次接内核——team-read、team-action、team/changed（只带改了的 roleId）；69 还含后续角色/流程/能力命令（同一 69 里只追加，不重复升号）。 在 69 内只增字段：TaskReadHeader.role（TaskRoleView）、TaskReadHeader.missing（待安排原因）、TaskFact.assignee、TeamPersonView.workingTask/recent（TeamRecentView）、TeamActionRequest.action/roleId、TeamActionResponse.status、TeamRoleView 的 joinedAt/works/active/stats/skillFacts（TeamRoleWorkView/TeamRoleStatsView/TeamSkillFactView）、TeamRecentView.summary、TeamExperienceView.taskTitle、TeamActionRequest.decidedBy，以及 team_revise / team_set_status 两个登记动作的 details；flows/changed 只带 flowId；flow-read/flow-check/flow-action 与 flow_create/flow_save/flow_archive/flow_restore/flow_replace_role/flow_apply_fixes 六个登记动作；SkillRowView/SkillReadView 加 heldBy（只增可选字段）；SkillRowView/SkillReadView 再加 usedBy（SkillUsedByView：roles 的 roleId/roleName/status、steps 的 flowId/flowName/stepId/stepName；只增字段）与 SkillUseView 的 roleId/roleName（最近用到第二行，只增可选字段）；flow-read/flow-check/flow-action 与 flows/changed、abilities/changed 都在 69 内只增；用流程加 TaskReadHeader.flow/flowResult、TaskFact.flow、FlowListView.running/used/projectIds、FlowView.instances、FlowNodeView.lastRun、FlowIssueView/FlowCheckIssueView.action 与 flow_step_result 工具、FlowCheckResponse.nextRuns（FlowNextRunsView：runs 的 at/text 和算不出来的 problem，按起点 id）（同样只增，旧任务按空读）。68 是包状态推送（package/status 事件，PackageStatusView 只增字段），并加 office_preview 七态读命令；67 是压缩后上下文（compaction/summary 加 context，只增可选字段）；66 是能力页最近用到（SkillUseView 加 taskTitle/projectName/result，只增可选字段）；65 是上下文事实（ContextUsage 加 compactAt/maxOutput/estimated + 八块逐项 sections）；64 是能力页导入/复制版写命令，63 是上游决定，62 是 skill-list/read/file-read，61 是 TaskDeliveryRequest.includeDiff + TaskDeliveryResponse.diff，60 是 RewindRequest.taskId，59 是 RewindApplied.files，58 是 MonitorSnapshotResponse.personalRings，57 是 file-reveal 请求/响应 + project_rings，56 是里程碑门检查事实（D183/D184），55 是联网搜索调度只留 perProvider，54 是监控排行行，53 是消息来源。 70 内再追加后台用的模型：model-settings 加 backgroundModels（BackgroundModelsView：compaction/dream 各带 mode/connection/model/effort、现在实际会用的 currentConnection/currentModel/currentEffort、cacheNote「这次用不上对话缓存」和 problem）；background-models-update 写命令（只带要改的 compaction/dream，回同一份读面）；看图每条的 VisionModelRefView 加 effort/maxTokens 和来源 effortSource/maxTokensSource。只增可选字段，旧页忽略。 70 内再追加后台花费与用量：MonitorUsageRow/MonitorDayGroup 加 isDream/usageKind（做梦在模型排行/每日组单列）；MemoryDreamRunView 加 effort/costUsd/unpriced（该次做梦的模型档和花费，和监控同源）；会话日志新增 background/usage 事件（看图自动描述的实际连接/模型/档/用量），tool/result meta 加 visionUsage（看图工具用量）。只增可选字段/新事件，旧页忽略。 70 内再追加任务指定模型和档：TaskReadHeader 加 modelChoice（TaskModelChoiceView：connection/model/effort 和三项来源 connectionSource/modelSource/effortSource = specified/role/kind），只在新派的任务上有；task_accept/task_graph_propose 子任务加可选 connection/model/effort 参数（Kind 工具参数，不是线上协议类型）；约定触发任务的指定模型存在日历库里、不新增线上字段；旧任务按空读、照旧跑。"
    );
}

/// 改模型设置是 70 内追加的写命令；空表/旧字段照读，null 表示恢复。
#[test]
fn model_settings_update_wire_reads_null_restore_and_old_session_response() {
    let call: Call = serde_json::from_str(
        r#"{"method":"model-settings-update","connection":"c","model":"m","requestId":"r1",
            "changes":{"maxTokens":1000,"effortTable":null}}"#,
    )
    .expect("写命令");
    let Call::ModelSettingsUpdate(request) = call else {
        panic!("model-settings-update 没解成写命令");
    };
    assert_eq!(request.connection, "c");
    assert_eq!(request.model, "m");
    assert_eq!(request.request_id, "r1");
    assert_eq!(request.changes["maxTokens"], 1000);
    assert!(request.changes["effortTable"].is_null(), "null = 恢复");
    assert!(request.expected.is_empty(), "旧请求没有 expected 也照读");
    assert_eq!(request.by, None, "旧请求没有 by；服务端按用户改的算");

    // 新请求：expected 逐项带打开时看到的值，by 写 Kind。
    let call: Call = serde_json::from_str(
        r#"{"method":"model-settings-update","connection":"c","model":"m","requestId":"r2",
            "by":"kind","changes":{"maxTokens":40000},"expected":{"maxTokens":20000}}"#,
    )
    .expect("带 expected 的写命令");
    let Call::ModelSettingsUpdate(request) = call else {
        panic!("model-settings-update 没解成写命令");
    };
    assert_eq!(request.by, Some(model::resolve::By::Kind));
    assert_eq!(request.expected["maxTokens"], 20000);

    // 旧页面读的选择回执没有 cacheInvalidation，照样解。
    let old: SessionModelSelectResponse = serde_json::from_value(serde_json::json!({
        "connection": "c",
        "model": "m",
        "effortWanted": "high",
        "effortActual": "high"
    }))
    .expect("旧选择回执");
    assert!(old.cache_invalidation.is_none());
}

/// 后台用的模型是 70 内追加的读/写：跟随时三格都可以不带，指定时要连接/模型。
#[test]
fn background_models_update_wire_reads_follow_and_specified() {
    let follow: Call = serde_json::from_str(
        r#"{"method":"background-models-update","compaction":{"mode":"follow"}}"#,
    )
    .expect("跟这段对话");
    let Call::BackgroundModelsUpdate(request) = follow else {
        panic!("background-models-update 没解成写命令");
    };
    let compaction = request.compaction.expect("带了 compaction");
    assert_eq!(compaction.mode, "follow");
    assert!(compaction.connection.is_none());
    assert!(request.dream.is_none(), "没带的用途不动");

    let specified: Call = serde_json::from_str(
        r#"{"method":"background-models-update","dream":{"mode":"model","connection":"c","model":"m","effort":"high"}}"#,
    )
    .expect("指定一个");
    let Call::BackgroundModelsUpdate(request) = specified else {
        panic!("background-models-update 没解成写命令");
    };
    let dream = request.dream.expect("带了 dream");
    assert_eq!(dream.mode, "model");
    assert_eq!(dream.connection.as_deref(), Some("c"));
    assert_eq!(dream.model.as_deref(), Some("m"));
    assert_eq!(dream.effort.as_deref(), Some("high"));

    let view = BackgroundModelsView {
        compaction: BackgroundChoiceView {
            mode: "model".to_owned(),
            connection: Some("c".to_owned()),
            model: Some("m".to_owned()),
            effort: Some("high".to_owned()),
            current_connection: "c".to_owned(),
            current_model: "m".to_owned(),
            current_effort: "high".to_owned(),
            cache_note: Some("这次用不上对话缓存".to_owned()),
            problem: None,
        },
        dream: BackgroundChoiceView {
            mode: "follow".to_owned(),
            connection: None,
            model: None,
            effort: None,
            current_connection: "k".to_owned(),
            current_model: "kind".to_owned(),
            current_effort: "medium".to_owned(),
            cache_note: None,
            problem: None,
        },
    };
    let wire = serde_json::to_value(Response::BackgroundModelsUpdate(view)).unwrap();
    assert_eq!(wire["method"], "background-models-update");
    assert_eq!(wire["compaction"]["currentConnection"], "c");
    assert_eq!(wire["compaction"]["cacheNote"], "这次用不上对话缓存");
    assert!(
        wire["dream"].get("connection").is_none(),
        "跟随时不写空字段"
    );
    assert!(wire["dream"].get("cacheNote").is_none());
}

/// office_preview 一个读接口，wire 上是 office_preview；请求照附件 id 或路径。
#[test]
fn office_preview_call_and_response_use_the_wire_method() {
    let call: Call =
        serde_json::from_str(r#"{"method":"office_preview","attachmentId":"sha256:abc"}"#).unwrap();
    let Call::OfficePreview(request) = call else {
        panic!("office_preview 没解成 Call::OfficePreview");
    };
    assert_eq!(request.attachment_id.as_deref(), Some("sha256:abc"));
    assert!(request.path.is_none());

    let response = serde_json::to_value(Response::OfficePreview(OfficePreviewResponse {
        state: "ready".to_owned(),
        size: 10,
        content_version: "sha256:abc".to_owned(),
        pages: Some(2),
        missing_fonts: vec!["Calibri".to_owned()],
        pdf_path: Some("/tmp/cache/a.pdf".to_owned()),
        reason: None,
    }))
    .unwrap();
    assert_eq!(response["method"], "office_preview");
    assert_eq!(response["state"], "ready");
    assert_eq!(response["pages"], 2);
    assert_eq!(response["missingFonts"][0], "Calibri");
    assert_eq!(response["pdfPath"], "/tmp/cache/a.pdf");
    assert!(response.get("reason").is_none(), "没原因不写空字段");
}

/// 包状态视图只增字段：旧事件里没有 manifest 字段也能读回，新事件带全。
#[test]
fn package_status_view_reads_old_payload_and_serializes_manifest_fields() {
    let old: PackageStatusView = serde_json::from_value(serde_json::json!({
        "id": "pp-ocrv6-small",
        "version": "v1",
        "state": "not-installed"
    }))
    .expect("旧包状态要读回");
    assert!(old.name.is_empty());
    assert!(old.source.is_empty());
    assert!(old.license.is_empty());
    assert_eq!(old.unpacked_bytes, 0);

    let view = PackageStatusView {
        id: "office-preview".to_owned(),
        name: "Office 预览插件包".to_owned(),
        version: "kit@0.2.4".to_owned(),
        source: "npm + Google Fonts".to_owned(),
        license: "MPL-2.0 + OFL-1.1".to_owned(),
        state: "downloading".to_owned(),
        done_bytes: 10,
        total_bytes: 100,
        unpacked_bytes: 200,
        installed_at: None,
        reason: None,
    };
    let wire = serde_json::to_value(&view).unwrap();
    assert_eq!(wire["name"], "Office 预览插件包");
    assert_eq!(wire["source"], "npm + Google Fonts");
    assert_eq!(wire["license"], "MPL-2.0 + OFL-1.1");
    assert_eq!(wire["unpackedBytes"], 200);
    let back: PackageStatusView = serde_json::from_value(wire).unwrap();
    assert_eq!(back, view);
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

/// 团队读/入职的 wire 方法；只增字段，旧的页/服务读不到时不炸。
#[test]
fn team_calls_use_the_specified_wire_methods() {
    let read: Call =
        serde_json::from_str(r#"{"method":"team-read","roleId":"role-1","projectId":"p1"}"#)
            .unwrap();
    let Call::TeamRead(request) = read else {
        panic!("team-read 没解成 Call::TeamRead");
    };
    assert_eq!(request.role_id.as_deref(), Some("role-1"));
    assert_eq!(request.project_id.as_deref(), Some("p1"));

    let action: Call = serde_json::from_str(
        r#"{"method":"team-action","requestId":"req-1","name":"小禾","originalWords":"招一个帮我核对资料的人","writeFiles":true}"#,
    )
    .unwrap();
    let Call::TeamAction(request) = action else {
        panic!("team-action 没解成 Call::TeamAction");
    };
    assert_eq!(request.name, "小禾");
    assert_eq!(request.original_words, "招一个帮我核对资料的人");
    assert!(request.write_files);
    assert!(!request.run_commands, "没写的权限默认关");

    let response = serde_json::to_value(Response::TeamRead(TeamReadResponse {
        generated_at: 10,
        people: vec![TeamPersonView {
            id: "role-1".to_owned(),
            name: "小禾".to_owned(),
            color: "#6b7cff".to_owned(),
            summary: "核对资料".to_owned(),
            status: TeamRoleStatus::Active,
            project_id: Some("p1".to_owned()),
            project_name: Some("市场研究".to_owned()),
            skills: vec!["web".to_owned()],
            knowledge: vec!["material-1".to_owned()],
            current_version: 1,
            working: false,
            working_task: None,
            recent: None,
        }],
        role: None,
    }))
    .unwrap();
    assert_eq!(response["method"], "team-read");
    assert_eq!(response["people"][0]["status"], "active");
    assert_eq!(response["people"][0]["projectName"], "市场研究");
    assert!(response.get("role").is_none(), "没带 roleId 不写空 role");

    let response = serde_json::to_value(Response::TeamAction(TeamActionResponse {
        role_id: "role-1".to_owned(),
        version: 1,
        status: Some(TeamRoleStatus::Active),
        summary: "「小禾」入职了，第 1 版。".to_owned(),
        receipt: TeamReceiptView {
            request_id: "req-1".to_owned(),
            action: "onboard".to_owned(),
            role_id: "role-1".to_owned(),
            version: 1,
            created_at: 11,
        },
    }))
    .unwrap();
    assert_eq!(response["method"], "team-action");
    assert_eq!(response["receipt"]["requestId"], "req-1");
    assert_eq!(response["receipt"]["version"], 1);
}

/// 流程读/检查/写的 wire 方法；图的形状和原型 flows.ts 对齐。
#[test]
fn flow_calls_use_the_specified_wire_methods() {
    let read: Call = serde_json::from_str(r#"{"method":"flow-read","flowId":"flow-1"}"#).unwrap();
    let Call::FlowRead(request) = read else {
        panic!("flow-read 没解成 Call::FlowRead");
    };
    assert_eq!(request.flow_id.as_deref(), Some("flow-1"));

    let check: Call = serde_json::from_str(
        r#"{"method":"flow-check","flowName":"定价流程","graph":{"nodes":[{"id":"start","kind":"start","name":"起点"}]}}"#,
    )
    .unwrap();
    let Call::FlowCheck(request) = check else {
        panic!("flow-check 没解成 Call::FlowCheck");
    };
    assert_eq!(request.flow_name.as_deref(), Some("定价流程"));
    assert_eq!(request.graph.nodes[0].kind, "start");

    let action: Call = serde_json::from_str(
        r#"{"method":"flow-action","action":"save","requestId":"req-1","flowId":"flow-1","expectedVersion":2,"note":"加一步","graph":{"nodes":[],"edges":[]}}"#,
    )
    .unwrap();
    let Call::FlowAction(request) = action else {
        panic!("flow-action 没解成 Call::FlowAction");
    };
    assert_eq!(request.action, "save");
    assert_eq!(request.expected_version, Some(2));

    let response = serde_json::to_value(Response::FlowRead(FlowReadResponse {
        generated_at: 10,
        flows: Vec::new(),
        flow: None,
    }))
    .unwrap();
    assert_eq!(response["method"], "flow-read");
    assert!(response.get("flow").is_none());
}

/// 旧的角色行/旧页没有 working 也读得回来；新字段只增。
#[test]
fn team_person_reads_old_rows_without_working() {
    let person: TeamPersonView = serde_json::from_value(serde_json::json!({
        "id": "role-1",
        "name": "小禾",
        "color": "#6b7cff",
        "summary": "核对资料",
        "status": "active",
        "currentVersion": 1,
        "skills": []
    }))
    .expect("旧行要读回");
    assert!(!person.working);
    assert!(person.knowledge.is_empty(), "旧行没有 knowledge，按空读");
    assert!(person.project_id.is_none());
    assert!(person.project_name.is_none());
}
/// 导出导入的五个命令用连字符 wire 名；清单和批次字段只增。
#[test]
fn share_calls_use_the_specified_wire_methods() {
    let export: Call = serde_json::from_str(
        r#"{"method":"share-export","requestId":"req-1","items":[{"kind":"flow","id":"f1"}]}"#,
    )
    .unwrap();
    let Call::ShareExport(request) = export else {
        panic!("share-export 没解成 Call::ShareExport");
    };
    assert_eq!(request.items[0].kind, "flow");

    let preview: Call = serde_json::from_str(
        r#"{"method":"share-import-preview","fileName":"a.aios","data":"AA=="}"#,
    )
    .unwrap();
    let Call::ShareImportPreview(request) = preview else {
        panic!("share-import-preview 没解成 Call::ShareImportPreview");
    };
    assert_eq!(request.file_name, "a.aios");

    let import: Call = serde_json::from_str(
        r#"{"method":"share-import","requestId":"req-2","fileName":"a.aios","data":"AA==","choices":[{"itemId":"r1","mode":"copy"}]}"#,
    )
    .unwrap();
    let Call::ShareImport(request) = import else {
        panic!("share-import 没解成 Call::ShareImport");
    };
    assert_eq!(request.choices[0].mode, "copy");

    let read: Call = serde_json::from_str(r#"{"method":"share-read"}"#).unwrap();
    assert!(matches!(read, Call::ShareRead(_)));

    let delete: Call =
        serde_json::from_str(r#"{"method":"share-delete","requestId":"req-3","batchId":"b1"}"#)
            .unwrap();
    let Call::ShareDelete(request) = delete else {
        panic!("share-delete 没解成 Call::ShareDelete");
    };
    assert_eq!(request.batch_id, "b1");

    let response = serde_json::to_value(Response::ShareImport(ShareImportResponse {
        batch_id: "b1".to_owned(),
        items: Vec::new(),
        missing: 0,
        summary: "导进来了 0 项".to_owned(),
    }))
    .unwrap();
    assert_eq!(response["method"], "share-import");
    assert_eq!(response["batchId"], "b1");
}

/// 旧响应没有 stop：照样解码，旧字段原义保留，缺字段不补签已停。
#[test]
fn stop_receipts_read_old_responses_without_the_new_fields() {
    let old: Response =
        serde_json::from_str(r#"{"method":"cancel","cancelled":true}"#).expect("旧 cancel 回执");
    let Response::Cancel(old) = old else {
        panic!("cancel 没解成 Cancel");
    };
    assert!(old.cancelled, "旧布尔仍表接纳");
    assert!(old.stop.is_none(), "旧响应没有按轮回执");

    let old: Response = serde_json::from_str(
        r#"{"method":"task-interrupt","interrupted":true,"message":"已停下这一轮"}"#,
    )
    .expect("旧 task-interrupt 回执");
    let Response::TaskInterrupt(old) = old else {
        panic!("task-interrupt 没解成 TaskInterrupt");
    };
    assert!(old.interrupted, "旧布尔仍表接纳");
    assert_eq!(old.message, "已停下这一轮", "旧 message 原样读");
    assert!(old.stop.is_none(), "缺 stop 不能补出已停");

    // 新回执带 stop 时往返一致；空 jobs 按协议省略。
    let new = Response::TaskInterrupt(TaskInterruptResponse {
        interrupted: true,
        message: "已停下这一轮".to_owned(),
        stop: Some(TurnStopReceiptView {
            turn: Some(1),
            settlement: TurnStopSettlementView::Stopped,
            message: "已停下这一轮（第 1 轮）：原轮结束记录已提交，没有在跑的命令。".to_owned(),
            jobs: Vec::new(),
        }),
    });
    let wire = serde_json::to_value(&new).unwrap();
    assert_eq!(wire["stop"]["turn"], 1);
    assert_eq!(wire["stop"]["settlement"], "stopped");
    assert!(wire["stop"].get("jobs").is_none(), "空命令表不写");
    let back: Response = serde_json::from_value(wire).unwrap();
    assert_eq!(back, new);
}
