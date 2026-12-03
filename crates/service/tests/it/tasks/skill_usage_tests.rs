//! 真内核里项目任务读项目复制版，能力页按版记「用了 1 次 / 打回 1 次」。

use super::*;
use service::{ProjectCreateRequest, SendResultCard, SkillReadRequest, SkillReadView};
use skillstore::{LocalRoot, Place, SkillStore, UsageTarget};

fn write_skill(path: &Path, description: &str, body: &str) {
    std::fs::create_dir_all(path).unwrap();
    std::fs::write(
        path.join("SKILL.md"),
        format!("---\nname: probe\ndescription: {description}\n---\n{body}\n"),
    )
    .unwrap();
}

async fn skill_read(fixture: &Fixture, project_id: &str) -> SkillReadView {
    let response = fixture
        .host
        .dispatch(Call::SkillRead(SkillReadRequest {
            skill_id: "probe".to_owned(),
            place: Some(format!("project:{project_id}")),
            version: None,
        }))
        .await
        .expect("读能力页");
    let Response::SkillRead(read) = response else {
        panic!("不是 skill_read");
    };
    read.skill
}

#[tokio::test]
async fn project_task_reads_project_copy_and_records_use_and_return() {
    let fixture = Fixture::new().await;
    let project_dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(project_dir.path().join(".git")).unwrap();
    let created = fixture
        .host
        .dispatch(Call::ProjectCreate(ProjectCreateRequest {
            name: "技能项目".to_owned(),
            goal: "验证项目复制版".to_owned(),
            dir: Some(project_dir.path().to_string_lossy().into_owned()),
        }))
        .await
        .expect("建项目");
    let Response::ProjectCreate(created) = created else {
        panic!("不是 project_create");
    };
    let project_id = created.project.id.clone();

    // 原件和项目复制版同名、正文不同；项目任务必须读到复制版那一份。
    let data = fixture.data();
    write_skill(&data.join("skills/probe"), "原件", "ORIGIN BODY");
    let store = SkillStore::open(data).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(data.join("skills"), true)], 1_000)
        .unwrap();
    let copy = store
        .create_copy("probe", Place::Project(project_id.clone()), 1_100)
        .unwrap();
    write_skill(&copy.content_path, "项目里改过", "PROJECT COPY BODY");

    let title = "用项目技能";
    fixture
        .router
        .push_thin_for_title(title, skill_sse("call-probe", "probe"));
    fixture.router.push_thin_for_title(
        title,
        report_sse(1, "call-probe-report", "ready", "用过了", None),
    );
    fixture
        .router
        .push_thin_for_title(title, crate::common::text_sse("好"));
    let task = fixture
        .accept_args(
            false,
            serde_json::json!({
                "title": title,
                "requirement": "用这个技能查一下",
                "dod": "用上项目复制版",
                "cwd": project_dir.path().to_string_lossy(),
                "project": project_id,
            }),
            0,
        )
        .await;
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

    let bodies = fixture.router.bodies(true);
    assert!(
        bodies.iter().any(|body| body.contains("PROJECT COPY BODY")),
        "ThinAgent 该读到项目复制版正文"
    );
    assert!(
        !bodies.iter().any(|body| body.contains("ORIGIN BODY")),
        "项目任务不该读到原件正文"
    );

    let read = skill_read(&fixture, &project_id).await;
    assert_eq!(read.stats.uses, 1, "能力页这一版「用了 1 次」：{read:?}");
    let project_copy = read
        .copies
        .iter()
        .find(|copy| copy.place == format!("project:{project_id}"))
        .expect("项目复制版");
    assert_eq!(
        project_copy.versions.last().map(|version| version.uses),
        Some(1),
        "用量记在复制版 v1 上"
    );
    assert_eq!(
        read.recent_uses.first().map(|used| used.event.as_str()),
        Some("loaded")
    );
    let done = read.recent_uses.first().expect("最近用到这一行");
    assert_eq!(
        read.recent_uses.len(),
        1,
        "一个 Attempt 一行：{:?}",
        read.recent_uses
    );
    assert_eq!(done.result.as_deref(), Some("done"), "交了的任务：{done:?}");
    assert_eq!(
        done.task_title.as_deref(),
        Some(title),
        "任务标题：{done:?}"
    );
    assert_eq!(
        done.project_name.as_deref(),
        Some("技能项目"),
        "项目名：{done:?}"
    );
    assert!(done.at > 0, "带时间：{done:?}");

    // 用户点「要求修改」并把卡发出去：这个 Attempt 记一次打回。
    fixture.router.push_kind(crate::common::text_sse("收到"));
    let mut request = send(&fixture.host, "kind-modify", "换成另一种说法");
    request.result_card = Some(SendResultCard {
        task_id: task.id.as_str().to_owned(),
        title: task.title.clone(),
        version: 1,
    });
    fixture
        .host
        .dispatch(Call::Send(request))
        .await
        .expect("要求修改");
    crate::common::wait_turns(&fixture.host, fixture.data(), 2).await;

    let read = skill_read(&fixture, &project_id).await;
    assert_eq!(read.stats.returned, 1, "能力页「打回 1 次」：{read:?}");
    let project_copy = read
        .copies
        .iter()
        .find(|copy| copy.place == format!("project:{project_id}"))
        .expect("项目复制版");
    assert_eq!(
        project_copy.versions.last().map(|version| version.returned),
        Some(1),
        "打回记在复制版 v1 上"
    );
    assert_eq!(read.recent_uses.len(), 1, "打回后仍是一个 Attempt 一行");
    let returned = read.recent_uses.first().expect("最近用到这一行");
    assert_eq!(returned.event, "returned");
    assert_eq!(returned.judged_by.as_deref(), Some("user"));
    assert_eq!(
        returned.result.as_deref(),
        Some("returned"),
        "这一行是「被打回」：{returned:?}"
    );
    assert_eq!(
        returned.task_title.as_deref(),
        Some(title),
        "任务标题：{returned:?}"
    );
    assert_eq!(
        returned.project_name.as_deref(),
        Some("技能项目"),
        "项目名：{returned:?}"
    );
}

fn new_task(title: &str, cwd: &Path) -> NewTask {
    NewTask {
        title: title.to_owned(),
        requirement: "把这版改一下".to_owned(),
        dod: "改到这一版说清".to_owned(),
        cwd: cwd.to_path_buf(),
        conversation: ConversationId::new("kind-session-cards"),
        model: ModelChoice {
            connection: "deepseek".to_owned(),
            model: "deepseek-chat".to_owned(),
            effort_wanted: "default".to_owned(),
        },
        tools: vec!["read".to_owned()],
        authorized: None,
        quote: None,
        quote_source: None,
        kind_note: None,
        project_id: None,
        cwd_source: None,
        flow: None,
    }
}

fn ready(summary: &str) -> NewReport {
    NewReport {
        state: ReportState::Ready,
        origin: ReportOrigin::Agent,
        summary: summary.to_owned(),
        question: None,
        outside: Vec::new(),
    }
}

async fn send_result_card(
    fixture: &Fixture,
    request_id: &str,
    task_id: &str,
    title: &str,
    version: u32,
    turns: usize,
) {
    fixture.router.push_kind(crate::common::text_sse("收到"));
    let mut request = send(&fixture.host, request_id, "按这一版再改");
    request.result_card = Some(SendResultCard {
        task_id: task_id.to_owned(),
        title: title.to_owned(),
        version,
    });
    fixture
        .host
        .dispatch(Call::Send(request))
        .await
        .expect("要求修改");
    crate::common::wait_turns(&fixture.host, fixture.data(), turns).await;
}

#[tokio::test]
async fn returned_follows_the_card_version_instead_of_the_latest_attempt() {
    let fixture = Fixture::new().await;
    let data = fixture.data();
    write_skill(&data.join("skills/probe"), "原件", "BODY");
    let store = SkillStore::open(data).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(data.join("skills"), true)], 1_000)
        .unwrap();
    let target = UsageTarget::origin("probe", 1);

    let tasks = tasks_store(data);
    let title = "两版要求的任务";
    let task = tasks
        .create_task(new_task(title, fixture.cwd.path()), 1_000)
        .unwrap();
    let launch = tasks
        .claim_effect(EffectKind::Launch, 1_005)
        .unwrap()
        .unwrap();
    tasks.complete_effect(&launch).unwrap();
    let first = tasks.begin_attempt(&task.id, 1_010).unwrap();
    let first_key = format!("{}#{}", task.id.as_str(), first.0);
    store
        .record_loaded(&target, &first_key, Some(task.id.as_str()), 1_011)
        .unwrap();
    tasks
        .record_report(&task.id, first, ready("第一版交了"), 1_012)
        .unwrap();
    tasks
        .end_attempt(&task.id, first, 1_013, AttemptEnd::Reported)
        .unwrap();

    tasks
        .update_requirement(&task.id, "第二版要求", Some("第二版 DoD"), 1_020)
        .unwrap();
    let second = tasks.begin_attempt(&task.id, 1_021).unwrap();
    let second_key = format!("{}#{}", task.id.as_str(), second.0);
    store
        .record_loaded(&target, &second_key, Some(task.id.as_str()), 1_022)
        .unwrap();
    tasks
        .record_report(&task.id, second, ready("第二版交了"), 1_023)
        .unwrap();
    tasks
        .end_attempt(&task.id, second, 1_024, AttemptEnd::Reported)
        .unwrap();

    // 用户把第一版的结果卡带回来：打回属于第一版报告那次 Attempt，不是最近那次。
    send_result_card(&fixture, "card-v1", task.id.as_str(), title, 1, 1).await;
    let uses = SkillStore::open(data)
        .unwrap()
        .recent_uses("probe", 10)
        .unwrap();
    let returned: Vec<&str> = uses
        .iter()
        .filter(|used| used.event == "returned")
        .map(|used| used.attempt_id.as_str())
        .collect();
    assert_eq!(returned, vec![first_key.as_str()], "{uses:?}");

    // 第二版的卡照第二版报告找。
    send_result_card(&fixture, "card-v2", task.id.as_str(), title, 2, 2).await;
    let uses = SkillStore::open(data)
        .unwrap()
        .recent_uses("probe", 10)
        .unwrap();
    let mut returned: Vec<&str> = uses
        .iter()
        .filter(|used| used.event == "returned")
        .map(|used| used.attempt_id.as_str())
        .collect();
    returned.sort_unstable();
    let mut expected = vec![first_key.as_str(), second_key.as_str()];
    expected.sort_unstable();
    assert_eq!(returned, expected, "{uses:?}");
}

#[tokio::test]
async fn kind_outside_a_project_reads_personal_copy_and_does_not_count_usage() {
    let server = MockServer::start().await;
    let router = Router::new();
    mount(&server, &router).await;
    let data = tempfile::tempdir().unwrap();
    let cwd = tempfile::tempdir().unwrap();
    write_skill(&data.path().join("skills/probe"), "原件", "ORIGIN BODY");
    let store = SkillStore::open(data.path()).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(data.path().join("skills"), true)], 1_000)
        .unwrap();
    let copy = store.create_copy("probe", Place::Personal, 1_100).unwrap();
    write_skill(&copy.content_path, "个人改过", "PERSONAL COPY BODY");
    let host = open_host(&server, data.path(), cwd.path()).await;

    router.push_kind(skill_sse("call-kind-probe", "probe"));
    router.push_kind(crate::common::text_sse("看到个人份了"));
    host.dispatch(Call::Send(send(&host, "kind-1", "加载 probe 看看")))
        .await
        .expect("向 Kind 发消息");
    crate::common::wait_for("Kind 读到个人复制版", || {
        router
            .bodies(false)
            .iter()
            .any(|body| body.contains("PERSONAL COPY BODY"))
    })
    .await;
    let bodies = router.bodies(false);
    assert!(
        bodies.iter().all(|body| !body.contains("ORIGIN BODY")),
        "Kind 该读个人复制版，不是原件"
    );

    let response = host
        .dispatch(Call::SkillRead(SkillReadRequest {
            skill_id: "probe".to_owned(),
            place: None,
            version: None,
        }))
        .await
        .expect("读能力页");
    let Response::SkillRead(read) = response else {
        panic!("不是 skill_read");
    };
    assert_eq!(read.skill.stats.uses, 0, "Kind 对话加载不算用量");
}
