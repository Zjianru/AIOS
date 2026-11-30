//! 任务能力 = 授权 ∩ 就绪：配好联网只进授权过的那件任务；没授权的不变。

use super::*;

const AUTHORIZED_TITLE: &str = "授权联网的任务";
const LOCAL_TITLE: &str = "只在本地的任务";

fn todo_call(index: usize) -> String {
    crate::common::tool_use_sse(
        index,
        "call-todo",
        "todo_write",
        &serde_json::json!({
            "todos": [{"content": "查一下", "status": "in_progress"}]
        })
        .to_string(),
    )
}

fn ready_report(index: usize) -> String {
    report_sse(index, "call-report", "ready", "查好了", None)
}

fn task_bodies(router: &Router, title: &str) -> Vec<String> {
    router
        .bodies(true)
        .into_iter()
        .filter(|body| body.contains(title))
        .collect()
}

fn has_web_tools(body: &str) -> bool {
    body.contains("\"name\":\"web_search\"") && body.contains("\"name\":\"web_fetch\"")
}

async fn dispatch_task(
    fixture: &Fixture,
    request_id: &str,
    call_id: &str,
    title: &str,
    args: serde_json::Value,
) -> Task {
    fixture.router.push_kind(crate::common::tool_use_sse(
        0,
        call_id,
        "task_accept",
        &args.to_string(),
    ));
    fixture.router.push_kind(crate::common::text_sse("已派出"));
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            request_id,
            "查一下 查一下本地",
        )))
        .await
        .expect("发送");
    eprintln!("[cap] dispatched {title}");
    let store = tasks_store(fixture.data());
    wait_until("任务出现在库里", || {
        store
            .all_tasks()
            .is_ok_and(|tasks| tasks.iter().any(|task| task.title == title))
    })
    .await;
    eprintln!("[cap] task in store {title}");
    store
        .all_tasks()
        .expect("任务")
        .into_iter()
        .find(|task| task.title == title)
        .expect("刚受理的任务")
}

/// 两件在跑任务，只有一件授权联网；开跑后配好 key，授权的那件下一次请求的技能目录
/// 出现 web，加载后工具表多出联网工具和 web 技能；另一件的工具表和技能目录都不变。
#[tokio::test]
async fn a_ready_capability_reaches_only_the_task_that_authorized_it() {
    let fixture = Fixture::new().await;
    fixture
        .router
        .push_thin_for_title(AUTHORIZED_TITLE, todo_call(1));
    fixture.router.push_thin_for_title(
        AUTHORIZED_TITLE,
        crate::common::tool_use_sse(
            2,
            "call-skill-web",
            "skill",
            &serde_json::json!({"name": "web"}).to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title(AUTHORIZED_TITLE, ready_report(3));
    fixture
        .router
        .push_thin_for_title(AUTHORIZED_TITLE, crate::common::text_sse("done"));
    fixture
        .router
        .push_thin_for_title(LOCAL_TITLE, todo_call(1));
    fixture
        .router
        .push_thin_for_title(LOCAL_TITLE, todo_call(2));
    fixture
        .router
        .push_thin_for_title(LOCAL_TITLE, ready_report(3));
    fixture
        .router
        .push_thin_for_title(LOCAL_TITLE, crate::common::text_sse("done"));
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);
    let authorized = dispatch_task(
        &fixture,
        "kind-authorized",
        "call-authorized",
        AUTHORIZED_TITLE,
        serde_json::json!({
            "title": AUTHORIZED_TITLE,
            "quote": "查一下",
            "requirement": "读网页找答案",
            "dod": "有答案",
            "capabilities": ["web"],
        }),
    )
    .await;
    let local = dispatch_task(
        &fixture,
        "kind-local",
        "call-local",
        LOCAL_TITLE,
        serde_json::json!({
            "title": LOCAL_TITLE,
            "quote": "查一下本地",
            "requirement": "读本地文件找答案",
            "dod": "有答案",
        }),
    )
    .await;
    assert_eq!(
        authorized.authorized.as_deref(),
        Some(["web".to_owned()].as_slice()),
        "授权写进任务记录"
    );
    assert_eq!(
        local.authorized.as_deref(),
        Some([].as_slice()),
        "没授权的不进"
    );

    // 起跑时还没有 key：两件都不该有联网工具。
    fixture.router.set_thin_delay(Duration::from_secs(5));
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    wait_until("两件任务各发第一次请求", || {
        task_bodies(&fixture.router, AUTHORIZED_TITLE).len() == 1
            && task_bodies(&fixture.router, LOCAL_TITLE).len() == 1
    })
    .await;
    for title in [AUTHORIZED_TITLE, LOCAL_TITLE] {
        let first = task_bodies(&fixture.router, title).remove(0);
        assert!(!has_web_tools(&first), "key 没配好时没有联网工具：{title}");
        assert!(
            !first.contains("- `web`:"),
            "key 没配好时技能目录里没有 web：{title}"
        );
    }

    // 两件都在跑；这时用户在设置里存好联网 key。
    save_search_key(fixture.data());

    // 授权任务：下一次请求的技能目录出现 web；加载后工具表多出联网工具。
    wait_until("授权任务看到 web 技能", || {
        task_bodies(&fixture.router, AUTHORIZED_TITLE)
            .iter()
            .skip(1)
            .any(|body| body.contains("- `web`:"))
    })
    .await;
    wait_until("授权任务加载 web 后开出工具", || {
        task_bodies(&fixture.router, AUTHORIZED_TITLE)
            .iter()
            .any(|body| has_web_tools(body))
    })
    .await;
    fixture.router.clear_thin_delay();

    let authorized_bodies = task_bodies(&fixture.router, AUTHORIZED_TITLE);
    let authorized_later = authorized_bodies.last().expect("授权任务请求");
    assert!(
        has_web_tools(authorized_later),
        "配好 key 且加载 web 后授权任务要开出联网工具：{authorized_later}"
    );
    let local_bodies = task_bodies(&fixture.router, LOCAL_TITLE);
    for body in &local_bodies {
        assert!(!has_web_tools(body), "没授权的任务工具表不能变：{body}");
        assert!(
            !body.contains("- `web`:"),
            "没授权的任务技能目录里不能有 web：{body}"
        );
    }

    // 两件都收尾，别让后台轮次拖到测试结束。
    let store = tasks_store(fixture.data());
    wait_until("两件都报 ready", || {
        [&authorized.id, &local.id].iter().all(|id| {
            store
                .task(id)
                .ok()
                .flatten()
                .and_then(|task| task.latest_report().map(|report| report.state))
                == Some(tasks::ReportState::Ready)
        })
    })
    .await;
}

/// ④b：加能力卡点了只写这一件的授权；已就绪的下一次请求就接上，没点的任务不变。
#[tokio::test]
async fn the_add_capability_card_writes_only_that_task_and_reaches_the_next_request() {
    let fixture = Fixture::new_with_actions().await;
    save_search_key(fixture.data());
    let plus = dispatch_task(
        &fixture,
        "kind-plus",
        "call-plus",
        "加能力的甲任务",
        serde_json::json!({
            "title": "加能力的甲任务",
            "quote": "查一下",
            "requirement": "读本地文件",
            "dod": "有答案",
        }),
    )
    .await;
    let untouched = dispatch_task(
        &fixture,
        "kind-untouched",
        "call-untouched",
        "不加能力的乙任务",
        serde_json::json!({
            "title": "不加能力的乙任务",
            "quote": "查一下本地",
            "requirement": "读本地文件",
            "dod": "有答案",
        }),
    )
    .await;
    assert_eq!(plus.authorized.as_deref(), Some([].as_slice()));
    assert_eq!(untouched.authorized.as_deref(), Some([].as_slice()));

    fixture
        .router
        .push_thin_for_title("加能力的甲任务", todo_call(1));
    fixture.router.push_thin_for_title(
        "加能力的甲任务",
        crate::common::tool_use_sse(
            2,
            "call-skill-web",
            "skill",
            &serde_json::json!({"name": "web"}).to_string(),
        ),
    );
    fixture
        .router
        .push_thin_for_title("加能力的甲任务", ready_report(3));
    fixture
        .router
        .push_thin_for_title("加能力的甲任务", crate::common::text_sse("done"));
    fixture
        .router
        .push_thin_for_title("不加能力的乙任务", todo_call(1));
    fixture
        .router
        .push_thin_for_title("不加能力的乙任务", todo_call(2));
    fixture
        .router
        .push_thin_for_title("不加能力的乙任务", ready_report(3));
    fixture
        .router
        .push_thin_for_title("不加能力的乙任务", crate::common::text_sse("done"));

    fixture.router.set_thin_delay(Duration::from_secs(2));
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    wait_until("两件各发第一次请求", || {
        task_bodies(&fixture.router, "加能力的甲任务").len() == 1
            && task_bodies(&fixture.router, "不加能力的乙任务").len() == 1
    })
    .await;

    let registry = service::ActionRegistry::settings(fixture.data().to_path_buf(), None);
    let action = registry.get("task_add_capability").expect("动作登记");
    let details = serde_json::json!({
        "task_id": plus.id.as_str(),
        "capability": "web",
    });
    let events = crate::common::read_root_events(fixture.data());
    let env = service::ActionEnv {
        data_dir: fixture.data(),
        identity: Some(&fixture.data().join("identity.txt")),
        events: &events,
        conversation: Some(plus.conversation.as_str()),
    };
    let facts = action.describe(&details, &env).expect("出加能力卡");
    assert!(
        facts
            .iter()
            .any(|fact| fact.value.contains("只给这一件任务")),
        "{facts:?}"
    );
    service::ActionKind::act(action.as_ref(), &details, &fixture.host)
        .await
        .expect("点加能力卡");

    let store = tasks_store(fixture.data());
    assert_eq!(
        store.task(&plus.id).unwrap().unwrap().authorized.as_deref(),
        Some(["web".to_owned()].as_slice()),
        "授权只写这一件"
    );
    assert_eq!(
        store
            .task(&untouched.id)
            .unwrap()
            .unwrap()
            .authorized
            .as_deref(),
        Some([].as_slice()),
        "别的任务不变"
    );

    wait_until("加能力的任务看到 web 技能", || {
        task_bodies(&fixture.router, "加能力的甲任务")
            .iter()
            .skip(1)
            .any(|body| body.contains("- `web`:"))
    })
    .await;
    wait_until("加载 web 后开出工具", || {
        task_bodies(&fixture.router, "加能力的甲任务")
            .iter()
            .any(|body| has_web_tools(body))
    })
    .await;
    fixture.router.clear_thin_delay();
    for body in task_bodies(&fixture.router, "不加能力的乙任务") {
        assert!(
            !body.contains("- `web`:"),
            "没点卡的任务技能目录不变：{body}"
        );
        assert!(!has_web_tools(&body), "没点卡的任务工具表不变：{body}");
    }
    wait_until("两件都报 ready", || {
        [&plus.id, &untouched.id].iter().all(|id| {
            store
                .task(id)
                .ok()
                .flatten()
                .and_then(|task| task.latest_report().map(|report| report.state))
                == Some(tasks::ReportState::Ready)
        })
    })
    .await;
}

/// 第 23 条：任务图的子任务继承父任务的授权；web 已就绪但图没授权时，
/// 图子任务的工具表和技能目录都不出现 web。
#[tokio::test]
async fn a_graph_subtask_without_web_authorization_stays_local() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    router.enable_graph_kind();
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    // web 已就绪：子任务若漏继承授权，就会拿到联网能力。
    save_search_key(data.path());
    router.push_thin_for_title("先查行数", todo_call(1));
    router.push_thin_for_title("先查行数", ready_report(2));
    router.push_thin_for_title("先查行数", crate::common::text_sse("done"));
    host.dispatch(Call::Send(send(
        &host,
        "kind-graph",
        "先查 notes.md 有几行，再把行数写进 other.txt",
    )))
    .await
    .expect("发送");
    wait_until("建图", || {
        tasks_store(data.path())
            .task_ids()
            .map(|ids| ids.len() == 3)
            .unwrap_or(false)
    })
    .await;
    crate::common::wait_turns(&host, data.path(), 1).await;
    wait_until("出图确认卡", || {
        crate::common::read_root_events(data.path())
            .iter()
            .any(|event| {
                matches!(
                    &event.kind,
                    session::EventKind::ToolResult { message, meta: Some(_), .. }
                        if message.tool_call_id.as_deref() == Some("call-graph-card")
                )
            })
    })
    .await;

    let store = tasks_store(data.path());
    let root = graph_root(&store);
    assert_eq!(
        root.authorized.as_deref(),
        Some([].as_slice()),
        "图根没授权 web"
    );
    let children = store.children(&root.id).expect("子任务");
    assert_eq!(children.len(), 2);
    for child in &children {
        assert_eq!(
            child.authorized.as_deref(),
            Some([].as_slice()),
            "子任务要继承父任务授权：{}",
            child.title
        );
    }

    let _ = host
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call-graph-card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("confirm".to_owned()),
            note: None,
            report_id: None,
        }))
        .await
        .expect("确认图");
    wait_until("第一个子任务发第一次请求", || {
        task_bodies(&router, "先查行数").len() == 1
    })
    .await;
    let body = task_bodies(&router, "先查行数").remove(0);
    assert!(
        !has_web_tools(&body),
        "没授权 web 的图子任务工具表不能有 web：{body}"
    );
    assert!(
        !body.contains("- `web`:"),
        "没授权 web 的图子任务技能目录里不能有 web：{body}"
    );
    wait_until("第一个子任务收尾", || {
        store
            .task(&children[0].id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.state))
            == Some(tasks::ReportState::Ready)
    })
    .await;
}
