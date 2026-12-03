use crate::{
    ChangeRecord, DecidedBy, KnowledgeMode, KnowledgeRef, NewRole, RoleProfile, RoleStatus,
    RoleStore, RoleUpdate, TeamError, WriteReceipt,
};

fn open() -> (tempfile::TempDir, RoleStore) {
    let dir = tempfile::tempdir().expect("临时目录");
    let store = RoleStore::open(dir.path().join("team.sqlite")).expect("打开角色库");
    (dir, store)
}

fn profile(name: &str) -> RoleProfile {
    RoleProfile {
        name: name.to_owned(),
        color: String::new(),
        summary: "收集公开资料，写结论".to_owned(),
        responsible: "负责资料核对".to_owned(),
        how: "先找一手来源".to_owned(),
        self_check: "每条结论都有出处".to_owned(),
        not_do: "不编造数据".to_owned(),
        skills: vec!["web".to_owned(), "web".to_owned(), "report".to_owned()],
        model: None,
        write_files: false,
        run_commands: false,
        knowledge: vec![KnowledgeRef {
            material_id: "writing-guide".to_owned(),
            mode: KnowledgeMode::Carry,
        }],
        experience: Vec::new(),
    }
}

fn new_role(name: &str, project_id: Option<&str>, reason: &str) -> NewRole {
    NewRole {
        project_id: project_id.map(str::to_owned),
        profile: profile(name),
        reason: reason.to_owned(),
    }
}

fn onboard(store: &RoleStore, request: &str, name: &str) -> WriteReceipt {
    store
        .onboard(
            request,
            new_role(name, None, "招一个帮我核对资料的人"),
            1_000,
        )
        .expect("入职")
}

#[test]
fn onboarding_writes_a_complete_first_version_and_a_readable_receipt() {
    let (_dir, store) = open();
    let receipt = store
        .onboard(
            "req-1",
            new_role("小禾", Some("project-a"), "招一个帮我核对资料的人"),
            1_000,
        )
        .expect("入职");

    assert_eq!(receipt.request_id, "req-1");
    assert_eq!(receipt.action, "onboard");
    assert_eq!(receipt.version, 1);
    assert_eq!(receipt.created_at, 1_000);
    assert_eq!(store.receipt("req-1").unwrap(), Some(receipt.clone()));

    let role = store.get(&receipt.role_id).unwrap().expect("角色在");
    assert_eq!(role.status, RoleStatus::Active);
    assert_eq!(role.project_id.as_deref(), Some("project-a"));
    assert_eq!(role.current_version, 1);

    let version = store
        .current_version(&receipt.role_id)
        .unwrap()
        .expect("当前版在");
    assert_eq!(version.schema_version, 1);
    assert_eq!(version.profile.name, "小禾");
    assert!(!version.profile.color.is_empty(), "没给颜色时补一个");
    assert_eq!(version.profile.skills, vec!["web", "report"]);
    assert_eq!(version.change.summary, "入职");
    assert_eq!(version.change.reason, "招一个帮我核对资料的人");
    assert_eq!(version.change.decided_by, DecidedBy::Onboarding);

    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn the_same_request_applies_once_and_a_different_payload_is_refused() {
    let (_dir, store) = open();
    let first = onboard(&store, "req-1", "小禾");
    let again = onboard(&store, "req-1", "小禾");
    assert_eq!(first, again);
    assert_eq!(store.list().unwrap().len(), 1);
    assert_eq!(store.versions(&first.role_id).unwrap().len(), 1);

    let conflict = store.onboard(
        "req-1",
        new_role("另一个人", None, "招一个帮我核对资料的人"),
        2_000,
    );
    assert!(matches!(conflict, Err(TeamError::RequestConflict(_))));
    assert_eq!(store.list().unwrap().len(), 1, "冲突不能多建一个角色");
    assert_eq!(
        store
            .current_version(&first.role_id)
            .unwrap()
            .unwrap()
            .profile
            .name,
        "小禾"
    );
}

#[test]
fn a_stale_expected_version_is_refused_and_the_published_version_stays() {
    let (_dir, store) = open();
    let first = onboard(&store, "req-onboard", "小禾");

    let mut changed = profile("小禾");
    changed.how = "先列来源清单".to_owned();
    let update = RoleUpdate {
        profile: changed,
        change: ChangeRecord {
            summary: "改做法".to_owned(),
            reason: "上次漏了来源".to_owned(),
            decided_by: DecidedBy::User,
        },
    };
    let stale = store.update("req-update", &first.role_id, 0, update.clone(), 2_000);
    assert!(matches!(
        stale,
        Err(TeamError::StaleVersion {
            expected: 0,
            current: 1
        })
    ));
    assert_eq!(
        store.versions(&first.role_id).unwrap().len(),
        1,
        "库里的版本不动"
    );
    assert_eq!(
        store
            .current_version(&first.role_id)
            .unwrap()
            .unwrap()
            .profile
            .how,
        "先找一手来源",
        "过期的草稿不能覆盖正式版本"
    );
    assert_eq!(
        store.receipt("req-update").unwrap(),
        None,
        "拒绝的写入没有回执"
    );

    let second = store
        .update("req-update", &first.role_id, 1, update.clone(), 2_000)
        .expect("版本对得上就升一版");
    assert_eq!(second.version, 2);
    let versions = store.versions(&first.role_id).unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(versions[1].change.decided_by, DecidedBy::User);
    assert_eq!(versions[1].profile.how, "先列来源清单");

    let retry = store
        .update("req-update", &first.role_id, 1, update, 3_000)
        .expect("同一个请求号重试读回执");
    assert_eq!(retry, second);
    assert_eq!(
        store.versions(&first.role_id).unwrap().len(),
        2,
        "重试不再升一版"
    );
}

#[test]
fn project_specific_roles_keep_their_project() {
    let (_dir, store) = open();
    let receipt = store
        .onboard(
            "req-project",
            NewRole {
                project_id: Some("project-a".to_owned()),
                profile: profile("项目助手"),
                reason: "只在这个项目里帮忙".to_owned(),
            },
            1_000,
        )
        .expect("入职");
    let role = store.get(&receipt.role_id).unwrap().unwrap();
    assert_eq!(role.project_id.as_deref(), Some("project-a"));
}

#[test]
fn an_empty_name_is_refused_before_anything_is_written() {
    let (_dir, store) = open();
    let error = store
        .onboard(
            "req-empty",
            NewRole {
                project_id: None,
                profile: profile("  "),
                reason: "招一个人".to_owned(),
            },
            1_000,
        )
        .expect_err("空名字要拒绝");
    assert!(matches!(error, TeamError::Invalid(_)));
    assert!(store.list().unwrap().is_empty());
    assert_eq!(store.receipt("req-empty").unwrap(), None);
}

#[test]
fn a_version_keeps_reference_ids_when_the_referenced_objects_are_gone() {
    let (_dir, store) = open();
    let mut wanted = profile("引用测试");
    wanted.skills = vec!["deleted-skill".to_owned()];
    wanted.knowledge = vec![KnowledgeRef {
        material_id: "deleted-material".to_owned(),
        mode: KnowledgeMode::Look,
    }];
    let receipt = store
        .onboard(
            "req-refs",
            NewRole {
                project_id: None,
                profile: wanted,
                reason: "招一个只用旧技能的人".to_owned(),
            },
            1_000,
        )
        .expect("入职");
    let version = store
        .current_version(&receipt.role_id)
        .unwrap()
        .expect("当前版在");
    assert_eq!(version.profile.skills, vec!["deleted-skill"]);
    assert_eq!(version.profile.knowledge[0].material_id, "deleted-material");
}

#[test]
fn probation_draft_is_not_in_the_roster_and_onboarding_writes_the_first_version() {
    let (_dir, store) = open();
    let receipt = store
        .start_probation(
            "req-probation",
            new_role("小禾", Some("project-a"), "先试岗看看"),
            1_000,
        )
        .expect("先试岗");
    assert_eq!(receipt.action, "probation");
    assert_eq!(receipt.version, 0);

    let role = store.get(&receipt.role_id).unwrap().expect("草稿角色在");
    assert_eq!(role.status, RoleStatus::Probation);
    assert_eq!(role.current_version, 0);
    assert_eq!(role.project_id.as_deref(), Some("project-a"));
    assert!(store.list().unwrap().is_empty(), "草稿不进名册");
    assert!(store.current_version(&receipt.role_id).unwrap().is_none());
    let draft = store.draft(&receipt.role_id).unwrap().expect("草稿快照在");
    assert_eq!(draft.profile.name, "小禾");
    assert_eq!(draft.reason, "先试岗看看");
    assert_eq!(
        store.receipt("req-probation").unwrap(),
        Some(receipt.clone())
    );

    // 同一个请求号重试只生效一次。
    let again = store
        .start_probation(
            "req-probation",
            new_role("小禾", Some("project-a"), "先试岗看看"),
            1_000,
        )
        .expect("重试");
    assert_eq!(again, receipt);
    assert_eq!(store.list().unwrap().len(), 0);

    let onboarded = store
        .onboard_draft("req-onboard-draft", &receipt.role_id, 2_000)
        .expect("入职");
    assert_eq!(onboarded.action, "onboard-draft");
    assert_eq!(onboarded.version, 1);
    let role = store.get(&receipt.role_id).unwrap().expect("角色在");
    assert_eq!(role.status, RoleStatus::Active);
    assert_eq!(role.current_version, 1);
    assert!(store.draft(&receipt.role_id).unwrap().is_none());
    assert_eq!(store.list().unwrap().len(), 1);
    let version = store
        .current_version(&receipt.role_id)
        .unwrap()
        .expect("第 1 版在");
    assert_eq!(version.version, 1);
    assert_eq!(version.change.summary, "入职");
    assert_eq!(version.change.reason, "先试岗看看");
    assert_eq!(version.change.decided_by, DecidedBy::Onboarding);
    assert_eq!(version.profile.name, "小禾");

    let replay = store
        .onboard_draft("req-onboard-draft", &receipt.role_id, 2_000)
        .expect("重试读回同一份");
    assert_eq!(replay, onboarded);
    assert_eq!(store.list().unwrap().len(), 1);
}

#[test]
fn discarding_the_draft_removes_it_and_it_cannot_be_onboarded_afterwards() {
    let (_dir, store) = open();
    let receipt = store
        .start_probation("req-p", new_role("小禾", None, "试岗"), 1_000)
        .expect("先试岗");
    let discarded = store
        .discard_draft("req-discard", &receipt.role_id, 1_500)
        .expect("不要了");
    assert_eq!(discarded.action, "discard-draft");
    assert_eq!(discarded.version, 0);
    assert!(store.list().unwrap().is_empty());
    assert!(store.get(&receipt.role_id).unwrap().is_none());
    assert!(store.draft(&receipt.role_id).unwrap().is_none());
    assert_eq!(store.receipt("req-discard").unwrap(), Some(discarded));

    let error = store
        .onboard_draft("req-onboard-after-discard", &receipt.role_id, 2_000)
        .expect_err("草稿丢了不能再入职");
    assert!(matches!(error, TeamError::NotFound(_)));
}

#[test]
fn a_role_can_be_disabled_and_enabled_but_not_pushed_back_to_probation() {
    let (_dir, store) = open();
    let receipt = onboard(&store, "req-status", "小禾");
    store
        .set_status(&receipt.role_id, RoleStatus::Disabled, 2_000)
        .expect("停用");
    assert_eq!(
        store.get(&receipt.role_id).unwrap().unwrap().status,
        RoleStatus::Disabled
    );
    store
        .set_status(&receipt.role_id, RoleStatus::Active, 2_100)
        .expect("启用");
    assert_eq!(
        store.get(&receipt.role_id).unwrap().unwrap().status,
        RoleStatus::Active
    );
    let error = store
        .set_status(&receipt.role_id, RoleStatus::Probation, 2_200)
        .expect_err("不能改回试岗");
    assert!(matches!(error, TeamError::Invalid(_)));
}

#[test]
fn only_a_probation_draft_can_be_discarded_or_onboarded_from_draft() {
    let (_dir, store) = open();
    let receipt = onboard(&store, "req-active", "小禾");
    let discard = store
        .discard_draft("req-discard-active", &receipt.role_id, 2_000)
        .expect_err("正式角色不能按草稿丢");
    assert!(matches!(discard, TeamError::Invalid(_)));
    let onboard_again = store
        .onboard_draft("req-onboard-active", &receipt.role_id, 2_000)
        .expect_err("正式角色不能按草稿入职");
    assert!(matches!(onboard_again, TeamError::Invalid(_)));
    assert_eq!(store.list().unwrap().len(), 1);
}
#[test]
fn delete_removes_role_versions_and_draft() {
    let (_dir, store) = open();
    let receipt = onboard(&store, "r-delete", "小禾");
    store.delete(&receipt.role_id).expect("删角色");
    assert!(store.get(&receipt.role_id).expect("读角色").is_none());
    assert!(store.versions(&receipt.role_id).expect("读版本").is_empty());
}
