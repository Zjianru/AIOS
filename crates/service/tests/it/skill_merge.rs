//! 合并冲突确认卡：Kind 回填、卡上事实、确认后一次落盘。

use std::fs;
use std::path::Path;
use std::sync::Arc;

use serde_json::json;
use service::{ActionEnv, ActionKind, ActionRegistry, RootHost};

use crate::common;
use skillstore::{
    ChangeFrom, ChangeInput, ImportChoice, ImportDraft, ImportSelection, LocalRoot, Place,
    SkillStore, SourceKind, SourceSpec,
};

fn write(path: &Path, bytes: &str) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, bytes).unwrap();
}

/// 造一个待决定的合并冲突：本地原件 v1、个人复制版改两处、导入的 v2 也改两处。
fn pending_conflict(data: &Path) -> (SkillStore, i64) {
    let skills = data.join("skills");
    write(&skills.join("foo/SKILL.md"), "a\n");
    write(&skills.join("foo/tool.sh"), "one\n");
    let store = SkillStore::open(data).unwrap();
    store
        .register_local_origins(&[LocalRoot::new(skills, true)], 1_000)
        .unwrap();
    let copy = store.create_copy("foo", Place::Personal, 1_100).unwrap();
    write(&copy.content_path.join("SKILL.md"), "b\n");
    write(&copy.content_path.join("tool.sh"), "mine\n");
    store
        .record_change(
            &copy.id,
            ChangeInput {
                what: "两处都改了".to_owned(),
                why: "测试".to_owned(),
                from: ChangeFrom::UserSaid,
                reference: None,
            },
            1_200,
        )
        .unwrap();

    let package = data.join("package");
    write(&package.join("foo/SKILL.md"), "c\n");
    write(&package.join("foo/tool.sh"), "new\n");
    let preview = store
        .start_import(
            SourceSpec {
                kind: SourceKind::Local,
                repo: None,
                path: None,
                git_ref: None,
                commit: None,
                license: None,
            },
            &package,
            1_300,
        )
        .unwrap();
    let skill_id = preview.skills[0].id;
    store
        .save_import_draft(
            preview.id,
            skill_id,
            ImportDraft {
                name: Some("foo".to_owned()),
                when_text: Some("测试合并".to_owned()),
                json: "{}".to_owned(),
            },
            1_400,
        )
        .unwrap();
    let installed = store
        .install_import(
            preview.id,
            &[ImportSelection {
                skill_id,
                choice: ImportChoice::NewVersion,
                final_name: None,
            }],
            1_500,
        )
        .unwrap();
    let pending = installed[0].pending_upstream_id.unwrap();
    store
        .decide_upstream(
            pending,
            skillstore::UpstreamPlace::Personal,
            skillstore::UpstreamChoice::UpdateKeep,
            1_600,
        )
        .unwrap();
    assert!(matches!(
        store.apply_upstream(pending, 1_700).unwrap(),
        skillstore::UpstreamApply::NeedsMerge(_)
    ));
    (store, pending)
}

fn registry(data: &Path) -> ActionRegistry {
    ActionRegistry::settings(data.to_path_buf(), Some(data.join("identity.txt")))
}

fn env(data: &Path) -> ActionEnv<'_> {
    ActionEnv {
        data_dir: data,
        identity: None,
        events: &[],
        conversation: None,
    }
}

async fn open_host(data: &Path, actions: Arc<ActionRegistry>) -> RootHost {
    let mut options = common::options(data);
    options.actions = actions;
    common::open(options).await
}

#[tokio::test]
async fn merge_card_describes_and_writes_after_confirm() {
    let data = tempfile::tempdir().unwrap();
    let (store, pending) = pending_conflict(data.path());
    let actions = Arc::new(registry(data.path()));
    let action = actions.get("skill_merge_resolve").unwrap().clone();
    let host = open_host(data.path(), actions).await;

    let raw = json!({
        "upstreamId": pending,
        "what": "按用户看过的冲突合并",
        "resolutions": [
            {"place": "personal", "path": "SKILL.md", "choice": "hunks",
             "hunks": [{"choice": "ours"}]},
            {"place": "personal", "path": "tool.sh", "choice": "theirs"}
        ]
    });
    let details = action.details(&raw).unwrap();
    let facts = action.describe(&details, &env(data.path())).unwrap();
    assert!(
        facts
            .iter()
            .any(|fact| fact.name.contains("SKILL.md") && fact.value.contains("区间")),
        "卡上要写冲突文件和回填方式: {facts:?}"
    );
    assert!(facts.iter().any(|fact| fact.name == "不冲突的文件"));

    let outcome = ActionKind::act(action.as_ref(), &details, &host)
        .await
        .unwrap();
    assert!(outcome.summary.contains("合并完成"), "{}", outcome.summary);
    let copy = store.copy("personal:foo").unwrap().unwrap();
    assert_eq!(copy.version, 3);
    assert_eq!(copy.base_origin_version, 2);
    assert_eq!(
        fs::read_to_string(copy.content_path.join("SKILL.md")).unwrap(),
        "b\n"
    );
    assert_eq!(
        fs::read_to_string(copy.content_path.join("tool.sh")).unwrap(),
        "new\n"
    );
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 2);
    assert!(store.pending_upstream("foo").unwrap().is_none());
}

#[tokio::test]
async fn partial_merge_card_is_refused_before_any_write() {
    let data = tempfile::tempdir().unwrap();
    let (store, pending) = pending_conflict(data.path());
    let actions = Arc::new(registry(data.path()));
    let action = actions.get("skill_merge_resolve").unwrap().clone();

    let details = action
        .details(&json!({
            "upstreamId": pending,
            "what": "只回填一处",
            "resolutions": [
                {"place": "personal", "path": "SKILL.md", "choice": "ours"}
            ]
        }))
        .unwrap();
    let error = action.describe(&details, &env(data.path())).unwrap_err();
    assert!(error.contains("还没回填"), "{error}");
    assert_eq!(store.copy("personal:foo").unwrap().unwrap().version, 2);
    assert_eq!(store.origin("foo").unwrap().unwrap().version, 1);
    assert!(store.pending_upstream("foo").unwrap().is_some());
}
