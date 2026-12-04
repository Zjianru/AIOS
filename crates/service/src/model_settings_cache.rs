//! 模型设置的每轮解析缓存：每次读 Keyring，内容没变就复用上一次解析。
//!
//! 覆盖只存一处（Keyring 的连接模型行）。这里把「连接 + 模型 + 目录代次 + 覆盖内容」
//! 做指纹；指纹没变不重新解析，计数器给测试/诊断看。坏项落到下一层，经 ProblemSink
//! 进运维日志。

use std::collections::BTreeMap;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use credentials::ModelRow;
use model::resolve::{ModelOverrides, ModelResolution, Problem};
use serde_json::json;

/// 坏项写进运维日志的出口；测试换成收集器。
pub type ProblemSink = Arc<dyn Fn(&str, &Problem) + Send + Sync>;

/// 解析计数：读了几次、重新解析了几次、复用了几次。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ResolutionStats {
    pub reads: u64,
    pub resolved: u64,
    pub reused: u64,
}

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    fingerprint: u64,
    resolution: ModelResolution,
}

#[derive(Default)]
struct Counters {
    reads: AtomicU64,
    resolved: AtomicU64,
    reused: AtomicU64,
}

/// 进程内一份模型设置缓存；根宿主持一份，读面和 begin_turn 共用。
pub struct ModelSettingsCache {
    entries: Mutex<BTreeMap<(String, String), Entry>>,
    counters: Counters,
    problems: ProblemSink,
}

impl std::fmt::Debug for ModelSettingsCache {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("ModelSettingsCache")
            .finish_non_exhaustive()
    }
}

impl Default for ModelSettingsCache {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelSettingsCache {
    pub fn new() -> Self {
        Self::with_sink(Arc::new(|connection, problem| {
            let _ = monitor::emit_ops(
                "aios.model.resolve.bad",
                monitor::Severity::Warn,
                vec![
                    ("aios.model.connection".to_owned(), json!(connection)),
                    ("aios.model.field".to_owned(), json!(problem.field)),
                ],
                json!({
                    "cause": "模型设置的一项坏了，落到下一层",
                    "result": problem.reason
                }),
            );
        }))
    }

    pub fn with_sink(problems: ProblemSink) -> Self {
        Self {
            entries: Mutex::new(BTreeMap::new()),
            counters: Counters::default(),
            problems,
        }
    }

    /// 给 agent 的 begin_turn 用：绑定连接，每轮按模型 id 重新读 Keyring。
    pub fn resolver(
        self: &Arc<Self>,
        data_dir: &Path,
        identity: Option<&Path>,
        connection_id: &str,
    ) -> model::resolve::ModelResolver {
        let cache = Arc::clone(self);
        let data_dir = data_dir.to_path_buf();
        let identity = identity.map(Path::to_path_buf);
        let connection_id = connection_id.to_owned();
        Arc::new(move |model_id| {
            cache.resolve_from_keyring(&data_dir, identity.as_deref(), &connection_id, model_id)
        })
    }

    pub fn stats(&self) -> ResolutionStats {
        ResolutionStats {
            reads: self.counters.reads.load(Ordering::Relaxed),
            resolved: self.counters.resolved.load(Ordering::Relaxed),
            reused: self.counters.reused.load(Ordering::Relaxed),
        }
    }

    /// 每次从 Keyring 读这个连接的模型行；内容没变复用上一次解析。
    pub fn resolve_from_keyring(
        &self,
        data_dir: &Path,
        identity: Option<&Path>,
        connection_id: &str,
        model_id: &str,
    ) -> ModelResolution {
        self.counters.reads.fetch_add(1, Ordering::Relaxed);
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let generation = model::catalog::generation();
        let mut problems = Vec::new();
        let (provider, overrides) = match credentials::Keyring::open_read_only(data_dir, identity) {
            Ok(keyring) => {
                let view = keyring.view();
                if let Some(problem) = view.key_file.problem {
                    problems.push(Problem {
                        field: "keyring".to_owned(),
                        reason: problem,
                    });
                }
                match view
                    .connections
                    .into_iter()
                    .find(|connection| connection.id == connection_id)
                {
                    Some(connection) => {
                        let provider = model::catalog::provider_id_for_connection(
                            &connection.preset,
                            &connection.endpoint,
                        );
                        let (mut overrides, row_problems) = connection
                            .models
                            .as_deref()
                            .and_then(|rows| rows.iter().find(|row| row.id == model_id))
                            .map(overrides_from_row)
                            .unwrap_or_default();
                        problems.extend(row_problems);
                        // 厂商自己的列表比 models.dev 更贴近这家服务；记目录层。
                        if let Some(vendor) = model::catalog::read_live(data_dir, connection_id)
                            .and_then(|list| {
                                list.models.into_iter().find(|model| model.id == model_id)
                            })
                        {
                            overrides.vendor_context_window = vendor.context_window;
                            overrides.vendor_max_tokens = vendor.max_tokens.map(u64::from);
                        }
                        (provider, overrides)
                    }
                    None => {
                        problems.push(Problem {
                            field: "connection".to_owned(),
                            reason: format!("连接 {connection_id} 不在 Keyring 里"),
                        });
                        ("custom".to_owned(), ModelOverrides::default())
                    }
                }
            }
            Err(error) => {
                problems.push(Problem {
                    field: "keyring".to_owned(),
                    reason: error.to_string(),
                });
                ("custom".to_owned(), ModelOverrides::default())
            }
        };
        self.apply(
            connection_id,
            &provider,
            model_id,
            generation,
            &overrides,
            &catalog,
            &mut problems,
        )
    }

    /// 读面已经拿着 Keyring 视图时用这个：解析函数和缓存和 begin_turn 是同一份。
    pub fn resolve_with_row(
        &self,
        connection_id: &str,
        provider: &str,
        model_id: &str,
        row: Option<&ModelRow>,
        vendor: Option<&model::catalog::ModelInfo>,
    ) -> ModelResolution {
        self.counters.reads.fetch_add(1, Ordering::Relaxed);
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let (overrides, mut problems) = overrides_with_row(row, vendor);
        self.apply(
            connection_id,
            provider,
            model_id,
            model::catalog::generation(),
            &overrides,
            &catalog,
            &mut problems,
        )
    }

    /// 同上，另带每项恢复以后的值和来源（设置页的「恢复成目录的 …」用）。
    ///
    /// 恢复视图只在读面要的时候算：每轮解析（begin_turn、窗口查询）不背这 11 次重算。
    pub fn resolve_with_restore(
        &self,
        connection_id: &str,
        provider: &str,
        model_id: &str,
        row: Option<&ModelRow>,
        vendor: Option<&model::catalog::ModelInfo>,
    ) -> (ModelResolution, model::resolve::RestoreView) {
        self.counters.reads.fetch_add(1, Ordering::Relaxed);
        let catalog = model::catalog::global().unwrap_or_else(model::catalog::snapshot);
        let (overrides, mut problems) = overrides_with_row(row, vendor);
        let resolution = self.apply(
            connection_id,
            provider,
            model_id,
            model::catalog::generation(),
            &overrides,
            &catalog,
            &mut problems,
        );
        let restore = model::resolve::restore(&catalog, provider, model_id, &overrides);
        (resolution, restore)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply(
        &self,
        connection_id: &str,
        provider: &str,
        model_id: &str,
        generation: u64,
        overrides: &ModelOverrides,
        catalog: &model::catalog::CatalogSnapshot,
        problems: &mut Vec<Problem>,
    ) -> ModelResolution {
        let fingerprint = fingerprint(provider, model_id, generation, overrides);
        let key = (connection_id.to_owned(), model_id.to_owned());
        if let Some(entry) = self.entries.lock().expect("模型解析缓存锁被毒化").get(&key)
            && entry.fingerprint == fingerprint
        {
            self.counters.reused.fetch_add(1, Ordering::Relaxed);
            return entry.resolution.clone();
        }
        let outcome = model::resolve::resolve(catalog, provider, model_id, overrides);
        for problem in &outcome.problems {
            (self.problems)(connection_id, problem);
        }
        for problem in problems.drain(..) {
            (self.problems)(connection_id, &problem);
        }
        self.counters.resolved.fetch_add(1, Ordering::Relaxed);
        self.entries.lock().expect("模型解析缓存锁被毒化").insert(
            key,
            Entry {
                fingerprint,
                resolution: outcome.resolution.clone(),
            },
        );
        outcome.resolution
    }
}

/// Keyring 行加厂商列表字段 → 解析覆盖；读面两条路共用同一份。
fn overrides_with_row(
    row: Option<&ModelRow>,
    vendor: Option<&model::catalog::ModelInfo>,
) -> (ModelOverrides, Vec<Problem>) {
    let (mut overrides, problems) = row.map(overrides_from_row).unwrap_or_default();
    if let Some(vendor) = vendor {
        overrides.vendor_context_window = vendor.context_window;
        overrides.vendor_max_tokens = vendor.max_tokens.map(u64::from);
    }
    (overrides, problems)
}

/// Keyring 的模型行到解析覆盖的唯一转换点；后续加字段也加在这里。
///
/// 存储里的思考类型/档位列表坏掉时只丢这一项并交回一条问题，其他项照常解析
/// （「坏项落下一层」的规则同样适用新加的字段）。
pub(crate) fn overrides_from_row(row: &ModelRow) -> (ModelOverrides, Vec<Problem>) {
    let mut problems = Vec::new();
    let reasoning_kind = match row.reasoning_kind.as_deref() {
        None => None,
        Some(raw) => match model::resolve::ReasoningKind::parse(raw) {
            Some(kind) => Some(kind),
            None => {
                problems.push(Problem {
                    field: "reasoningKind".to_owned(),
                    reason: format!("不认识的思考类型：{raw}"),
                });
                None
            }
        },
    };
    let efforts = match row.efforts.as_deref() {
        None => None,
        Some([]) => {
            problems.push(Problem {
                field: "efforts".to_owned(),
                reason: "档位列表是空的".to_owned(),
            });
            None
        }
        Some(levels) if levels.iter().any(|level| level.trim().is_empty()) => {
            problems.push(Problem {
                field: "efforts".to_owned(),
                reason: "档位名有空字符串".to_owned(),
            });
            None
        }
        Some(levels) => Some(levels.to_vec()),
    };
    let effort_table = row.effort_table.as_ref().map(|variants| {
        variants
            .iter()
            .map(|variant| model::resolve::EffortVariant {
                name: variant.name.trim().to_owned(),
                body: variant.body.clone(),
                headers: variant.headers.clone(),
            })
            .collect()
    });
    // 作者只影响读面的「你改的 / Kind 改的」，不认识的作者按 you 读，不丢覆盖值。
    let authors = row
        .overrides_by
        .iter()
        .filter_map(|(field, raw)| model::resolve::By::parse(raw).map(|by| (field.clone(), by)))
        .collect();
    (
        ModelOverrides {
            name: row.name.clone(),
            context_window: row.context_window,
            max_tokens: row.max_tokens.map(u64::from),
            vendor_context_window: None,
            vendor_max_tokens: None,
            price_input: row.price_input,
            price_output: row.price_output,
            price_cache_read: row.price_cache_read,
            price_cache_write: row.price_cache_write,
            input: row.input.clone(),
            reasoning_kind,
            efforts,
            effort_table,
            authors,
        },
        problems,
    )
}

fn fingerprint(provider: &str, model_id: &str, generation: u64, overrides: &ModelOverrides) -> u64 {
    let mut hasher = DefaultHasher::new();
    provider.hash(&mut hasher);
    model_id.hash(&mut hasher);
    generation.hash(&mut hasher);
    overrides.name.hash(&mut hasher);
    overrides.context_window.hash(&mut hasher);
    overrides.max_tokens.hash(&mut hasher);
    overrides.vendor_context_window.hash(&mut hasher);
    overrides.vendor_max_tokens.hash(&mut hasher);
    overrides.price_input.map(f64::to_bits).hash(&mut hasher);
    overrides.price_output.map(f64::to_bits).hash(&mut hasher);
    overrides
        .price_cache_read
        .map(f64::to_bits)
        .hash(&mut hasher);
    overrides
        .price_cache_write
        .map(f64::to_bits)
        .hash(&mut hasher);
    overrides.input.hash(&mut hasher);
    if let Some(kind) = overrides.reasoning_kind {
        (kind as u8).hash(&mut hasher);
    }
    overrides.efforts.hash(&mut hasher);
    serde_json::to_string(&overrides.effort_table)
        .unwrap_or_default()
        .hash(&mut hasher);
    for (field, by) in &overrides.authors {
        field.hash(&mut hasher);
        by.as_str().hash(&mut hasher);
    }
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    use credentials::{Keyring, ModelRow, NewConnection};

    fn keyring(dir: &Path, models: Vec<ModelRow>) -> Keyring {
        let identity = dir.join("identity.txt");
        let keyring = Keyring::open(dir, Some(&identity)).expect("keyring");
        keyring
            .save_connection(NewConnection {
                id: "conn".to_owned(),
                name: "Conn".to_owned(),
                model: "made-up".to_owned(),
                endpoint: "https://example.invalid/anthropic".to_owned(),
                api_key: "test-key".to_owned(),
                preset: Some("custom".to_owned()),
                models: Some(models),
                auth_header: None,
            })
            .expect("保存连接");
        keyring
    }

    fn row(context_window: Option<u64>, max_tokens: Option<u32>) -> ModelRow {
        ModelRow {
            id: "made-up".to_owned(),
            name: None,
            context_window,
            max_tokens,
            price_input: None,
            price_output: None,
            price_cache_read: None,
            price_cache_write: None,
            input: None,
            reasoning_kind: None,
            efforts: None,
            effort_table: None,
            overrides_by: Default::default(),
        }
    }

    #[test]
    fn same_content_is_read_again_but_not_parsed_again() {
        let dir = tempfile::tempdir().expect("数据目录");
        keyring(dir.path(), vec![row(Some(123_456), Some(50_000))]);
        let cache = ModelSettingsCache::with_sink(Arc::new(|_, _| {}));
        let first = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(first.context_window.value, 123_456);
        assert_eq!(first.context_window.source, model::resolve::Source::User);
        let second = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(first, second);
        assert_eq!(
            cache.stats(),
            ResolutionStats {
                reads: 2,
                resolved: 1,
                reused: 1
            }
        );
    }

    #[test]
    fn a_changed_row_is_parsed_again() {
        let dir = tempfile::tempdir().expect("数据目录");
        let keyring = keyring(dir.path(), vec![row(Some(123_456), None)]);
        let cache = ModelSettingsCache::with_sink(Arc::new(|_, _| {}));
        let first = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(first.context_window.value, 123_456);
        keyring
            .save_connection(NewConnection {
                id: "conn".to_owned(),
                name: "Conn".to_owned(),
                model: "made-up".to_owned(),
                endpoint: "https://example.invalid/anthropic".to_owned(),
                api_key: "test-key".to_owned(),
                preset: Some("custom".to_owned()),
                models: Some(vec![row(Some(234_567), None)]),
                auth_header: None,
            })
            .expect("改连接");
        let second = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(second.context_window.value, 234_567);
        assert_eq!(
            cache.stats(),
            ResolutionStats {
                reads: 2,
                resolved: 2,
                reused: 0
            }
        );
    }

    #[test]
    fn one_bad_item_falls_through_and_logs_once() {
        let dir = tempfile::tempdir().expect("数据目录");
        keyring(dir.path(), vec![row(Some(0), Some(50_000))]);
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let target = Arc::clone(&seen);
        let cache = ModelSettingsCache::with_sink(Arc::new(move |connection, problem| {
            target
                .lock()
                .expect("问题收集锁")
                .push((connection.to_owned(), problem.field.clone()));
        }));
        let first = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(first.context_window.value, 200_000);
        assert_eq!(first.context_window.source, model::resolve::Source::Default);
        assert_eq!(first.max_tokens.value, 50_000);
        assert_eq!(first.max_tokens.source, model::resolve::Source::User);
        let second = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(first, second);
        assert_eq!(
            &*seen.lock().expect("问题收集锁"),
            &[("conn".to_owned(), "contextWindow".to_owned())]
        );
    }

    #[test]
    fn stored_vendor_list_wins_over_the_catalog_for_window_and_output() {
        let dir = tempfile::tempdir().expect("数据目录");
        keyring(dir.path(), vec![row(None, None)]);
        model::catalog::save_live(
            dir.path(),
            "conn",
            1,
            vec![model::catalog::ModelInfo {
                id: "made-up".to_owned(),
                name: "Made Up".to_owned(),
                context_window: Some(3_000),
                max_tokens: Some(500),
                price_input: None,
                price_output: None,
                price_cache_read: None,
                price_cache_write: None,
                thinks: false,
                efforts: Vec::new(),
                tool_update: None,
                input: Vec::new(),
            }],
        )
        .expect("存厂商列表");
        let cache = ModelSettingsCache::with_sink(Arc::new(|_, _| {}));
        let resolution = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(resolution.context_window.value, 3_000);
        assert_eq!(
            resolution.context_window.source,
            model::resolve::Source::Catalog
        );
        assert_eq!(resolution.max_tokens.value, 500);
        assert_eq!(
            resolution.max_tokens.source,
            model::resolve::Source::Catalog
        );
    }

    #[test]
    fn old_snake_case_row_still_reads_back() {
        let dir = tempfile::tempdir().expect("数据目录");
        let old: ModelRow = serde_json::from_value(serde_json::json!({
            "id": "made-up",
            "context_window": 300_000,
            "max_tokens": 40_000
        }))
        .expect("旧模型行");
        keyring(dir.path(), vec![old]);
        let cache = ModelSettingsCache::with_sink(Arc::new(|_, _| {}));
        let resolution = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(resolution.context_window.value, 300_000);
        assert_eq!(
            resolution.context_window.source,
            model::resolve::Source::User
        );
        assert_eq!(resolution.max_tokens.value, 40_000);
        assert_eq!(resolution.max_tokens.source, model::resolve::Source::User);
        assert_eq!(
            resolution.by["contextWindow"],
            model::resolve::By::You,
            "旧数据没有作者标记，按你改的读"
        );
    }

    #[test]
    fn an_authors_mark_reaches_the_read_side() {
        let dir = tempfile::tempdir().expect("数据目录");
        let mut model = row(Some(123_456), None);
        model.overrides_by.insert(
            "contextWindow".to_owned(),
            model::resolve::By::Kind.as_str().to_owned(),
        );
        keyring(dir.path(), vec![model]);
        let cache = ModelSettingsCache::with_sink(Arc::new(|_, _| {}));
        let resolution = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(resolution.by["contextWindow"], model::resolve::By::Kind);
    }

    #[test]
    fn reasoning_fields_reach_resolution_and_a_bad_kind_falls_through() {
        let dir = tempfile::tempdir().expect("数据目录");
        let mut model = row(None, None);
        model.reasoning_kind = Some("toggle".to_owned());
        model.efforts = Some(vec!["low".to_owned(), "high".to_owned()]);
        model.effort_table = Some(vec![credentials::ModelEffortVariant {
            name: "high".to_owned(),
            body: serde_json::json!({"temperature": 0.3}),
            headers: std::collections::BTreeMap::from([(
                "x-aios-variant".to_owned(),
                "high".to_owned(),
            )]),
        }]);
        let keyring = keyring(dir.path(), vec![model]);
        let cache = ModelSettingsCache::with_sink(Arc::new(|_, _| {}));
        let resolution = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(
            resolution.reasoning.kind,
            model::resolve::ReasoningKind::Toggle
        );
        assert_eq!(resolution.reasoning.source, model::resolve::Source::User);
        let high = resolution
            .effort_table
            .variants
            .iter()
            .find(|variant| variant.name == "high")
            .expect("high 档");
        assert_eq!(high.body["temperature"], 0.3);
        assert_eq!(high.headers["x-aios-variant"], "high");

        // 存储里的类改坏：只丢这一项、写一条问题，其他项（档位表）还在。
        let view = keyring.view();
        let mut models = view.connections[0].models.clone().expect("模型行");
        models[0].reasoning_kind = Some("banana".to_owned());
        keyring
            .update_connection_details(
                "conn",
                credentials::ConnectionUpdate {
                    endpoint: "https://example.invalid/anthropic".to_owned(),
                    model: "made-up".to_owned(),
                    preset: None,
                    models: Some(models),
                    auth_header: None,
                    models_write: credentials::ModelRowsWrite::Complete,
                },
            )
            .expect("改坏");
        let seen: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let target = Arc::clone(&seen);
        let cache = ModelSettingsCache::with_sink(Arc::new(move |connection, problem| {
            target
                .lock()
                .expect("问题收集锁")
                .push((connection.to_owned(), problem.field.clone()));
        }));
        let resolution = cache.resolve_from_keyring(dir.path(), None, "conn", "made-up");
        assert_eq!(
            resolution.reasoning.kind,
            model::resolve::ReasoningKind::Effort,
            "坏类型落到下一层（未知模型给缺省 effort 三档）"
        );
        assert_eq!(
            resolution.reasoning.efforts,
            vec!["low".to_owned(), "high".to_owned()],
            "档位列表（另一项）不受类型坏项影响"
        );
        assert_eq!(
            resolution.effort_table.source,
            model::resolve::Source::User,
            "档位表（另一项）不受类型坏项影响"
        );
        assert_eq!(
            &*seen.lock().expect("问题收集锁"),
            &[("conn".to_owned(), "reasoningKind".to_owned())]
        );
    }
}
