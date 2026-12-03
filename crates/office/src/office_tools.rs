//! Office 插件的两个工具：office_read（Kind/ThinAgent 读）与 office_create（ThinAgent 新建 xlsx）。
//!
//! 工具只做参数解析、路径规则与结果形状；真正的解析/生成在 crate 其它模块。

use std::sync::LazyLock;

use serde_json::{Value, json};
use tools::{
    PluginId, Tool, ToolCall, ToolContext, ToolFailure, ToolFuture, ToolResult, resolve_read_path,
};

use crate::{CellInput, OfficeFormat, SheetPlan, WorkbookPlan, create_xlsx, read_window};

static READ_PARAMETERS: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "type": "object",
        "properties": {
            "path": { "type": "string", "description": "Office 文件路径（绝对路径；相对路径按会话工作目录）" },
            "offset": { "type": "integer", "minimum": 0, "description": "从第几个单元开始再读（默认 0）" },
            "limit": { "type": "integer", "minimum": 1, "description": "这次最多读多少个单元（默认 300）" }
        },
        "required": ["path"],
        "additionalProperties": false
    })
});

static CREATE_PARAMETERS: LazyLock<Value> = LazyLock::new(|| {
    json!({
        "type": "object",
        "properties": {
            "name": { "type": "string", "description": "要写的 .xlsx 文件名（单个文件名，不能带目录）" },
            "format": { "type": "string", "enum": ["xlsx"], "description": "第一刀只支持 xlsx" },
            "sheets": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "name": { "type": "string" },
                        "rows": {
                            "type": "array",
                            "items": {
                                "type": "array",
                                "items": {
                                    "anyOf": [
                                        { "type": "string" },
                                        { "type": "number" },
                                        { "type": "boolean" },
                                        { "type": "null" }
                                    ]
                                }
                            }
                        }
                    },
                    "required": ["name", "rows"],
                    "additionalProperties": false
                }
            }
        },
        "required": ["name", "sheets"],
        "additionalProperties": false
    })
});

pub struct OfficeReadTool;

impl Tool for OfficeReadTool {
    fn name(&self) -> &str {
        "office_read"
    }

    fn description(&self) -> &str {
        "读 xlsx/docx/pptx 的结构与文字（xlsx: sheet/单元格/公式；docx: 段落号/表格；pptx: slide/shape 锚点）。只给结构与文字，不承诺版式；超出窗口用 offset/limit 再读。"
    }

    fn parameters(&self) -> &Value {
        &READ_PARAMETERS
    }

    fn plugin(&self) -> Option<PluginId> {
        Some(PluginId::Office)
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let args: Value = match serde_json::from_str(&call.arguments) {
                Ok(value) => value,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain(format!("参数不是合法 JSON：{error}")),
                    );
                }
            };
            let Some(path) = args.get("path").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("缺少 path"));
            };
            let offset = args.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = args
                .get("limit")
                .and_then(Value::as_u64)
                .unwrap_or(crate::DEFAULT_WINDOW as u64) as usize;
            let resolved = match resolve_read_path(context, path) {
                Ok(path) => path,
                Err(error) => return ToolResult::error(call.id, error),
            };
            if OfficeFormat::from_path(&resolved).is_none() {
                return ToolResult::error(
                    call.id,
                    ToolFailure::coded(
                        "OFFICE_UNSUPPORTED",
                        format!("不支持的 Office 格式：{}", resolved.display()),
                    ),
                );
            }
            match read_window(&resolved, offset, limit) {
                Ok(document) => ToolResult::success(
                    call.id,
                    serde_json::to_string(&document).unwrap_or_else(|_| "{}".to_owned()),
                ),
                Err(error) => ToolResult::error(
                    call.id,
                    ToolFailure::coded("OFFICE_READ", error.to_string()),
                ),
            }
        })
    }
}

/// 出图走 kit 默认：dpi 144、最多 100 张（spec:49）。
const RENDER_DPI: u32 = 144;
const RENDER_MAX_PAGES: usize = 100;

type Verifier = std::sync::Arc<dyn Fn(&[u8]) -> Result<usize, String> + Send + Sync>;

pub struct OfficeCreateTool {
    data_dir: std::path::PathBuf,
    task_id: String,
    /// 装好的 office-preview 版本目录；None = 没装包，不出图。
    package_root: Option<std::path::PathBuf>,
    /// 预览转换缓存（插件数据目录下）；和 .3 的 office_preview 共用同一份。
    cache_dir: std::path::PathBuf,
    /// 主模型能不能直接看图；不能就走 D134 那条路，不谎报「看过」。
    sees_images: bool,
    /// 读回核对；测试可替换。默认 verify_xlsx。
    verifier: Verifier,
}

impl OfficeCreateTool {
    /// 写任务专用：目标固定在 <data_dir>/library/office/<taskId>/，不接受任意路径。
    pub fn new(data_dir: impl Into<std::path::PathBuf>, task_id: impl Into<String>) -> Self {
        let data_dir = data_dir.into();
        let cache_dir = data_dir.join("office-preview").join("cache");
        Self {
            data_dir,
            task_id: task_id.into(),
            package_root: None,
            cache_dir,
            sees_images: false,
            verifier: std::sync::Arc::new(|bytes| {
                crate::verify_xlsx(bytes)
                    .map(|document| document.sheet_names.len())
                    .map_err(|error| error.to_string())
            }),
        }
    }

    /// 装配：装了预览插件包就带上包根；没装就不用调，照旧「未做视觉自检」。
    pub fn with_preview_package(mut self, package_root: impl Into<std::path::PathBuf>) -> Self {
        self.package_root = Some(package_root.into());
        self
    }

    /// 装配：主模型能不能看图（服务从模型配置读；D134 的分叉用）。
    pub fn with_sees_images(mut self, sees_images: bool) -> Self {
        self.sees_images = sees_images;
        self
    }

    #[cfg(test)]
    fn with_verifier(mut self, verifier: Verifier) -> Self {
        self.verifier = verifier;
        self
    }

    fn library_dir(&self) -> std::path::PathBuf {
        self.data_dir
            .join("library")
            .join("office")
            .join(&self.task_id)
    }

    /// 把刚写的 xlsx 转成 PDF 再出每页 PNG，存成附件；返回出了几张和附件 id。
    ///
    /// 用 .2a 的同一个 Converter（同一份包/字体/队列）；出图张数 = min(PDF 页数, 100)。
    /// 出图失败不改生成结果：文件留着，回执照实写出图没成。
    fn render_preview(&self, xlsx: &[u8]) -> Result<Vec<String>, String> {
        let package_root = self
            .package_root
            .as_ref()
            .ok_or_else(|| "没装预览插件包".to_owned())?;
        let converter =
            crate::Converter::new(crate::ConverterConfig::new(package_root, &self.cache_dir));
        let pdf = match converter.convert("xlsx", xlsx) {
            crate::ConvertOutcome::Ready {
                pdf_path, pages, ..
            } => (pdf_path, pages),
            other => {
                return Err(format!(
                    "{}：{}",
                    other.message(),
                    other.reason().unwrap_or("没转成 PDF")
                ));
            }
        };
        let parent = self.data_dir.join("tasks").join(&self.task_id).join("tmp");
        std::fs::create_dir_all(&parent).map_err(|error| format!("建出图临时目录失败：{error}"))?;
        let scratch = tempfile::Builder::new()
            .prefix("office-render-")
            .tempdir_in(&parent)
            .map_err(|error| format!("建出图临时目录失败：{error}"))?;
        let rendered =
            match converter.render_images(&pdf.0, scratch.path(), RENDER_MAX_PAGES, RENDER_DPI) {
                crate::RenderOutcome::Rendered(rendered) => rendered,
                crate::RenderOutcome::Failed { reason } => return Err(reason),
            };
        if rendered.pdf_pages > 0 && rendered.image_paths.is_empty() {
            return Err("PDF 有页但一张图也没出".to_owned());
        }
        let mut ids = Vec::with_capacity(rendered.image_paths.len());
        for path in &rendered.image_paths {
            let bytes = std::fs::read(path).map_err(|error| format!("读出的 PNG 失败：{error}"))?;
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| "出的 PNG 没有文件名".to_owned())?;
            let stored = tools::attachments::store(&self.data_dir, name, &bytes)
                .map_err(|error| format!("存图片附件失败：{error}"))?;
            ids.push(stored.id);
        }
        Ok(ids)
    }
}

impl Tool for OfficeCreateTool {
    fn name(&self) -> &str {
        "office_create"
    }

    fn writes(&self) -> bool {
        true
    }

    fn description(&self) -> &str {
        "新建 xlsx（第一刀只支持 xlsx；写任务里使用）。文件写到 AIOS 的 library/office/<taskId>/，生成后程序读回校验；装了预览插件包还会出每页图给模型看（回执写「出图看过 N 页」），没装写「未做视觉自检」。docx/pptx 不生成。"
    }

    fn parameters(&self) -> &Value {
        &CREATE_PARAMETERS
    }

    fn plugin(&self) -> Option<PluginId> {
        Some(PluginId::Office)
    }

    fn execute<'a>(
        &'a self,
        call: ToolCall,
        context: &'a ToolContext,
    ) -> ToolFuture<'a, ToolResult> {
        Box::pin(async move {
            let args: Value = match serde_json::from_str(&call.arguments) {
                Ok(value) => value,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::plain(format!("参数不是合法 JSON：{error}")),
                    );
                }
            };
            if args
                .get("format")
                .and_then(Value::as_str)
                .is_some_and(|format| format != "xlsx")
            {
                return ToolResult::error(
                    call.id,
                    ToolFailure::coded(
                        "OFFICE_ONLY_XLSX",
                        "本版只支持新建 xlsx；docx/pptx 生成不在第一刀".to_owned(),
                    ),
                );
            }
            let Some(name) = args.get("name").and_then(Value::as_str) else {
                return ToolResult::error(call.id, ToolFailure::plain("缺少 name"));
            };
            let name = name.trim();
            if name.is_empty()
                || name.contains('/')
                || name.contains('\\')
                || name == "."
                || name == ".."
                || !name.to_ascii_lowercase().ends_with(".xlsx")
            {
                return ToolResult::error(
                    call.id,
                    ToolFailure::coded(
                        "OFFICE_NAME",
                        "name 只能是单个 .xlsx 文件名（不能带目录）".to_owned(),
                    ),
                );
            }
            let Some(sheets) = args.get("sheets").and_then(Value::as_array) else {
                return ToolResult::error(call.id, ToolFailure::plain("缺少 sheets"));
            };
            let plan = match workbook_plan(sheets) {
                Ok(plan) => plan,
                Err(message) => {
                    return ToolResult::error(call.id, ToolFailure::plain(message));
                }
            };
            let target = self.library_dir().join(name);
            if let Err(error) = tools::check_write(context, &target) {
                return ToolResult::error(call.id, error);
            }
            if let Some(parent) = target.parent()
                && let Err(error) = std::fs::create_dir_all(parent)
            {
                return ToolResult::error(
                    call.id,
                    ToolFailure::coded("OFFICE_WRITE", format!("建目录失败：{error}")),
                );
            }
            let bytes = match create_xlsx(&plan) {
                Ok(bytes) => bytes,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::coded("OFFICE_CREATE", error.to_string()),
                    );
                }
            };
            // verifier 只读生成的字节：先核对再落盘，核对没过就不写，同名旧文件保持原样。
            let readback = match (self.verifier)(&bytes) {
                Ok(sheet_names) => sheet_names,
                Err(error) => {
                    return ToolResult::error(
                        call.id,
                        ToolFailure::coded("OFFICE_VERIFY", format!("核对没过，没留文件：{error}")),
                    );
                }
            };
            if let Err(error) = std::fs::write(&target, &bytes) {
                return ToolResult::error(
                    call.id,
                    ToolFailure::coded("OFFICE_WRITE", format!("写文件失败：{error}")),
                );
            }
            let sheet_count = plan.sheets.len();
            let path_text = target.display().to_string();
            let mut receipt =
                format!("已生成 {path_text}（{sheet_count} 个工作表，读回 {readback} 个）");
            let mut meta = json!({ "diffs": [{ "path": path_text }], "visualViewed": false });
            if self.package_root.is_some() {
                match self.render_preview(&bytes) {
                    Ok(ids) => {
                        // 图片作为工具结果给 ThinAgent（meta.images → 模型层图片块）；
                        // 模型看不了图时不谎报「看过」，照 D134 的路子给附件 id。
                        meta["images"] = json!(ids);
                        meta["imageAttachments"] = json!(ids);
                        // 结果卡/交付记录按这两个字段说话，不解析回执正文。
                        meta["visualPages"] = json!(ids.len());
                        meta["visualViewed"] = json!(self.sees_images);
                        if self.sees_images {
                            receipt.push_str(&format!(" · 出图看过 {} 页", ids.len()));
                        } else {
                            receipt.push_str(&format!(
                                " · 出图 {} 页，但当前模型看不了图（未做视觉自检）；图在附件里（{}），用 vision_describe 看",
                                ids.len(),
                                ids.join(", ")
                            ));
                        }
                    }
                    Err(reason) => {
                        receipt.push_str(&format!(" · 出图没成：{reason}（未做视觉自检）"));
                    }
                }
            } else {
                receipt.push_str(" · 未做视觉自检");
            }
            ToolResult::success_with_meta(call.id, receipt, meta)
        })
    }
}

fn workbook_plan(sheets: &[Value]) -> Result<WorkbookPlan, String> {
    let mut plans = Vec::new();
    for sheet in sheets {
        let name = sheet
            .get("name")
            .and_then(Value::as_str)
            .ok_or_else(|| "sheet 缺少 name".to_owned())?;
        let rows = sheet
            .get("rows")
            .and_then(Value::as_array)
            .ok_or_else(|| format!("sheet {name} 缺少 rows"))?;
        let mut plan_rows = Vec::new();
        for row in rows {
            let cells = row
                .as_array()
                .ok_or_else(|| format!("sheet {name} 的 rows 必须是数组"))?;
            let mut plan_cells = Vec::new();
            for cell in cells {
                plan_cells.push(cell_input(cell));
            }
            plan_rows.push(plan_cells);
        }
        plans.push(SheetPlan {
            name: name.to_owned(),
            rows: plan_rows,
        });
    }
    Ok(WorkbookPlan::new(plans))
}

fn cell_input(value: &Value) -> Option<CellInput> {
    match value {
        Value::Null => None,
        Value::String(value) => Some(CellInput::Text {
            value: value.clone(),
        }),
        Value::Number(value) => value.as_f64().map(|value| CellInput::Number { value }),
        Value::Bool(value) => Some(CellInput::Bool { value: *value }),
        _ => Some(CellInput::Text {
            value: value.to_string(),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use tools::{Tool, ToolCall, ToolContext, ToolSessionState};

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
    async fn failed_readback_leaves_an_existing_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let target = data_dir.join("library/office/task-1/水果表.xlsx");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"old bytes").unwrap();
        let tool = OfficeCreateTool::new(data_dir, "task-1")
            .with_verifier(Arc::new(|_| Err("读回坏了".to_owned())));
        let result = tool.execute(call(), &context(data_dir)).await;
        assert!(result.is_error, "{result:?}");
        assert!(
            result.content.contains("核对没过，没留文件：读回坏了"),
            "{}",
            result.content
        );
        assert_eq!(
            std::fs::read(&target).unwrap(),
            b"old bytes",
            "核对没过不能覆盖同名旧文件"
        );
    }

    #[tokio::test]
    async fn failed_readback_creates_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let tool = OfficeCreateTool::new(data_dir, "task-1")
            .with_verifier(Arc::new(|_| Err("读回坏了".to_owned())));
        let result = tool.execute(call(), &context(data_dir)).await;
        assert!(result.is_error, "{result:?}");
        assert!(
            !data_dir.join("library/office/task-1/水果表.xlsx").exists(),
            "核对没过不能写文件"
        );
    }

    #[tokio::test]
    async fn no_package_keeps_the_old_not_visually_checked_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let tool = OfficeCreateTool::new(data_dir, "task-1");
        let result = tool.execute(call(), &context(data_dir)).await;
        assert!(!result.is_error, "{result:?}");
        assert!(
            result.content.contains("未做视觉自检"),
            "{}",
            result.content
        );
        assert!(!result.content.contains("出图看过"), "{}", result.content);
        let meta = result.meta.unwrap();
        assert!(meta.get("images").is_none());
        assert_eq!(meta["visualViewed"], false, "没出图就不算看过");
    }

    #[tokio::test]
    async fn package_renders_each_page_and_puts_images_in_the_tool_result() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let engine = fake_engine(dir.path(), 3);
        let package = package_root(data_dir, &engine);
        let tool = OfficeCreateTool::new(data_dir, "task-1")
            .with_preview_package(package)
            .with_sees_images(true);
        let result = tool.execute(call(), &context(data_dir)).await;
        assert!(!result.is_error, "{result:?}");
        assert!(
            result.content.contains("出图看过 3 页"),
            "{}",
            result.content
        );
        let meta = result.meta.unwrap();
        let images = meta["images"].as_array().expect("meta.images");
        assert_eq!(images.len(), 3, "PNG 张数 = min(页数,100)");
        assert_eq!(meta["visualPages"], 3, "出图页数进结构化字段");
        assert_eq!(meta["visualViewed"], true, "能看图且出了图才算看过");
        for id in images {
            let stored = tools::attachments::read(data_dir, id.as_str().unwrap()).expect("附件在");
            assert_eq!(stored.mime.as_deref(), Some("image/png"));
        }
    }

    /// 真引擎：包根指向本机 kit 缓存（AIOS_OFFICE_PREVIEW_ROOT），走完整的
    /// office_create → 读回 → 转 PDF → 出图 → 附件；不联网，没设环境变量就跳过。
    #[tokio::test]
    async fn real_engine_create_renders_pages_into_the_tool_result() {
        let Some(root) = std::env::var_os("AIOS_OFFICE_PREVIEW_ROOT") else {
            eprintln!("跳过真引擎生成+出图：设置 AIOS_OFFICE_PREVIEW_ROOT 指向 pack 根目录");
            return;
        };
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let tool = OfficeCreateTool::new(data_dir, "task-1")
            .with_preview_package(std::path::PathBuf::from(root))
            .with_sees_images(true);
        let result = tool.execute(call(), &context(data_dir)).await;
        assert!(!result.is_error, "{result:?}");
        assert!(
            result.content.contains("出图看过") && !result.content.contains("未做视觉自检"),
            "{}",
            result.content
        );
        let count = result.meta.unwrap()["images"].as_array().unwrap().len();
        assert!(count >= 1, "至少要出一页图");
    }
    #[tokio::test]
    async fn model_that_cannot_see_images_does_not_claim_a_visual_check() {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = dir.path();
        let engine = fake_engine(dir.path(), 2);
        let package = package_root(data_dir, &engine);
        let tool = OfficeCreateTool::new(data_dir, "task-1")
            .with_preview_package(package)
            .with_sees_images(false);
        let result = tool.execute(call(), &context(data_dir)).await;
        assert!(!result.is_error, "{result:?}");
        assert!(result.content.contains("看不了图"), "{}", result.content);
        assert!(!result.content.contains("出图看过"), "{}", result.content);
        let meta = result.meta.unwrap();
        assert_eq!(meta["images"].as_array().unwrap().len(), 2);
        assert_eq!(meta["visualViewed"], false, "看不了图不能记成看过");
    }
}
