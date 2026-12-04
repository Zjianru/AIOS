//! T077.2：旧会话固定块变化时，下一轮请求末尾补程序消息；内容不变不重复补。

use crate::common::{
    FINAL_TEXT_SSE, SequenceResponder, isolated_config, model_config, sse, test_credential,
};
use agent::{Agent, Delivery, Deps, MemoryContext};
use model::UserMessage;
use session::SessionStore;
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer};

#[tokio::test]
async fn old_session_gets_changed_fixed_block_at_tail_then_stays() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            sse(FINAL_TEXT_SSE.to_owned()),
            sse(FINAL_TEXT_SSE.to_owned()),
            sse(FINAL_TEXT_SSE.to_owned()),
        ]))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data.path(), project.path()).unwrap();
    let id = store.id().clone();
    drop(store);
    let deps = || Deps {
        model: model::DeepSeek::with_catalog_resolution(
            model_config(&server.uri()),
            test_credential(),
        )
        .unwrap(),
        tools: tools::ToolSet::builtin(),
        store: SessionStore::open(data.path(), &id).unwrap(),
    };
    let first = Agent::create(isolated_config(data.path()), deps())
        .await
        .unwrap();
    first
        .send(UserMessage::text("第一句"), Delivery::FollowUp)
        .await
        .unwrap();
    first.idle().await;
    drop(first);

    let mut config = isolated_config(data.path());
    config.fixed_block = Some(agent::FixedBlock {
        text: "页面清单甲：现在、Kind、工作".to_owned(),
        now_message: false,
    });
    let second = Agent::resume(id.clone(), config, deps()).await.unwrap();
    second
        .send(UserMessage::text("第二句"), Delivery::FollowUp)
        .await
        .unwrap();
    second.idle().await;
    drop(second);

    let mut config = isolated_config(data.path());
    config.fixed_block = Some(agent::FixedBlock {
        text: "页面清单乙：现在、Kind、工作、监控".to_owned(),
        now_message: false,
    });
    let third = Agent::resume(id.clone(), config, deps()).await.unwrap();
    third
        .send(UserMessage::text("第三句"), Delivery::FollowUp)
        .await
        .unwrap();
    third.idle().await;

    let requests = server.received_requests().await.unwrap();
    let bodies: Vec<String> = requests
        .iter()
        .map(|request| String::from_utf8(request.body.clone()).unwrap())
        .collect();
    let second_body = &bodies[1];
    assert!(
        second_body.contains("页面清单甲"),
        "旧会话下一轮要看到新固定块"
    );
    assert_eq!(second_body.matches("页面清单甲").count(), 1, "只补一次");
    assert!(
        second_body.contains("AIOS 固定块"),
        "固定块标题要通用，不写死页面"
    );
    assert!(!second_body.contains("AIOS 页面清单（固定块"));
    let third_body = &bodies[2];
    assert!(third_body.contains("页面清单乙"), "内容再变要补新版本");
    assert!(
        third_body.find("页面清单乙") > third_body.find("页面清单甲"),
        "新固定块在末尾"
    );
}

#[tokio::test]
async fn old_session_gets_a_new_bundled_skill_directory_at_tail() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            sse(FINAL_TEXT_SSE.to_owned()),
            sse(FINAL_TEXT_SSE.to_owned()),
        ]))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data.path(), project.path()).unwrap();
    let id = store.id().clone();
    drop(store);
    let deps = || Deps {
        model: model::DeepSeek::with_catalog_resolution(
            model_config(&server.uri()),
            test_credential(),
        )
        .unwrap(),
        tools: tools::ToolSet::builtin(),
        store: SessionStore::open(data.path(), &id).unwrap(),
    };
    let first = Agent::create(isolated_config(data.path()), deps())
        .await
        .unwrap();
    first
        .send(UserMessage::text("第一句"), Delivery::FollowUp)
        .await
        .unwrap();
    first.idle().await;
    drop(first);

    let skill = tools::BundledSkill {
        name: "new-guide",
        raw: "---\nname: new-guide\ndescription: 新说明书\n---\n\n说明正文。\n",
        requires: None,
        tools: &["read"],
        read_only: false,
        unavailable_hint: "",
        plugin: None,
    };
    let mut config = isolated_config(data.path());
    config.bundled_skills = vec![skill];
    let second = Agent::resume(id.clone(), config, deps()).await.unwrap();
    second
        .send(UserMessage::text("第二句"), Delivery::FollowUp)
        .await
        .unwrap();
    second.idle().await;

    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8(requests[1].body.clone()).unwrap();
    assert!(
        body.contains("new-guide"),
        "新进 skill 目录要在下一轮请求末尾"
    );
}

#[tokio::test]
async fn now_message_follows_this_turns_user_message_in_the_model_request() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![sse(FINAL_TEXT_SSE.to_owned())]))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data.path(), project.path()).unwrap();
    let id = store.id().clone();
    drop(store);
    let mut config = isolated_config(data.path());
    config.fixed_block = Some(agent::FixedBlock {
        text: "页面清单甲".to_owned(),
        now_message: true,
    });
    let agent = Agent::create(
        config,
        Deps {
            model: model::DeepSeek::with_catalog_resolution(
                model_config(&server.uri()),
                test_credential(),
            )
            .unwrap(),
            tools: tools::ToolSet::builtin(),
            store: SessionStore::open(data.path(), &id).unwrap(),
        },
    )
    .await
    .unwrap();
    agent
        .send(UserMessage::text("第一句"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;

    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8(requests[0].body.clone()).unwrap();
    let user_at = body.find("第一句").expect("请求里要有用户消息");
    let now_at = body.find("现在：").expect("请求里要有本轮的现在");
    assert!(now_at > user_at, "现在要在用户消息之后：{body}");
    assert_eq!(body.matches("现在：").count(), 1, "一轮只补一次");
    let year = chrono::Local::now().format("%Y").to_string();
    assert!(body[now_at..].contains(&year), "现在是当轮时间：{body}");
}

#[tokio::test]
async fn first_round_only_user_words_are_outside_system_reminder() {
    use std::sync::Arc;
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![sse(FINAL_TEXT_SSE.to_owned())]))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data.path(), project.path()).unwrap();
    let id = store.id().clone();
    drop(store);
    let deps = || Deps {
        model: model::DeepSeek::with_catalog_resolution(
            model_config(&server.uri()),
            test_credential(),
        )
        .unwrap(),
        tools: tools::ToolSet::builtin(),
        store: SessionStore::open(data.path(), &id).unwrap(),
    };
    let mut config = isolated_config(data.path());
    config.fixed_block = Some(agent::FixedBlock {
        text: "固定块正文".to_owned(),
        now_message: true,
    });
    config.dynamic_block = Some(Arc::new(|| {
        Some(agent::DynamicBlock {
            title: "项目清单".to_owned(),
            kind: "projects".to_owned(),
            text: "项目清单正文".to_owned(),
        })
    }));
    config.memory_context = Some(Arc::new(|| {
        Ok(Some(MemoryContext {
            identity: "first-turn-memory".to_owned(),
            text: "记忆正文".to_owned(),
            ids: Vec::new(),
        }))
    }));
    let agent = Agent::create(config, deps()).await.unwrap();
    agent
        .send(UserMessage::text("建个项目：框外原话"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    let requests = server.received_requests().await.unwrap();
    let body = String::from_utf8(requests[0].body.clone()).unwrap();
    let pos = body.find("建个项目：框外原话").expect("用户原话在请求里");
    let before = &body[..pos];
    assert!(
        before.contains("</system-reminder>"),
        "前面有固定块/项目清单的框：{body}"
    );
    assert!(
        before.rfind("</system-reminder>").unwrap() > before.rfind("<system-reminder>").unwrap(),
        "用户原话前一块框已经闭合：{body}"
    );
    let after = &body[pos..];
    let next_open = after
        .find("<system-reminder>")
        .expect("用户原话后还有「现在」框");
    assert!(
        !after[..next_open].contains("</system-reminder>"),
        "用户原话和下一块之间不能有框结束符：{after}"
    );
    let memory_at = body.find("记忆正文").expect("记忆也要进第一轮请求");
    let memory_open = body[..memory_at]
        .rfind("<system-reminder>")
        .expect("记忆在框内");
    let memory_close = body[memory_at..]
        .find("</system-reminder>")
        .map(|offset| memory_at + offset)
        .expect("记忆框闭合");
    assert!(
        !body[memory_open..memory_at].contains("</system-reminder>"),
        "记忆必须在同一个框内：{body}"
    );
    assert!(memory_close > memory_at, "{body}");
}

#[tokio::test]
async fn dynamic_block_appends_only_when_its_text_changes() {
    use std::sync::{Arc, Mutex};
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(SequenceResponder::new(vec![
            sse(FINAL_TEXT_SSE.to_owned()),
            sse(FINAL_TEXT_SSE.to_owned()),
        ]))
        .mount(&server)
        .await;
    let data = tempfile::tempdir().unwrap();
    let project = tempfile::tempdir().unwrap();
    let store = SessionStore::create(data.path(), project.path()).unwrap();
    let id = store.id().clone();
    drop(store);
    let text = Arc::new(Mutex::new("项目清单甲".to_owned()));
    let source = Arc::clone(&text);
    let deps = || Deps {
        model: model::DeepSeek::with_catalog_resolution(
            model_config(&server.uri()),
            test_credential(),
        )
        .unwrap(),
        tools: tools::ToolSet::builtin(),
        store: SessionStore::open(data.path(), &id).unwrap(),
    };
    let mut config = isolated_config(data.path());
    config.dynamic_block = Some(Arc::new(move || {
        Some(agent::DynamicBlock {
            title: "AIOS 项目清单（内容有变化时只补这一条；不是新任务）：".to_owned(),
            kind: "projects".to_owned(),
            text: source.lock().unwrap().clone(),
        })
    }));
    let agent = Agent::create(config, deps()).await.unwrap();
    agent
        .send(UserMessage::text("第一句"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    *text.lock().unwrap() = "项目清单乙".to_owned();
    agent
        .send(UserMessage::text("第二句"), Delivery::FollowUp)
        .await
        .unwrap();
    agent.idle().await;
    let requests = server.received_requests().await.unwrap();
    let bodies: Vec<String> = requests
        .iter()
        .map(|request| String::from_utf8(request.body.clone()).unwrap())
        .collect();
    assert!(bodies[0].contains("项目清单甲"));
    assert!(!bodies[0].contains("项目清单乙"));
    assert!(bodies[1].contains("项目清单甲"));
    assert!(bodies[1].contains("项目清单乙"));
    assert!(
        bodies[1].find("项目清单乙") > bodies[1].find("项目清单甲"),
        "变化后的固定块要补在末尾"
    );
}
