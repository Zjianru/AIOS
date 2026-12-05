//! 受理与读任务：幂等、冻结、状态/页头、ThinAgent 工具面、记忆注入。

use super::*;

#[tokio::test]
async fn accept_freezes_the_task_and_the_launch_uses_it() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    // 联网工具面在测试里可用是为了加载 web skill 后能开出（不真的联网）。
    save_search_key(data.path());
    let host = open_host(&server, data.path(), cwd.path()).await;
    host.task_runtime()
        .expect("任务执行者")
        .set_pump_paused(true);

    let args = serde_json::json!({
        "title": "查一下 Exa 怎么用",
        "quote": "查一下 Exa 怎么用",
        "requirement": "读官方文档，给出能操作的例子",
        "dod": "给出例子和出处",
        "capabilities": ["web"],
        "cwd": cwd.path().to_string_lossy()
    })
    .to_string();
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &args,
    ));
    // 同一个 ToolCall id 再放一次：受理要幂等。
    router.push_kind(crate::common::tool_use_sse(
        1,
        "call-accept",
        "task_accept",
        &args,
    ));
    router.push_kind(crate::common::text_sse("已派出"));

    host.dispatch(Call::Send(send(&host, "kind-1", "查一下 Exa 怎么用")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;

    let store = tasks_store(data.path());
    let task = one_task(&store);
    let root_id = host.info().session_id.expect("根会话 id");
    assert_eq!(task.conversation.as_str(), root_id);
    assert_eq!(task.cwd, std::fs::canonicalize(cwd.path()).unwrap());
    assert_eq!(task.model.model, "deepseek-flash");
    let sources = task
        .model_sources
        .as_ref()
        .expect("派时 Kind 的选择也要记来源");
    assert_eq!(sources.connection, tasks::ModelSource::Kind);
    assert_eq!(sources.model, tasks::ModelSource::Kind);
    assert_eq!(sources.effort, tasks::ModelSource::Kind);
    assert_eq!(task.tools, service::THIN_TOOLS.map(str::to_owned).to_vec());

    let events = crate::common::read_root_events(data.path());
    let results: Vec<String> = events
        .iter()
        .filter_map(|event| match &event.kind {
            session::EventKind::ToolResult { message, .. } => Some(
                message
                    .content
                    .iter()
                    .filter_map(model::ContentBlock::as_text)
                    .collect::<String>(),
            ),
            _ => None,
        })
        .collect();
    assert!(results[0].contains("已派出任务"), "{results:?}");
    assert!(
        results[1].contains("Already accepted as") && results[1].contains(task.id.as_str()),
        "{results:?}"
    );

    // Kind 的工具表：有 task_accept/task_status，没有 task_report。
    let kind_bodies = router.bodies(false);
    let names = tool_names(&kind_bodies[0]);
    assert!(names.contains(&"task_accept".to_owned()), "{names:?}");
    assert!(names.contains(&"task_status".to_owned()), "{names:?}");
    assert!(!names.contains(&"task_report".to_owned()), "{names:?}");
    assert!(
        !kind_bodies[0].contains("investigator"),
        "默认角色的 skill 不能进 Kind"
    );

    // 受理后改默认模型；launch 仍要用受理时冻结的那个。
    host.dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
        connection: None,
        model: Some("deepseek-pro".to_owned()),
        effort_wanted: None,
    }))
    .await
    .expect("换模型");
    host.task_runtime()
        .expect("任务执行者")
        .set_pump_paused(false);
    router.push_thin(crate::common::tool_use_sse(
        2,
        "call-skill",
        "skill",
        &serde_json::json!({"name": "web"}).to_string(),
    ));
    router.push_thin(crate::common::tool_use_sse(
        3,
        "call-report",
        "task_report",
        &serde_json::json!({"state": "ready", "summary": "官方文档给了一个例子。"}).to_string(),
    ));
    router.push_thin(crate::common::text_sse("done"));

    let store = tasks_store(data.path());
    wait_until("ready 报告", || {
        let task = store.task(&task.id).ok().flatten();
        task.and_then(|task| task.latest_report().map(|report| report.state))
            == Some(ReportState::Ready)
    })
    .await;
    wait_until("Kind 收到 relay", || {
        !relay_messages(&crate::common::read_root_events(data.path())).is_empty()
    })
    .await;

    let task = store.task(&task.id).unwrap().unwrap();
    let attempt = task.latest_attempt().expect("Attempt");
    let conversation = attempt.conversation.clone().expect("会话 id");
    let id = session::SessionId::parse(conversation.as_str()).unwrap();
    let thin_session = session::SessionStore::open_read_only(data.path(), &id).expect("会话日志");
    let header: Value = serde_json::from_str(
        std::fs::read_to_string(thin_session.path())
            .unwrap()
            .lines()
            .next()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        header["cwd"],
        std::fs::canonicalize(cwd.path()).unwrap().to_str().unwrap()
    );
    assert!(
        thin_session.events().iter().any(|event| {
            matches!(
                &event.kind,
                session::EventKind::UserMessage { message, .. }
                    if matches!(&message.source, model::MessageSource::User { rpc_id: Some(id) } if id == &format!("assignment:{}", task.id))
            )
        }),
        "第一条消息的 request id 是 assignment:<taskId>"
    );

    let thin_bodies = router.bodies(true);
    assert!(!thin_bodies.is_empty(), "ThinAgent 至少发了一次请求");
    for body in &thin_bodies {
        let request: Value = serde_json::from_str(body).unwrap();
        assert_eq!(request["model"], "deepseek-flash", "冻结的模型");
    }
    // 第一份请求只开出无条件的 7 件；加载 web skill（Exa key 已存）后开出 9 件。
    let loaded = thin_bodies
        .iter()
        .find(|body| body.contains("\"name\":\"web_search\""))
        .expect("加载 web 后的请求");
    let mut names = tool_names(loaded);
    names.sort();
    // 插件默认关：冻结名单里有 office_*，实际请求工具表按开关过滤掉。
    let mut expected: Vec<String> = service::THIN_TOOLS
        .iter()
        .filter(|name| !name.starts_with("office_"))
        .map(|name| (*name).to_owned())
        .collect();
    expected.sort();
    assert_eq!(names, expected, "ThinAgent 的工具表正好 11 件（插件关）");
    let first_names = tool_names(&thin_bodies[0]);
    assert!(!first_names.contains(&"bash".to_owned()), "{first_names:?}");
    assert!(
        !first_names.contains(&"write".to_owned()),
        "{first_names:?}"
    );
    assert!(
        thin_bodies[0].contains("investigator"),
        "默认角色的 skill 要进 ThinAgent"
    );

    let relays = relay_messages(&crate::common::read_root_events(data.path()));
    assert_eq!(relays.len(), 1, "Kind 只收到一条 relay：{relays:?}");
    let body = &relays[0].1;
    assert_eq!(body["kind"], "task_report");
    assert_eq!(body["state"], "ready");
    assert_eq!(body["task"]["id"], task.id.as_str());
    assert_eq!(body["task"]["stage"], "ready_for_review");
    assert_eq!(body["summary"], "官方文档给了一个例子。");
}

/// Kind 的身份只说一次，系统提示无工作目录、无编程助手底座；任务规则只留非重复项。
/// 第 8 条：任务模型/档用派活那一刻 Kind 对话当前的选择（D74、10.2）；
/// 受理时冻结它，之后 Kind 再改也不影响这一件。
#[tokio::test]
async fn dispatched_task_freezes_the_kind_conversations_current_selection() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_host(&server, data.path(), cwd.path()).await;
    let selected = host
        .dispatch(Call::SessionModelSelect(SessionModelSelectRequest {
            connection: Some("deepseek".to_owned()),
            model: Some("deepseek-pro".to_owned()),
            effort_wanted: Some("low".to_owned()),
        }))
        .await
        .expect("选模型");
    let selection = match selected {
        service::Response::SessionModelSelect(selection) => selection,
        other => panic!("期望 SessionModelSelect，实际 {other:?}"),
    };
    assert_eq!(selection.model, "deepseek-pro");
    assert_eq!(selection.effort_wanted, "low");

    let args = serde_json::json!({
        "title": "按当前选择派",
        "quote": "查一下当前模型",
        "requirement": "读一下当前模型",
        "dod": "报回",
        "cwd": cwd.path().to_string_lossy()
    })
    .to_string();
    router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept-selection",
        "task_accept",
        &args,
    ));
    router.push_kind(crate::common::text_sse("已派出"));
    host.dispatch(Call::Send(send(&host, "kind-1", "查一下当前模型")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;

    let store = tasks_store(data.path());
    let task = one_task(&store);
    assert_eq!(task.model.connection, selection.connection);
    assert_eq!(
        task.model.model, selection.model,
        "任务模型 = Kind 当前选择"
    );
    assert_eq!(
        task.model.effort_wanted, selection.effort_wanted,
        "任务档 = Kind 当前选择"
    );
}

#[tokio::test]
async fn the_kind_system_prompt_is_neutral_with_only_routing() {
    let fixture = Fixture::new().await;
    fixture.router.push_kind(crate::common::text_sse("好"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-1", "你好")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;

    let bodies = fixture.router.bodies(false);
    assert_eq!(bodies.len(), 1, "Kind 第一个请求");
    let system = request_system(&bodies[0]);
    assert!(
        system.starts_with("You are Kind, the user's connector in AIOS."),
        "Kind 身份段是 reply n 原文：{system}"
    );
    assert!(
        system.contains(
            "You start with no project and no directory; scope comes only from what the user says."
        ),
        "身份段要写没有目录：{system}"
    );
    assert!(
        system.contains("Read only until you can answer the user or state the task clearly"),
        "路由原则要保留：{system}"
    );
    for absent in [
        "Your working directory is",
        "Write-file requests",
        "t082",
        "do not ask what to write",
        "do not wait for the body text",
        "Use the read tool — not shell commands like cat",
        "Relative paths resolve from the workspace root",
        "Check the [exit code",
        "call task_accept to dispatch a task",
        "Kind's understanding of what the user asked",
        "Results arrive as task_report",
        "call task_status once",
        "Dispatch tasks that are independent",
        "You are AIOS's coordinator",
    ] {
        assert!(
            !system.contains(absent),
            "Kind 系统提示不该有 {absent}：{system}"
        );
    }
    // 系统提示白名单（D117）：只放身份与路由。每段首句在这里列明；多一段就失败。
    let allowed = [
        "You are Kind, the user's connector in AIOS.",
        "Read only until you can answer the user or state the task clearly",
        "Secrets: never repeat, quote, paraphrase, or copy a key/token/password",
        "On a greeting or simple opener, do not enumerate your capabilities",
        "Attachments: when a message contains an image or file block",
        "Object references: when the user quotes a task, report, or project",
        "When a tool fails, tell the user what failed",
        "Tokens prefixed with @ are paths the user explicitly referenced.",
    ];
    let paragraphs: Vec<&str> = system.split("\n\n").collect();
    assert_eq!(
        paragraphs.len(),
        allowed.len(),
        "系统提示有白名单外的段：{system}"
    );
    for (paragraph, prefix) in paragraphs.iter().zip(allowed) {
        assert!(
            paragraph.starts_with(prefix),
            "系统提示段不在白名单里：{paragraph}"
        );
    }
    for absent in [
        "one task per thing",
        "If one message contains several unrelated things",
        "Projects: the fixed block",
        "Object notes:",
        "vision_",
        "OCR_MODEL_MISSING",
        "pp-ocrv6",
        "看图模型",
        "本轮不可用",
    ] {
        assert!(
            !system.contains(absent),
            "系统提示不该有 {absent}：{system}"
        );
    }
    assert!(
        !system.contains("You have no tool to change a task's project"),
        "项目改归属由 task_set_project 承担，提示不能再声称没有工具"
    );
    // 从 KIND_POLICY 删掉的调用时机必须在工具说明里有落点，不能只靠系统提示断言缺席。
    let request: serde_json::Value = serde_json::from_str(&bodies[0]).expect("请求体 JSON");
    let descriptions: Vec<&str> = request["tools"]
        .as_array()
        .expect("tools 数组")
        .iter()
        .filter_map(|tool| tool["description"].as_str())
        .collect();
    let status = descriptions
        .iter()
        .find(|text| text.contains("Read a task's stage"))
        .expect("task_status 说明");
    assert!(
        status.contains(
            "If the user later asks how a task is going, call task_status once before answering."
        ),
        "task_status 说明要有调用时机：{status}"
    );
    let accept = descriptions
        .iter()
        .find(|text| text.contains("call task_accept to dispatch a task"))
        .expect("task_accept 说明");
    assert!(
        accept.contains("When the user wants a file changed (even a single typo), a command run, or an investigation that reads more than one or two files, call task_accept"),
        "task_accept 说明要有何时派任务：{accept}"
    );
    assert!(
        accept.contains(
            "If the user later asks how a task is going, call task_status once before answering."
        ),
        "task_accept 说明也要有进展查询落点：{accept}"
    );
    assert!(
        !accept.contains("Write-file requests")
            && !accept.contains("do not ask what to write")
            && !accept.contains("do not wait for the body text"),
        "写文件规则不能塞回 task_accept 描述：{accept}"
    );
    assert!(
        accept.contains(
            "If one message contains several unrelated things, dispatch them as separate tasks, one task per thing"
        ),
        "派任务规则要从系统提示搬进 task_accept 说明：{accept}"
    );
    assert!(
        accept.contains("A task may belong to at most one project")
            && accept.contains("不归项目（个人）")
            && accept.contains("call project_create")
            && accept.contains("propose create_project through propose_action"),
        "项目归属规则要从系统提示搬进 task_accept 说明：{accept}"
    );
    let graph = descriptions
        .iter()
        .find(|text| text.contains("Propose one ordered task graph"))
        .expect("task_graph_propose 说明");
    assert!(
        graph.contains("A graph may belong to at most one project")
            && graph.contains("不归项目（个人）")
            && graph.contains("call project_create"),
        "项目归属规则也要进 task_graph_propose 说明：{graph}"
    );
    let cont = descriptions
        .iter()
        .find(|text| text.contains("Let a task continue in its original requirement"))
        .expect("task_continue 说明");
    assert!(
        cont.contains("model-usage reset")
            && cont.contains("try again later")
            && cont.contains("do not claim it started"),
        "task_continue 说明要写清提前接着做和失败后的说法：{cont}"
    );
    assert!(
        system.contains(
            "Tokens prefixed with @ are paths the user explicitly referenced. Use the read tool when their contents are needed, and do not claim to have inspected one before reading. @\"...\" quotes a path containing spaces."
        ),
        "Kind 的 @ 提示要保留在无工作区分支：{system}"
    );
    assert!(
        !system.contains("workspace root"),
        "Kind 的 @ 提示不能讲 workspace root：{system}"
    );
    let schema = |name: &str| -> &serde_json::Value {
        request["tools"]
            .as_array()
            .expect("tools 数组")
            .iter()
            .find(|tool| tool["name"] == name)
            .unwrap_or_else(|| panic!("{name} 工具"))
    };
    assert_eq!(
        schema("read")["input_schema"]["properties"]["file_path"]["description"],
        "Absolute path or one starting with ~/. Required."
    );
    for name in ["glob", "grep"] {
        let path = &schema(name)["input_schema"]["properties"]["path"];
        assert!(
            path["description"]
                .as_str()
                .is_some_and(|value| !value.contains("workspace") && !value.contains("relative")),
            "{name} path 说明不能讲 workspace/relative：{path}"
        );
        assert!(
            schema(name)["input_schema"]["required"]
                .as_array()
                .is_some_and(|required| required.iter().any(|value| value == "path")),
            "{name} 的 path 要必填"
        );
    }
    assert!(
        schema("task_accept")["input_schema"]["properties"]["write_scope"]["description"]
            .as_str()
            .is_some_and(|value| {
                value.contains("copy it exactly from the user's message")
                    && value.contains("one concrete / or ~/ path you propose")
                    && value.contains("ask what to write")
                    && value.contains("confirm_write_scope")
                    && value.contains("aios-tasks")
            }),
        "write_scope 说明要含路径照抄、无路径出卡、有路径缺正文要问：{}",
        schema("task_accept")["input_schema"]["properties"]["write_scope"]["description"]
    );
    let ask_description = request["tools"]
        .as_array()
        .expect("tools 数组")
        .iter()
        .find(|tool| tool["name"] == "ask_user_question")
        .and_then(|tool| tool["description"].as_str())
        .unwrap_or("");
    assert!(
        !ask_description.contains("confirm_write_scope") && !ask_description.contains("aios-tasks"),
        "写文件的例外只能在 Kind 独有位置，不能进共用 ask_user_question：{ask_description}"
    );
    let accept_description = request["tools"]
        .as_array()
        .expect("tools 数组")
        .iter()
        .find(|tool| tool["name"] == "task_accept")
        .and_then(|tool| tool["description"].as_str())
        .unwrap_or("");
    assert!(
        accept_description.contains("gave no path")
            && accept_description.contains("confirm_write_scope"),
        "task_accept 说明要写无路径直接出卡：{accept_description}"
    );

    let cwd_description = |name: &str| -> &str {
        request["tools"]
            .as_array()
            .expect("tools 数组")
            .iter()
            .find(|tool| tool["name"] == name)
            .and_then(|tool| tool["input_schema"]["properties"]["cwd"]["description"].as_str())
            .unwrap_or_else(|| panic!("{name} 的 cwd 说明"))
    };
    for (name, single_project_phrase) in [
        ("task_accept", "a sole project is not a reason"),
        ("task_graph_propose", "only one project is not a reason"),
    ] {
        let tool = request["tools"]
            .as_array()
            .expect("tools 数组")
            .iter()
            .find(|tool| tool["name"] == name)
            .expect(name);
        let project = tool["input_schema"]["properties"]["project"]["description"]
            .as_str()
            .expect("project 说明");
        // 两个工具的措辞不同，各自断言自己那一句；不再两种都接受。
        assert!(
            project.contains("default directory does not exist")
                && project.contains("tell the user")
                && project.contains(single_project_phrase),
            "{name} 的 project 说明要写默认目录不存在、只一个项目不算理由：{project}"
        );
        let cwd = cwd_description(name);
        assert!(
            cwd.contains("The starting path the user pointed at")
                && cwd.contains("then the task's own empty directory")
                && cwd.contains("never pass the home directory"),
            "{name} 的 cwd 要写用户点的起点和任务自己的空目录：{cwd}"
        );
    }
}

/// 没装任务执行者（CLI/老测试）：不给这段说明，它提到 Kind 没有的工具。
#[tokio::test]
async fn a_root_session_without_a_task_runtime_has_no_task_policy() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut options = crate::common::options(data.path());
    options.cwd = cwd.path().to_path_buf();
    options.model.base_url = server.uri();
    options.config = AgentConfig {
        instruction_roots: vec![data.path().join("agents-home")],
        skill_roots: vec![data.path().join("skills-home")],
        ..AgentConfig::default()
    };
    options.config.model_resolver = Some(crate::common::directory_only_resolver());
    let root = service::open_root_session(options).await.expect("根会话");
    let host = service::ServiceHost::new(root.agent.clone());
    router.push_kind(crate::common::text_sse("好"));
    host.send(SendRequest {
        request_id: "kind-1".to_owned(),
        content: "你好".to_owned(),
        delivery: DeliveryMode::FollowUp,
        pastes: Vec::new(),
        attachments: Vec::new(),
        object_refs: Vec::new(),
        quotes: Vec::new(),
        canvas: None,
        result_card: None,
        result_cards: Vec::new(),
        canvases: Vec::new(),
        source: None,
    })
    .await
    .expect("发送");
    root.agent.idle().await;

    let bodies = router.bodies(false);
    assert_eq!(bodies.len(), 1, "根会话只发一次请求");
    let system = request_system(&bodies[0]);
    assert!(
        !system.contains("When the user wants a file changed"),
        "没有任务执行者时不追加派任务说明：{system}"
    );
    assert!(
        !system.contains("Your working directory is"),
        "Kind 系统提示不写目录：{system}"
    );
    assert!(
        system.starts_with("You are Kind, the user's connector in AIOS."),
        "Kind 身份段是 reply n 原文：{system}"
    );
    assert!(
        system.contains("Read only until you can answer the user or state the task clearly"),
        "路由原则要保留：{system}"
    );
}

#[tokio::test]
async fn the_tasks_skill_is_bundled_for_kind_only() {
    let fixture = Fixture::new().await;
    fixture.router.push_thin(crate::common::text_sse("查完"));
    let args = serde_json::json!({
        "title": "查一下",
        "quote": "查一下",
        "requirement": "找答案",
        "dod": "有答案"
    })
    .to_string();
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept",
        "task_accept",
        &args,
    ));
    fixture.router.push_kind(crate::common::text_sse("已派出"));
    // ThinAgent 的 waiting relay 可能插进受理这一轮，也可能之后唤醒一轮；预置一条回复。
    fixture.router.push_kind(crate::common::text_sse("收到"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-skill", "查一下")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    wait_until("ThinAgent 请求", || {
        !fixture.router.bodies(true).is_empty()
    })
    .await;

    let kind_body = &fixture.router.bodies(false)[0];
    assert!(
        kind_body.contains("aios-tasks"),
        "Kind 的 skill 目录要有 aios-tasks"
    );
    assert!(
        tool_names(kind_body).contains(&"task_stop".to_owned()),
        "Kind 的工具表要有 task_stop"
    );
    let thin_body = &fixture.router.bodies(true)[0];
    assert!(
        !thin_body.contains("aios-tasks"),
        "ThinAgent 看不到 aios-tasks"
    );
}

/// ThinAgent 有约束力记忆：真实派任务路径下，第一次请求带 binding 条目，不带 Kind 的笔记。
#[tokio::test]
async fn thin_agent_request_has_binding_memory_but_not_kind_notes() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    {
        let memory = memory::MemoryStore::open(data.path().join("memory.sqlite")).unwrap();
        memory
            .write(
                memory::types::WriteOp::Remember {
                    title: "回答先给结论".to_owned(),
                    summary: String::new(),
                    body: "先给结论再给理由".to_owned(),
                    source_kind: "user".to_owned(),
                    source_ref: "thin-u1".to_owned(),
                },
                &memory::types::WriteContext::user(),
            )
            .unwrap();
        memory
            .write(
                memory::types::WriteOp::Note {
                    title: "GBK CSV".to_owned(),
                    summary: String::new(),
                    body: "读之前先探编码".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: "thin-k1".to_owned(),
                },
                &memory::types::WriteContext::kind(),
            )
            .unwrap();
    }
    let host = open_actions_host(&server, data.path(), cwd.path()).await;
    for script in ready_scripts() {
        router.push_thin(script);
    }
    accept_task(
        &host,
        &router,
        data.path(),
        "kind-thin-memory",
        "call-accept-thin-memory",
        1,
        "查记忆",
    )
    .await;
    wait_until("ThinAgent 第一次请求", || {
        !router.bodies(true).is_empty()
    })
    .await;
    let bodies = router.bodies(true);
    let first = &bodies[0];
    assert!(
        first.contains("有约束力的记忆"),
        "第一次请求要带记忆节：{first}"
    );
    assert!(
        first.contains("先给结论再给理由"),
        "binding 条目要进去：{first}"
    );
    assert!(
        !first.contains("GBK CSV") && !first.contains("读之前先探编码"),
        "Kind 的笔记不注入 ThinAgent：{first}"
    );
    host.shutdown().await;
}

/// 没有 binding 条目时，ThinAgent 请求里不出现空的记忆节。
#[tokio::test]
async fn thin_agent_request_has_no_memory_section_without_binding_items() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    {
        let memory = memory::MemoryStore::open(data.path().join("memory.sqlite")).unwrap();
        memory
            .write(
                memory::types::WriteOp::Note {
                    title: "GBK CSV".to_owned(),
                    summary: String::new(),
                    body: "读之前先探编码".to_owned(),
                    source_kind: "kind".to_owned(),
                    source_ref: "thin-k2".to_owned(),
                },
                &memory::types::WriteContext::kind(),
            )
            .unwrap();
    }
    let host = open_actions_host(&server, data.path(), cwd.path()).await;
    for script in ready_scripts() {
        router.push_thin(script);
    }
    accept_task(
        &host,
        &router,
        data.path(),
        "kind-thin-nomemory",
        "call-accept-thin-nomemory",
        1,
        "空记忆",
    )
    .await;
    wait_until("ThinAgent 第一次请求", || {
        !router.bodies(true).is_empty()
    })
    .await;
    let bodies = router.bodies(true);
    let first = &bodies[0];
    assert!(
        !first.contains("有约束力的记忆"),
        "没有 binding 时不出现空记忆节：{first}"
    );
    assert!(
        !first.contains("读之前先探编码"),
        "笔记不注入 ThinAgent：{first}"
    );
    host.shutdown().await;
}

/// 写任务 ready：卡状态固定「待你核」的键（review），阶段仍是待检查；
/// 清单来自所有 Attempt 的写类工具成功 diffs，去重、相对 cwd；固定一行 N/范围。
#[tokio::test]
async fn a_write_task_ready_card_is_review_with_deduped_relative_changes() {
    let fixture = Fixture::new().await;
    let outside = fixture.data().join("outside.py");
    let task = run_write_task(
        &fixture,
        scoped_write_args(),
        vec![
            write_file_sse("call-w1", "a.py", "one\n"),
            write_file_sse("call-w2", "b.py", "b\n"),
            read_file_sse("call-read", "a.py"),
            edit_file_sse("call-edit", "a.py", "one", "two"),
            write_file_sse("call-outside", &outside.to_string_lossy(), "no\n"),
            report_sse(2, "call-report", "ready", "改好了", None),
            crate::common::text_sse("done"),
        ],
    )
    .await;

    let (_, body) = ready_relay(&fixture).await;
    assert_eq!(body["state"], "ready", "{body}");
    assert_eq!(body["task"]["stage"], "ready_for_review", "阶段仍是待检查");
    assert_eq!(body["card_state"], "review", "写任务 ready 的卡状态");
    assert_eq!(body["write_scope"], ".", "{body}");
    assert_eq!(
        body["changed"],
        serde_json::json!(["a.py", "b.py"]),
        "两次写同一文件与一次编辑只算一条；范围外的失败写不进清单：{body}"
    );
    assert_eq!(body["changed_line"], "改了 2 个文件 +2 −0");
    assert_eq!(
        body["attention"],
        serde_json::json!([]),
        "只新建、没有删掉/整篇覆盖：不出第二层提醒行：{body}"
    );
    assert!(!body.to_string().contains("完成"), "卡上不写完成：{body}");
    assert!(body.get("bash_note").is_none(), "{body}");
    assert!(body.get("worktree_path").is_none(), "{body}");

    let store = tasks_store(fixture.data());
    assert_eq!(store.stage(&task.id).unwrap(), Stage::ReadyForReview);
    let stored = store.task(&task.id).unwrap().unwrap();
    assert!(stored.acceptances.is_empty(), "还没接受");
    let attempt = stored.latest_attempt().expect("Attempt").clone();
    let events = thin_events(fixture.data(), &attempt);
    assert_eq!(
        tool_result(&events, "call-outside").1,
        Some(true),
        "范围外的写确实失败"
    );
}

/// 接受写任务的结果：服务端记下版本和报告，卡变「你已接受」，阶段不变；重复点击幂等。
#[tokio::test]
async fn accepting_a_ready_write_result_records_once_and_keeps_the_stage() {
    let fixture = Fixture::new().await;
    let task = run_write_task(
        &fixture,
        scoped_write_args(),
        vec![
            write_file_sse("call-w1", "a.py", "one\n"),
            report_sse(2, "call-report", "ready", "改好了", None),
            crate::common::text_sse("done"),
        ],
    )
    .await;

    let (relay_id, body) = ready_relay(&fixture).await;
    assert_eq!(body["card_state"], "review", "{body}");
    assert!(!body.to_string().contains("完成"), "卡上不写完成：{body}");
    let report_id = relay_id
        .strip_prefix("task-report:")
        .and_then(|rest| rest.split_once(':'))
        .map(|(_, report)| report.to_owned())
        .expect("结果卡的 report id");

    let decision = accept_result_card(&fixture.host, &relay_id).await;
    assert_eq!(decision["phase"], "confirmed", "{decision}");
    assert_eq!(decision["action"], "accept_task_result", "{decision}");
    assert_eq!(decision["data"]["summary"], "你接受了", "{decision}");
    assert_eq!(decision["data"]["version"], 1, "{decision}");
    assert_eq!(decision["data"]["report_id"], report_id, "{decision}");
    assert!(decision["data"]["at"].is_number(), "回执带时间：{decision}");
    assert!(!decision.to_string().contains("完成"));

    let store = tasks_store(fixture.data());
    let stored = store.task(&task.id).unwrap().unwrap();
    let acceptance = stored.acceptances.last().cloned().expect("接受记录");
    assert_eq!(acceptance.version, 1);
    assert_eq!(acceptance.report_id.as_str(), report_id);
    assert_eq!(
        store.stage(&task.id).unwrap(),
        Stage::Closed,
        "接受后任务关闭"
    );
    assert_eq!(
        card_decisions(&crate::common::read_root_events(fixture.data()), &relay_id).len(),
        1,
        "决定记进 Kind 的日志"
    );

    let second = accept_result_card(&fixture.host, &relay_id).await;
    assert_eq!(second, decision, "重复点击返回同一条决定");
    let after = store.task(&task.id).unwrap().unwrap();
    assert_eq!(
        after.acceptances, stored.acceptances,
        "重复点击不改接受记录"
    );
    assert_eq!(
        card_decisions(&crate::common::read_root_events(fixture.data()), &relay_id).len(),
        1,
        "重复点击不再记决定"
    );
}

/// 调查任务没有写集，卡上也有「接受」；接受后任务关闭。
#[tokio::test]
async fn an_investigation_card_can_be_accepted_and_closes_the_task() {
    let fixture = Fixture::new().await;
    fixture
        .router
        .push_thin(report_sse(1, "call-report", "ready", "查好了：3 行", None));
    fixture.router.push_thin(crate::common::text_sse("好"));
    let task = fixture.accept(false).await;
    let (relay_id, body) = ready_relay(&fixture).await;
    assert_eq!(body["task"]["id"], task.id.as_str());
    let report_id = body["report_id"].as_str().expect("卡上报告 id").to_owned();

    // card-act 带卡上的 report id。
    let response = fixture
        .host
        .dispatch(Call::CardAct(CardActRequest {
            call_id: relay_id.clone(),
            verb: CardVerb::Confirm,
            option: None,
            note: None,
            report_id: Some(report_id.clone()),
        }))
        .await
        .expect("接受");
    let decision = serde_json::to_value(response).unwrap()["decision"].clone();
    assert_eq!(decision["phase"], "confirmed", "{decision}");
    assert_eq!(decision["data"]["summary"], "你接受了", "{decision}");
    assert_eq!(decision["data"]["report_id"], report_id, "{decision}");
    assert!(decision["data"]["at"].is_number(), "{decision}");

    let store = tasks_store(fixture.data());
    assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
    let stored = store.task(&task.id).unwrap().unwrap();
    assert_eq!(stored.acceptances.len(), 1);
    assert_eq!(
        stored.acceptances[0].report_id.as_str(),
        report_id,
        "接受绑卡上的报告"
    );
}

/// 门没判通过前，接受被服务端拒（正常按钮也不会出现）。
#[tokio::test]
async fn accepting_before_the_gate_passes_is_refused() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    let (_root, guarded, _downstream, _gate_report) =
        reach_gate_ready(&host, &router, data.path()).await;
    let relay = relay_messages(&crate::common::read_root_events(data.path()))
        .into_iter()
        .find(|(_, body)| body["task"]["id"] == guarded.id.as_str())
        .map(|(id, _)| id)
        .expect("B 结果卡");
    let decision = accept_result_card(&host, &relay).await;
    assert_eq!(decision["phase"], "refused", "{decision}");
    let summary = decision["data"]["summary"].as_str().unwrap_or_default();
    assert!(summary.contains("核查还没判通过"), "回原因：{summary}");
    assert!(
        tasks_store(data.path())
            .task(&guarded.id)
            .unwrap()
            .unwrap()
            .acceptances
            .is_empty()
    );
}

/// 判通过后接受 → 被把关任务和门任务关闭；下游也接受后总任务关闭。
#[tokio::test]
async fn accepting_after_the_gate_passes_closes_gate_task_and_graph() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    let (root, guarded, downstream, gate_report) =
        reach_gate_ready(&host, &router, data.path()).await;
    let store = tasks_store(data.path());
    let gate = store
        .task_ids()
        .unwrap()
        .into_iter()
        .filter_map(|id| store.task(&id).ok().flatten())
        .find(Task::is_gate)
        .expect("门任务");
    wait_until("B 结果卡 relay", || {
        relay_messages(&crate::common::read_root_events(data.path()))
            .iter()
            .any(|(_, body)| body["task"]["id"] == guarded.id.as_str())
    })
    .await;
    let relay_of = |task_id: &str| -> String {
        let relays = relay_messages(&crate::common::read_root_events(data.path()));
        relays
            .into_iter()
            .find(|(_, body)| body["task"]["id"].as_str() == Some(task_id))
            .map(|(id, _)| id)
            .expect("结果卡 relay")
    };
    let guarded_relay = relay_of(guarded.id.as_str());

    // 判通过后 C 自动开跑：先备好 C 的报告脚本再判。
    router.push_thin_for(
        downstream.id.as_str(),
        report_sse(2, "call-c-report", "ready", "估算：少了 3 条", None),
    );
    router.push_thin_for(downstream.id.as_str(), crate::common::text_sse("好"));
    let judged = host
        .dispatch(Call::GateJudge(GateJudgeRequest {
            gate_task: gate.id.as_str().to_owned(),
            gate_report: gate_report.as_str().to_owned(),
            conclusion: GateJudgeConclusion::Pass,
            note: None,
        }))
        .await
        .expect("判通过");
    assert!(matches!(judged, Response::GateJudge(_)));

    let decision = accept_result_card(&host, &guarded_relay).await;
    assert_eq!(decision["phase"], "confirmed", "{decision}");
    let store = tasks_store(data.path());
    assert_eq!(store.stage(&guarded.id).unwrap(), Stage::Closed);
    assert_eq!(store.stage(&gate.id).unwrap(), Stage::Closed);

    wait_until("C 结果卡 relay", || {
        tasks_store(data.path())
            .task(&downstream.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.state))
            == Some(ReportState::Ready)
            && relay_messages(&crate::common::read_root_events(data.path()))
                .iter()
                .any(|(_, body)| body["task"]["id"] == downstream.id.as_str())
    })
    .await;
    let downstream_relay = relay_of(downstream.id.as_str());
    let decision = accept_result_card(&host, &downstream_relay).await;
    assert_eq!(decision["phase"], "confirmed", "{decision}");
    assert_eq!(store.stage(&downstream.id).unwrap(), Stage::Closed);
    assert_eq!(store.stage(&root.id).unwrap(), Stage::Closed);
}

/// v1 的 ThinAgent 还有「报告后收尾」的一轮；等它的 TurnEnd 落进会话日志再排 v2 脚本，
/// 免得 v1 收尾那轮按 task id 抢走 v2 的 per-task 脚本。
fn thin_turn_ended(fixture: &Fixture, task: &Task) -> bool {
    let Some(attempt) = tasks_store(fixture.data())
        .task(&task.id)
        .ok()
        .flatten()
        .and_then(|stored| stored.latest_attempt().cloned())
    else {
        return false;
    };
    thin_events(fixture.data(), &attempt)
        .iter()
        .any(|event| matches!(event.kind, session::EventKind::TurnEnd { .. }))
}

/// 已关闭的任务还能再改要求：新版本、同任务新 Attempt、旧接受留在历史。
#[tokio::test]
async fn a_closed_task_can_change_requirement_again_and_keeps_old_acceptance() {
    let fixture = Fixture::new_with_actions().await;
    // v1 的脚本按任务标题排队：不和公共队列混，v2 的脚本就不会被 v1 收尾那轮吃掉。
    fixture.router.push_thin_for_title(
        "查一下",
        report_sse(1, "call-report-v1", "ready", "查好了 v1", None),
    );
    fixture
        .router
        .push_thin_for_title("查一下", crate::common::text_sse("好"));
    let task = fixture.accept(false).await;
    let task_id = task.id.as_str().to_owned();
    // 已关闭后从 Kind 说一句再改：按请求内容动态回（触发词 → skill；skill 结果 → propose_action）。
    fixture.router.enable_update_kind(
        &task_id,
        vec![(
            "再改一点：按域名归并".to_owned(),
            "call-update-skill-2".to_owned(),
            "call-update-card-2".to_owned(),
            "再按域名归并一次".to_owned(),
            "再改一点：按域名归并".to_owned(),
        )],
    );
    let (_relay_id, _) = ready_relay(&fixture).await;
    wait_kind_idle(&fixture.host).await;
    wait_until("v1 Attempt 结束", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().cloned())
            .is_some_and(|attempt| attempt.ended_at.is_some())
    })
    .await;
    // 直接用任务库的接受把任务关掉：这条用例要的是「已关闭还能改要求」，
    // 接受回执本身由 的 card-act 用例覆盖；走卡片会多起一轮 Kind，抢回放脚本。
    let store = tasks_store(fixture.data());
    let v1_report = store
        .task(&task.id)
        .unwrap()
        .unwrap()
        .latest_report()
        .expect("第 1 版报告")
        .id
        .clone();
    let old_acceptance = store
        .accept(&task.id, &v1_report, 2_000)
        .expect("接受第 1 版");
    assert_eq!(store.stage(&task.id).unwrap(), Stage::Closed);
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            "kind-2",
            "再改一点：按域名归并",
        )))
        .await
        .expect("发送");
    crate::common::wait_for("第二张改要求卡", || {
        crate::common::read_root_events(fixture.data())
            .iter()
            .any(|event| {
                matches!(
                    &event.kind,
                    session::EventKind::ToolResult { message, meta, .. }
                        if message.tool_call_id.as_deref() == Some("call-update-card-2")
                            && meta.as_ref().is_some_and(|meta| meta.get("card").is_some())
                )
            })
    })
    .await;

    crate::common::wait_for("v1 ThinAgent 收尾", || thin_turn_ended(&fixture, &task)).await;
    fixture.router.push_thin_for(
        task_id.as_str(),
        report_sse(1, "call-report-v2", "ready", "按域名归并好了", None),
    );
    fixture
        .router
        .push_thin_for(task_id.as_str(), crate::common::text_sse("好"));
    // 报告后宿主收尾的固定窗口（旧实现用 20ms 轮询跨过去）；卡动作 failed 可重试，
    // 真接不上时再用任务对话里的一句话兜住。
    tokio::time::sleep(Duration::from_millis(100)).await;
    // 卡动作 failed 可重试；等下一次宿主变化再点，不拿固定时间赌收尾。
    let deadline = tokio::time::Instant::now() + Duration::from_secs(60);
    let decision = loop {
        let notified = service::test_wake::NOTIFY.notified();
        tokio::pin!(notified);
        notified.as_mut().enable();
        let confirmed = fixture
            .host
            .dispatch(Call::CardAct(CardActRequest {
                call_id: "call-update-card-2".to_owned(),
                verb: CardVerb::Confirm,
                option: Some("confirm".to_owned()),
                note: None,
                report_id: None,
            }))
            .await
            .expect("确认再改要求");
        let candidate = serde_json::to_value(confirmed).unwrap()["decision"].clone();
        if candidate["phase"] != "failed" {
            break candidate;
        }
        tokio::select! {
            _ = notified => {}
            _ = tokio::time::sleep_until(deadline) => panic!("确认再改要求：{candidate}"),
        }
    };
    // 收尾窗口让卡动作回 refused（要求已改过）：照产品提示在任务对话里说一句接上。
    if decision["phase"] != "confirmed" {
        let said = say_in_task_dialog(&fixture.host, &task, "接着做").await;
        assert!(said.new_attempt.is_some(), "接上新 Attempt：{said:?}");
    }
    wait_until("第 2 次运行开始", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().map(|attempt| attempt.id.0))
            == Some(2)
    })
    .await;
    let store = tasks_store(fixture.data());
    let updated = store.task(&task.id).unwrap().unwrap();
    assert_eq!(updated.requirement_version(), 2);
    assert_eq!(updated.requirement, "再按域名归并一次");
    assert_eq!(updated.acceptances, vec![old_acceptance], "旧接受留历史");
    assert_ne!(store.stage(&task.id).unwrap(), Stage::Closed);
}

/// 从调用驱动 Work——任务库 + Kind 会话派生成一份快照，结果卡在「等你」里带 pick。
#[tokio::test]
async fn work_call_returns_task_facts_and_the_accept_wait_item() {
    let fixture = Fixture::new().await;
    fixture
        .router
        .push_thin(report_sse(1, "call-work-report", "ready", "查好了", None));
    fixture.router.push_thin(crate::common::text_sse("好"));
    let task = fixture.accept(false).await;
    wait_until("任务报回 ready", || {
        tasks_store(fixture.data())
            .task(&task.id)
            .ok()
            .flatten()
            .is_some_and(|task| {
                task.latest_report().map(|report| report.state) == Some(ReportState::Ready)
                    && task
                        .latest_attempt()
                        .is_some_and(|attempt| attempt.ended_at.is_some())
            })
    })
    .await;

    let response = fixture
        .host
        .dispatch(service::Call::Work(service::WorkRequest {}))
        .await
        .expect("work");
    let service::Response::Work(work) = response else {
        panic!("work 响应");
    };
    assert!(work.generated_at > 0);
    let fact = work
        .tasks
        .iter()
        .find(|fact| fact.id == task.id.as_str())
        .expect("任务事实");
    assert_eq!(fact.title, task.title);
    assert_eq!(fact.stage, "ready_for_review");
    assert_eq!(fact.version, 1);
    assert!(!fact.running);
    let latest = fact.latest.as_ref().expect("最近报告");
    assert_eq!(latest.state, "ready");
    assert_eq!(latest.summary, "查好了");

    let accept = work
        .wait
        .iter()
        .find(|item| item.kind == "accept" && item.task_id.as_deref() == Some(task.id.as_str()))
        .expect("结果等你接受");
    let pick = accept.pick.as_ref().expect("pick");
    assert_eq!(pick.report_id, latest.report_id);
    assert_eq!(pick.version, 1);
    assert!(!accept.title.is_empty());
    assert!(!accept.need.is_empty());
}

/// 从调用驱动组接受——一项旧报告逐项回原话，另一项照记；被接受了才关闭。
#[tokio::test]
async fn task_accept_many_call_accepts_the_fresh_one_and_refuses_the_stale_one() {
    let fixture = Fixture::new().await;
    let store = tasks_store(fixture.data());
    let (fresh_id, fresh_report) =
        seed_ready_task(&store, fixture.data(), "新结果", 1_800_000_000_000);
    let (stale_id, stale_report) =
        seed_ready_task(&store, fixture.data(), "旧结果", 1_800_000_010_000);
    // 旧任务再开一次 Attempt，交一份新结果：勾选时看到的那份报告已经不是最新。
    let claim = store
        .claim_effect(EffectKind::Launch, 1_800_000_020_000)
        .unwrap();
    if let Some(claim) = claim {
        store.complete_effect(&claim).unwrap();
    }
    let attempt = store.begin_attempt(&stale_id, 1_800_000_021_000).unwrap();
    store
        .record_report(
            &stale_id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "更新的结果".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_800_000_022_000,
        )
        .unwrap();

    let request = service::TaskAcceptManyRequest {
        picks: vec![
            service::work::WorkPick {
                task_id: stale_id.as_str().to_owned(),
                report_id: stale_report.as_str().to_owned(),
                version: 1,
            },
            service::work::WorkPick {
                task_id: fresh_id.as_str().to_owned(),
                report_id: fresh_report.as_str().to_owned(),
                version: 1,
            },
        ],
    };
    let response = fixture
        .host
        .dispatch(Call::TaskAcceptMany(request))
        .await
        .expect("task-accept-many");
    let Response::TaskAcceptMany(response) = response else {
        panic!("task-accept-many 响应");
    };
    assert!(response.accepted_at > 0);
    assert_eq!(response.outcomes.len(), 2);
    assert_eq!(response.outcomes[0].task_id, stale_id.as_str());
    assert!(
        response.outcomes[0]
            .refused
            .as_deref()
            .is_some_and(|reason| reason.contains("已经变了")),
        "{:?}",
        response.outcomes[0].refused
    );
    assert_eq!(response.outcomes[1].task_id, fresh_id.as_str());
    assert!(response.outcomes[1].refused.is_none());
    assert_eq!(store.stage(&fresh_id).unwrap(), Stage::Closed);
    assert_eq!(store.stage(&stale_id).unwrap(), Stage::ReadyForReview);
}

#[tokio::test]
async fn task_accept_constraints_must_be_verbatim_user_words() {
    let fixture = Fixture::new().await;
    let task = fixture
        .accept_args(
            false,
            serde_json::json!({
                "title": "带约束的调查",
                "requirement": "找答案",
                "dod": "有答案",
                "constraints": ["改一下"],
            }),
            0,
        )
        .await;
    assert_eq!(task.current_constraints(), ["改一下"]);
    // 任务包第一条 assignment 的 ledger 字段带着这条约束（ThinAgent 能看到）。
    let read_assignment = || -> Option<String> {
        let latest = tasks_store(fixture.data()).task(&task.id).ok().flatten()?;
        let conversation = latest
            .latest_attempt()
            .and_then(|attempt| attempt.conversation.clone())?;
        let id = session::SessionId::parse(conversation.as_str()).ok()?;
        let log = session::SessionStore::open_read_only(fixture.data(), &id).ok()?;
        let text_of = |message: &model::Message| -> Option<String> {
            let text = message
                .content
                .iter()
                .filter_map(model::ContentBlock::as_text)
                .collect::<Vec<_>>()
                .join(
                    "
",
                );
            (text.trim_start().starts_with('{') && text.contains("ledger")).then_some(text)
        };
        log.events().iter().find_map(|event| match &event.kind {
            session::EventKind::UserMessage { message, .. } => text_of(message),
            session::EventKind::InboxSpliced { inserted, .. } => inserted.iter().find_map(&text_of),
            _ => None,
        })
    };
    crate::common::wait_for("assignment", || read_assignment().is_some()).await;
    let assignment = read_assignment().expect("没等到 assignment");
    let package: Value = serde_json::from_str(&assignment).expect("assignment JSON");
    let ledger = package["ledger"].as_str().expect("assignment 带 ledger");
    assert!(ledger.contains("「改一下」"), "{ledger}");
    assert!(ledger.contains("你说的"), "{ledger}");
}

#[tokio::test]
async fn task_accept_rejects_a_constraint_the_user_never_said() {
    let fixture = Fixture::new().await;
    let args = serde_json::json!({
        "title": "伪造约束",
        "quote": "改一下",
        "requirement": "找答案",
        "dod": "有答案",
        "constraints": ["用户没说过这句"],
    });
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-accept-bad-constraint",
        "task_accept",
        &args.to_string(),
    ));
    fixture
        .router
        .push_kind(crate::common::text_sse("没派出去"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-1", "改一下")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    assert!(tasks_store(fixture.data()).task_ids().unwrap().is_empty());
    let events = crate::common::read_root_events(fixture.data());
    let found = events.iter().any(|event| {
        serde_json::to_string(&event.kind)
            .unwrap_or_default()
            .contains("约束要用用户原话")
    });
    assert!(found, "Kind 会话里要留下拒绝原因");
}

#[tokio::test]
async fn task_read_exposes_ledger_constraints_notes_and_history() {
    let fixture = Fixture::new().await;
    let task = fixture
        .accept_args(
            false,
            serde_json::json!({
                "title": "读账本",
                "requirement": "找答案",
                "dod": "有答案",
                "constraints": ["改一下"],
            }),
            0,
        )
        .await;
    let store = tasks_store(fixture.data());
    let attempt = task.latest_attempt().expect("Attempt").id;
    store
        .add_ledger_notes(
            &task.id,
            attempt,
            &[tasks::NewLedgerNote {
                kind: tasks::LedgerNoteKind::Rejected,
                topic: "cache".to_owned(),
                text: "缓存不可行".to_owned(),
            }],
            1_700_000_000_000_i64,
        )
        .unwrap();
    store
        .add_ledger_notes(
            &task.id,
            attempt,
            &[tasks::NewLedgerNote {
                kind: tasks::LedgerNoteKind::Rejected,
                topic: "cache".to_owned(),
                text: "缓存换成手工".to_owned(),
            }],
            1_700_000_000_001_i64,
        )
        .unwrap();
    let response = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            view: None,
            task_id: task.id.as_str().to_owned(),
            before_seq: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(response) = response else {
        panic!("task-read 响应");
    };
    assert_eq!(response.ledger.constraints.len(), 1);
    assert_eq!(response.ledger.constraints[0].text, "改一下");
    assert!(response.ledger.constraints[0].from.is_none());
    assert_eq!(response.ledger.notes.len(), 1);
    assert_eq!(response.ledger.notes[0].text, "缓存换成手工");
    assert_eq!(response.ledger.history.len(), 1);
    assert_eq!(response.ledger.history[0].text, "缓存不可行");
    assert_eq!(response.ledger.history[0].closed_why, "被新的一条替换");
}

/// 任务库任意写入都从 Store 唯一出口发 changed，根宿主拿到同一频道。
#[tokio::test]
async fn task_writes_reach_the_root_ws_changed_channel() {
    let fixture = Fixture::new_with_actions().await;
    let runtime = fixture.host.task_runtime().expect("任务执行者");
    runtime.set_pump_paused(true);
    let mut changed = fixture
        .host
        .subscribe_task_changed()
        .expect("根宿主有任务事实变化频道");
    let task = runtime
        .store()
        .create_task(
            NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: "查一下 changed".to_owned(),
                requirement: "有事实就重读".to_owned(),
                dod: "页面不用轮询".to_owned(),
                cwd: fixture.cwd.path().to_path_buf(),
                conversation: ConversationId::new("kind-session"),
                model: ModelChoice {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: service::THIN_TOOLS
                    .iter()
                    .map(|name| (*name).to_owned())
                    .collect(),
                flow: None,
            },
            1_700_000_000_000,
        )
        .unwrap();
    let received = tokio::time::timeout(Duration::from_secs(1), changed.recv())
        .await
        .expect("建任务要发一次 changed")
        .expect("changed 频道没关");
    assert_eq!(received, task.id.as_str());
}

#[tokio::test]
async fn kind_first_request_has_no_project_rules() {
    let fixture = Fixture::new().await;
    std::fs::create_dir(fixture.cwd.path().join(".git")).unwrap();
    std::fs::write(fixture.cwd.path().join("AGENTS.md"), "KIND-PROJECT-SECRET").unwrap();
    fixture.router.push_kind(crate::common::text_sse("好"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-agents", "你好")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    let bodies = fixture.router.bodies(false);
    assert_eq!(bodies.len(), 1);
    let body = &bodies[0];
    assert!(
        !body.contains("Project rules are at"),
        "Kind 不按 cwd 给项目规则路径：{body}"
    );
    assert!(
        !body.contains("KIND-PROJECT-SECRET"),
        "Kind 不读 cwd 的 AGENTS.md：{body}"
    );
}

#[tokio::test]
async fn write_task_thin_agent_skills_have_no_investigator() {
    let fixture = Fixture::new().await;
    let _task = fixture.accept_write(false, "target.py").await;
    super::wait_until("写任务 ThinAgent 请求", || {
        !fixture.router.bodies(true).is_empty()
    })
    .await;
    let thin_bodies = fixture.router.bodies(true);
    let first = &thin_bodies[0];
    assert!(
        !first.contains("investigator"),
        "写任务没有只读 investigator skill：{first}"
    );
    assert!(first.contains("task_report"), "写任务仍有 task_report");
}

#[tokio::test]
async fn monitor_snapshot_round_trips_through_the_root_host() {
    let fixture = Fixture::new().await;
    let response = fixture
        .host
        .dispatch(service::Call::MonitorSnapshot(
            service::MonitorSnapshotRequest {
                range: service::MonitorRange::Last7Days,
                timezone: "UTC".to_owned(),
            },
        ))
        .await
        .expect("监控快照");
    let service::Response::MonitorSnapshot(snapshot) = response else {
        panic!("期望 MonitorSnapshot");
    };
    assert_eq!(snapshot.range, service::MonitorRange::Last7Days);
    assert_eq!(snapshot.timezone, "UTC");
    assert!(snapshot.tasks.is_empty());
    assert!(snapshot.models.is_empty());

    let error = fixture
        .host
        .dispatch(service::Call::MonitorTask(service::MonitorTaskRequest {
            task_id: "kind".to_owned(),
            attempt_id: None,
        }))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("Kind 不诊断"), "{error}");
}

#[tokio::test]
async fn task_accept_quote_is_verified_and_stored_on_the_first_version() {
    let fixture = Fixture::new().await;
    let args = serde_json::json!({
        "title": "带原话",
        "quote": "改一下",
        "kind_note": "Kind 的补充",
        "requirement": "Kind 的理解",
        "dod": "有结果",
    });
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-quote",
        "task_accept",
        &args.to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("已派出"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-quote", "改一下")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    let store = tasks_store(fixture.data());
    let task = one_task(&store);
    let version = &task.versions[0];
    assert_eq!(version.quote.as_deref(), Some("改一下"));
    assert_eq!(version.kind_note.as_deref(), Some("Kind 的补充"));
    assert!(matches!(
        version.quote_source,
        Some(tasks::QuoteSource::UserMessage { ref conversation, seq }) if conversation == task.conversation.as_str() && seq > 0
    ));
    let header = task_read_header(&fixture.host, &task.id).await;
    assert_eq!(header.requirement_versions.len(), 1);
    assert_eq!(header.requirement_versions[0].version, 1);
    assert_eq!(
        header.requirement_versions[0].quote.as_deref(),
        Some("改一下")
    );
    assert_eq!(
        header.requirement_versions[0].kind_note.as_deref(),
        Some("Kind 的补充")
    );
    assert!(header.requirement_versions[0].inherited_from.is_none());
}

#[tokio::test]
async fn task_accept_rejects_a_quote_the_user_never_said() {
    let fixture = Fixture::new().await;
    let args = serde_json::json!({
        "title": "伪造原话",
        "quote": "用户没说过这句",
        "requirement": "Kind 的理解",
        "dod": "有结果",
    });
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-bad-quote",
        "task_accept",
        &args.to_string(),
    ));
    fixture
        .router
        .push_kind(crate::common::text_sse("没派出去"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-bad-quote", "改一下")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    assert!(tasks_store(fixture.data()).task_ids().unwrap().is_empty());
    let events = crate::common::read_root_events(fixture.data());
    let text = serde_json::to_string(&events).unwrap_or_default();
    assert!(
        text.contains(
            "派任务要用用户原话：『用户没说过这句』不在你的消息里；照原样引用，或者问用户。"
        ),
        "{text}"
    );
}

#[tokio::test]
async fn task_accept_requires_a_quote() {
    let fixture = Fixture::new().await;
    let args = serde_json::json!({
        "title": "没有原话",
        "requirement": "Kind 的理解",
        "dod": "有结果",
    });
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-no-quote",
        "task_accept",
        &args.to_string(),
    ));
    fixture
        .router
        .push_kind(crate::common::text_sse("没派出去"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-no-quote", "改一下")))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    assert!(tasks_store(fixture.data()).task_ids().unwrap().is_empty());
    let text =
        serde_json::to_string(&crate::common::read_root_events(fixture.data())).unwrap_or_default();
    assert!(text.contains("quote 不能为空"), "{text}");
}

#[tokio::test]
async fn task_graph_propose_requires_a_root_quote() {
    let fixture = Fixture::new().await;
    let args = serde_json::json!({
        "title": "没有原话的图",
        "requirement": "Kind 的理解",
        "dod": "有结果",
        "subtasks": [
            {"title": "一", "requirement": "第一步", "dod": "有"},
            {"title": "二", "requirement": "第二步", "dod": "有", "after": [0]}
        ]
    });
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-graph-no-quote",
        "task_graph_propose",
        &args.to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("没提"));
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            "kind-graph-no-quote",
            "拆两步",
        )))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    assert!(tasks_store(fixture.data()).task_ids().unwrap().is_empty());
    let text =
        serde_json::to_string(&crate::common::read_root_events(fixture.data())).unwrap_or_default();
    assert!(text.contains("quote 不能为空"), "{text}");
}

fn write_accept_args(title: &str, quote: &str, scope: &str) -> serde_json::Value {
    serde_json::json!({
        "title": title,
        "quote": quote,
        "requirement": "把文件改好",
        "dod": "文件改好了",
        "write_scope": scope
    })
}

async fn one_accept_turn(
    fixture: &Fixture,
    call_id: &str,
    content: &str,
    args: serde_json::Value,
) -> Vec<session::Event> {
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        call_id,
        "task_accept",
        &args.to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("收到"));
    fixture
        .host
        .dispatch(Call::Send(send(&fixture.host, "kind-write", content)))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    crate::common::read_root_events(fixture.data())
}

#[tokio::test]
async fn write_scope_relative_is_refused_without_a_task() {
    let fixture = Fixture::new().await;
    let events = one_accept_turn(
        &fixture,
        "call-relative",
        "改一下 README.md",
        write_accept_args("改 README", "改一下 README.md", "README.md"),
    )
    .await;
    let text = serde_json::to_string(&events).unwrap_or_default();
    assert!(text.contains("write_scope 要写全"), "{text}");
    assert!(tasks_store(fixture.data()).all_tasks().unwrap().is_empty());
}

#[tokio::test]
async fn write_scope_absolute_but_not_in_user_words_asks_for_a_card() {
    let fixture = Fixture::new().await;
    let scope = tempfile::tempdir().unwrap();
    let path = scope.path().join("report.md");
    let events = one_accept_turn(
        &fixture,
        "call-unsaid",
        "帮我写一份周报草稿",
        write_accept_args("写周报", "帮我写一份周报草稿", path.to_str().unwrap()),
    )
    .await;
    let text = serde_json::to_string(&events).unwrap_or_default();
    assert!(text.contains("confirm_write_scope"), "{text}");
    assert!(text.contains("路径要照用户原话抄"), "{text}");
    assert!(text.contains("不要用 ask_user_question"), "{text}");
    assert!(tasks_store(fixture.data()).all_tasks().unwrap().is_empty());
}

#[tokio::test]
async fn write_scope_in_user_words_dispatches_and_starts_at_its_directory() {
    let fixture = Fixture::new().await;
    let scope = tempfile::tempdir().unwrap();
    let path = scope.path().join("report.md");
    let user_text = format!("把这段写进 {}", path.display());
    let events = one_accept_turn(
        &fixture,
        "call-said",
        &user_text,
        write_accept_args("写报告", &user_text, path.to_str().unwrap()),
    )
    .await;
    let text = serde_json::to_string(&events).unwrap_or_default();
    assert!(text.contains("已派出任务"), "{text}");
    let task = one_task(&tasks_store(fixture.data()));
    assert_eq!(
        task.write_scope.as_deref(),
        Some(
            std::fs::canonicalize(scope.path())
                .unwrap()
                .join("report.md")
                .as_path()
        )
    );
    assert_eq!(task.cwd, std::fs::canonicalize(scope.path()).unwrap());
    assert_eq!(task.cwd_source.as_deref(), Some("write_scope"));
}

/// 用户在派任务时直接给红线数值，就照原值写，不乘 1.5、不重估。
#[tokio::test]
async fn accept_writes_user_given_red_lines_verbatim() {
    use chrono::TimeZone;
    let fixture = Fixture::new().await;
    let user_text = "查一下今天北京天气，最多花 10 美元，2030-01-02 03:04 前给我";
    let deadline = "2030-01-02 03:04";
    let events = one_accept_turn(
        &fixture,
        "call-direct-lines",
        user_text,
        serde_json::json!({
            "title": "查天气",
            "quote": user_text,
            "requirement": "查今天北京天气",
            "dod": "有结果",
            "cost_limit_usd": 10.0,
            "deadline_local": deadline
        }),
    )
    .await;
    let text = serde_json::to_string(&events).unwrap_or_default();
    assert!(text.contains("已派出任务"), "{text}");
    let task = one_task(&tasks_store(fixture.data()));
    assert_eq!(
        task.red_line.cost_limit_cents,
        Some(1000),
        "用户说 10 美元就写 10 美元，不乘 1.5"
    );
    let naive = chrono::NaiveDateTime::parse_from_str(deadline, "%Y-%m-%d %H:%M").unwrap();
    let expected = chrono::Local
        .from_local_datetime(&naive)
        .earliest()
        .unwrap()
        .timestamp_millis();
    assert_eq!(
        task.red_line.deadline_at,
        Some(expected),
        "用户说的时限原样写"
    );
}

#[tokio::test]
async fn write_scope_tilde_is_checked_raw_before_expansion() {
    let fixture = Fixture::new().await;
    let user_text = "把这段写进 ~/t082c-test.md";
    let events = one_accept_turn(
        &fixture,
        "call-tilde",
        user_text,
        write_accept_args("写一段", user_text, "~/t082c-test.md"),
    )
    .await;
    let text = serde_json::to_string(&events).unwrap_or_default();
    assert!(text.contains("已派出任务"), "{text}");
    let task = one_task(&tasks_store(fixture.data()));
    let expected = std::path::PathBuf::from(std::env::var("HOME").unwrap()).join("t082c-test.md");
    assert_eq!(task.write_scope.as_deref(), Some(expected.as_path()));
    assert_eq!(
        task.cwd,
        std::path::PathBuf::from(std::env::var("HOME").unwrap())
    );
}

#[tokio::test]
async fn confirm_write_scope_card_dispatches_through_the_same_path() {
    let fixture = Fixture::new_with_actions().await;
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            "kind-card",
            "帮我写一份周报草稿",
        )))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("weekly.md");
    let details = serde_json::json!({
        "write_scope": path.to_str().unwrap(),
        "task": {
            "title": "写周报",
            "quote": "帮我写一份周报草稿",
            "requirement": "写一份周报草稿",
            "dod": "草稿写好了",
            "estimate_cost_usd": 0.05,
            "estimate_minutes": 30
        }
    });
    let described = fixture
        .host
        .dispatch(Call::ActionDescribe(service::ActionDescribeRequest {
            action: "confirm_write_scope".to_owned(),
            details: details.clone(),
        }))
        .await
        .expect("describe");
    let value = serde_json::to_value(described).unwrap();
    let facts = value["facts"].as_array().expect("facts");
    assert_eq!(facts[0]["name"], "写到哪");
    assert_eq!(facts[0]["value"], path.to_string_lossy().as_ref());
    fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "confirm_write_scope".to_owned(),
            details,
        }))
        .await
        .expect("act");
    let tasks = tasks_store(fixture.data());
    let task = one_task(&tasks);
    assert_eq!(
        task.write_scope.as_deref(),
        Some(
            std::fs::canonicalize(dir.path())
                .unwrap()
                .join("weekly.md")
                .as_path()
        )
    );
    assert_eq!(task.cwd, std::fs::canonicalize(dir.path()).unwrap());

    // 改范围卡带 task_id：第一行仍是写到哪，事实里带任务，不派新任务。
    let next = dir.path().join("weekly2.md");
    let described = fixture
        .host
        .dispatch(Call::ActionDescribe(service::ActionDescribeRequest {
            action: "confirm_write_scope".to_owned(),
            details: serde_json::json!({
                "write_scope": next.to_string_lossy(),
                "task_id": task.id.as_str()
            }),
        }))
        .await
        .expect("update describe");
    let value = serde_json::to_value(described).unwrap();
    assert_eq!(value["facts"][0]["name"], "写到哪");
    assert_eq!(value["facts"][0]["value"], next.to_string_lossy().as_ref());
    assert!(
        value["facts"]
            .as_array()
            .unwrap()
            .iter()
            .any(|fact| fact["name"] == "任务")
    );
}

#[tokio::test]
async fn task_update_scope_not_in_user_words_asks_for_a_scope_card() {
    let fixture = Fixture::new_with_actions().await;
    let scope = fixture.cwd.path().join("target.py");
    let task = fixture
        .accept_args(
            true,
            serde_json::json!({
                "title": "改一下判重",
                "quote": "改一下",
                "requirement": "把判重改成按 url",
                "dod": "改好了",
                "write_scope": scope.to_string_lossy()
            }),
            0,
        )
        .await;
    let new_scope = fixture.cwd.path().join("other.py");
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        "call-update-unsaid",
        "task_update",
        &serde_json::json!({
            "task_id": task.id.as_str(),
            "write_scope": new_scope.to_string_lossy()
        })
        .to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("收到"));
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            "kind-update-unsaid",
            "把范围改到别处",
        )))
        .await
        .expect("发送");
    crate::common::wait_turns(&fixture.host, fixture.data(), 2).await;
    let stored = tasks_store(fixture.data()).task(&task.id).unwrap().unwrap();
    assert_eq!(stored.versions.len(), 1, "没核过不能改");
    let text = serde_json::to_string(&crate::common::read_root_events(fixture.data())).unwrap();
    assert!(text.contains("confirm_write_scope"), "{text}");
    assert_eq!(
        stored.write_scope.as_deref(),
        Some(
            std::fs::canonicalize(fixture.cwd.path())
                .unwrap()
                .join("target.py")
                .as_path()
        )
    );
}
