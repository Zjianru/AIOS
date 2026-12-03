//! 分享动作：导出、导入、按来源删除，都登记成确认卡动作。
//!
//! 卡片只展示程序填的事实；点确认后 act 调 RootHost 的 share_export / share_import /
//! share_delete，和页面按钮共用同一个服务函数。Kind 导入读用户在对话里放进来的 .aios
//! 附件；预览用和页面同一份 share::preview。

use std::path::{Path, PathBuf};
use std::sync::Mutex;

use base64::Engine as _;
use serde::Deserialize;
use serde_json::Value;

use crate::actions::{ActionEnv, ActionFuture, ActionKind, ActionOutcome, CardFact};
use crate::protocol::{
    ShareDeleteRequest, ShareExportRequest, ShareImportChoice, ShareImportPreviewRequest,
    ShareImportPreviewResponse, ShareImportRequest, SharePick,
};
use crate::root_lifecycle::RootHost;

fn kind_name(kind: &str) -> &str {
    match kind {
        "flow" => "流程",
        "role" => "角色",
        "skill" => "技能",
        other => other,
    }
}

fn version_text(version: &str) -> String {
    if version.trim().is_empty() {
        String::new()
    } else {
        format!(" v{}", version.trim())
    }
}

fn item_lines(preview: &ShareImportPreviewResponse) -> Vec<String> {
    preview
        .items
        .iter()
        .map(|item| {
            format!(
                "{} · {}{}",
                kind_name(&item.kind),
                item.name,
                version_text(&item.version)
            )
        })
        .collect()
}

/* ───────────────────────── 导出 ───────────────────────── */

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ExportDetails {
    request_id: String,
    #[serde(default)]
    items: Vec<SharePick>,
}

pub struct ShareExportAction {
    data_dir: PathBuf,
}

impl ShareExportAction {
    pub(crate) fn new(data_dir: PathBuf) -> Self {
        Self { data_dir }
    }

    fn request(&self, raw: &Value) -> Result<ShareExportRequest, String> {
        let details: ExportDetails = serde_json::from_value(raw.clone())
            .map_err(|error| format!("details 不是导出字段：{error}"))?;
        let request_id = details.request_id.trim().to_owned();
        if request_id.is_empty() {
            return Err("要带请求号；重试时原样再发，不能为空".to_owned());
        }
        if details.items.is_empty() {
            return Err("先选要导出的流程、角色或技能".to_owned());
        }
        let mut items = Vec::with_capacity(details.items.len());
        for pick in details.items {
            if pick.id.trim().is_empty() {
                return Err("要带导出项的 id".to_owned());
            }
            if !matches!(pick.kind.trim(), "flow" | "role" | "skill") {
                return Err(format!("不认识的类型：{}", pick.kind));
            }
            items.push(SharePick {
                kind: pick.kind.trim().to_owned(),
                id: pick.id.trim().to_owned(),
            });
        }
        Ok(ShareExportRequest { request_id, items })
    }
}

impl ActionKind for ShareExportAction {
    fn name(&self) -> &str {
        "share_export"
    }

    fn skill(&self) -> &str {
        "aios-flows"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let request = self.request(raw)?;
        serde_json::to_value(request).map_err(|error| format!("details 没法序列化：{error}"))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let request: ShareExportRequest =
            serde_json::from_value(details.clone()).map_err(|error| error.to_string())?;
        let plan = crate::share::export_plan(&self.data_dir, &request, crate::projects::now_ms())
            .map_err(|error| error.to_string())?;
        let selected: Vec<String> = plan
            .manifest
            .items
            .iter()
            .map(|item| {
                format!(
                    "{} · {}{}",
                    kind_name(item.kind.as_str()),
                    item.name,
                    version_text(&item.version)
                )
            })
            .collect();
        let mut facts = vec![
            CardFact {
                name: "文件".to_owned(),
                value: format!("{}（存到 ~/Downloads）", plan.file_name),
            },
            CardFact {
                name: "带了什么".to_owned(),
                value: format!("{} 项：{}", selected.len(), selected.join("；")),
            },
            CardFact {
                name: "什么不带".to_owned(),
                value: "key、权限、角色的知识不带；流程不带凭证 id。导出不运行、不下载。"
                    .to_owned(),
            },
        ];
        facts.push(CardFact {
            name: "要连什么".to_owned(),
            value: if plan.manifest.needs.is_empty() {
                "不用连别的。".to_owned()
            } else {
                plan.manifest
                    .needs
                    .iter()
                    .map(|need| format!("{}（{}）", need.what, need.how))
                    .collect::<Vec<_>>()
                    .join("；")
            },
        });
        facts.push(CardFact {
            name: "结果".to_owned(),
            value: "确认后写 1 个文件；同一请求重试只写同一个文件名。".to_owned(),
        });
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let request: ShareExportRequest =
                serde_json::from_value(details.clone()).map_err(|error| error.to_string())?;
            let response = host
                .share_export(request)
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: format!("导出好了：{}（{} 项）", response.path, response.items),
                data: serde_json::json!({
                    "path": response.path,
                    "fileName": response.file_name,
                    "items": response.items,
                    "bytes": response.bytes,
                }),
            })
        })
    }
}

/* ───────────────────────── 导入 ───────────────────────── */

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ImportDetails {
    request_id: String,
    #[serde(default)]
    mode: String,
}

impl ImportDetails {
    fn choice_mode(&self) -> &'static str {
        match self.mode.trim() {
            "version" | "作为新版本" => "version",
            _ => "copy",
        }
    }
}

/// 预览过的那份附件；act 只认预览过的字节，不重新猜用户放的是哪个文件。
struct PreparedImport {
    request_id: String,
    file_name: String,
    bytes: Vec<u8>,
}

/// 这条对话里用户放进来、最近的一个 .aios 附件。
fn latest_aios_attachment(
    data_dir: &Path,
    events: &[session::Event],
) -> Result<(String, Vec<u8>), String> {
    for event in events.iter().rev() {
        let session::EventKind::UserMessage { message, .. } = &event.kind else {
            continue;
        };
        for block in message.content.iter().rev() {
            let model::ContentBlock::File {
                attachment_id,
                name,
                ..
            } = block
            else {
                continue;
            };
            if !name.to_ascii_lowercase().ends_with(".aios") {
                continue;
            }
            let stored = tools::attachments::read(data_dir, attachment_id)
                .map_err(|error| format!("读不了附件「{name}」：{error}"))?;
            let bytes = std::fs::read(&stored.path)
                .map_err(|error| format!("读不了附件「{name}」：{error}"))?;
            return Ok((name.clone(), bytes));
        }
    }
    Err("这个对话里没看到 .aios 附件；先把文件拖进来，再说导入".to_owned())
}

fn preview_of(
    data_dir: &Path,
    identity: Option<&Path>,
    file_name: &str,
    bytes: &[u8],
) -> Result<ShareImportPreviewResponse, String> {
    crate::share::preview(
        data_dir,
        identity,
        &ShareImportPreviewRequest {
            file_name: file_name.to_owned(),
            data: base64::engine::general_purpose::STANDARD.encode(bytes),
            template: None,
        },
        crate::projects::now_ms(),
    )
    .map_err(|error| error.to_string())
}

pub struct ShareImportAction {
    data_dir: PathBuf,
    identity: Option<PathBuf>,
    prepared: Mutex<Option<PreparedImport>>,
}

impl ShareImportAction {
    pub(crate) fn new(data_dir: PathBuf, identity: Option<PathBuf>) -> Self {
        Self {
            data_dir,
            identity,
            prepared: Mutex::new(None),
        }
    }

    fn request(&self, raw: &Value) -> Result<ImportDetails, String> {
        let details: ImportDetails = serde_json::from_value(raw.clone())
            .map_err(|error| format!("details 不是导入字段：{error}"))?;
        if details.request_id.trim().is_empty() {
            return Err("要带请求号；重试时原样再发，不能为空".to_owned());
        }
        Ok(ImportDetails {
            request_id: details.request_id.trim().to_owned(),
            mode: details.choice_mode().to_owned(),
        })
    }

    fn preview(
        &self,
        env: &ActionEnv<'_>,
    ) -> Result<(String, Vec<u8>, ShareImportPreviewResponse), String> {
        let (file_name, bytes) = latest_aios_attachment(env.data_dir, env.events)?;
        let preview = preview_of(env.data_dir, env.identity, &file_name, &bytes)?;
        Ok((file_name, bytes, preview))
    }
}

impl ActionKind for ShareImportAction {
    fn name(&self) -> &str {
        "share_import"
    }

    fn skill(&self) -> &str {
        "aios-flows"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let request = self.request(raw)?;
        Ok(serde_json::json!({
            "requestId": request.request_id,
            "mode": request.mode,
        }))
    }

    fn describe(&self, details: &Value, env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let request = self.request(details)?;
        let (file_name, bytes, preview) = self.preview(env)?;
        if let Some(rejected) = &preview.rejected {
            return Err(format!(
                "{}。整个文件没收，什么都没写进来。",
                rejected.reason
            ));
        }
        // 预览过的就是 act 要导入的那一份；用户换个文件再发会出新的卡。
        *self
            .prepared
            .lock()
            .map_err(|_| "导入预览状态坏了；重新发一次".to_owned())? = Some(PreparedImport {
            request_id: request.request_id.clone(),
            file_name: file_name.clone(),
            bytes,
        });
        let items = item_lines(&preview);
        let already: Vec<String> = preview
            .items
            .iter()
            .filter_map(|item| {
                item.conflict.as_ref().map(|conflict| {
                    format!(
                        "{}（你这里有{}）",
                        item.name,
                        version_text(&conflict.version)
                    )
                })
            })
            .collect();
        let mut facts = vec![CardFact {
            name: "文件".to_owned(),
            value: format!(
                "{} · 来自 {} · 格式 {}",
                if preview.file_name.is_empty() {
                    file_name.as_str()
                } else {
                    preview.file_name.as_str()
                },
                if preview.from_name.is_empty() {
                    "对方"
                } else {
                    preview.from_name.as_str()
                },
                preview.format_version
            ),
        }];
        facts.push(CardFact {
            name: "带了什么".to_owned(),
            value: format!("{} 项：{}", items.len(), items.join("；")),
        });
        facts.push(CardFact {
            name: "同名".to_owned(),
            value: if already.is_empty() {
                "没有同名的，都是新加。".to_owned()
            } else {
                format!(
                    "{}。统一{}：不覆盖你原来的。",
                    already.join("；"),
                    if request.mode == "version" {
                        "作为新版本（旧版留着）"
                    } else {
                        "另存一份"
                    }
                )
            },
        });
        let knowledge: Vec<String> = preview
            .items
            .iter()
            .filter(|item| item.kind == "role")
            .flat_map(|item| item.knowledge.iter().cloned())
            .collect();
        facts.push(CardFact {
            name: "权限和知识".to_owned(),
            value: if knowledge.is_empty() {
                "权限没带，自己开（写文件、跑命令都关着）。知识没带。".to_owned()
            } else {
                format!(
                    "权限没带，自己开（写文件、跑命令都关着）。知识：{}（没带）。",
                    knowledge.join("、")
                )
            },
        });
        let needs: Vec<String> = preview
            .needs
            .iter()
            .map(|need| {
                if need.have {
                    format!("{}（有了）", need.what)
                } else {
                    format!(
                        "{}（还没连上；{}）{}",
                        need.what,
                        need.how,
                        if need.used_by.is_empty() {
                            String::new()
                        } else {
                            format!("，用到：{}", need.used_by)
                        }
                    )
                }
            })
            .collect();
        facts.push(CardFact {
            name: "要连什么".to_owned(),
            value: if needs.is_empty() {
                "不用连别的。".to_owned()
            } else {
                needs.join("；")
            },
        });
        facts.push(CardFact {
            name: "结果".to_owned(),
            value: if preview.missing > 0 {
                format!(
                    "确认后导入 {} 项；缺的照样导入、标「还没连上」，用到它的那几步先跑不了。每项记来源。",
                    preview.items.len()
                )
            } else {
                format!(
                    "确认后导入 {} 项；每项记来源，能按这批整批删。",
                    preview.items.len()
                )
            },
        });
        Ok(facts)
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let request = self.request(details)?;
            let prepared = self
                .prepared
                .lock()
                .map_err(|_| "导入预览状态坏了；重新发一次".to_owned())?
                .take()
                .filter(|prepared| prepared.request_id == request.request_id)
                .ok_or_else(|| "预览过期了；重新发一次 .aios，让我再看一遍".to_owned())?;
            let preview = preview_of(
                &self.data_dir,
                self.identity.as_deref(),
                &prepared.file_name,
                &prepared.bytes,
            )?;
            if let Some(rejected) = &preview.rejected {
                return Err(format!(
                    "{}。整个文件没收，什么都没写进来。",
                    rejected.reason
                ));
            }
            let choices: Vec<ShareImportChoice> = preview
                .items
                .iter()
                .filter(|item| item.conflict.is_some())
                .map(|item| ShareImportChoice {
                    item_id: item.id.clone(),
                    mode: request.mode.clone(),
                })
                .collect();
            let response = host
                .share_import(ShareImportRequest {
                    request_id: request.request_id,
                    file_name: prepared.file_name,
                    data: base64::engine::general_purpose::STANDARD.encode(&prepared.bytes),
                    template: None,
                    choices,
                })
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: response.summary.clone(),
                data: serde_json::json!({
                    "batchId": response.batch_id,
                    "items": response.items,
                    "missing": response.missing,
                }),
            })
        })
    }
}

/* ───────────────────────── 按来源删除 ───────────────────────── */

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DeleteDetails {
    request_id: String,
    #[serde(default)]
    batch_id: String,
    #[serde(default)]
    file: String,
}

impl DeleteDetails {
    fn request(&self) -> Result<ShareDeleteRequest, String> {
        let request_id = self.request_id.trim().to_owned();
        if request_id.is_empty() {
            return Err("要带请求号；重试时原样再发，不能为空".to_owned());
        }
        Ok(ShareDeleteRequest {
            request_id,
            batch_id: self.batch_id.trim().to_owned(),
        })
    }
}

/// 找这一批：给了 id 就按 id，否则按文件/来源里的一段找，再没有就取最近一批。
fn find_batch(
    batches: Vec<crate::protocol::ShareBatchView>,
    batch_id: &str,
    file: &str,
) -> Option<crate::protocol::ShareBatchView> {
    let batch_id = batch_id.trim();
    if !batch_id.is_empty() {
        return batches.into_iter().find(|batch| batch.id == batch_id);
    }
    let needle = file.trim();
    if needle.is_empty() {
        return batches.into_iter().next();
    }
    batches
        .into_iter()
        .find(|batch| batch.file.contains(needle) || batch.from_name.contains(needle))
}

pub struct ShareDeleteAction {
    data_dir: PathBuf,
    identity: Option<PathBuf>,
}

impl ShareDeleteAction {
    pub(crate) fn new(data_dir: PathBuf, identity: Option<PathBuf>) -> Self {
        Self { data_dir, identity }
    }

    fn request(&self, raw: &Value) -> Result<DeleteDetails, String> {
        let mut details: DeleteDetails = serde_json::from_value(raw.clone())
            .map_err(|error| format!("details 不是删除字段：{error}"))?;
        if details.request_id.trim().is_empty() {
            return Err("要带请求号；重试时原样再发，不能为空".to_owned());
        }
        details.request_id = details.request_id.trim().to_owned();
        Ok(details)
    }
}

impl ActionKind for ShareDeleteAction {
    fn name(&self) -> &str {
        "share_delete"
    }

    fn skill(&self) -> &str {
        "aios-flows"
    }

    fn details(&self, raw: &Value) -> Result<Value, String> {
        let details = self.request(raw)?;
        Ok(serde_json::json!({
            "requestId": details.request_id,
            "batchId": details.batch_id,
            "file": details.file,
        }))
    }

    fn describe(&self, details: &Value, _env: &ActionEnv<'_>) -> Result<Vec<CardFact>, String> {
        let details = self.request(details)?;
        let read = crate::share::read(&self.data_dir, self.identity.as_deref())
            .map_err(|error| error.to_string())?;
        let batch = find_batch(read.batches, &details.batch_id, &details.file)
            .ok_or_else(|| "没找到这批；可能已经删了".to_owned())?;
        Ok(vec![
            CardFact {
                name: "这批".to_owned(),
                value: format!(
                    "「{}」· 来自 {} · {} 项",
                    batch.file,
                    if batch.from_name.is_empty() {
                        "对方"
                    } else {
                        batch.from_name.as_str()
                    },
                    batch.items.len()
                ),
            },
            CardFact {
                name: "会撤掉".to_owned(),
                value: if batch.items.is_empty() {
                    "这批没有东西".to_owned()
                } else {
                    batch
                        .items
                        .iter()
                        .map(|item| {
                            format!(
                                "{} · {}{}",
                                kind_name(&item.kind),
                                item.name,
                                version_text(&item.source_version)
                            )
                        })
                        .collect::<Vec<_>>()
                        .join("；")
                },
            },
            CardFact {
                name: "不会动的".to_owned(),
                value: "你自己建的项；被任务或流程引用时照 id 显示，不报错。".to_owned(),
            },
            CardFact {
                name: "结果".to_owned(),
                value: format!("确认后删掉这批记录，撤掉这 {} 项", batch.items.len()),
            },
        ])
    }

    fn act<'a>(
        &'a self,
        details: &'a Value,
        host: &'a RootHost,
    ) -> ActionFuture<'a, Result<ActionOutcome, String>> {
        Box::pin(async move {
            let details = self.request(details)?;
            let read = host.share_read().map_err(|error| error.to_string())?;
            let batch = find_batch(read.batches, &details.batch_id, &details.file)
                .ok_or_else(|| "没找到这批；可能已经删了".to_owned())?;
            let response = host
                .share_delete(ShareDeleteRequest {
                    request_id: details.request_id,
                    batch_id: batch.id,
                })
                .map_err(|error| error.to_string())?;
            Ok(ActionOutcome {
                summary: response.summary.clone(),
                data: serde_json::json!({
                    "batchId": response.batch_id,
                    "deleted": response.deleted,
                }),
            })
        })
    }
}
