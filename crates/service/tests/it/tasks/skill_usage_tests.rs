//! T106.1：真内核里项目任务读项目复制版，能力页按版记「用了 1 次 / 打回 1 次」。

use super::*;
use service::{ProjectCreateRequest, SendResultCard, SkillReadRequest, SkillReadView};
use skillstore::{LocalRoot, Place, SkillStore};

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
    assert!(
        read.recent_uses
            .iter()
            .any(|used| used.event == "returned" && used.judged_by.as_deref() == Some("user")),
        "最近用到里有用户打回：{:?}",
        read.recent_uses
    );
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
    let copy = store
        .create_copy("probe", Place::Personal, 1_100)
        .unwrap();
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

