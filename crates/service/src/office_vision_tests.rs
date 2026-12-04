//! office_create 出图后，主模型看不了图时工具结果只给附件 id 和 vision_describe 指路；
//! 拿这个 id 调 vision_describe，能读回同一张 PNG 并返回夹具描述。

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::{Arc, Mutex};

use tools::{Tool, ToolCall, ToolContext, ToolSessionState};

use crate::vision_runtime::{
    DescribeFailure, DescribeImage, DescribeOutcome, Describer, VisionRuntime,
};
use crate::vision_tools::{ScreenPermissionProbe, ScreenPermissionState, VisionTools};

const FIXTURE: &str = "夹具描述：水果表第一页，表头是「名字/数量」，下面一行「苹果/3」。";

struct NoScreenPermission;

impl ScreenPermissionProbe for NoScreenPermission {
    fn check(&self) -> ScreenPermissionState {
        ScreenPermissionState::Denied
    }
}

/// 夹具 describer：只认真 PNG（文件头和 IHDR 宽高），记下附件 id 与字节，回固定描述。
struct PngDescriber {
    seen: Mutex<Vec<(String, Vec<u8>)>>,
}

impl Describer for PngDescriber {
    fn describe<'a>(
        &'a self,
        row: &'a vision::VisionModelRef,
        image: &'a DescribeImage,
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = Result<DescribeOutcome, DescribeFailure>> + Send + 'a>,
    > {
        Box::pin(async move {
            assert!(
                image.bytes.starts_with(b"\x89PNG\r\n\x1a\n"),
                "describer 只该收到真 PNG 字节"
            );
            assert_eq!(&image.bytes[12..16], b"IHDR", "PNG 头里要有 IHDR");
            let width = u32::from_be_bytes(image.bytes[16..20].try_into().unwrap());
            let height = u32::from_be_bytes(image.bytes[20..24].try_into().unwrap());
            assert_eq!((width, height), (15, 15), "出图页的 PNG 尺寸");
            assert_eq!(image.mime.as_deref(), Some("image/png"));
            self.seen
                .lock()
                .expect("夹具 describer 锁被毒化")
                .push((image.attachment_id.clone(), image.bytes.clone()));
            Ok(DescribeOutcome::from_text(
                FIXTURE.to_owned(),
                row.connection.clone(),
                row.model.clone(),
                row.effort_or_default(),
            ))
        })
    }
}

fn call() -> ToolCall {
    ToolCall {
        id: "call-office".to_owned(),
        name: "office_create".to_owned(),
        arguments: serde_json::json!({
            "name": "水果表.xlsx",
            "format": "xlsx",
            "sheets": [{"name": "汇总", "rows": [["名字", "数量"], ["苹果", 3]]}]
        })
        .to_string(),
    }
}

fn context(data_dir: &std::path::Path) -> ToolContext {
    ToolContext::with_session(
        data_dir,
        Arc::new(ToolSessionState::new(data_dir, "session-1")),
    )
    .with_write_scope(Some(data_dir.join("user-work")))
    .with_extra_write_scope(Some(data_dir.join("library/office/task-1")))
}

/// 同时会「转 PDF」和「出图」的假引擎；页数写在脚本里（子进程环境被清空，不能用 env）。
fn fake_engine(dir: &std::path::Path, pages: u32) -> std::path::PathBuf {
    let script = r#"#!/usr/bin/env python3
import sys, json, os
args = sys.argv[1:]
def val(flag):
    return args[args.index(flag) + 1]
if '--operation' in args and val('--operation') == 'render-images':
    scratch = val('--scratch-directory')
    n = PAGES
    pages = [{"width": 150, "height": 150} for _ in range(n)]
    print(json.dumps({"ok": True, "kind": "ready", "documentType": "pdf", "tileMode": 0, "pages": pages}), flush=True)
    for line in sys.stdin:
        line = line.strip()
        if line == 'DONE':
            print(json.dumps({"ok": True, "kind": "done"}), flush=True)
            sys.exit(0)
        parts = line.split()
        if parts and parts[0] == 'P':
            index = int(parts[1]); width = int(parts[3]); height = int(parts[4])
            path = os.path.join(scratch, 'tile-%d.rgba' % index)
            with open(path, 'wb') as handle:
                handle.write(b'\x20' * (width * height * 4))
            print(json.dumps({"ok": True, "kind": "paint", "index": index, "path": path, "width": width, "height": height}), flush=True)
else:
    sys.stdin.buffer.read()
    out = val('--output-path')
    n = PAGES
    pdf = b'%PDF-1.4\n'
    offsets = []
    offsets.append(len(pdf)); pdf += b'1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n'
    offsets.append(len(pdf)); pdf += ('2 0 obj\n<< /Type /Pages /Count %d /Kids [] >>\nendobj\n' % n).encode()
    xref = len(pdf)
    pdf += b'xref\n0 3\n0000000000 65535 f \n'
    for offset in offsets:
        pdf += ('%010d 00000 n \n' % offset).encode()
    pdf += ('trailer\n<< /Size 3 /Root 1 0 R >>\nstartxref\n%d\n%%%%EOF\n' % xref).encode()
    open(out, 'wb').write(pdf)
    print(json.dumps({"ok": True, "missingFonts": []}))
"#;
    let script = script.replace("PAGES", &pages.to_string());
    let path = dir.join("fake-dsoffice");
    std::fs::write(&path, script).unwrap();
    let mut permissions = std::fs::metadata(&path).unwrap().permissions();
    permissions.set_mode(0o755);
    std::fs::set_permissions(&path, permissions).unwrap();
    path
}

fn package_root(data_dir: &std::path::Path, engine: &std::path::Path) -> std::path::PathBuf {
    let package = data_dir.join("pkg");
    let bin = package.join("pack/kit/bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(package.join("pack/fonts")).unwrap();
    std::fs::copy(engine, bin.join("dsoffice")).unwrap();
    package
}

#[tokio::test]
async fn office_create_image_id_round_trips_through_vision_describe() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path();

    // 主模型没有 image 能力（服务按 model_config.supports_images 传 false）；预览包能出图。
    let engine = fake_engine(data_dir, 2);
    let package = package_root(data_dir, &engine);
    let office = office::OfficeCreateTool::new(data_dir, "task-1")
        .with_preview_package(package)
        .with_sees_images(false);
    let created = office.execute(call(), &context(data_dir)).await;
    assert!(!created.is_error, "{created:?}");

    // 工具结果：不谎报看过，带附件 id，指到 vision_describe。
    assert!(created.content.contains("看不了图"), "{}", created.content);
    assert!(!created.content.contains("出图看过"), "{}", created.content);
    assert!(
        created.content.contains("vision_describe"),
        "{}",
        created.content
    );
    let ids: Vec<String> = created.meta.as_ref().expect("meta")["images"]
        .as_array()
        .expect("meta.images")
        .iter()
        .map(|id| id.as_str().unwrap().to_owned())
        .collect();
    assert_eq!(ids.len(), 2, "两页两附件");
    for id in &ids {
        assert!(
            created.content.contains(id),
            "回执要带附件 id：{}",
            created.content
        );
        let stored = tools::attachments::read(data_dir, id).expect("附件能读到");
        assert_eq!(stored.mime.as_deref(), Some("image/png"));
        let bytes = std::fs::read(&stored.path).expect("附件副本能读");
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"), "附件是 PNG");
    }

    // step.rs 会按 meta.images 把每页图挂进 tool/result；这里按同一形状构造请求副本，
    // 再走 step 用的同一个投影函数：主模型看不了图，发出去就没有 Image 块，
    // 换成带附件 id 的省略行，不悄悄丢。
    let mut tool_message = model::Message::tool_result("call-office", &created.content, false);
    for id in &ids {
        let stored = tools::attachments::read(data_dir, id).expect("附件能读到");
        tool_message.content.push(model::ContentBlock::Image {
            attachment_id: stored.id.clone(),
            name: stored.name.clone(),
            bytes: stored.bytes as u64,
            mime: stored.mime.clone(),
            path: Some(stored.path.display().to_string()),
            sent_as: None,
        });
    }
    let attached = tool_message
        .content
        .iter()
        .filter(|block| matches!(block, model::ContentBlock::Image { .. }))
        .count();
    assert_eq!(attached, ids.len(), "会话里的工具结果挂了每页图");
    let projected =
        model::project_images(std::slice::from_ref(&tool_message), false, &BTreeMap::new());
    assert!(
        !projected[0]
            .content
            .iter()
            .any(|block| matches!(block, model::ContentBlock::Image { .. })),
        "主模型看不了图时，工具结果发出去不带 Image 块"
    );
    let omitted: String = projected[0]
        .content
        .iter()
        .filter_map(|block| match block {
            model::ContentBlock::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .filter(|text| text.contains("image omitted"))
        .collect::<Vec<_>>()
        .join("\n");
    for id in &ids {
        assert!(omitted.contains(id), "省略行要带附件 id：{omitted}");
    }

    // 看图链：settings 里填一个后端，describer 用夹具（固定描述 + 校验收到的 PNG）。
    let mut settings = crate::settings::Settings::default();
    settings.vision.models = vec![vision::VisionModelRef {
        connection: "fixture".to_owned(),
        model: "fixture-describer".to_owned(),
        ..Default::default()
    }];
    crate::settings::save(data_dir, &settings).unwrap();

    let describer = Arc::new(PngDescriber {
        seen: Mutex::new(Vec::new()),
    });
    let runtime = Arc::new(VisionRuntime::with_describer(
        data_dir.to_path_buf(),
        None,
        describer.clone(),
    ));
    let vision = VisionTools::new(
        data_dir.to_path_buf(),
        runtime,
        Arc::new(NoScreenPermission),
    );
    let describe = vision
        .writable()
        .into_iter()
        .find(|tool| tool.name() == "vision_describe")
        .expect("写任务工具表里有 vision_describe");
    let result = describe
        .execute(
            ToolCall {
                id: "call-vision".to_owned(),
                name: "vision_describe".to_owned(),
                arguments: serde_json::json!({"attachment_id": ids[0]}).to_string(),
            },
            &context(data_dir),
        )
        .await;
    assert!(!result.is_error, "{result:?}");
    assert_eq!(result.content, FIXTURE, "返回的是夹具描述");
    assert_eq!(
        result.meta.as_ref().expect("meta")["attachmentId"],
        ids[0].as_str()
    );

    let seen = describer.seen.lock().expect("夹具 describer 锁被毒化");
    assert_eq!(seen.len(), 1, "夹具 describer 被调了一次");
    assert_eq!(seen[0].0, ids[0], "describer 拿到的是回执里那个 id");
    let stored = tools::attachments::read(data_dir, &ids[0]).expect("附件能读到");
    assert_eq!(
        seen[0].1,
        std::fs::read(&stored.path).expect("附件副本能读"),
        "describer 读到的是 office_create 存的那张 PNG"
    );
}
