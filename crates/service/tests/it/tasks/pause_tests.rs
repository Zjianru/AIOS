//! 全局暂停与席位：排队、开闸、改席位的准入。

use super::*;

/// 全局暂停：Kind 用确认卡开/关。开着时派的两个任务都不起跑、排队不清；
/// 关掉后按受理顺序开跑，relay 照常送到 Kind。
#[tokio::test]
async fn global_pause_holds_new_tasks_then_runs_the_queue_in_acceptance_order() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_actions_host(&server, data.path(), cwd.path()).await;
    let store = tasks_store(data.path());

    // 第一轮：Kind 加载 aios-tasks，出确认卡；事实行是 关 → 开。
    kind_turn(
        &host,
        &router,
        data.path(),
        "kind-pause",
        "暂停新任务",
        1,
        vec![
            skill_sse("call-load-tasks", "aios-tasks"),
            pause_card_sse("call-pause", true),
            crate::common::text_sse("暂停了。"),
        ],
    )
    .await;
    let events = crate::common::read_root_events(data.path());
    assert_eq!(
        card_facts(&events, "call-pause"),
        vec![serde_json::json!({ "name": "全局暂停", "value": "关 → 开" })]
    );
    let decision = confirm_pause_card(&host, "call-pause").await;
    assert_eq!(decision["phase"], "confirmed");
    assert!(
        service::settings::load(data.path()).exec.paused,
        "确认后设置文件里是开"
    );

    // 暂停时派两个任务：都只留 launch 效果，不开会话。
    let first = accept_task(
        &host,
        &router,
        data.path(),
        "kind-a",
        "call-accept-a",
        2,
        "甲",
    )
    .await;
    let second = accept_task(
        &host,
        &router,
        data.path(),
        "kind-b",
        "call-accept-b",
        3,
        "乙",
    )
    .await;
    assert!(router.bodies(true).is_empty(), "暂停时不能开任务会话");
    for task in [&first, &second] {
        assert!(task.latest_attempt().is_none(), "暂停时不能记 Attempt");
        assert!(
            store
                .effect_pending(EffectKind::Launch, task.id.as_str())
                .unwrap(),
            "排队留着，不取消不清队"
        );
    }
    assert!(
        relay_messages(&crate::common::read_root_events(data.path())).is_empty(),
        "没起跑就没有 relay"
    );

    // 关掉暂停；排队的按受理顺序开跑。两个任务各自的回复、两条 relay 的 Kind 轮都先排好。
    for script in ready_scripts() {
        router.push_thin_for(first.id.as_str(), script);
    }
    for script in ready_scripts() {
        router.push_thin_for(second.id.as_str(), script);
    }
    kind_turn(
        &host,
        &router,
        data.path(),
        "kind-resume",
        "继续开跑",
        4,
        vec![
            skill_sse("call-load-tasks", "aios-tasks"),
            pause_card_sse("call-resume", false),
            crate::common::text_sse("开跑了。"),
            crate::common::text_sse("收到"),
            crate::common::text_sse("收到"),
        ],
    )
    .await;
    let decision = confirm_pause_card(&host, "call-resume").await;
    assert_eq!(decision["phase"], "confirmed");
    assert!(!service::settings::load(data.path()).exec.paused);

    wait_until("两个任务都报 ready", || {
        [&first, &second].iter().all(|task| {
            store
                .task(&task.id)
                .ok()
                .flatten()
                .and_then(|task| task.latest_report().map(|report| report.state))
                == Some(ReportState::Ready)
        })
    })
    .await;
    wait_until("两条 relay 到 Kind", || {
        relay_messages(&crate::common::read_root_events(data.path())).len() == 2
    })
    .await;

    let bodies = router.bodies(true);
    assert!(
        bodies.iter().any(|body| body.contains("甲"))
            && bodies.iter().any(|body| body.contains("乙")),
        "两个任务都开了会话：{bodies:?}"
    );
    // 请求到达的先后由假模型的两个会话各自排程，不能当开跑顺序；开跑顺序看库里
    // 每次 Attempt 的开始时间（效果泵按效果表 seq 逐个领取、逐个开）。
    let started = |task: &Task| {
        store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .map(|attempt| attempt.started_at)
    };
    let first_started = started(&first).expect("甲有 Attempt");
    let second_started = started(&second).expect("乙有 Attempt");
    assert!(
        first_started <= second_started,
        "按受理顺序开跑：{first_started} / {second_started}"
    );
    let relays = relay_messages(&crate::common::read_root_events(data.path()));
    assert!(
        relays.iter().all(|(_, body)| body["state"] == "ready"),
        "{relays:?}"
    );
}

/// 全局暂停不掐断在跑的一轮：暂停时这一轮照常交出报告，relay 也照常送到 Kind；
/// 暂停期间新派的任务排队。
#[tokio::test]
async fn global_pause_lets_the_running_turn_finish_and_relays_still_arrive() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_actions_host(&server, data.path(), cwd.path()).await;
    let store = tasks_store(data.path());
    // 让 ThinAgent 的回复慢到暂停确认之后，好在「这一轮在跑」时按下暂停。
    router.set_thin_delay(Duration::from_millis(4_000));
    for script in ready_scripts() {
        router.push_thin(script);
    }

    let first = accept_task(
        &host,
        &router,
        data.path(),
        "kind-a",
        "call-accept-a",
        1,
        "甲",
    )
    .await;
    wait_until("ThinAgent 的请求在途", || {
        !router.bodies(true).is_empty()
    })
    .await;

    kind_turn(
        &host,
        &router,
        data.path(),
        "kind-pause",
        "暂停新任务",
        2,
        vec![
            skill_sse("call-load-tasks", "aios-tasks"),
            pause_card_sse("call-pause", true),
            crate::common::text_sse("暂停了。"),
            // 这一轮的 relay 会 Steer 进 Kind，备一条回复。
            crate::common::text_sse("收到"),
        ],
    )
    .await;
    let decision = confirm_pause_card(&host, "call-pause").await;
    assert_eq!(decision["phase"], "confirmed");

    // 确认暂停时这一轮还没交出报告：暂停没有取消它。
    let in_flight = store.task(&first.id).unwrap().unwrap();
    assert!(
        in_flight
            .latest_attempt()
            .and_then(|attempt| attempt.conversation.clone())
            .is_some(),
        "任务会话还开着"
    );
    assert_eq!(attempt_end(&store, &first.id), None, "这一轮还没结束");

    wait_until("Kind 收到 relay", || {
        relay_messages(&crate::common::read_root_events(data.path())).len() == 1
    })
    .await;
    assert!(
        service::settings::load(data.path()).exec.paused,
        "relay 到达时暂停还开着"
    );
    assert_eq!(attempt_end(&store, &first.id), Some(AttemptEnd::Reported));
    assert_eq!(
        store
            .task(&first.id)
            .unwrap()
            .unwrap()
            .latest_report()
            .map(|report| report.state),
        Some(ReportState::Ready)
    );

    // 暂停期间再派一个任务：照样排队，不开会话。
    let second = accept_task(
        &host,
        &router,
        data.path(),
        "kind-b",
        "call-accept-b",
        4,
        "乙",
    )
    .await;
    assert!(second.latest_attempt().is_none());
    assert!(
        store
            .effect_pending(EffectKind::Launch, second.id.as_str())
            .unwrap(),
        "暂停期间的任务在排队"
    );
    assert!(
        !router.bodies(true).iter().any(|body| body.contains("乙")),
        "暂停期间没有第二个任务会话"
    );
}

/// 设置 › 执行 的暂停入口（SettingsUpdate）真的关闸：开着时派的任务只排队、不开会话；
/// 关掉后按排队顺序开跑。不是只写 settings.json。
#[tokio::test]
async fn settings_update_pauses_launch_admission() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_host(&server, data.path(), cwd.path()).await;
    let store = tasks_store(data.path());

    host.dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
        paused: Some(true),
        ..Default::default()
    }))
    .await
    .expect("暂停");

    let task = accept_task(
        &host,
        &router,
        data.path(),
        "kind-a",
        "call-accept-a",
        1,
        "甲",
    )
    .await;
    assert!(task.latest_attempt().is_none(), "暂停时不开跑");
    assert!(
        store
            .effect_pending(EffectKind::Launch, task.id.as_str())
            .unwrap(),
        "暂停时 launch 留在队列里"
    );
    assert!(router.bodies(true).is_empty(), "暂停时不开任务会话");

    for script in ready_scripts() {
        router.push_thin_for(task.id.as_str(), script);
    }
    router.push_kind(crate::common::text_sse("收到"));
    host.dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
        paused: Some(false),
        ..Default::default()
    }))
    .await
    .expect("开闸");
    wait_until("开闸后任务开跑", || {
        store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some()
    })
    .await;
}

/// 席位 1：后两个任务在各自前一个报完前只排队，排队不算效果失败；
/// 释放后按受理顺序开跑。席位从 settings.json 重启读回，再进 launch 准入。
#[tokio::test]
async fn seats_one_holds_the_second_task_until_the_first_reports() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut saved = service::settings::load(data.path());
    saved.exec.seats = 1;
    service::settings::save(data.path(), &saved).expect("保存席位");
    let host = open_host(&server, data.path(), cwd.path()).await;
    let store = tasks_store(data.path());
    router.set_thin_delay(Duration::from_millis(4_000));
    for title in ["甲", "乙", "丙"] {
        for script in ready_scripts() {
            router.push_thin_for_title(title, script);
        }
    }

    let first = accept_task(
        &host,
        &router,
        data.path(),
        "kind-a",
        "call-accept-a",
        1,
        "甲",
    )
    .await;
    wait_until("第一个任务开跑", || {
        attempt_in_flight(&store, &first.id)
    })
    .await;

    let second = accept_task(
        &host,
        &router,
        data.path(),
        "kind-b",
        "call-accept-b",
        2,
        "乙",
    )
    .await;
    assert!(
        second.latest_attempt().is_none(),
        "席位满时第二个任务只排队"
    );
    assert!(
        store
            .effect_pending(EffectKind::Launch, second.id.as_str())
            .unwrap(),
        "第二个任务的 launch 还在队列里"
    );
    assert_eq!(
        store.effect_health(EffectKind::Launch).unwrap().attempts,
        0,
        "满席位返回 Later，不算效果失败"
    );
    assert!(
        !router.bodies(true).iter().any(|body| body.contains("乙")),
        "第二个任务还没开会话"
    );

    let third = accept_task(
        &host,
        &router,
        data.path(),
        "kind-c",
        "call-accept-c",
        3,
        "丙",
    )
    .await;
    assert!(
        third.latest_attempt().is_none(),
        "席位 1 时第三个任务也排队"
    );
    assert!(
        store
            .effect_pending(EffectKind::Launch, third.id.as_str())
            .unwrap(),
        "第三个任务的 launch 还在队列里"
    );
    assert!(
        !router.bodies(true).iter().any(|body| body.contains("丙")),
        "第三个任务还没开会话"
    );

    for _ in 0..3 {
        router.push_kind(crate::common::text_sse("收到"));
    }
    // 第一个任务的回复已经在途（延迟在请求时定住）；后面的任务不必再慢。
    router.clear_thin_delay();
    wait_until("第一个任务报 ready", || {
        reported_ready(&store, &first.id)
    })
    .await;
    let first_report_at = store
        .task(&first.id)
        .unwrap()
        .unwrap()
        .latest_report()
        .map(|report| report.at)
        .expect("第一个任务的报告");
    wait_until("第二个任务开跑", || {
        store
            .task(&second.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some()
    })
    .await;
    let second_started_at = store
        .task(&second.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .map(|attempt| attempt.started_at)
        .expect("第二个任务开跑");
    assert!(
        second_started_at >= first_report_at,
        "第二个任务在第一个报完之后才开：{second_started_at} / {first_report_at}"
    );
    wait_until("第二个任务报 ready", || {
        reported_ready(&store, &second.id)
    })
    .await;
    let second_report_at = store
        .task(&second.id)
        .unwrap()
        .unwrap()
        .latest_report()
        .map(|report| report.at)
        .expect("第二个任务的报告");
    wait_until("第三个任务开跑", || {
        store
            .task(&third.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some()
    })
    .await;
    let third_started_at = store
        .task(&third.id)
        .unwrap()
        .unwrap()
        .latest_attempt()
        .map(|attempt| attempt.started_at)
        .expect("第三个任务开跑");
    assert!(
        third_started_at >= second_report_at,
        "释放后按受理顺序开跑：{third_started_at} / {second_report_at}"
    );
    wait_until("三个任务都报 ready", || {
        reported_ready(&store, &first.id)
            && reported_ready(&store, &second.id)
            && reported_ready(&store, &third.id)
    })
    .await;
    wait_until("三条 relay 到 Kind", || {
        relay_messages(&crate::common::read_root_events(data.path())).len() == 3
    })
    .await;
    assert_eq!(attempt_end(&store, &second.id), Some(AttemptEnd::Reported));
    assert_eq!(attempt_end(&store, &third.id), Some(AttemptEnd::Reported));
}

/// 席位只收 1–16：越界拒存，已有的值不动。
#[tokio::test]
async fn set_exec_seats_accepts_one_through_sixteen_and_rejects_outside() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let host = open_host(&server, data.path(), cwd.path()).await;

    host.set_exec_seats(1).expect("保存 1 个席位");
    assert_eq!(service::settings::load(data.path()).exec.seats, 1);
    host.set_exec_seats(16).expect("保存 16 个席位");
    assert_eq!(service::settings::load(data.path()).exec.seats, 16);

    for seats in [0_u8, 17] {
        let error = host.set_exec_seats(seats).expect_err("越界拒存");
        assert!(error.to_string().contains("1–16"), "{error}");
        assert_eq!(
            service::settings::load(data.path()).exec.seats,
            16,
            "拒存不改已保存的值"
        );
    }
}

/// 设置写不进去时只报错、不改内存闸门：暂停没生效，任务照常开跑。
#[tokio::test]
async fn a_failed_settings_write_keeps_the_pause_gate_open() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    // 设置文件本身可读；临时文件路径被目录占住，原子写一定失败（不靠权限位）。
    let saved = service::settings::load(data.path());
    service::settings::save(data.path(), &saved).expect("先写一份可读的设置");
    std::fs::create_dir(data.path().join("settings.json.tmp")).expect("占住临时文件路径");
    let host = open_host(&server, data.path(), cwd.path()).await;
    let store = tasks_store(data.path());
    router.push_thin_for_title("甲", crate::common::text_sse("还没上报"));

    let error = host
        .dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
            paused: Some(true),
            ..Default::default()
        }))
        .await
        .expect_err("写盘失败要报错");
    assert!(error.to_string().contains("设置没保存"), "{error}");
    assert!(
        !service::settings::load(data.path()).exec.paused,
        "文件没被改"
    );

    // 内存里也没改成暂停：写盘失败后派的第一个任务照常开跑。
    let task = dispatch_task(&host, &router, data.path(), "kind-a", "call-accept-a", "甲").await;
    wait_until("写盘失败后任务照常开跑", || {
        store
            .task(&task.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some()
    })
    .await;
}

/// 席位写不进去时只报错、不改内存上限：还是 1 个席位，第二个任务排队。
#[tokio::test]
async fn a_failed_settings_write_keeps_the_seat_limit() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let mut saved = service::settings::load(data.path());
    saved.exec.seats = 1;
    service::settings::save(data.path(), &saved).expect("先保存 1 个席位");
    std::fs::create_dir(data.path().join("settings.json.tmp")).expect("占住临时文件路径");
    let host = open_host(&server, data.path(), cwd.path()).await;
    let store = tasks_store(data.path());
    router.set_thin_delay(Duration::from_millis(3_000));
    router.push_thin_for_title("甲", crate::common::text_sse("还没上报"));

    let error = host.set_exec_seats(2).expect_err("写盘失败要报错");
    assert!(error.to_string().contains("设置没保存"), "{error}");
    assert_eq!(
        service::settings::load(data.path()).exec.seats,
        1,
        "文件没被改"
    );

    let first = dispatch_task(&host, &router, data.path(), "kind-a", "call-accept-a", "甲").await;
    wait_until("第一个任务开跑", || {
        store
            .task(&first.id)
            .unwrap()
            .unwrap()
            .latest_attempt()
            .is_some()
    })
    .await;
    let second = dispatch_task(&host, &router, data.path(), "kind-b", "call-accept-b", "乙").await;
    assert!(
        second.latest_attempt().is_none(),
        "内存上限还是 1 个席位，第二个任务只排队"
    );
    assert!(
        store
            .effect_pending(EffectKind::Launch, second.id.as_str())
            .unwrap(),
        "第二个任务的 launch 留在队列里"
    );
}

/// 全局暂停时确认图，再用正式改线把原根改到硬期限之前：暂停先落库，开闸时泵能推进
/// 无关任务，但图的第一项 Launch 整行原样留着，不建 Attempt、不发模型请求。
#[tokio::test]
async fn red_line_pause_keeps_the_graph_launch_row_and_sends_no_assignment() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    let runtime = host.task_runtime().expect("任务执行者");
    runtime.set_pump_paused(true);

    // 无关任务先排队：全局暂停和原根到线暂停都不该挡它；开闸后它真的启动/结束，
    // 才证明泵确实往前走了，而不是只停在一个不再领取的泵上。
    for script in ready_scripts() {
        router.push_thin_for_title("泵推进见证", script);
    }
    let witness = accept_task(
        &host,
        &router,
        data.path(),
        "kind-witness",
        "call-witness",
        1,
        "泵推进见证",
    )
    .await;
    let store = tasks_store(data.path());
    assert!(witness.latest_attempt().is_none(), "暂停时见证任务只排队");
    assert!(
        store
            .effect_pending(EffectKind::Launch, witness.id.as_str())
            .unwrap(),
        "见证任务的 launch 在队列里"
    );

    host.dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
        paused: Some(true),
        ..Default::default()
    }))
    .await
    .expect("暂停");
    router.enable_graph_kind();
    host.dispatch(Call::Send(send(&host, "kind-graph-pause", "先查再写")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 2).await;
    wait_until("建图并出卡", || {
        tasks_store(data.path())
            .task_ids()
            .map(|ids| ids.len() == 4)
            .unwrap_or(false)
    })
    .await;
    let store = tasks_store(data.path());
    let root = graph_root(&store);
    let children = store.children(&root.id).expect("子任务");
    assert_eq!(children.len(), 2, "A→B 两个子任务");
    let a = &children[0];
    let b = &children[1];
    assert!(
        store
            .task(&a.id)
            .expect("读任务")
            .expect("A")
            .latest_attempt()
            .is_none(),
        "确认前 A 只排队"
    );

    let Response::CardAct(response) = host
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call-graph-card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("confirm".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认")
    else {
        panic!("card-act 响应");
    };
    assert!(response.decision.is_some());
    let store = tasks_store(data.path());
    // A→B 此刻正好只有 A 的一条 Launch：B 要等 A 的 ready。
    assert!(
        store
            .effect_pending(EffectKind::Launch, a.id.as_str())
            .unwrap(),
        "A 的 launch 已在队列"
    );
    assert!(
        !store
            .effect_pending(EffectKind::Launch, b.id.as_str())
            .unwrap(),
        "B 没有提前排 launch"
    );
    assert!(
        store
            .task(&a.id)
            .expect("读任务")
            .expect("A")
            .latest_attempt()
            .is_none(),
        "确认图本身不能在全局暂停时开跑"
    );
    // 先取原 A 的完整 Launch 行：开闸后只能和这一行逐字段相同。
    let a_launch_before = store
        .due_effects(EffectKind::Launch, i64::MAX)
        .expect("读 Launch 效果")
        .into_iter()
        .find(|claim| claim.key == a.id.as_str())
        .expect("A 的 Launch 行");
    assert_eq!(
        a_launch_before.payload,
        tasks::EffectPayload::Launch {
            task_id: a.id.clone()
        },
        "待跑的原行必须属于 A 的 Launch"
    );

    // 走正式动作改硬期限：期限已在过去，原根应当经现有 task-changed/Work 得到到线暂停。
    let deadline_secs = chrono::Local::now().timestamp() - 60;
    let past = {
        use chrono::TimeZone as _;
        chrono::Local
            .timestamp_opt(deadline_secs, 0)
            .earliest()
            .expect("已知整秒的本地时刻")
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    let response = host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": root.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    assert!(matches!(response, Response::ActionAct(_)));

    // 泵还停着：用现有正式同步 ExecLinesUpdate 在同一已关泵步骤做一次红线检查，返回时
    // 同一持久请求的收束结果已写完；不靠固定等待、空表或回执猜结论。
    host.dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
        yellow_pct: None,
        red_pct: None,
        color: None,
        notify: None,
    }))
    .await
    .expect("同步完成一次红线检查");
    let store = tasks_store(data.path());
    let root_now = store.task(&root.id).expect("读任务").expect("总任务");
    assert_eq!(
        root_now.red_line.deadline_at,
        Some(deadline_secs * 1000),
        "原硬期限必须按正式动作原样保存"
    );
    let pause = root_now
        .red_line
        .paused
        .clone()
        .expect("原根到线暂停必须写进任务库");
    let request_id = pause
        .request_id
        .clone()
        .filter(|request_id| !request_id.is_empty())
        .expect("新写暂停必须有非空请求身份");
    let result = pause.result.as_ref().expect("同一持久请求必须已写收束结果");
    assert_eq!(
        result.outcome,
        tasks::RedLinePauseOutcome::Paused,
        "这次暂停的受管范围必须确认已暂停：{result:?}"
    );

    let Response::Work(work) = host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照")
    else {
        panic!("工作快照响应");
    };
    let control = work
        .controls
        .iter()
        .find(|control| control.root_task_id == root.id.as_str())
        .unwrap_or_else(|| panic!("Work 缺原根控制摘要：{work:?}"));
    assert_eq!(
        control.request_id.as_deref(),
        Some(request_id.as_str()),
        "Work 必须绑定同一暂停请求"
    );
    assert_eq!(control.cause, "deadline");
    assert_eq!(control.at, pause.at, "Work 与持久暂停是同一触发时刻");
    assert_eq!(
        control.state, "paused",
        "原根必须显示真正已暂停：{control:?}"
    );
    assert!(
        work.wait.iter().any(|item| {
            item.kind == "paused"
                && item.task_id.as_deref() == Some(root.id.as_str())
                && item.at == pause.at
                && item.need.contains("已暂停")
        }),
        "Work 必须有绑定原根、同一触发时刻的已暂停等待项：{:?}",
        work.wait
    );

    // 同一根、同一持久暂停请求已经确认收束后，再经随包 aios-guide 的真实 Kind 工具链
    // 读一次工作快照：本轮同一工具调用的 tool/result 必须给出同一条控制摘要和同一个
    // 已暂停等待项，而不是只看模型回放的预设文本。
    crate::common::wait_for_async("图确认后的 Kind 轮收尾", || {
        let host = &host;
        async move {
            match host.dispatch(Call::Status(service::StatusRequest {})).await {
                Ok(Response::Status(status)) => !status.running,
                other => panic!("状态响应：{other:?}"),
            }
        }
    })
    .await;
    router.disable_graph_kind();
    let kind_json = kind_work_snapshot(&host, data.path(), &router).await;
    let kind_controls: Vec<&Value> = kind_json["controls"]
        .as_array()
        .expect("Kind 工作要带 controls 数组")
        .iter()
        .filter(|control| control["rootTaskId"] == root.id.as_str())
        .collect();
    assert_eq!(
        kind_controls.len(),
        1,
        "Kind 必须只给原根一条控制摘要：{kind_json}"
    );
    let kind_control = kind_controls[0];
    assert_eq!(
        kind_control["requestId"].as_str(),
        Some(request_id.as_str()),
        "Kind 必须绑定同一暂停请求：{kind_control}"
    );
    assert_eq!(
        kind_control["state"], "paused",
        "Kind 必须读到真正已暂停：{kind_control}"
    );
    assert_eq!(kind_control["cause"], "deadline");
    assert_eq!(kind_control["at"].as_i64(), Some(pause.at));
    assert_eq!(
        kind_control["reason"].as_str(),
        Some(result.reason.as_str()),
        "Kind 的控制原因必须来自同一持久收束结果：{kind_control}"
    );
    let kind_wait = kind_json["wait"]
        .as_array()
        .expect("Kind 工作要带 wait 数组")
        .iter()
        .find(|item| {
            item["taskId"] == root.id.as_str()
                && item["need"]
                    .as_str()
                    .is_some_and(|need| need.contains("已暂停"))
        })
        .unwrap_or_else(|| panic!("Kind 工作缺原根的已暂停等待项：{kind_json}"));
    let work_wait = work
        .wait
        .iter()
        .find(|item| {
            item.kind == "paused"
                && item.task_id.as_deref() == Some(root.id.as_str())
                && item.at == pause.at
        })
        .expect("Work 的原根已暂停等待项");
    assert_eq!(
        kind_wait["taskId"].as_str(),
        work_wait.task_id.as_deref(),
        "Kind 的等待项必须属于同一根：{kind_wait}"
    );
    assert_eq!(
        kind_wait["title"].as_str(),
        Some(work_wait.title.as_str()),
        "Kind 的等待项必须与 Work 是同一行：{kind_wait}"
    );
    assert_eq!(
        kind_wait["stage"].as_str(),
        work_wait.stage.as_deref(),
        "Kind 的等待项阶段必须与 Work 同一行：{kind_wait}"
    );
    assert_eq!(
        kind_wait["reason"].as_str(),
        Some(work_wait.body.as_str()),
        "Kind 的等待项正文必须与 Work 同一行：{kind_wait}"
    );
    assert_eq!(
        kind_wait["need"].as_str(),
        Some(work_wait.need.as_str()),
        "Kind 的等待项要求必须与 Work 同一行：{kind_wait}"
    );
    assert!(
        kind_json["wait"]
            .as_array()
            .expect("Kind wait 数组")
            .iter()
            .all(|item| {
                item["taskId"] != root.id.as_str()
                    || item["need"].as_str() != Some("控制结果待确认")
            }),
        "已暂停时同一根不能出现控制结果待确认：{kind_json}"
    );
    assert!(
        router.state.kind.lock().unwrap().is_empty(),
        "这次 Kind 查询的脚本应完整消费"
    );

    // 开泵并开正式全局闸：无关任务必须真的启动并交回 ready；图的第一项仍被红线暂停挡住。
    runtime.set_pump_paused(false);
    host.dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
        paused: Some(false),
        ..Default::default()
    }))
    .await
    .expect("开闸");
    wait_until("无关任务真的启动并交回 ready", || {
        tasks_store(data.path())
            .task(&witness.id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_report().map(|report| report.state))
            == Some(ReportState::Ready)
    })
    .await;
    assert!(
        router
            .bodies(true)
            .iter()
            .any(|body| assignment_identity(body).is_some_and(|(id, _)| id == witness.id.as_str())),
        "见证任务必须真的发过模型请求"
    );

    let store = tasks_store(data.path());
    let a_launch_after = store
        .due_effects(EffectKind::Launch, i64::MAX)
        .expect("读 Launch 效果")
        .into_iter()
        .find(|claim| claim.key == a.id.as_str())
        .expect("被挡的 A Launch 行必须还在");
    assert_eq!(
        a_launch_after, a_launch_before,
        "被挡的 A Launch 整行 key/due/seq/generation/payload 必须原样保留"
    );
    let a_now = store.task(&a.id).expect("读任务").expect("A");
    assert!(
        a_now.runs.is_empty(),
        "A 不能留下任何 Attempt：{:?}",
        a_now.runs
    );
    assert_eq!(a_now.stage(false), Stage::Pending, "A 还在待跑");
    let b_now = store.task(&b.id).expect("读任务").expect("B");
    assert!(b_now.runs.is_empty(), "B 不能越过 A 先跑");
    assert!(
        !router
            .bodies(true)
            .iter()
            .any(|body| assignment_identity(body).is_some_and(|(id, _)| id == b.id.as_str())),
        "B 也不能收到 assignment"
    );
    assert!(
        !router
            .bodies(true)
            .iter()
            .any(|body| assignment_identity(body).is_some_and(|(id, _)| id == a.id.as_str())),
        "A 被暂停挡住时不能给模型发 assignment"
    );
    let root_after = store.task(&root.id).expect("读任务").expect("总任务");
    assert_eq!(
        root_after.red_line.deadline_at,
        Some(deadline_secs * 1000),
        "原硬期限必须保留"
    );
    assert_eq!(
        root_after
            .red_line
            .paused
            .as_ref()
            .and_then(|pause| pause.request_id.as_deref()),
        Some(request_id.as_str()),
        "原暂停必须仍是同一持久请求"
    );
}

/// 全局暂停时确认任务图——先都排着，开闸后按先后跑（A 先，B 等 A 的 ready）。
#[tokio::test]
async fn graph_confirm_while_paused_queues_then_runs_in_order_after_unpause() {
    let server = MockServer::start().await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    let router = Router::new();
    mount(&server, &router).await;
    router.enable_graph_kind();
    let host = open_graph_host(&server, data.path(), cwd.path()).await;
    let runtime = host.task_runtime().expect("任务执行者");
    runtime.set_pump_paused(true);
    host.dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
        paused: Some(true),
        ..Default::default()
    }))
    .await
    .expect("暂停");

    host.dispatch(Call::Send(send(&host, "kind-1", "先查再写")))
        .await
        .expect("发送");
    crate::common::wait_turns(&host, data.path(), 1).await;
    wait_until("建图并出卡", || {
        tasks_store(data.path())
            .task_ids()
            .map(|ids| ids.len() == 3)
            .unwrap_or(false)
    })
    .await;
    let store = tasks_store(data.path());
    let root = graph_root(&store);
    let children = store.children(&root.id).expect("子任务");
    let Response::CardAct(response) = host
        .dispatch(Call::CardAct(CardActRequest {
            call_id: "call-graph-card".to_owned(),
            verb: CardVerb::Confirm,
            option: Some("confirm".to_owned()),

            note: None,
            report_id: None,
        }))
        .await
        .expect("确认")
    else {
        panic!("card-act 响应");
    };
    assert!(response.decision.is_some());
    tokio::time::sleep(Duration::from_millis(200)).await;
    let store = tasks_store(data.path());
    assert!(
        store
            .task(&children[0].id)
            .expect("读任务")
            .expect("A")
            .latest_attempt()
            .is_none(),
        "暂停时确认也不开跑"
    );
    assert!(router.bodies(true).is_empty(), "暂停时不开任务会话");
    assert!(
        store
            .effect_pending(EffectKind::Launch, children[0].id.as_str())
            .expect("效果")
            || store
                .task(&children[0].id)
                .expect("读任务")
                .expect("A")
                .stage(false)
                == Stage::Pending,
        "A 的 launch 还排着"
    );

    // 开闸前备好两个子任务的 ThinAgent 脚本与 Kind 后续文本。
    router.push_thin_for(
        children[0].id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-a-report",
            "task_report",
            r#"{"state":"ready","summary":"查完了：notes.md 有 3 行"}"#,
        ),
    );
    router.push_thin_for(
        children[1].id.as_str(),
        crate::common::tool_use_sse(
            2,
            "call-b-report",
            "task_report",
            r#"{"state":"ready","summary":"写好了：other.txt 里是 3 行"}"#,
        ),
    );
    for _ in 0..6 {
        router.push_kind(crate::common::text_sse("收到"));
    }
    runtime.set_pump_paused(false);
    host.dispatch(Call::SettingsUpdate(service::SettingsUpdateRequest {
        paused: Some(false),
        ..Default::default()
    }))
    .await
    .expect("开闸");

    wait_until("A 开跑", || {
        tasks_store(data.path())
            .task(&children[0].id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().map(|attempt| attempt.started_at))
            .is_some()
    })
    .await;
    wait_until("B 自动开跑", || {
        tasks_store(data.path())
            .task(&children[1].id)
            .ok()
            .flatten()
            .and_then(|task| task.latest_attempt().map(|attempt| attempt.started_at))
            .is_some()
    })
    .await;
    let store = tasks_store(data.path());
    let a_started = store
        .task(&children[0].id)
        .expect("读任务")
        .expect("A")
        .latest_attempt()
        .expect("A Attempt")
        .started_at;
    let b_started = store
        .task(&children[1].id)
        .expect("读任务")
        .expect("B")
        .latest_attempt()
        .expect("B Attempt")
        .started_at;
    assert!(a_started <= b_started, "开闸后按先后跑：A 先于 B");
    let total = store.task(&root.id).expect("读任务").expect("总任务");
    assert!(total.latest_attempt().is_none(), "总任务始终不跑");
}

/// 此前真的执行过、最后一次接续在建好 Attempt 后合法缺项收成 NotOpened 时，
/// 范围不能只看 latest 就把整个根签成「从未派送」。
#[tokio::test]
async fn prior_execution_with_latest_not_opened_is_not_reported_paused() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    let task_cwd = fixture.cwd.path().join("sub");
    std::fs::create_dir(&task_cwd).expect("任务 cwd");
    std::fs::write(task_cwd.join("app.py"), "old\n").expect("任务文件");

    let title = "历史执行后到线";
    fixture.router.push_thin_for_title(
        title,
        report_sse(2, "call-report", "ready", "第一轮答案", None),
    );
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("第一轮收尾"));
    let task = fixture
        .accept_args(
            false,
            serde_json::json!({
                "title": title,
                "quote": "改一下",
                "requirement": "改一件事",
                "dod": "改完",
                "cwd": "sub",
                "write_scope": "app.py",
            }),
            1,
        )
        .await;
    wait_until("第一轮真的报 ready 并结束", || {
        reported_ready(&store, &task.id)
            && attempt_end(&store, &task.id) == Some(tasks::AttemptEnd::Reported)
    })
    .await;
    let attempts_after_first = store
        .task(&task.id)
        .expect("读任务")
        .expect("任务")
        .runs
        .iter()
        .map(|run| run.attempts.len())
        .sum::<usize>();
    assert_eq!(attempts_after_first, 1, "第一轮必须留下一个正式 Attempt");

    // 合法本地失败：任务目录消失后「接着做」仍先建 Attempt，再在 prepare 的缺项处
    // 以 NotOpened 收尾；此时 latest 只证明这一次没开成，不能盖掉第一轮执行。
    std::fs::remove_dir_all(&task_cwd).expect("移除任务 cwd");
    say_in_task_dialog(&fixture.host, &task, "接着做").await;
    wait_until("接续 Attempt 记 NotOpened", || {
        let stored = store.task(&task.id).expect("读任务").expect("任务");
        let attempts: Vec<_> = stored
            .runs
            .iter()
            .flat_map(|run| run.attempts.iter())
            .collect();
        attempts.len() == 2
            && attempts
                .last()
                .is_some_and(|attempt| attempt.end == Some(tasks::AttemptEnd::NotOpened))
    })
    .await;

    let deadline_secs = chrono::Local::now().timestamp() - 60;
    let past = {
        use chrono::TimeZone as _;
        chrono::Local
            .timestamp_opt(deadline_secs, 0)
            .earliest()
            .expect("已知整秒的本地时刻")
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": task.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    fixture
        .host
        .dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
            yellow_pct: None,
            red_pct: None,
            color: None,
            notify: None,
        }))
        .await
        .expect("同步完成一次红线检查");

    let stored = store.task(&task.id).expect("读任务").expect("任务");
    let result = stored
        .red_line
        .paused
        .as_ref()
        .and_then(|pause| pause.result.clone())
        .expect("同一次暂停结果应保存");
    assert_eq!(
        result.outcome,
        tasks::RedLinePauseOutcome::FailedToSettle,
        "第一轮执行存在时不能签已暂停：{result:?}"
    );
    assert!(
        result.reason.contains("旧 Attempt"),
        "原因要能看出更早的 Attempt 只证明自身结局：{}",
        result.reason
    );
    assert!(
        result.reason.contains("外部动作覆盖没有正式来源"),
        "已执行但外部覆盖无正式来源要保留未确认：{}",
        result.reason
    );
    assert!(
        !result.reason.contains("没有实际派送执行"),
        "不能把历史执行说成未派送：{}",
        result.reason
    );
    assert_eq!(
        store
            .task(&task.id)
            .expect("读任务")
            .expect("任务")
            .runs
            .iter()
            .map(|run| run.attempts.len())
            .sum::<usize>(),
        2,
        "原历史 Attempt 不能被收窄或删除"
    );

    let Response::Work(work) = fixture
        .host
        .dispatch(Call::Work(service::WorkRequest {}))
        .await
        .expect("工作快照")
    else {
        panic!("工作快照响应");
    };
    let control = work
        .controls
        .iter()
        .find(|control| control.root_task_id == task.id.as_str())
        .unwrap_or_else(|| panic!("Work 缺原根控制摘要：{work:?}"));
    assert_eq!(control.state, "failedToSettle");
    assert!(
        work.wait.iter().all(|item| item.kind != "paused"),
        "有历史执行时不能生成已暂停等待项：{:?}",
        work.wait
    );
}

/// 正对照：完整范围里的 Attempt 都只有 NotOpened，且没有起跑准备/原资源观察时，
/// 仍应按 NeverDispatched 签已暂停。
#[tokio::test]
async fn never_dispatched_scope_with_only_not_opened_attempts_still_pauses() {
    let fixture = Fixture::new_with_actions().await;
    let store = tasks_store(fixture.data());
    let task_cwd = fixture.cwd.path().join("sub");
    std::fs::create_dir(&task_cwd).expect("任务 cwd");
    std::fs::write(task_cwd.join("app.py"), "old\n").expect("任务文件");

    let task = fixture
        .accept_args(
            true,
            serde_json::json!({
                "title": "从未开成会话",
                "quote": "改一下",
                "requirement": "改一件事",
                "dod": "改完",
                "cwd": "sub",
                "write_scope": "app.py",
            }),
            1,
        )
        .await;
    // 合法本地失败：开跑前目录消失，唯一 Attempt 在 prepare 缺项处收成 NotOpened。
    std::fs::remove_dir_all(&task_cwd).expect("移除任务 cwd");
    fixture
        .host
        .task_runtime()
        .expect("任务运行时")
        .set_pump_paused(false);
    wait_until("唯一 Attempt 记 NotOpened", || {
        let stored = store.task(&task.id).expect("读任务").expect("任务");
        stored
            .latest_attempt()
            .is_some_and(|attempt| attempt.end == Some(tasks::AttemptEnd::NotOpened))
            && stored
                .runs
                .iter()
                .map(|run| run.attempts.len())
                .sum::<usize>()
                == 1
    })
    .await;

    let deadline_secs = chrono::Local::now().timestamp() - 60;
    let past = {
        use chrono::TimeZone as _;
        chrono::Local
            .timestamp_opt(deadline_secs, 0)
            .earliest()
            .expect("已知整秒的本地时刻")
            .format("%Y-%m-%d %H:%M:%S")
            .to_string()
    };
    fixture
        .host
        .dispatch(Call::ActionAct(service::ActionActRequest {
            action: "task_red_lines".to_owned(),
            details: serde_json::json!({"task_id": task.id.as_str(), "deadline_local": past}),
        }))
        .await
        .expect("通过正式动作改硬期限");
    fixture
        .host
        .dispatch(Call::ExecLinesUpdate(service::ExecLinesUpdateRequest {
            yellow_pct: None,
            red_pct: None,
            color: None,
            notify: None,
        }))
        .await
        .expect("同步完成一次红线检查");

    let stored = store.task(&task.id).expect("读任务").expect("任务");
    let result = stored
        .red_line
        .paused
        .as_ref()
        .and_then(|pause| pause.result.clone())
        .expect("同一次暂停结果应保存");
    assert_eq!(
        result.outcome,
        tasks::RedLinePauseOutcome::Paused,
        "只有 NotOpened 的完整范围仍应签已暂停：{result:?}"
    );
    assert!(
        result.reason.contains("未开成会话") || result.reason.contains("没有实际派送执行"),
        "已暂停原因要指出只见到未派送 Attempt：{}",
        result.reason
    );
}

/// 真 Kind 的 aios_query(work) 遇到任务库读失败时必须返回工具错误，不能回健康空快照。
#[tokio::test]
async fn kind_work_query_reports_store_read_failure_not_healthy_empty() {
    let fixture = Fixture::new_with_actions().await;
    // 先让根会话有两轮，kind_work_tool_result 才能按既有轮数等到本次查询。
    kind_turn(
        &fixture.host,
        &fixture.router,
        fixture.data(),
        "kind-warm-1",
        "你好",
        1,
        vec![crate::common::text_sse("好")],
    )
    .await;
    kind_turn(
        &fixture.host,
        &fixture.router,
        fixture.data(),
        "kind-warm-2",
        "再说一句",
        2,
        vec![crate::common::text_sse("好")],
    )
    .await;

    // 隔离任务库里放一条无法反序列化的真实行；运行时的 Store 读到它就会失败。
    let conn = rusqlite::Connection::open(fixture.data().join(service::TASKS_DB_FILE))
        .expect("打开隔离任务库");
    conn.execute(
        "INSERT INTO task (id, value) VALUES (?1, ?2)",
        rusqlite::params!["corrupt-w49-2-2", "{not a task row"],
    )
    .expect("写损坏任务行");
    drop(conn);

    let (content, is_error) =
        kind_work_tool_result(&fixture.host, fixture.data(), &fixture.router).await;
    assert_eq!(
        is_error,
        Some(true),
        "任务库读失败必须是工具错误，不能回健康空：{content}"
    );
    assert!(
        content.contains("工作快照读不出来"),
        "错误原因要指出工作快照读失败：{content}"
    );
    assert!(
        !content.contains("\"controls\"") && !content.contains("\"wait\""),
        "读失败不能返回健康空的工作快照：{content}"
    );
}
