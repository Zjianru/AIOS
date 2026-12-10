//! T077.5：真 RootHost/TaskRuntime 上的 cancel_tasks act：active 被真实取消，
//! 已关闭/已取消逐项拒绝，summary 和 data 都是逐项回执。

use super::*;

fn draft(title: &str) -> NewTask {
    NewTask {
        quote: None,
        quote_source: None,
        kind_note: None,
        authorized: None,
        project_id: None,
        cwd_source: None,
        title: title.to_owned(),
        requirement: "做".to_owned(),
        dod: "做完".to_owned(),
        cwd: std::env::temp_dir(),
        conversation: ConversationId::new("kind-cancel-entry"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-flash".to_owned(),
            effort_wanted: "high".to_owned(),
        },
        tools: vec!["read".to_owned()],
        flow: None,
    }
}

fn close(store: &Store, task: &Task) {
    let attempt = store.begin_attempt(&task.id, 1_700_000_000_001).unwrap();
    let report = store
        .record_report(
            &task.id,
            attempt,
            NewReport {
                state: ReportState::Ready,
                origin: ReportOrigin::Agent,
                summary: "已完成".to_owned(),
                question: None,
                outside: Vec::new(),
            },
            1_700_000_000_002,
        )
        .unwrap();
    store.accept(&task.id, &report, 1_700_000_000_003).unwrap();
}

/// 把新写下的取消记录收窄回 W49.3 之前的形状：只有 at/source/from。
fn write_old_cancel_shape(data_dir: &std::path::Path, task_id: &tasks::TaskId) {
    let conn =
        rusqlite::Connection::open(data_dir.join(service::TASKS_DB_FILE)).expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    let value: String = conn
        .query_row(
            "SELECT value FROM task WHERE id = ?1",
            rusqlite::params![task_id.as_str()],
            |row| row.get(0),
        )
        .expect("读任务行");
    let mut task: Value = serde_json::from_str(&value).expect("任务行是 JSON");
    let cancelled = task["cancelled"].as_object_mut().expect("有取消对象");
    cancelled.remove("scope");
    cancelled.remove("settlement");
    assert!(
        !task["cancelled"]
            .as_object()
            .unwrap()
            .contains_key("settlement"),
        "夹具确实是旧形状"
    );
    conn.execute(
        "UPDATE task SET value = ?1 WHERE id = ?2",
        rusqlite::params![serde_json::to_string(&task).unwrap(), task_id.as_str()],
    )
    .expect("写回旧形状");
}

/// 在已登记取消上补一份范围，让 view 的范围投影读到缺结算成员（真实存储事实，不是产品开关）。
fn write_cancel_scope(data_dir: &std::path::Path, task_id: &tasks::TaskId, scope: &[&str]) {
    let conn =
        rusqlite::Connection::open(data_dir.join(service::TASKS_DB_FILE)).expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    let value: String = conn
        .query_row(
            "SELECT value FROM task WHERE id = ?1",
            rusqlite::params![task_id.as_str()],
            |row| row.get(0),
        )
        .expect("读任务行");
    let mut task: Value = serde_json::from_str(&value).expect("任务行是 JSON");
    task["cancelled"]["scope"] = serde_json::json!(scope);
    conn.execute(
        "UPDATE task SET value = ?1 WHERE id = ?2",
        rusqlite::params![serde_json::to_string(&task).unwrap(), task_id.as_str()],
    )
    .expect("写回范围");
}

/// 把一行真实任务值写成无效 JSON：不影响其它行，但 all_tasks/load_task 会如实报解码错。
fn corrupt_task_value(data_dir: &std::path::Path, task_id: &tasks::TaskId) {
    let conn =
        rusqlite::Connection::open(data_dir.join(service::TASKS_DB_FILE)).expect("打开隔离任务库");
    conn.busy_timeout(Duration::from_secs(5))
        .expect("设置 busy timeout");
    let changed = conn
        .execute(
            "UPDATE task SET value = ?1 WHERE id = ?2",
            rusqlite::params!["{not-json", task_id.as_str()],
        )
        .expect("写坏任务行");
    assert_eq!(changed, 1, "坏行确实落在目标 id");
}

fn subtask(cwd: &std::path::Path, title: &str, after: Vec<usize>, gate: bool) -> tasks::NewSubtask {
    tasks::NewSubtask {
        task: NewTask {
            quote: None,
            quote_source: None,
            kind_note: None,
            authorized: None,
            project_id: None,
            cwd_source: None,
            title: title.to_owned(),
            requirement: "做".to_owned(),
            dod: "做完".to_owned(),
            cwd: cwd.to_path_buf(),
            conversation: ConversationId::new("kind-cancel-downstream"),
            model: ModelChoice {
                connection: "deepseek".to_owned(),
                model: "deepseek-flash".to_owned(),
                effort_wanted: "high".to_owned(),
            },
            tools: vec!["read".to_owned()],
            flow: None,
        },
        policy: tasks::TaskPolicy {
            write_scope: (!gate).then(|| "out.txt".to_owned()),
            worktree: false,
            bash: false,
        },
        after,
        milestone: gate,
        program_gate: Vec::new(),
    }
}

#[tokio::test]
async fn cancel_tasks_act_mixes_active_closed_and_already_cancelled() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    let active = store
        .create_task(draft("可取消"), 1_700_000_000_000)
        .unwrap();
    let closed = store
        .create_task(draft("已完成"), 1_700_000_000_000)
        .unwrap();
    close(&store, &closed);
    let gone = store
        .create_task(draft("已取消"), 1_700_000_000_000)
        .unwrap();
    store
        .cancel(
            &gone.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_000_010,
        )
        .unwrap();

    let response = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({
                "task_ids": [active.id.as_str(), closed.id.as_str(), gone.id.as_str()]
            }),
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(outcome) = response else {
        panic!("不是 action-act 响应");
    };
    assert_eq!(
        outcome.data["cancelled"],
        serde_json::json!([active.id.as_str()])
    );
    let refused = outcome.data["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 2);
    assert_eq!(refused[0]["task_id"], closed.id.as_str());
    assert_eq!(refused[0]["reason"], "已关闭");
    assert_eq!(refused[1]["task_id"], gone.id.as_str());
    assert_eq!(refused[1]["reason"], "已确认取消，受影响的工作不再推进。");
    assert!(outcome.summary.contains("取消了 1 项"));
    assert!(outcome.summary.contains("没取消 2 项"));
    let stored = store.task(&active.id).unwrap().unwrap();
    assert!(stored.cancelled.is_some(), "active 任务要真被取消");
    assert_eq!(store.stage(&active.id).unwrap(), Stage::Closed);
}

#[tokio::test]
async fn cancel_tasks_act_reports_actual_downstream_ids() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    let cwd = std::env::temp_dir();
    fn subtask(cwd: &std::path::Path, title: &str, after: Vec<usize>) -> tasks::NewSubtask {
        tasks::NewSubtask {
            task: NewTask {
                quote: None,
                quote_source: None,
                kind_note: None,
                authorized: None,
                project_id: None,
                cwd_source: None,
                title: title.to_owned(),
                requirement: "做".to_owned(),
                dod: "做完".to_owned(),
                cwd: cwd.to_path_buf(),
                conversation: ConversationId::new("kind-cancel-downstream"),
                model: ModelChoice {
                    connection: "deepseek".to_owned(),
                    model: "deepseek-flash".to_owned(),
                    effort_wanted: "high".to_owned(),
                },
                tools: vec!["read".to_owned()],
                flow: None,
            },
            policy: tasks::TaskPolicy {
                write_scope: None,
                worktree: false,
                bash: false,
            },
            after,
            milestone: false,
            program_gate: Vec::new(),
        }
    }
    let graph = store
        .create_graph(
            tasks::NewGraph {
                root: draft("总任务"),
                subtasks: vec![subtask(&cwd, "甲", vec![]), subtask(&cwd, "乙", vec![0])],
            },
            1_700_000_000_000,
        )
        .unwrap();
    store.confirm_graph(&graph.id, 1_700_000_000_001).unwrap();
    let children = store.children(&graph.id).unwrap();
    let first = children
        .iter()
        .find(|task| task.title == "甲")
        .unwrap()
        .clone();
    let second = children
        .iter()
        .find(|task| task.title == "乙")
        .unwrap()
        .clone();

    let response = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({ "task_ids": [first.id.as_str()] }),
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(outcome) = response else {
        panic!("不是 action-act 响应");
    };
    let cancelled: Vec<&str> = outcome.data["cancelled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .collect();
    assert!(cancelled.contains(&first.id.as_str()));
    assert!(cancelled.contains(&second.id.as_str()));
    assert!(outcome.summary.contains("取消 2 项"));
}

#[tokio::test]
async fn root_cancel_preview_and_confirmation_read_back_on_task_and_kind() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);
    let cwd = fixture.cwd.path().to_path_buf();
    let graph = store
        .create_graph(
            tasks::NewGraph {
                root: draft("总任务"),
                subtasks: vec![
                    subtask(&cwd, "已交付", vec![], false),
                    subtask(&cwd, "在跑", vec![0], false),
                    {
                        let mut queued = subtask(&cwd, "排队", vec![], false);
                        queued.policy.write_scope = None;
                        queued
                    },
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    store.confirm_graph(&graph.id, 1_700_000_000_001).unwrap();
    let children = store.children(&graph.id).unwrap();
    let delivered = children
        .iter()
        .find(|task| task.title == "已交付")
        .unwrap()
        .clone();
    let running = children
        .iter()
        .find(|task| task.title == "在跑")
        .unwrap()
        .clone();
    let queued = children
        .iter()
        .find(|task| task.title == "排队")
        .unwrap()
        .clone();
    close(&store, &delivered);
    let running_attempt = store.begin_attempt(&running.id, 1_700_000_000_010).unwrap();

    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({
                    "task_ids": [graph.id.as_str()],
                    "preview": true
                }),
            },
        ))
        .await
        .expect("action-describe");
    let service::Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let details = described.details.expect("预览要带回可执行的确认身份");
    let scope: Vec<String> = details["scope"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    assert!(scope.iter().any(|id| id == graph.id.as_str()));
    assert!(scope.iter().any(|id| id == running.id.as_str()));
    assert!(scope.iter().any(|id| id == queued.id.as_str()));
    assert!(
        !scope.iter().any(|id| id == delivered.id.as_str()),
        "已交付成员不进新范围：{scope:?}"
    );
    let downstream = described
        .facts
        .iter()
        .find(|fact| fact.name == "连带下游")
        .expect("卡上要列同一份范围");
    assert!(downstream.value.contains("在跑"));
    assert!(downstream.value.contains("排队"));
    assert!(!downstream.value.contains("已交付"));

    let acted = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details,
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(outcome) = acted else {
        panic!("不是 action-act 响应");
    };
    let cancelled: Vec<String> = outcome.data["cancelled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    assert_eq!(cancelled, scope, "执行范围与确认范围同一身份集合");
    assert_eq!(outcome.data["settlement"][running.id.as_str()], "settling");
    assert_eq!(outcome.data["settlement"][queued.id.as_str()], "cancelled");
    assert!(outcome.summary.contains("还在收束"));

    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    wait_until("取消效果都跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, running.id.as_str())
            .unwrap()
            && !store
                .effect_pending(EffectKind::Cancel, queued.id.as_str())
                .unwrap()
    })
    .await;

    // Task 读面：这一轮取消未确认（原 Attempt 还在，没有可核的宿主）。
    let read = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: graph.id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = read else {
        panic!("不是 task-read 响应");
    };
    let cancellation = read.task.cancellation.expect("Task 头要带取消结算");
    assert_eq!(cancellation.state, "unconfirmed");
    assert!(cancellation.message.contains("找不到原执行"));
    let running_now = store.task(&running.id).unwrap().unwrap();
    assert_eq!(
        running_now.latest_attempt().map(|attempt| attempt.id),
        Some(running_attempt),
        "未确认时不替原 Attempt 补终态"
    );
    let queued_now = store.task(&queued.id).unwrap().unwrap();
    assert_eq!(
        queued_now
            .cancelled
            .as_ref()
            .and_then(|cancelled| cancelled.settlement.as_ref())
            .map(|settlement| settlement.state),
        Some(tasks::CancellationSettlementState::Cancelled)
    );

    // Kind 工作读面用同一份 TaskFact 投影。
    let work = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("work");
    let Response::Work(work) = work else {
        panic!("不是 work 响应");
    };
    let fact = |id: &tasks::TaskId| {
        work.tasks
            .iter()
            .find(|fact| fact.id == id.as_str())
            .unwrap_or_else(|| panic!("工作快照里要有 {id}"))
    };
    assert_eq!(
        fact(&running.id)
            .cancellation
            .as_ref()
            .map(|cancellation| cancellation.state.as_str()),
        Some("unconfirmed")
    );
    assert_eq!(
        fact(&queued.id)
            .cancellation
            .as_ref()
            .map(|cancellation| cancellation.state.as_str()),
        Some("cancelled")
    );
    assert!(fact(&delivered.id).cancellation.is_none());
    drop(store);

    // 重启后同一份保存事实仍能读回。
    let Fixture {
        _server: server,
        data,
        cwd,
        host,
        ..
    } = fixture;
    drop(host);
    let host = reopen_actions_host(&server, data.path(), cwd.path()).await;
    let read = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: graph.id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("重启后 task-read");
    let Response::TaskRead(read) = read else {
        panic!("不是 task-read 响应");
    };
    assert_eq!(
        read.task
            .cancellation
            .map(|cancellation| cancellation.state),
        Some("unconfirmed".to_owned())
    );
}

fn cancel_read_flow_graph() -> serde_json::Value {
    serde_json::json!({
        "lines": [{"id": "s1", "index": 1, "name": "一件事", "what": "", "color": "#1AA3BA"}],
        "nodes": [
            {"id": "start", "kind": "start", "name": "起点", "lines": ["s1"], "start": "manual", "goal": "核对定价"},
            {"id": "collect", "kind": "station", "name": "收集", "lines": ["s1"], "who": ["Kind"], "give": "对比表"},
            {"id": "review", "kind": "station", "name": "复核", "lines": ["s1"], "who": ["Kind"], "give": "结论"},
            {"id": "end", "kind": "end", "name": "终点", "lines": ["s1"], "result": [{"name": "对比表"}]}
        ],
        "edges": [
            {"id": "e1", "source": "start", "target": "collect", "lineId": "s1"},
            {"id": "e2", "source": "collect", "target": "review", "lineId": "s1"},
            {"id": "e3", "source": "review", "target": "end", "lineId": "s1"}
        ]
    })
}

async fn save_cancel_read_flow(host: &RootHost) -> (String, u32) {
    let created = host
        .dispatch(service::Call::FlowAction(service::FlowActionRequest {
            action: "create".to_owned(),
            request_id: "kind-cancel-read-flow-create".to_owned(),
            flow_id: None,
            expected_version: None,
            name: Some("取消读回流程".to_owned()),
            source_kind: None,
            source: None,
            graph: None,
            note: None,
            decided_by: None,
            archived: None,
            from_role: None,
            to_role: None,
        }))
        .await
        .expect("创建流程");
    let service::Response::FlowAction(created) = created else {
        panic!("不是流程创建响应");
    };
    let graph: service::FlowGraphView =
        serde_json::from_value(cancel_read_flow_graph()).expect("流程图形状");
    let saved = host
        .dispatch(service::Call::FlowAction(service::FlowActionRequest {
            action: "save".to_owned(),
            request_id: "kind-cancel-read-flow-save".to_owned(),
            flow_id: Some(created.flow_id.clone()),
            expected_version: Some(created.version),
            name: None,
            source_kind: None,
            source: None,
            graph: Some(graph),
            note: Some("取消读回".to_owned()),
            decided_by: None,
            archived: None,
            from_role: None,
            to_role: None,
        }))
        .await
        .expect("保存流程");
    let service::Response::FlowAction(saved) = saved else {
        panic!("不是流程保存响应");
    };
    (created.flow_id, saved.version)
}

fn flow_root(title: &str, cwd: &std::path::Path, flow_id: &str, version: u32) -> NewTask {
    let mut task = draft(title);
    task.cwd = cwd.to_path_buf();
    task.flow = Some(tasks::FlowSource {
        flow_id: flow_id.to_owned(),
        version,
        step_id: None,
    });
    task
}

fn flow_subtask(
    cwd: &std::path::Path,
    title: &str,
    step: &str,
    after: Vec<usize>,
    flow_id: &str,
    version: u32,
) -> tasks::NewSubtask {
    let mut subtask = subtask(cwd, title, after, false);
    subtask.task.flow = Some(tasks::FlowSource {
        flow_id: flow_id.to_owned(),
        version,
        step_id: Some(step.to_owned()),
    });
    subtask.policy.write_scope = None;
    subtask
}

async fn cancel_root_scope(fixture: &Fixture, root: &Task) -> Vec<String> {
    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({
                    "task_ids": [root.id.as_str()],
                    "preview": true
                }),
            },
        ))
        .await
        .expect("action-describe");
    let service::Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let details = described.details.expect("预览要带回可执行的确认身份");
    let scope: Vec<String> = details["scope"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    let acted = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details,
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(outcome) = acted else {
        panic!("不是 action-act 响应");
    };
    let cancelled: Vec<String> = outcome.data["cancelled"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    assert_eq!(cancelled, scope, "执行范围与确认范围同一身份集合");
    scope
}

async fn read_task_cancel(host: &RootHost, task_id: &tasks::TaskId) -> (String, String) {
    let read = host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: task_id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = read else {
        panic!("不是 task-read 响应");
    };
    let cancellation = read.task.cancellation.expect("Task 头要带取消结算");
    (cancellation.state, cancellation.message)
}

async fn act_cancel(fixture: &Fixture, task_id: &tasks::TaskId) -> (String, serde_json::Value) {
    let response = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({ "task_ids": [task_id.as_str()] }),
        }))
        .await
        .expect("action-act");
    let Response::ActionAct(outcome) = response else {
        panic!("不是 action-act 响应");
    };
    (outcome.summary, outcome.data)
}

/// describe、act 预筛和 task-read 必须报同一份已保存取消事实；拒绝本身单独表达。
async fn check_cancel_refusal(
    fixture: &Fixture,
    store: &Store,
    task_id: &tasks::TaskId,
    before: &Task,
    expected_message: &str,
    expected_state: Option<&str>,
) {
    let read = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: task_id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = read else {
        panic!("不是 task-read 响应");
    };
    match expected_state {
        Some(state) => {
            let cancellation = read.task.cancellation.as_ref().expect("任务头要带取消结算");
            assert_eq!(cancellation.state, state, "task-read 的结算状态");
            assert_eq!(
                cancellation.message, expected_message,
                "task-read 与动作必须读同一份取消事实"
            );
        }
        None => {
            assert!(read.task.cancellation.is_none(), "旧记录不补签终态");
            assert_eq!(
                read.task.cancelled_at,
                before.cancelled.as_ref().map(|cancelled| cancelled.at),
                "旧记录保留原取消时间"
            );
        }
    }

    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [task_id.as_str()] }),
            },
        ))
        .await
        .expect("action-describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let fact = described
        .facts
        .iter()
        .find(|fact| fact.name == before.title)
        .expect("取消事实");
    assert!(
        fact.value.starts_with(expected_message),
        "describe 要沿用同一事实：{}",
        fact.value
    );
    assert!(
        fact.value.contains("不会重复取消"),
        "拒绝本次操作要单独表达：{}",
        fact.value
    );
    if expected_state == Some("cancelled") {
        assert!(
            !fact.value.contains("取消已登记"),
            "已确认不再报登记：{}",
            fact.value
        );
    } else {
        assert!(
            !fact.value.contains("已确认取消"),
            "未确认/旧记录不能说已确认：{}",
            fact.value
        );
        assert!(
            !fact.value.contains("已取消"),
            "未确认/旧记录不能说已取消：{}",
            fact.value
        );
    }

    let (summary, data) = act_cancel(fixture, task_id).await;
    assert_eq!(
        data["cancelled"],
        serde_json::json!([]),
        "拒绝本次操作不能写取消"
    );
    let refused = data["refused"].as_array().expect("逐项拒绝回执");
    assert_eq!(refused.len(), 1, "只拒绝本次这一项");
    assert_eq!(refused[0]["task_id"], task_id.as_str());
    assert_eq!(
        refused[0]["reason"], expected_message,
        "act 预筛与 task-read/describe 同一事实"
    );
    assert!(summary.starts_with("没取消"), "拒绝本次操作：{summary}");
    assert!(
        summary.contains(expected_message),
        "拒绝理由要带已有登记事实：{summary}"
    );

    let after = store.task(task_id).unwrap().unwrap();
    assert_eq!(&after.cancelled, &before.cancelled, "拒绝不改原取消或结算");
    assert_eq!(
        after.latest_attempt().map(|attempt| &attempt.id),
        before.latest_attempt().map(|attempt| &attempt.id),
        "拒绝不碰程序/Attempt"
    );
}

#[tokio::test]
async fn kind_work_reads_root_cancellation_settlement_as_task_and_flow() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);
    let cwd = fixture.cwd.path().to_path_buf();
    let (flow_id, version) = save_cancel_read_flow(&fixture.host).await;

    let unconfirmed = store
        .create_graph(
            tasks::NewGraph {
                root: flow_root("未确认根", &cwd, &flow_id, version),
                subtasks: vec![
                    flow_subtask(&cwd, "收集", "collect", vec![], &flow_id, version),
                    flow_subtask(&cwd, "复核", "review", vec![0], &flow_id, version),
                ],
            },
            1_700_000_100_000,
        )
        .unwrap();
    store
        .confirm_graph(&unconfirmed.id, 1_700_000_100_001)
        .unwrap();
    let unconfirmed_children = store.children(&unconfirmed.id).unwrap();
    let collect = unconfirmed_children
        .iter()
        .find(|task| task.title == "收集")
        .unwrap()
        .clone();
    store
        .begin_attempt(&collect.id, 1_700_000_100_010)
        .expect("在跑的成员有原 Attempt");
    let unconfirmed_scope = cancel_root_scope(&fixture, &unconfirmed).await;

    let cancelled = store
        .create_graph(
            tasks::NewGraph {
                root: flow_root("已取消根", &cwd, &flow_id, version),
                subtasks: vec![
                    flow_subtask(&cwd, "收集", "collect", vec![], &flow_id, version),
                    flow_subtask(&cwd, "复核", "review", vec![0], &flow_id, version),
                ],
            },
            1_700_000_100_100,
        )
        .unwrap();
    store
        .confirm_graph(&cancelled.id, 1_700_000_100_101)
        .unwrap();
    let cancelled_scope = cancel_root_scope(&fixture, &cancelled).await;

    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(false);
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .wake_for_test();
    let scope: Vec<String> = unconfirmed_scope
        .iter()
        .chain(cancelled_scope.iter())
        .cloned()
        .collect();
    wait_until("取消效果都跑完", || {
        scope
            .iter()
            .all(|id| !store.effect_pending(EffectKind::Cancel, id).unwrap())
    })
    .await;
    crate::common::wait_for_async("未确认根读回", || {
        let host = &fixture.host;
        let root = unconfirmed.id.clone();
        async move { read_task_cancel(host, &root).await.0 == "unconfirmed" }
    })
    .await;
    crate::common::wait_for_async("已取消根读回", || {
        let host = &fixture.host;
        let root = cancelled.id.clone();
        async move { read_task_cancel(host, &root).await.0 == "cancelled" }
    })
    .await;

    let unconfirmed_task = read_task_cancel(&fixture.host, &unconfirmed.id).await;
    let cancelled_task = read_task_cancel(&fixture.host, &cancelled.id).await;
    assert_eq!(unconfirmed_task.0, "unconfirmed");
    assert!(
        unconfirmed_task.1.contains("找不到原执行"),
        "未确认原因要来自原 owner 的缺口：{}",
        unconfirmed_task.1
    );
    assert_eq!(cancelled_task.0, "cancelled");

    let flow_read = fixture
        .host
        .dispatch(Call::FlowRead(service::FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        }))
        .await
        .expect("flow-read");
    let Response::FlowRead(flow_read) = flow_read else {
        panic!("不是 flow-read 响应");
    };
    let flow = flow_read.flow.expect("流程还在");
    let instance = |root: &Task| {
        flow.instances
            .iter()
            .find(|instance| instance.id == root.id.as_str())
            .unwrap_or_else(|| panic!("流程实例缺根：{}", root.id))
    };
    assert_eq!(instance(&unconfirmed).state_text, "未确认");
    assert_eq!(instance(&cancelled).state_text, "已取消");
    assert_eq!(instance(&cancelled).state, "done");

    // 根会话先有两轮，再用随包 guide → aios_query(work) 的真实 Kind 工具链读同一份快照。
    kind_turn(
        &fixture.host,
        &fixture.router,
        fixture.data(),
        "kind-cancel-read-warm-1",
        "你好",
        1,
        vec![crate::common::text_sse("好")],
    )
    .await;
    kind_turn(
        &fixture.host,
        &fixture.router,
        fixture.data(),
        "kind-cancel-read-warm-2",
        "再说一句",
        2,
        vec![crate::common::text_sse("好")],
    )
    .await;
    let kind_json = kind_work_snapshot_with_request(
        &fixture.host,
        fixture.data(),
        &fixture.router,
        "kind-cancel-read-query-1",
    )
    .await;
    assert!(
        kind_json.get("rootCancellations").is_some(),
        "Kind 的 aios_query(work) 要带根取消结算摘要：{kind_json}"
    );
    let root_facts = kind_json["rootCancellations"].as_array().unwrap();
    let kind_root = |root: &Task| {
        root_facts
            .iter()
            .find(|fact| fact["taskId"] == root.id.as_str())
            .unwrap_or_else(|| panic!("Kind 缺根取消摘要：{}；{kind_json}", root.id))
    };
    let kind_unconfirmed = kind_root(&unconfirmed);
    assert_eq!(kind_unconfirmed["title"], unconfirmed.title);
    assert_eq!(kind_unconfirmed["cancellation"]["state"], "unconfirmed");
    assert_eq!(
        kind_unconfirmed["cancellation"]["message"], unconfirmed_task.1,
        "Kind 与 Task 读同一份未确认原因"
    );
    let kind_cancelled = kind_root(&cancelled);
    assert_eq!(kind_cancelled["title"], cancelled.title);
    assert_eq!(kind_cancelled["cancellation"]["state"], "cancelled");
    assert_eq!(
        kind_cancelled["cancellation"]["message"], cancelled_task.1,
        "Kind 与 Task 读同一份已取消结果"
    );
    for root in [&unconfirmed, &cancelled] {
        assert!(
            !kind_json["columns"]
                .as_object()
                .unwrap()
                .values()
                .any(|column| column
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|id| id == root.id.as_str())),
            "取消根不进看板列：{}",
            root.id
        );
    }

    drop(store);
    let Fixture {
        _server: server,
        data,
        cwd,
        host,
        router,
    } = fixture;
    drop(host);
    let host = reopen_actions_host(&server, data.path(), cwd.path()).await;
    let reopened_kind =
        kind_work_snapshot_with_request(&host, data.path(), &router, "kind-cancel-read-query-2")
            .await;
    let reopened_roots = reopened_kind["rootCancellations"]
        .as_array()
        .unwrap_or_else(|| panic!("重开后 Kind 仍要带根取消摘要：{reopened_kind}"));
    let reopened_root = |root: &Task| {
        reopened_roots
            .iter()
            .find(|fact| fact["taskId"] == root.id.as_str())
            .unwrap_or_else(|| panic!("重开后 Kind 缺根取消摘要：{}；{reopened_kind}", root.id))
    };
    assert_eq!(
        reopened_root(&unconfirmed)["cancellation"]["state"],
        "unconfirmed"
    );
    assert_eq!(
        reopened_root(&unconfirmed)["cancellation"]["message"],
        unconfirmed_task.1
    );
    assert_eq!(
        reopened_root(&cancelled)["cancellation"]["state"],
        "cancelled"
    );
    assert_eq!(
        reopened_root(&cancelled)["cancellation"]["message"],
        cancelled_task.1
    );
    assert_eq!(
        read_task_cancel(&host, &unconfirmed.id).await,
        unconfirmed_task,
        "重开后 Task 与 Kind 仍是同一份未确认结果"
    );
    assert_eq!(
        read_task_cancel(&host, &cancelled.id).await,
        cancelled_task,
        "重开后 Task 与 Kind 仍是同一份已取消结果"
    );
}

#[tokio::test]
async fn kind_cancel_card_previews_the_same_scope_and_executes_it() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);
    let cwd = fixture.cwd.path().to_path_buf();
    let graph = store
        .create_graph(
            tasks::NewGraph {
                root: draft("总任务"),
                subtasks: vec![
                    {
                        let mut first = subtask(&cwd, "甲", vec![], false);
                        first.policy.write_scope = None;
                        first
                    },
                    subtask(&cwd, "乙", vec![0], false),
                ],
            },
            1_700_000_000_000,
        )
        .unwrap();
    store.confirm_graph(&graph.id, 1_700_000_000_001).unwrap();
    fixture.router.enable_cancel_kind(graph.id.as_str());
    fixture
        .host
        .dispatch(Call::Send(send(
            &fixture.host,
            "kind-cancel-card",
            "取消这张任务图",
        )))
        .await
        .expect("发送 Kind 取消请求");
    crate::common::wait_turns(&fixture.host, fixture.data(), 1).await;
    let card = {
        let events = crate::common::read_root_events(fixture.data());
        events
            .iter()
            .find_map(|event| match &event.kind {
                session::EventKind::ToolResult {
                    message,
                    meta: Some(meta),
                    error: None,
                    ..
                } if message.tool_call_id.as_deref() == Some("call-cancel-card") => {
                    meta.get("card").cloned()
                }
                _ => None,
            })
            .expect("Kind 卡要真的上了 propose_action")
    };
    let option = &card["options"][0];
    let card_scope: Vec<String> = option["details"]["scope"]
        .as_array()
        .expect("Kind 卡的 details 要带确认范围")
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    let card_downstream = option["facts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|fact| fact["name"] == "连带下游")
        .and_then(|fact| fact["value"].as_str())
        .expect("Kind 卡要列连带下游")
        .to_owned();

    // 任务菜单的同一动作：预览身份集合和下游事实必须一致。
    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({
                    "task_ids": [graph.id.as_str()],
                    "preview": true
                }),
            },
        ))
        .await
        .expect("action-describe");
    let service::Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let details = described.details.expect("任务菜单也要拿到确认身份");
    let menu_scope: Vec<String> = details["scope"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(serde_json::Value::as_str)
        .map(str::to_owned)
        .collect();
    assert_eq!(card_scope, menu_scope, "两处真确认显示同一预览范围");
    let menu_downstream = described
        .facts
        .iter()
        .find(|fact| fact.name == "连带下游")
        .expect("任务菜单要列连带下游");
    assert_eq!(card_downstream, menu_downstream.value);
    assert!(card_downstream.contains("甲") && card_downstream.contains("乙"));

    let decision = fixture
        .host
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call-cancel-card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("confirm".to_owned()),
            note: None,
            report_id: None,
        }))
        .await
        .expect("点 Kind 卡");
    let Response::CardAct(_) = decision else {
        panic!("不是 CardAct 响应");
    };
    for id in &menu_scope {
        let task = store
            .task(&tasks::TaskId::from(id.as_str()))
            .unwrap()
            .unwrap();
        assert!(task.cancelled.is_some(), "{id} 应被这张卡取消");
    }
}

#[tokio::test]
async fn root_user_turn_end_appends_local_now_message() {
    let fixture = Fixture::new().await;
    let _task = fixture.accept(false).await;
    let root: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fixture.data().join("kind-root.json")).unwrap(),
    )
    .unwrap();
    let session_id = session::SessionId::parse(root["sessionId"].as_str().unwrap()).unwrap();
    let find_now = || {
        let snapshot = session::SessionStore::open_read_only(fixture.data(), &session_id).unwrap();
        snapshot.events().iter().find_map(|event| {
            if let session::EventKind::UserMessage { message, .. } = &event.kind
                && let model::MessageSource::User {
                    rpc_id: Some(rpc_id),
                } = &message.source
                && rpc_id.starts_with("date-now:")
            {
                message.content.iter().find_map(|block| match block {
                    model::ContentBlock::Text { text, .. } => Some(text.clone()),
                    _ => None,
                })
            } else {
                None
            }
        })
    };
    crate::common::wait_for(
        "用户回合结束后要有「现在」程序消息",
        || find_now().is_some(),
    )
    .await;
    let text = find_now().expect("用户回合结束后要有「现在」程序消息");
    assert!(
        text.starts_with(
            "<system-reminder>
现在："
        ),
        "实际：{text}"
    );
    assert!(
        text.contains('（') && text.ends_with("</system-reminder>"),
        "实际：{text}"
    );
    assert!(
        text.contains(&chrono::Local::now().format("%Y").to_string()),
        "要写本机年份，不是零值时间：{text}"
    );
}

/// 旧记录/旧请求的直接兼容：W49.3 之前落的取消只有 at/source/from；
/// 旧 action-describe 不带 preview 仍按旧口径描述，不回传确认身份。
#[tokio::test]
async fn old_cancel_records_and_describe_without_preview_stay_readable() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    // 旧取消记录：把新记录收窄回旧形状（没有 scope/settlement）。
    let old = store
        .create_task(draft("旧取消记录"), 1_700_000_000_000)
        .unwrap();
    store
        .cancel(
            &old.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_000_010,
        )
        .unwrap();
    {
        let conn = rusqlite::Connection::open(fixture.data().join(service::TASKS_DB_FILE))
            .expect("打开隔离任务库");
        conn.busy_timeout(Duration::from_secs(5))
            .expect("设置 busy timeout");
        let value: String = conn
            .query_row(
                "SELECT value FROM task WHERE id = ?1",
                rusqlite::params![old.id.as_str()],
                |row| row.get(0),
            )
            .expect("读任务行");
        let mut task: Value = serde_json::from_str(&value).expect("任务行是 JSON");
        let cancelled = task["cancelled"].as_object_mut().expect("有取消对象");
        cancelled.remove("scope");
        cancelled.remove("settlement");
        assert!(
            !task["cancelled"]
                .as_object()
                .unwrap()
                .contains_key("settlement"),
            "夹具确实是旧形状"
        );
        conn.execute(
            "UPDATE task SET value = ?1 WHERE id = ?2",
            rusqlite::params![serde_json::to_string(&task).unwrap(), old.id.as_str()],
        )
        .expect("写回旧形状");
    }

    let read = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: old.id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = read else {
        panic!("不是 task-read 响应");
    };
    assert_eq!(
        read.task.cancelled_at,
        Some(1_700_000_000_010),
        "旧时间仍表示取消已登记"
    );
    assert!(
        read.task.cancellation.is_none(),
        "旧记录没有结算事实，不补签终态"
    );

    let work = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("work");
    let Response::Work(work) = work else {
        panic!("不是 work 响应");
    };
    let fact = work
        .tasks
        .iter()
        .find(|fact| fact.id == old.id.as_str())
        .expect("任务事实");
    assert_eq!(fact.cancelled_at, Some(1_700_000_000_010));
    assert!(fact.cancellation.is_none());
    assert!(
        !work
            .root_cancellations
            .iter()
            .any(|item| item.task_id == old.id.as_str()),
        "旧记录不冒充已确认收束"
    );

    // 旧 describe 不带 preview：仍按旧口径列下游，但不回传确认身份。
    let cwd = fixture.cwd.path();
    let graph = store
        .create_graph(
            tasks::NewGraph {
                root: draft("旧请求总任务"),
                subtasks: vec![
                    subtask(cwd, "甲", Vec::new(), false),
                    subtask(cwd, "乙", vec![0], false),
                ],
            },
            1_700_000_000_100,
        )
        .unwrap();
    store.confirm_graph(&graph.id, 1_700_000_000_101).unwrap();
    let first = store
        .children(&graph.id)
        .unwrap()
        .into_iter()
        .find(|task| task.title == "甲")
        .expect("甲成员");
    let described = fixture
        .host
        .dispatch(Call::ActionDescribe(service::ActionDescribeRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({ "task_ids": [first.id.as_str()] }),
        }))
        .await
        .expect("旧 describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    assert!(
        described.details.is_none(),
        "旧请求不扩范围，也不回传确认身份"
    );
    let downstream = described
        .facts
        .iter()
        .find(|fact| fact.name == "连带下游")
        .expect("旧口径仍列连带下游");
    assert!(downstream.value.contains("乙"), "{}", downstream.value);
}

/// F1：旧 Flow 根记录没有 settlement，读回只保留登记文案与原阶段/时间，
/// 不把缺证的旧历史补成「已取消」或「已完成」。
#[tokio::test]
async fn old_flow_cancel_without_settlement_keeps_registered_text() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    let cwd = fixture.cwd.path().to_path_buf();
    let (flow_id, version) = save_cancel_read_flow(&fixture.host).await;
    let graph = store
        .create_graph(
            tasks::NewGraph {
                root: flow_root("旧流程根", &cwd, &flow_id, version),
                subtasks: vec![
                    flow_subtask(&cwd, "收集", "collect", vec![], &flow_id, version),
                    flow_subtask(&cwd, "复核", "review", vec![0], &flow_id, version),
                ],
            },
            1_700_000_200_000,
        )
        .unwrap();
    store.confirm_graph(&graph.id, 1_700_000_200_001).unwrap();
    store
        .cancel(
            &graph.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_200_010,
        )
        .unwrap();
    write_old_cancel_shape(fixture.data(), &graph.id);

    let read = fixture
        .host
        .dispatch(Call::TaskRead(TaskReadRequest {
            task_id: graph.id.as_str().to_owned(),
            before_seq: None,
            view: None,
        }))
        .await
        .expect("task-read");
    let Response::TaskRead(read) = read else {
        panic!("不是 task-read 响应");
    };
    assert_eq!(read.task.cancelled_at, Some(1_700_000_200_010));
    assert!(
        read.task.cancellation.is_none(),
        "旧记录没有结算事实，不补签终态"
    );

    let flow_read = fixture
        .host
        .dispatch(Call::FlowRead(service::FlowReadRequest {
            flow_id: Some(flow_id.clone()),
        }))
        .await
        .expect("flow-read");
    let Response::FlowRead(flow_read) = flow_read else {
        panic!("不是 flow-read 响应");
    };
    let flow = flow_read.flow.expect("流程还在");
    let instance = flow
        .instances
        .iter()
        .find(|instance| instance.id == graph.id.as_str())
        .unwrap_or_else(|| panic!("流程实例缺根：{}", graph.id));
    assert_eq!(instance.state_text, "取消已登记");
    assert_ne!(instance.state_text, "已取消");
    assert_ne!(instance.state_text, "已完成");
    assert_eq!(instance.state, "done", "旧阶段与统计保留，只改文案");
}

/// F2：旧输入（无 scope）真实返回 settling 时，不能把收束中说成已取消；
/// 实际已收束的旧输入仍走原「已取消」文案。
#[tokio::test]
async fn old_cancel_request_with_settling_keeps_registered_summary() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    let runtime = fixture.host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);

    let running = store
        .create_task(draft("旧请求收束中"), 1_700_000_210_000)
        .unwrap();
    store
        .begin_attempt(&running.id, 1_700_000_210_001)
        .expect("原 Attempt");
    let response = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({ "task_ids": [running.id.as_str()] }),
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(outcome) = response else {
        panic!("不是 action-act 响应");
    };
    assert_eq!(
        outcome.data["cancelled"],
        serde_json::json!([running.id.as_str()])
    );
    assert_eq!(
        outcome.data["settling"],
        serde_json::json!([running.id.as_str()])
    );
    assert_eq!(outcome.data["settlement"][running.id.as_str()], "settling");
    assert!(
        outcome.summary.contains("取消已登记"),
        "收束中要说登记：{}",
        outcome.summary
    );
    assert!(
        !outcome.summary.contains("已取消"),
        "收束中不能报已取消：{}",
        outcome.summary
    );
    let stored = store.task(&running.id).unwrap().unwrap();
    assert!(
        stored.cancelled.as_ref().unwrap().scope.is_none(),
        "旧输入不扩写 scope"
    );

    let settled = store
        .create_task(draft("旧请求已收束"), 1_700_000_210_100)
        .unwrap();
    let response = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details: serde_json::json!({ "task_ids": [settled.id.as_str()] }),
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(settled_outcome) = response else {
        panic!("不是 action-act 响应");
    };
    assert_eq!(settled_outcome.summary, "已取消 1 项。");
    assert_eq!(
        settled_outcome.data["settlement"][settled.id.as_str()],
        "cancelled"
    );

    runtime.set_pump_paused(false);
    runtime.wake_for_test();
    wait_until("旧请求取消效果跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, running.id.as_str())
            .unwrap()
            && !store
                .effect_pending(EffectKind::Cancel, settled.id.as_str())
                .unwrap()
    })
    .await;
}

/// F3：预览后对象已关闭/已取消，确认时 0 项不得报本次登记成功；
/// 拒绝原因照原结构化回执，且不产生新的取消时间。
#[tokio::test]
async fn preview_then_closed_or_cancelled_returns_zero_without_success_title() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    let closed = store
        .create_task(draft("预览后关闭"), 1_700_000_220_000)
        .unwrap();
    let already = store
        .create_task(draft("预览后已取消"), 1_700_000_220_001)
        .unwrap();
    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({
                    "task_ids": [closed.id.as_str(), already.id.as_str()],
                    "preview": true
                }),
            },
        ))
        .await
        .expect("action-describe");
    let service::Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let details = described.details.expect("预览要带回确认身份");

    close(&store, &closed);
    store
        .cancel(
            &already.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_220_010,
        )
        .unwrap();

    let response = fixture
        .host
        .dispatch(service::Call::ActionAct(service::ActionActRequest {
            action: "cancel_tasks".to_owned(),
            details,
        }))
        .await
        .expect("action-act");
    let service::Response::ActionAct(outcome) = response else {
        panic!("不是 action-act 响应");
    };
    assert_eq!(outcome.data["cancelled"], serde_json::json!([]));
    let refused = outcome.data["refused"].as_array().unwrap();
    assert_eq!(refused.len(), 2);
    assert_eq!(refused[0]["task_id"], closed.id.as_str());
    assert_eq!(refused[0]["reason"], "已关闭");
    assert_eq!(refused[1]["task_id"], already.id.as_str());
    assert_eq!(refused[1]["reason"], "已确认取消，受影响的工作不再推进。");
    assert!(
        outcome.summary.starts_with("没取消"),
        "0 项不能成功：{}",
        outcome.summary
    );
    assert!(outcome.summary.contains("已关闭"));
    assert!(outcome.summary.contains("已确认取消"));
    assert!(
        !outcome.summary.contains("取消已登记"),
        "0 项不能报本次登记：{}",
        outcome.summary
    );
    assert!(
        !outcome.summary.contains("取消了"),
        "0 项不能报实际取消：{}",
        outcome.summary
    );
    assert!(
        store.task(&closed.id).unwrap().unwrap().cancelled.is_none(),
        "关闭任务不被本次确认新写取消"
    );
    assert_eq!(
        store
            .task(&already.id)
            .unwrap()
            .unwrap()
            .cancelled
            .unwrap()
            .at,
        1_700_000_220_010,
        "已取消任务的原登记时间不变"
    );
}

/// 旧无结算、收束中、未确认、已确认与范围成员缺结算：三处拒绝只用已保存取消事实，
/// 旧记录仅登记，未确认不冒充终态，确认才说已确认取消；拒绝本次操作单独表达。
#[tokio::test]
async fn cancel_refusals_use_saved_cancellation_fact() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    let runtime = fixture.host.task_runtime().expect("runtime");
    runtime.set_pump_paused(true);

    let control = store
        .create_task(draft("不受影响的对照"), 1_700_000_310_000)
        .unwrap();
    let control_before = store.task(&control.id).unwrap().unwrap();

    // 旧形状：只有登记，没有结算事实。
    let legacy = store
        .create_task(draft("旧取消登记"), 1_700_000_310_010)
        .unwrap();
    store
        .cancel(
            &legacy.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_310_011,
        )
        .unwrap();
    write_old_cancel_shape(fixture.data(), &legacy.id);
    let legacy_before = store.task(&legacy.id).unwrap().unwrap();
    check_cancel_refusal(
        &fixture,
        &store,
        &legacy.id,
        &legacy_before,
        "取消已登记（旧记录没有收束证据）",
        None,
    )
    .await;

    // 收束中：有原 Attempt，正式取消已登记但尚未收完。
    let settling = store
        .create_task(draft("收束中的取消"), 1_700_000_310_020)
        .unwrap();
    let attempt = store
        .begin_attempt(&settling.id, 1_700_000_310_021)
        .expect("原 Attempt");
    let (_, first_settling) = act_cancel(&fixture, &settling.id).await;
    assert_eq!(
        first_settling["settlement"][settling.id.as_str()],
        "settling"
    );
    let settling_before = store.task(&settling.id).unwrap().unwrap();
    check_cancel_refusal(
        &fixture,
        &store,
        &settling.id,
        &settling_before,
        "取消已登记，正在收束原执行。",
        Some("settling"),
    )
    .await;

    // 未确认：原执行 owner 的正式收束结果，不能报已取消。
    assert!(
        store
            .settle_cancellation(
                &settling.id,
                settling_before.cancelled.as_ref().unwrap().at,
                attempt,
                tasks::CancellationSettlementState::Unconfirmed,
                None,
                1_700_000_310_022,
            )
            .expect("写未确认结算")
    );
    let unconfirmed_before = store.task(&settling.id).unwrap().unwrap();
    check_cancel_refusal(
        &fixture,
        &store,
        &settling.id,
        &unconfirmed_before,
        "取消已登记；没能确认原执行已经停下。",
        Some("unconfirmed"),
    )
    .await;

    // 已确认：从未有 Attempt 的真实取消，明确确认才说已确认取消。
    let confirmed = store
        .create_task(draft("已确认取消"), 1_700_000_310_030)
        .unwrap();
    let (_, first_confirmed) = act_cancel(&fixture, &confirmed.id).await;
    assert_eq!(
        first_confirmed["settlement"][confirmed.id.as_str()],
        "cancelled"
    );
    let confirmed_before = store.task(&confirmed.id).unwrap().unwrap();
    check_cancel_refusal(
        &fixture,
        &store,
        &confirmed.id,
        &confirmed_before,
        "已确认取消，受影响的工作不再推进。",
        Some("cancelled"),
    )
    .await;

    // 范围里的成员没有结算事实：范围投影仍是未确认，不是终态。
    let missing = store
        .create_task(draft("范围成员缺失"), 1_700_000_310_040)
        .unwrap();
    store
        .cancel(
            &missing.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_310_041,
        )
        .unwrap();
    write_cancel_scope(
        fixture.data(),
        &missing.id,
        &[missing.id.as_str(), "missing-scope-member"],
    );
    let missing_before = store.task(&missing.id).unwrap().unwrap();
    check_cancel_refusal(
        &fixture,
        &store,
        &missing.id,
        &missing_before,
        "取消已登记；范围里的成员没有结算事实",
        Some("unconfirmed"),
    )
    .await;

    let control_after = store.task(&control.id).unwrap().unwrap();
    assert_eq!(&control_after.cancelled, &control_before.cancelled);
    assert_eq!(
        control_after.latest_attempt().map(|attempt| &attempt.id),
        control_before.latest_attempt().map(|attempt| &attempt.id)
    );
    runtime.set_pump_paused(false);
    runtime.wake_for_test();
    wait_until("取消效果跑完", || {
        !store
            .effect_pending(EffectKind::Cancel, settling.id.as_str())
            .unwrap()
    })
    .await;
}

#[tokio::test]
async fn unrelated_bad_task_row_does_not_block_cancel_refusal() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);

    // 有效目标先登记取消；无关坏行后写入，逼出动作读范围问题。
    let target = store
        .create_task(draft("有效已登记目标"), 1_700_000_320_000)
        .unwrap();
    store
        .cancel(
            &target.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_320_001,
        )
        .unwrap();
    let victim = store
        .create_task(draft("无关坏行"), 1_700_000_320_002)
        .unwrap();
    corrupt_task_value(fixture.data(), &victim.id);
    assert!(store.task(&victim.id).is_err(), "无关行确实是坏 JSON");

    let before = store.task(&target.id).unwrap().unwrap();
    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [target.id.as_str()] }),
            },
        ))
        .await
        .expect("无关坏行不该阻断有效目标的 describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let fact = described
        .facts
        .iter()
        .find(|fact| fact.name == before.title)
        .expect("取消事实");
    assert!(
        fact.value.starts_with("已确认取消，受影响的工作不再推进。"),
        "describe 事实：{}",
        fact.value
    );
    assert!(
        fact.value.contains("不会重复取消"),
        "拒绝本次操作单独表达：{}",
        fact.value
    );

    let (summary, data) = act_cancel(&fixture, &target.id).await;
    assert_eq!(data["cancelled"], serde_json::json!([]));
    let refused = data["refused"].as_array().expect("逐项拒绝回执");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0]["task_id"], target.id.as_str());
    assert_eq!(refused[0]["reason"], "已确认取消，受影响的工作不再推进。");
    assert!(summary.starts_with("没取消"), "拒绝本次操作：{summary}");

    let after = store.task(&target.id).unwrap().unwrap();
    assert_eq!(&after.cancelled, &before.cancelled, "动作不改原取消");
    assert_eq!(
        after.latest_attempt().map(|attempt| &attempt.id),
        before.latest_attempt().map(|attempt| &attempt.id)
    );
    assert!(
        store.task(&victim.id).is_err(),
        "无关坏行保持原样，动作没有整库读写"
    );
}

#[tokio::test]
async fn target_read_error_reports_error_without_write() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);

    let target = store
        .create_task(draft("目标坏行"), 1_700_000_320_010)
        .unwrap();
    store
        .cancel(
            &target.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_320_011,
        )
        .unwrap();
    corrupt_task_value(fixture.data(), &target.id);

    for (label, call) in [
        (
            "describe",
            service::Call::ActionDescribe(service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [target.id.as_str()] }),
            }),
        ),
        (
            "act",
            service::Call::ActionAct(service::ActionActRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [target.id.as_str()] }),
            }),
        ),
    ] {
        let error = match fixture.host.dispatch(call).await {
            Ok(_) => panic!("{label} 遇到坏目标行必须报读错"),
            Err(error) => error,
        };
        let text = format!("{error}");
        assert!(text.contains("任务读不出来"), "{label} 实际：{text}");
        assert!(
            !text.contains("任务列表读不出来"),
            "{label} 不能退回全表读错：{text}"
        );
    }
    assert!(
        store.task(&target.id).is_err(),
        "坏目标行保持原样，动作没有写入"
    );
}

#[tokio::test]
async fn scope_member_read_error_reports_error_without_write() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);

    let target = store
        .create_task(draft("带范围目标"), 1_700_000_320_020)
        .unwrap();
    store
        .cancel(
            &target.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_320_021,
        )
        .unwrap();
    let member = store
        .create_task(draft("坏范围成员"), 1_700_000_320_022)
        .unwrap();
    write_cancel_scope(
        fixture.data(),
        &target.id,
        &[target.id.as_str(), member.id.as_str()],
    );
    let before = store.task(&target.id).unwrap().unwrap();
    corrupt_task_value(fixture.data(), &member.id);

    for (label, call) in [
        (
            "describe",
            service::Call::ActionDescribe(service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [target.id.as_str()] }),
            }),
        ),
        (
            "act",
            service::Call::ActionAct(service::ActionActRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [target.id.as_str()] }),
            }),
        ),
    ] {
        let error = match fixture.host.dispatch(call).await {
            Ok(_) => panic!("{label} 遇到坏范围成员必须报读错"),
            Err(error) => error,
        };
        let text = format!("{error}");
        assert!(text.contains("任务读不出来"), "{label} 实际：{text}");
        assert!(
            !text.contains("任务列表读不出来"),
            "{label} 不能退回全表读错：{text}"
        );
    }

    let after = store.task(&target.id).unwrap().unwrap();
    assert_eq!(&after.cancelled, &before.cancelled, "动作不改目标取消");
    assert_eq!(
        after.latest_attempt().map(|attempt| &attempt.id),
        before.latest_attempt().map(|attempt| &attempt.id)
    );
    assert!(
        store.task(&member.id).is_err(),
        "坏成员行保持原样，动作没有写入"
    );
}

#[tokio::test]
async fn unsettled_scope_member_stays_unconfirmed() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);

    let target = store
        .create_task(draft("范围未结算"), 1_700_000_320_030)
        .unwrap();
    store
        .cancel(
            &target.id,
            tasks::CancellationSource::User,
            None,
            1_700_000_320_031,
        )
        .unwrap();
    let member = store
        .create_task(draft("成员无结算"), 1_700_000_320_032)
        .unwrap();
    write_cancel_scope(
        fixture.data(),
        &target.id,
        &[target.id.as_str(), member.id.as_str()],
    );
    let before = store.task(&target.id).unwrap().unwrap();
    check_cancel_refusal(
        &fixture,
        &store,
        &target.id,
        &before,
        "取消已登记；范围里的成员没有结算事实",
        Some("unconfirmed"),
    )
    .await;

    let member_after = store.task(&member.id).unwrap().unwrap();
    assert!(member_after.cancelled.is_none(), "范围成员本身没被写取消");
    assert_eq!(
        member_after.latest_attempt().map(|attempt| &attempt.id),
        None,
        "范围成员本身没有 Attempt"
    );
}

#[tokio::test]
async fn missing_target_stays_not_found() {
    let fixture = Fixture::new_with_actions().await;
    let store = super::store_helpers::tasks_store(fixture.data());
    fixture
        .host
        .task_runtime()
        .expect("runtime")
        .set_pump_paused(true);

    let missing = tasks::TaskId::from("missing-target");
    let described = fixture
        .host
        .dispatch(service::Call::ActionDescribe(
            service::ActionDescribeRequest {
                action: "cancel_tasks".to_owned(),
                details: serde_json::json!({ "task_ids": [missing.as_str()] }),
            },
        ))
        .await
        .expect("action-describe");
    let Response::ActionDescribe(described) = described else {
        panic!("不是 action-describe 响应");
    };
    let fact = described
        .facts
        .iter()
        .find(|fact| fact.name == missing.as_str())
        .expect("缺目标事实");
    assert_eq!(fact.value, "找不到这个任务");

    let (summary, data) = act_cancel(&fixture, &missing).await;
    assert_eq!(data["cancelled"], serde_json::json!([]));
    let refused = data["refused"].as_array().expect("逐项拒绝回执");
    assert_eq!(refused.len(), 1);
    assert_eq!(refused[0]["task_id"], missing.as_str());
    assert_eq!(refused[0]["reason"], "找不到");
    assert!(summary.starts_with("没取消"), "拒绝本次操作：{summary}");
    assert!(
        store.task(&missing).unwrap().is_none(),
        "缺目标没有被动作补写"
    );
}
