//! 线上协议形状：调用面 Call/Response、事件面 ServiceEvent 及其请求/响应类型。
//! 只放数据形状和序列化，不放行为。

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{quota, stats};

/// 服务对象：固定 Kind 根会话（16b 换成根会话实体）；第一版用会话 id 表达。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct Object {
    #[serde(rename = "sessionId")]
    pub session_id: String,
}

/// 投递方式（服务协议里用稳定的 kebab-case 名）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum DeliveryMode {
    /// 下一轮：这一轮结束后自动开新一轮。
    FollowUp,
    /// 下一步：下一个 step 的请求里带上它，并唤醒空闲的 loop。
    Steer,
    /// 下一步：下一个 step 的请求里带上它，但不唤醒空闲的 loop。
    Inject,
}

impl From<DeliveryMode> for agent::Delivery {
    fn from(mode: DeliveryMode) -> Self {
        match mode {
            DeliveryMode::FollowUp => agent::Delivery::FollowUp,
            DeliveryMode::Steer => agent::Delivery::Steer,
            DeliveryMode::Inject => agent::Delivery::Inject,
        }
    }
}

/// 一次调用（载体把线上请求解码成它）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "method", rename_all = "kebab-case")]
pub enum Call {
    Send(SendRequest),
    Cancel(CancelRequest),
    Answer(AnswerRequest),
    DismissQuestions(DismissQuestionsRequest),
    Compact(CompactRequest),
    /// 恢复/总结（list + 三个 apply 动作）。
    Rewind(RewindRequest),
    Status(StatusRequest),
    Follow(FollowRequest),
    Events(EventsRequest),
    /// 只读打开一个任务当前 Attempt 的会话（头部 + 一页事件）。
    TaskRead(TaskReadRequest),
    /// 读一份交付记录（不挂 TaskRead；它被轮询，改动清单要读会话日志）。
    TaskDelivery(TaskDeliveryRequest),
    /// 停一个任务（和 Kind 的 task_stop 走同一个服务方法）。
    TaskStop(TaskStopRequest),
    /// 停下任务当前这一轮：不结束 Attempt，下一句话仍在这个 Attempt 里接着做。
    TaskInterrupt(TaskInterruptRequest),
    /// 在任务对话里说一句：记输入、排 delivery 和 notice。
    TaskSay(TaskSayRequest),
    /// 页面没接住的异常 / 事件流重连（只记 web 监控 ops，不进会话日志）。
    MonitorReport(MonitorReportRequest),
    /// 再检查一次根会话（修好 missing/corrupt/busy 之后回到对话）。
    Recheck(RecheckRequest),
    ModelSettings(ModelSettingsRequest),
    /// 改一个模型的设置（逐项改/恢复；下一轮生效，requestId 幂等）。
    ModelSettingsUpdate(ModelSettingsUpdateRequest),
    /// 改后台用的模型：压缩跟这段对话或指定一个，做梦跟 Kind 或指定一个。
    BackgroundModelsUpdate(BackgroundModelsUpdateRequest),
    /// 整表替换屏蔽的模型规则（立即保存、立即生效）。
    DisabledModelsSet(DisabledModelsSetRequest),
    /// 一条屏蔽规则现在匹配哪些模型、谁在用（确认框）。
    DisabledModelsCheck(DisabledModelsCheckRequest),
    ConnectionSave(ConnectionSaveRequest),
    ConnectionDelete(ConnectionDeleteRequest),
    /// 只改 endpoint/model，保留 key。
    ConnectionUpdate(ConnectionUpdateRequest),
    /// 撤销 key，连接保留。
    ConnectionRevoke(ConnectionRevokeRequest),
    /// 获取可用模型（目录 + 厂商列表）。
    AvailableModels(AvailableModelsRequest),
    KeyringRelocate(KeyringRelocateRequest),
    KeyringReopen(KeyringReopenRequest),
    KeyringRestart(KeyringRestartRequest),
    Issues(IssuesRequest),
    FirstUse(FirstUseRequest),
    /// 选模型（下一轮生效，当前轮不换）。
    SessionModelSelect(SessionModelSelectRequest),
    /// 确认卡上的按钮：确认某一项，或者暂不。
    CardAct(CardActRequest),
    /// T077.5：任务页菜单直接走登记动作：先读事实，再执行。
    ActionDescribe(crate::protocol::ActionDescribeRequest),
    ActionAct(crate::protocol::ActionActRequest),
    /// 查询连接余额/套餐余量。
    ConnectionQuota(ConnectionQuotaRequest),
    /// 设置页「联网搜索」：读 Exa 凭证（不含 key 正文）。
    ExaKey(ExaKeyRequest),
    /// 存/换 Exa 的 key。
    ExaKeySave(ExaKeySaveRequest),
    /// 用已存的 key 向 Exa 发一次最小搜索，结果写回 Keyring。
    ExaKeyCheck(ExaKeyRequest),
    /// 删 Exa 的 key。
    ExaKeyDelete(ExaKeyRequest),
    /// 读通知设置/权限。
    NotificationSettingsRead(NotificationSettingsReadRequest),
    /// 改通知开关。
    NotificationSettingsUpdate(NotificationSettingsUpdateRequest),
    /// 再查一次通知权限（不弹系统框）。
    NotificationPermissionCheck(NotificationSettingsReadRequest),
    /// 读关于页信息（版本/数据目录/日志目录/许可）。
    AboutRead(AboutReadRequest),
    /// 导出诊断包 ZIP 到 ~/Downloads。
    DiagnosticsExport(DiagnosticsExportRequest),
    /// 在 Finder 里打开诊断包位置。
    DiagnosticsOpen(DiagnosticsOpenRequest),
    /// 在 Finder 里显示一个有本机路径的文件（只定位，不打开内容）。
    FileReveal(FileRevealRequest),
    /// 读规则（含版本与冲突）。
    RulesRead(RulesReadRequest),
    /// 新建/修改一条规则。
    RuleSave(RuleSaveRequest),
    /// 删除一条规则。
    RuleDelete(RulesDeleteRequest),
    /// 读联网搜索服务商状态（不返回 key 正文）。
    WebSearchRead(WebSearchReadRequest),
    /// 开一家服务商（保留 key/地址）。
    WebSearchOpen(WebSearchOpenRequest),
    /// 关一家服务商（保留 key/地址）。
    WebSearchClose(WebSearchOpenRequest),
    /// 改优先顺序。
    WebSearchPrioritySet(WebSearchPrioritySetRequest),
    /// 改调度（没点名时每家取几条）。
    WebSearchScheduleSet(WebSearchScheduleSetRequest),
    /// 存/换一家的 key。
    WebSearchKeySave(WebSearchKeySaveRequest),
    /// 删一家的 key。
    WebSearchKeyDelete(WebSearchKeyRequest),
    /// 改一家的地址。
    WebSearchHostSet(WebSearchHostSetRequest),
    /// 改 SearXNG 的 Basic 用户/密码。
    WebSearchAuthSet(WebSearchAuthSetRequest),
    /// 用优先顺序里第一家能开工的发一次最小搜索，结果写回检查状态。
    WebSearchCheck(WebSearchReadRequest),
    /// 写非密钥设置（只写 settings.json）。
    SettingsUpdate(SettingsUpdateRequest),
    /// 设置›执行的新任务默认红线阈值/开关。
    ExecLinesUpdate(ExecLinesUpdateRequest),
    /// 设置页「测试看图」：只测一个指定后端，不换备用。
    VisionTest(VisionTestRequest),
    /// 读/再查一次屏幕录制权限（不弹框）。
    ScreenPermission(ScreenPermissionRequest),
    /// 安装包状态（设置页与安装卡同一份事实）。
    PackageStatus(PackageStatusRequest),
    /// 卸载清单内包，只删包目录。
    PackageUninstall(PackageUninstallRequest),
    /// 存一份文字附件（只读副本），返回 id。
    AttachmentPut(AttachmentPutRequest),
    /// 按 id 读回附件（卡片「点开看全文」）。
    AttachmentGet(AttachmentGetRequest),
    /// @ 文件候选（按会话工作目录）。
    FileReferencesList(FileReferencesListRequest),
    /// T053：用户在门结果卡上判定（内部操作；Kind 没有判定工具）。
    GateJudge(GateJudgeRequest),
    /// T053：Kind 让任务在原要求里接着做（需修正/上游变了/报告卡住）。
    TaskContinue(TaskContinueRequest),
    /// T055：工作页/「现在」共用的工作快照（全部任务事实 + 五种「等你」项）。
    Work(WorkRequest),
    /// 项目列表/创建/更新，任务归属。
    #[serde(rename = "project_list")]
    ProjectList(ProjectListRequest),
    #[serde(rename = "project_create")]
    ProjectCreate(ProjectCreateRequest),
    #[serde(rename = "project_update")]
    ProjectUpdate(ProjectUpdateRequest),
    #[serde(rename = "task_set_project")]
    TaskSetProject(TaskSetProjectRequest),
    /// 监控消耗：按用户时区口径现算全部任务/模型/工具/命令合计。
    MonitorSnapshot(MonitorSnapshotRequest),
    /// 监控诊断：一个任务/Attempt 的链路事实；Kind 不诊断。
    MonitorTask(MonitorTaskRequest),
    /// T055.2：勾选后的组接受（每项带勾选那一刻看到的报告与版本）。
    TaskAcceptMany(TaskAcceptManyRequest),
    /// 能力页：技能列表。
    SkillList(SkillListRequest),
    /// 能力页：一个技能的三标签事实。
    SkillRead(SkillReadRequest),
    /// 能力页：一个文件的正文/元数据。
    SkillFileRead(SkillFileReadRequest),
    /// 能力页：上游新版的一处选择。
    SkillUpstreamDecide(SkillUpstreamDecideRequest),
    /// 能力页：读一条待确认的导入预览（不带 id = 最近一条没装完的）。
    SkillImportRead(SkillImportReadRequest),
    /// 能力页：读导入预览里的一个文件。
    SkillImportFileRead(SkillImportFileReadRequest),
    /// 能力页：确认安装勾选的导入候选。
    SkillImportInstall(SkillImportInstallRequest),
    /// 能力页：改一份复制版的一个文件。
    SkillCopyChange(SkillCopyChangeRequest),
    /// 能力页：撤销一份复制版最近一次改动。
    SkillCopyUndo(SkillCopyUndoRequest),
    /// 记忆页读取（M02/M05/M11）：关于你/条目/日记/隔离区/做梦/搜索/小卡状态。
    MemoryRead(MemoryReadRequest),
    /// 记忆变更（M01/M03/M04/M10/M12/M13/M14；一次只改一个对象/一处动作）。
    MemoryAction(MemoryActionRequest),
    /// 日历读取。
    CalendarRead(CalendarReadRequest),
    /// 日历动作。
    CalendarAction(CalendarActionRequest),
    /// 插件开关列表（官方 Office）。
    #[serde(rename = "plugin_list")]
    PluginList(PluginListRequest),
    /// 打开/关掉一个插件（只增，协议 35）。
    #[serde(rename = "plugin_set")]
    PluginSet(PluginSetRequest),
    /// 只读读一个 Office 文件的字节（路径或附件 id；预览用）。
    #[serde(rename = "file_read_bytes")]
    FileReadBytes(FileReadBytesRequest),
    /// 预览一个 Office 文件：一个读接口返回七种状态（D181；不另开读字节命令）。
    #[serde(rename = "office_preview")]
    OfficePreview(OfficePreviewRequest),
    /// 团队页：读名册/一个角色（同一份角色事实）。
    TeamRead(TeamReadRequest),
    /// 团队页：入职，写正式角色和第 1 版（和 Kind 卡同一个 H01 动作）。
    TeamAction(TeamActionRequest),
    /// 流程页：读列表/一个流程（步骤、角色 id、技能 id、检查、能做成的事）。
    FlowRead(FlowReadRequest),
    /// 流程编辑器：编辑中的图送同一份核算（能做成的事 + 十三条检查 + 一键补）。
    FlowCheck(FlowCheckRequest),
    /// 流程写：新建、保存新版本、归档/恢复（和 Kind 卡同一个动作）。
    FlowAction(FlowActionRequest),
    /// 导出流程/角色/技能到一个 .aios，写到 ~/Downloads。
    ShareExport(ShareExportRequest),
    /// 导入前先看：带了什么、缺什么、同名的怎么办；不写任何东西。
    ShareImportPreview(ShareImportPreviewRequest),
    /// 确认导入；格式版本不对整份拒收，不写。
    ShareImport(ShareImportRequest),
    /// 读导入过的批次和来源；页面上的来源标和「删掉这批」用它。
    ShareRead(ShareReadRequest),
    /// 按来源删掉一批导入；只撤这批带进来的，用户自己建的不动。
    ShareDelete(ShareDeleteRequest),
}

/// 调用的结果（与 Call 一一对应）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "method", rename_all = "kebab-case")]
#[allow(clippy::large_enum_variant)]
pub enum Response {
    Send(SendResponse),
    Cancel(CancelResponse),
    Answer(AnswerResponse),
    DismissQuestions(DismissQuestionsResponse),
    Compact(CompactResponse),
    Rewind(RewindResponse),
    Status(StatusResponse),
    Follow(FollowResponse),
    Events(EventsResponse),
    /// 任务对话的头部与一页事件。
    TaskRead(TaskReadResponse),
    /// 交付记录：任务页和 Kind 读同一份派生。
    TaskDelivery(TaskDeliveryResponse),
    /// 停任务的结果：是否真的停下、停下后的阶段、给页面的固定说明。
    TaskStop(TaskStopResponse),
    /// 停下这一轮的结果：是否真的中断了，以及给页面的固定说明。
    TaskInterrupt(TaskInterruptResponse),
    /// 说一句的结果：记下的输入 id，和没在跑时新开的 Attempt 编号。
    TaskSay(TaskSayResponse),
    MonitorReport(MonitorReportResponse),
    Recheck(RecheckResponse),
    ModelSettings(ModelSettingsResponse),
    ModelSettingsUpdate(ModelSettingsUpdateResponse),
    BackgroundModelsUpdate(BackgroundModelsView),
    DisabledModelsSet(DisabledModelsSetResponse),
    DisabledModelsCheck(DisabledModelsCheckResponse),
    ConnectionSave(ConnectionSaveResponse),
    ConnectionDelete(ConnectionDeleteResponse),
    ConnectionUpdate(ConnectionUpdateResponse),
    ConnectionRevoke(ConnectionRevokeResponse),
    /// 连接余额/套餐余量。
    ConnectionQuota(ConnectionQuotaResponse),
    /// Exa 凭证的视图（四个操作同一形状）。
    ExaKey(ExaKeyResponse),
    ExaKeySave(ExaKeyResponse),
    ExaKeyCheck(ExaKeyResponse),
    ExaKeyDelete(ExaKeyResponse),
    AboutRead(AboutReadResponse),
    NotificationSettingsRead(NotificationSettingsResponse),
    NotificationSettingsUpdate(NotificationSettingsResponse),
    NotificationPermissionCheck(NotificationSettingsResponse),
    DiagnosticsExport(DiagnosticsExportResponse),
    DiagnosticsOpen(DiagnosticsExportResponse),
    FileReveal(FileRevealResponse),
    RulesRead(RulesReadResponse),
    RuleSave(RulesReadResponse),
    RuleDelete(RulesReadResponse),
    WebSearchRead(WebSearchReadResponse),
    WebSearchOpen(WebSearchReadResponse),
    WebSearchClose(WebSearchReadResponse),
    WebSearchPrioritySet(WebSearchReadResponse),
    WebSearchScheduleSet(WebSearchReadResponse),
    WebSearchKeySave(WebSearchReadResponse),
    WebSearchKeyDelete(WebSearchReadResponse),
    WebSearchHostSet(WebSearchReadResponse),
    WebSearchAuthSet(WebSearchReadResponse),
    WebSearchCheck(WebSearchReadResponse),
    /// 写非密钥设置。
    SettingsUpdate(SettingsUpdateResponse),
    /// 执行默认红线值。
    ExecLinesUpdate(ExecSettingsView),
    SkillList(SkillListResponse),
    SkillRead(SkillReadResponse),
    SkillFileRead(SkillFileReadResponse),
    SkillUpstreamDecide(SkillUpstreamDecisionResponse),
    SkillImportRead(SkillImportReadResponse),
    SkillImportFileRead(SkillImportFileReadResponse),
    SkillImportInstall(SkillImportInstallResponse),
    SkillCopyChange(SkillCopyChangeResponse),
    SkillCopyUndo(SkillCopyUndoResponse),
    VisionTest(VisionTestResponse),
    ScreenPermission(ScreenPermissionResponse),
    PackageStatus(PackageStatusResponse),
    PackageUninstall(PackageUninstallResponse),
    AvailableModels(AvailableModelsResponse),
    KeyringRelocate(KeyringRelocateResponse),
    KeyringReopen(KeyringReopenResponse),
    KeyringRestart(KeyringRestartResponse),
    Issues(IssuesResponse),
    FirstUse(FirstUseResponse),
    SessionModelSelect(SessionModelSelectResponse),
    /// 确认卡动作的受理结果（已经有决定时原样返回那条决定）。
    CardAct(CardActResponse),
    ActionDescribe(crate::protocol::ActionDescribeResponse),
    ActionAct(crate::protocol::ActionActResponse),
    /// 附件仓库。
    AttachmentPut(AttachmentPutResponse),
    AttachmentGet(AttachmentGetResponse),
    /// @ 文件候选。
    FileReferencesList(FileReferencesListResponse),
    /// 门判定的受理结果：记下的判定，或「已经变了」。
    GateJudge(GateJudgeResponse),
    /// Kind 让任务接着做的受理结果：新 Attempt 编号。
    TaskContinue(TaskContinueResponse),
    /// T055：工作页/「现在」共用的工作快照。
    Work(WorkResponse),
    #[serde(rename = "project_list")]
    ProjectList(ProjectListResponse),
    #[serde(rename = "project_create")]
    ProjectCreate(ProjectCreateResponse),
    #[serde(rename = "project_update")]
    ProjectUpdate(ProjectUpdateResponse),
    #[serde(rename = "task_set_project")]
    TaskSetProject(TaskSetProjectResponse),
    MonitorSnapshot(MonitorSnapshotResponse),
    MonitorTask(MonitorTaskResponse),
    /// T055.2：组接受的结果（通过的一起记，没通过的逐项回原因）。
    TaskAcceptMany(TaskAcceptManyResponse),
    ShareExport(ShareExportResponse),
    ShareImportPreview(ShareImportPreviewResponse),
    ShareImport(ShareImportResponse),
    ShareRead(ShareReadResponse),
    ShareDelete(ShareDeleteResponse),
    /// 记忆页读取的完整视图。
    MemoryRead(MemoryReadResponse),
    /// 记忆变更的受理结果（新版本号 + 给页面的一句话）。
    MemoryAction(MemoryActionResponse),
    /// 日历读取：约定 + 运行记录 + 某周计划点。
    CalendarRead(CalendarReadResponse),
    /// 日历动作：暂停/恢复/立即跑一次/取消。
    CalendarAction(CalendarActionResponse),
    /// 插件开关列表。
    #[serde(rename = "plugin_list")]
    PluginList(PluginListResponse),
    /// 打开/关掉插件后的同一份视图。
    #[serde(rename = "plugin_set")]
    PluginSet(PluginListResponse),
    /// 只读文件字节（base64）。
    #[serde(rename = "file_read_bytes")]
    FileReadBytes(FileReadBytesResponse),
    /// Office 预览七态（转好了带页数/缺字体/PDF 位置）。
    #[serde(rename = "office_preview")]
    OfficePreview(OfficePreviewResponse),
    /// 名册 + 可选角色详情。
    TeamRead(TeamReadResponse),
    /// 入职的回执（同一个请求号读回同一份）。
    TeamAction(TeamActionResponse),
    FlowRead(FlowReadResponse),
    FlowCheck(FlowCheckResponse),
    FlowAction(FlowActionResponse),
}

/// 发消息（DSH session-controller 的 prompt）。requestId 是幂等键：同一 id 只进一次。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SendRequest {
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub content: String,
    #[serde(default = "default_delivery")]
    pub delivery: DeliveryMode,
    /// 用户粘贴的段（每段一个块，投给模型时照原文）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pastes: Vec<String>,
    /// 用户拖进来的文件（已经存进附件仓库）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SendAttachment>,
    /// @ 选中的任务/报告/项目引用片（只增字段）。
    #[serde(default, rename = "objectRefs", skip_serializing_if = "Vec::is_empty")]
    pub object_refs: Vec<SendObjectRef>,
    /// 选中的文字引用（带来源/选区；旧纯文本引用仍在 content 里）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<SendQuote>,
    /// 画布按钮放进输入框的那一句带着画布身份（id + 标题）；用户自己写的不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canvas: Option<SendCanvas>,
    /// T054.2：结果卡「要求修改」带进输入框的那张卡（页面从日志块画成卡，模型看一行文字）。
    #[serde(
        default,
        rename = "resultCard",
        skip_serializing_if = "Option::is_none"
    )]
    pub result_card: Option<SendResultCard>,
    /// （N2）：一次放回多条结果卡时按顺序排列（旧字段 resultCard 保留兼容）。
    #[serde(default, rename = "resultCards", skip_serializing_if = "Vec::is_empty")]
    pub result_cards: Vec<SendResultCard>,
    /// （N2）：一次放回多个画布标记时按顺序排列（旧字段 canvas 保留兼容）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub canvases: Vec<SendCanvas>,
    /// 页面 Kind 的程序来源标记（只记录路径/标题/组，不塞页面数据）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SendPageSource>,
}

/// 页面 Kind 随消息带的来源，模型看到一行 [page-context …]，页面不画成用户气泡。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendPageSource {
    pub path: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
}

/// T054.2：随消息带进 Kind 输入框的一张任务结果卡。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendResultCard {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub title: String,
    /// 这张卡是哪一版要求的结果（1 起）。
    pub version: u32,
}

/// 发送消息时引用的一个附件（服务端解析成只读副本路径）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SendAttachment {
    pub id: String,
    pub name: String,
    pub bytes: u64,
    /// 附件原类型（旧页面/旧日志没有；按扩展名兜底）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// UI 记录：发出那一刻是 omission 还是由谁转述；历史展示不随设置变。
    #[serde(rename = "sentAs", default, skip_serializing_if = "Option::is_none")]
    pub sent_as: Option<String>,
}

/// 用户选中一段文字引用进对话（source 为空=普通引用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendQuote {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<SendObjectRef>,
}

/// 画布放进输入框的那一句带来的画布（页面从日志的 meta.canvas 拿 id 和标题）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendCanvas {
    pub id: String,
    pub title: String,
}

/// 随消息带进输入框的一个对象引用片。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct SendObjectRef {
    /// task / report / project。
    pub kind: String,
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

fn default_delivery() -> DeliveryMode {
    DeliveryMode::FollowUp
}

/// 发消息的受理回执（重复 requestId 返回原始受理，duplicate=true）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SendResponse {
    #[serde(rename = "requestId")]
    pub request_id: String,
    pub accepted: bool,
    pub duplicate: bool,
}

/// 取消当前轮：照 DSH clear 清掉还没领的 next-step 和 next-turn（删除落日志，页面据此把字放回输入框），中止正在跑的这一轮。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
#[serde(rename_all = "camelCase")]
pub struct CancelRequest {
    /// 页面看到的那一轮；旧调用不带，按接纳点当前在跑的一轮绑定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CancelResponse {
    pub cancelled: bool,
    /// 按轮停止的正式结论；旧服务或没触发停止时不带，旧页忽略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<TurnStopReceiptView>,
}

/// 一条答案（{id, selected[], custom?}）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceAnswer {
    #[serde(rename = "questionId")]
    pub question_id: String,
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom: Option<String>,
}

/// 回答整批（一次调用覆盖一批问题；逐题走 Agent::answer，全部被接受才算成功）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AnswerRequest {
    pub answers: Vec<ServiceAnswer>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AnswerResponse {
    pub applied: usize,
}

/// 关掉/取消待答问题（「关掉不答」）。一次撤掉当前全部待答问题：
/// 等待中的批以 DSH ASK_ABORTED 工具错误收尾、本轮继续；重启恢复的批先补写已收答案，
/// 再写 question/cancelled 并移除。DSH 没有对应的 Remote 方法（关闭面板不发请求，靠
/// timed wait 超时；见 user-questions README 第 35、40 行），
/// 这里是按撤销语义做的适配，不假装与 DSH 相同。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct DismissQuestionsRequest {}

/// 关掉不答的回执：是否确实有待答问题被撤掉（没有待答问题时 false）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DismissQuestionsResponse {
    pub dismissed: bool,
}

/// 手动压缩（DSH command-compact）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct CompactRequest {
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "commandId")]
    pub command_id: Option<String>,
}

/// 压缩计数（有可压缩历史才 Some）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CompactCounts {
    #[serde(rename = "shadowedItems")]
    pub shadowed_items: usize,
    #[serde(rename = "shadowedTokens")]
    pub shadowed_tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CompactResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compacted: Option<CompactCounts>,
}

/// 恢复/总结的四个动作（list 只读，其余三个写日志）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum RewindAction {
    List,
    Restore,
    SummarizeFrom,
    SummarizeUpTo,
}

/// 恢复/总结请求；fromSeq 是选中的那条用户消息的 seq。
///
/// taskId 只在任务对话里给：根会话的恢复不带它。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RewindRequest {
    pub action: RewindAction,
    #[serde(default, rename = "fromSeq", skip_serializing_if = "Option::is_none")]
    pub from_seq: Option<u64>,
    #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// 菜单里的一条用户消息（时间 + 开头一行）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RewindMessage {
    pub seq: u64,
    pub time: u64,
    pub text: String,
}

/// apply 的回执：写了哪条事件、区间和（总结时的）checkpoint seq。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RewindApplied {
    #[serde(rename = "eventSeq")]
    pub event_seq: u64,
    #[serde(
        default,
        rename = "checkpointSeq",
        skip_serializing_if = "Option::is_none"
    )]
    pub checkpoint_seq: Option<u64>,
    #[serde(rename = "startSeq")]
    pub start_seq: u64,
    #[serde(rename = "endSeq")]
    pub end_seq: u64,
    /// 文件恢复的照实说明（任务对话有开始/每步快照时才有）。
    #[serde(default, rename = "files", skip_serializing_if = "Option::is_none")]
    pub files: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RewindResponse {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<RewindMessage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub applied: Option<RewindApplied>,
}

/// 被动状态（DSH state 的第一版子集）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct StatusRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct StatusResponse {
    pub object: Object,
    pub running: bool,
    #[serde(rename = "pendingQuestions")]
    pub pending_questions: usize,
    /// 会话统计（轮/步/token/缓存/上下文/花费）；裸宿主为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<stats::SessionStats>,
    /// 会话的工作目录（工具的路径相对它解析）；页面用它把工作过程里的路径显示成相对路径。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
}

/// follow（DSH :607）：带上调用方最后看到的日志序号，服务补齐之后的事件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct FollowRequest {
    /// 调用方已持有的最后序号（0 = 从头补齐）。
    #[serde(default, rename = "lastSeq")]
    pub last_seq: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FollowResponse {
    /// seq > last_seq 的事件（按日志顺序、连续、不重复）。
    pub events: Vec<ServiceEvent>,
    /// 补齐后的最后序号（events 为空时等于请求的 last_seq）。
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
}

/// events（DSH :540）：往回翻一页日志，按轮对齐、有预算（默认 50/2/500）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct EventsRequest {
    /// 页的末端（不含本条）；省略 = 当前日志末端之后。
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "beforeSeq")]
    pub before_seq: Option<u64>,
    /// 消息条数上限（user/message + assistant/message），默认 500。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "maxMessages"
    )]
    pub max_messages: Option<usize>,
    /// 至少要有多少条消息（轮对齐下限），默认 50。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "minMessages"
    )]
    pub min_messages: Option<usize>,
    /// 至少跨过多少个轮起点（轮对齐下限），默认 2。
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "minTurns")]
    pub min_turns: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct RecheckRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct RecheckResponse {
    pub root: RootState,
    /// 根不可用时没有 ready 帧，页面靠这里的 host.home 缩写说明页里的路径。
    #[serde(default)]
    pub host: HostLocation,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct EventsResponse {
    /// 这一页事件（按日志顺序；页首通常是 turn/start，除非预算或日志耗尽先到）。
    pub events: Vec<ServiceEvent>,
    /// 还有更早的事件（下一轮用 beforeSeq = 页首 seq 往回翻，不含本条）。
    #[serde(rename = "hasMore")]
    pub has_more: bool,
}

/// task-read：任务对话的头部（任务事实；从 tasks 库读，不从会话日志推）。
///
/// 这是页面头部的全部事实：标题、要求、DoD、cwd、冻结的模型、工具名单、Attempt 数。
/// T051：当前 Attempt 最近一份报告的状态（页头状态词用；词本身由页面 taskStatusOf 一处算）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum TaskReadReportState {
    Ready,
    Blocked,
    Failed,
    Waiting,
}

/// T051：报告是谁写的（页头把 package 的 blocked 与 agent 的 blocked 分开展示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum TaskReadReportOrigin {
    Package,
    Agent,
    Executor,
    /// T057：程序门执行者写的报告。
    Program,
}

/// T051：当前 Attempt 最近一份报告的缩略事实；没报告时字段为 None。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskReadReport {
    pub state: TaskReadReportState,
    pub origin: TaskReadReportOrigin,
    /// T056.2：最近报告的摘要/问题（账本 UI 的进展和待答从这里读）。
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub summary: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<String>,
    /// T056.2 补审：这份报告属于第几次 Attempt（账本进展显示用）。
    #[serde(default)]
    pub attempt: u64,
    /// T057：程序门检查的逐条结果；普通报告为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<TaskReadGateCheck>,
}

/// 任务正在等模型用量恢复的只读事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadUsageWait {
    /// 服务端给的绝对恢复时刻（unix 毫秒）。
    pub resume_at: i64,
    /// 等待时冻结的连接 id。
    pub connection: String,
}

/// T057：程序门任务页的一条命令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateCommand {
    pub command: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<u64>,
}

/// T057：程序门任务页的一条检查结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateCheck {
    pub index: usize,
    pub command: String,
    /// 检查项种类（executable/criteria）；程序门命令结果为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// 检查项文本；程序门命令结果为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 这一条过没过；旧行/程序门结果为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passed: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub outcome: String,
    pub duration_ms: u64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub tail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub spill: Option<String>,
}

/// T059 F4：里程碑门的一次用户判定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateVerdict {
    /// 候选报告排第几次；找不到那份报告就不写（版本号不是次数）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub candidate_ordinal: Option<u64>,
    pub conclusion: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub at: i64,
    pub judged_by: String,
}

/// T059 F4：门任务的一次核查 Attempt（摘要 + 时间）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateAttempt {
    pub attempt: u64,
    pub at: i64,
    pub summary: String,
}

/// T057：程序门任务页头部的事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGate {
    pub commands: Vec<TaskReadGateCommand>,
    pub commands_version: u32,
    /// 里程碑先写后核的检查事实（版本链）；程序门/旧门为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checks: Option<TaskReadGateChecksView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judged_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    /// T057：历次程序检查（最新在前）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub runs: Vec<TaskReadGateRun>,
    /// T059 F4：用户判门历次判定（最新在前）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verdicts: Vec<TaskReadGateVerdict>,
    /// T059 F4：这次/历次核查 Attempt（最新在前）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attempts: Vec<TaskReadGateAttempt>,
}

/// 里程碑检查事实的只读视图（绑要求版本 + 版本链）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateChecksView {
    pub version: u32,
    pub requirement_version: u32,
    pub frozen_at: i64,
    /// 每一版（升序，最后一项是当前版）。
    pub versions: Vec<TaskReadGateCheckVersion>,
}

/// 检查的一版（逐条项 + 理由 + 时间）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateCheckVersion {
    pub version: u32,
    pub requirement_version: u32,
    pub items: Vec<TaskReadGateCheckItem>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    pub at: i64,
}

/// 一条检查项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateCheckItem {
    /// executable / criteria。
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// T057：任务页一次程序检查（报告 + 判定）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGateRun {
    pub attempt: u64,
    pub commands_version: u32,
    pub conclusion: String,
    pub at: i64,
    pub checks: Vec<TaskReadGateCheck>,
}

/// T058：被把关任务页看到的守卫门事实（判定/命令版本变时让交付记录重读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadGuardingGate {
    pub id: String,
    pub title: String,
    pub program: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conclusion: Option<String>,
    #[serde(default)]
    pub commands_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at: Option<i64>,
}

/// T056.2：任务对话页账本块的只读投影；进展/待答不在里面（从 report 读）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadLedger {
    pub constraints: Vec<TaskReadLedgerConstraint>,
    pub notes: Vec<TaskReadLedgerNote>,
    pub history: Vec<TaskReadLedgerHistory>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadLedgerConstraint {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadLedgerNote {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub attempt: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadLedgerHistory {
    pub id: String,
    pub kind: String,
    pub text: String,
    pub attempt: u64,
    #[serde(rename = "closedAt")]
    pub closed_at: i64,
    #[serde(rename = "closedWhy")]
    pub closed_why: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskProgressView {
    pub done: u32,
    pub total: u32,
}

/// 对象说明（D182）：Kind 按实际情况写的一句人话 + 写的时间。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ObjectNoteView {
    pub text: String,
    #[serde(rename = "writtenAt")]
    pub written_at: i64,
}

/// 任务对话头部的用量（总任务各层合计；子任务自己那份）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskUsageView {
    pub tokens: u64,
    /// 已知部分的合计（美元分）；None = 一层价格都没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_cents: Option<i64>,
    /// 有几层缺价格（部分未知；缺的不补 0、不估）。
    #[serde(default)]
    pub cost_unknown: u32,
    /// 总任务：做到 N/M；子任务/没分步为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u32>,
    /// 干活用时：各项实际在跑的合计（毫秒；和按钟点走的时间线分开）。
    #[serde(default, rename = "busyMs")]
    pub busy_ms: i64,
}

/// 任务这一份模型选择：连接/模型/档，以及三项各自的来源。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskModelChoiceView {
    pub connection: String,
    pub model: String,
    pub effort: String,
    /// specified / role / kind。
    pub connection_source: String,
    pub model_source: String,
    pub effort_source: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskCancellationView {
    /// settling / cancelled / unconfirmed。
    pub state: String,
    /// 给用户看的一句当前事实；未确认时带原因。
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskReadHeader {
    pub id: String,
    /// 总任务最底层叶子进度；子任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<TaskProgressView>,
    /// 生效线事实（总任务）；子任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<crate::work::LineFact>,
    /// 子任务属于哪个总任务；根任务为空。
    #[serde(default, rename = "parentId", skip_serializing_if = "Option::is_none")]
    pub parent_id: Option<String>,
    #[serde(
        default,
        rename = "parentTitle",
        skip_serializing_if = "Option::is_none"
    )]
    pub parent_title: Option<String>,
    /// 用量（总任务各层合计；子任务自己的）；旧任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<TaskUsageView>,
    /// 这个任务的说明（Kind 写）；没写为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<ObjectNoteView>,
    pub title: String,
    pub requirement: String,
    /// 每一版要求的用户原话、版本号、Kind 补充和继承来源；旧任务为空，页面不出「你说的」。
    #[serde(
        default,
        rename = "requirementVersions",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub requirement_versions: Vec<RequirementVersionView>,
    pub dod: String,
    pub cwd: String,
    /// 当前要求版本的写入范围，相对任务 cwd 显示；None = 只读调查任务。
    #[serde(
        default,
        rename = "writeScope",
        skip_serializing_if = "Option::is_none"
    )]
    pub write_scope: Option<String>,
    /// 创建任务时冻结的 bash 开关；旧任务行按 false 读。
    #[serde(default)]
    pub bash: bool,
    /// 任务包缺项（页头「没开跑」的原因）；旧任务/不缺为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// 最近 Attempt 开跑时记下的 rules.version；旧任务/未记录为 None。
    #[serde(
        default,
        rename = "rulesVersion",
        skip_serializing_if = "Option::is_none"
    )]
    pub rules_version: Option<u64>,
    /// 任务取消时间；None = 没取消。
    #[serde(
        default,
        rename = "cancelledAt",
        skip_serializing_if = "Option::is_none"
    )]
    pub cancelled_at: Option<i64>,
    /// 这次取消的收束结果（收束中 / 未确认 / 已取消）；旧取消记录没有，页面照旧。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cancellation: Option<TaskCancellationView>,
    /// 所属项目；None = 个人。
    #[serde(default, rename = "projectId", skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 目录来源：user / project / conversation；旧行 None。
    #[serde(default, rename = "cwdSource", skip_serializing_if = "Option::is_none")]
    pub cwd_source: Option<String>,
    /// 这是一张任务图的总任务；改归属时整张图一起改。
    #[serde(default, rename = "graphRoot")]
    pub graph_root: bool,
    /// 这张任务属于一张任务图（总任务或子任务）；改归属时整张图一起改。
    #[serde(default, rename = "graphMember")]
    pub graph_member: bool,
    /// 创建任务时冻结的模型（只给显示名，切换模型不影响它）。
    pub model: String,
    /// 这一份模型选择的连接/档和三项来源；旧任务没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_choice: Option<TaskModelChoiceView>,
    /// 派给谁（角色 id、名字、冻结的版本/试岗草稿）；None = 默认角色。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TaskRoleView>,
    /// 这张任务来自哪个流程的哪一步（名字现读流程库）；普通任务/旧任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<TaskFlowView>,
    /// 这一步走哪种结果和理由（Kind 写）；还没记为空。
    #[serde(
        default,
        rename = "flowResult",
        skip_serializing_if = "Option::is_none"
    )]
    pub flow_result: Option<TaskFlowResultView>,
    /// 任务冻结的模型能不能看图（目录 input + 用户覆盖在服务端合成；查不到按看不了）。
    #[serde(default, rename = "seesImages")]
    pub sees_images: bool,
    pub tools: Vec<String>,
    pub attempts: u64,
    /// 这个 Attempt 的会话现在真的在跑一轮（不是只开着等报告）；任务菜单只在为 true 时可点。
    #[serde(default)]
    pub running: bool,
    /// 报告后保留的宿主还有后台命令在跑（只停得掉、不再叫醒模型）。
    #[serde(default, rename = "backgroundRunning")]
    pub background_running: bool,
    /// 最近的 Attempt 以「停止」结束、之后没有新的 Attempt：页头固定显示「已停止」。
    #[serde(default)]
    pub stopped: bool,
    /// 最近的 Attempt 以「打断」结束、之后没有新的 Attempt：页头固定显示「被打断了」（D84）。
    #[serde(default)]
    pub interrupted: bool,
    /// 这次任务被启动扫描打断、给 Kind 的 restart 汇报还没送出去：页头显示
    /// 「待 Kind 核实，尚未接续」；送到之后横幅消失，任务仍是「被打断了」。
    #[serde(default, rename = "restartPending")]
    pub restart_pending: bool,
    /// 正在等模型用量恢复；无等待为 None。
    #[serde(default, rename = "usageWait", skip_serializing_if = "Option::is_none")]
    pub usage_wait: Option<TaskReadUsageWait>,
    /// 当前 Attempt 最近一份报告的写入时间（unix 毫秒）；None = 这次 Attempt 还没交报告。
    /// 终态报告后执行者会立刻关掉会话，日志可能没有 turn/end：页面据此判断最后一轮不再在跑。
    #[serde(
        default,
        rename = "reportedAt",
        skip_serializing_if = "Option::is_none"
    )]
    pub reported_at: Option<i64>,
    /// T051：当前 Attempt 最近一份报告的 { state, origin }；None = 还没交报告。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<TaskReadReport>,
    /// T051：写任务、报告 ready、报告的要求版本是当前版本（和 relay 加 card_state:review 同一判断）。
    #[serde(default)]
    pub review: bool,
    /// T051：用户接受记录绑的就是当前版本和这份报告。
    #[serde(default)]
    pub accepted: bool,
    /// T057：程序门事实（命令/版本/最近判定）；用户判门或普通任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<TaskReadGate>,
    /// T057：这一轮程序检查在跑（任务页显示「程序在跑」并在跑哪条）。
    #[serde(default)]
    pub program_running: bool,
    /// T057：正在跑第几条（0 起）；没在跑为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program_index: Option<usize>,
    /// T058：被这个任务的门（被把关任务才有）；用于页头/交付记录在门判定变化时重读。
    #[serde(
        default,
        rename = "guardingGate",
        skip_serializing_if = "Option::is_none"
    )]
    pub guarding_gate: Option<TaskReadGuardingGate>,
}

/// 任务要求的一版：原话/版本/Kind 补充；页面只读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RequirementVersionView {
    /// 1 起。
    pub version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
    #[serde(default, rename = "kindNote", skip_serializing_if = "Option::is_none")]
    pub kind_note: Option<String>,
    /// 子任务/门/里程碑继承总任务时，写总任务标题；根任务为空。
    #[serde(
        default,
        rename = "inheritedFrom",
        skip_serializing_if = "Option::is_none"
    )]
    pub inherited_from: Option<String>,
    /// 诊断用：用户消息的会话+seq，或约定 id；页面不显示。
    #[serde(
        default,
        rename = "quoteSource",
        skip_serializing_if = "Option::is_none"
    )]
    pub quote_source: Option<String>,
}

/// task-read 要哪一份：省略是完整读（原形），header 只要头部。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub enum TaskReadView {
    /// 只读头部：不组装/传输对话事件页、会话统计和账本；没请求的部分用空形状
    /// 表示（events 空列表、stats 缺省、ledger 空），lastSeq 仍是真实日志末端。
    Header,
}

/// task-read：打开任务当前 Attempt 的会话，拿头部和一页事件。
///
/// `beforeSeq` 的语义和 events 一样：页的末端（不含本条）；省略 = 日志末端之后。
/// `lastSeq` 始终是这条会话日志的末端序号（=0 表示日志为空），往上翻页不改它。
/// `view` 省略照旧；显式 header 只读头部，不能和 `beforeSeq` 一起用。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskReadRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "beforeSeq")]
    pub before_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<TaskReadView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TaskReadResponse {
    pub task: TaskReadHeader,
    pub events: Vec<ServiceEvent>,
    #[serde(rename = "lastSeq")]
    pub last_seq: u64,
    /// T051：任务当前 Attempt 的会话统计（和 status 的 stats 同一形状、同一函数算；页面只显示）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<stats::SessionStats>,
    /// T056.2：账本（约束、在用叙述条、历史）；旧任务为空数组，页面不显示。
    #[serde(default)]
    pub ledger: TaskReadLedger,
    /// 这次回的投影；完整读没有这个字段（旧回包照旧）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view: Option<TaskReadView>,
}

/// 任务指派的角色（只给显示和核对；档案内容在团队读口）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskRoleView {
    pub id: String,
    pub name: String,
    /// 最近一次接手实际用的版本；还没开跑时看固定选版，试岗草稿为 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// 这一版是试岗草稿（没有正式版本）。
    #[serde(default, rename = "draft")]
    pub draft: bool,
}

/// 任务来自哪个流程的哪一步；名字在流程库里现读，不抄进任务。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskFlowView {
    #[serde(rename = "flowId")]
    pub flow_id: String,
    pub flow_name: String,
    pub version: u32,
    /// 对应的流程步骤 id；总任务为空。
    #[serde(default, rename = "stepId", skip_serializing_if = "Option::is_none")]
    pub step_id: Option<String>,
    /// 步骤现在的名字；总任务/步骤不在了为空。
    #[serde(default, rename = "stepName", skip_serializing_if = "Option::is_none")]
    pub step_name: Option<String>,
}

/// 一步做完，Kind 记下走哪种结果和理由（只存不判）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskFlowResultView {
    pub outcome: String,
    pub reason: String,
    pub at: i64,
}

/// T058：读一份交付记录；不挂 TaskRead，因为它只在需要时读一次。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskDeliveryRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 结果卡浮框要逐文件差异时才读；交付记录和页面轮询不带它。
    #[serde(rename = "includeDiff", default)]
    pub include_diff: bool,
}

/// T058：交付记录；门任务、总任务、还没交过 Ready 的任务返回 None。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskDeliveryResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivery: Option<crate::delivery::DeliveryRecord>,
    /// includeDiff 时的逐文件差异；交付记录类型和页面那块不变。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<TaskDeliveryDiff>,
}

/// 结果卡浮框的差异：和交付记录同一份开始快照对比，前端只画不另算。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskDeliveryDiff {
    pub files: Vec<TaskDeliveryDiffFile>,
    /// 有一处比不出来：只写这句话，不写「没有改动」，也不出提醒行。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<String>,
}

/// 一个文件的差异；Office/二进制只标「改了」，没有行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskDeliveryDiffFile {
    pub path: String,
    pub is_new: bool,
    pub deleted: bool,
    pub binary: bool,
    pub added: i64,
    pub removed: i64,
    pub lines: Vec<TaskDeliveryDiffLine>,
}

/// 差异的一行：add / del / ctx / hunk；number 是旧/新文件里的行号。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskDeliveryDiffLine {
    pub kind: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
}

/// T055：读一份工作快照；没有参数（窗口用浏览器本地时间算）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
pub struct WorkRequest {}

/// T055：工作页 /「现在」共用的一份工作快照。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WorkResponse {
    /// 服务算这份快照的时刻（unix 毫秒）。
    pub generated_at: i64,
    /// 上板的任务事实（按 created_at 升序）：已确认图的子任务 + 单派任务；
    /// 总任务、未确认图和取消图的子任务都不上。
    pub tasks: Vec<crate::work::TaskFact>,
    /// 五种「等你」项，按固定顺序、同种新的在上。
    pub wait: Vec<crate::work::WaitItem>,
    /// 已确认、没取消的任务图；服务算好每条线的 kind/state/program，页面只排和画。
    pub graphs: Vec<crate::work::WorkGraphFact>,
    /// 每个总任务当前的到线暂停控制摘要；没有为默认空。旧页忽略这个只增字段。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub controls: Vec<crate::work::WorkControlFact>,
    /// 已保存的总任务取消结算摘要；根不在上板 tasks 里，Kind 的 work 读口用这个。
    /// 旧取消记录没有结算事实时为空。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub root_cancellations: Vec<crate::work::WorkCancellationFact>,
}

/// 项目视图。code（首字）和颜色由页面按列表顺序算，不进协议/库。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectView {
    pub id: String,
    pub name: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    pub created_at: i64,
    /// 最近碰过的时间（D168）；页面按它排序、显示最近动过。
    pub touched_at: i64,
    /// 项目色 hex（存在项目事实里，刷新不变）。
    pub color: String,
    /// 项目说明（D182）：Kind 写的一句人话，页面在项目项下面用正文槽显示；旧行没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<ObjectNoteView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ProjectListRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectListResponse {
    pub projects: Vec<ProjectView>,
}

/// 创建项目和更新项目共用的输入形状；更新多一个 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreateRequest {
    pub name: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectCreateResponse {
    pub project: ProjectView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdateRequest {
    pub id: String,
    pub name: String,
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ProjectUpdateResponse {
    pub project: ProjectView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskSetProjectRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// None = 归个人；任务图里改任一任务整张图一起改。
    #[serde(rename = "projectId", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskSetProjectResponse {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(rename = "projectId", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 实际改到的任务 id（任务图是整张图）。
    pub changed: Vec<String>,
}

/// T055.2：组接受的一项（页面勾选时存下的报告与版本）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskAcceptManyRequest {
    pub picks: Vec<crate::work::WorkPick>,
}

/// T055.2：组接受里一项的结果；refused 是给页面直接显示的原因原话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskAcceptManyOutcome {
    pub task_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<String>,
}

/// T055.2：一次组接受的结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TaskAcceptManyResponse {
    /// 这一批接受的时刻（unix 毫秒）。
    pub accepted_at: i64,
    /// 按勾选顺序，一项一条。
    pub outcomes: Vec<TaskAcceptManyOutcome>,
}

/// 停法：立即停，或做完手上这一步再停（D81）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum StopMode {
    Now,
    AfterReport,
}

/// 停一个任务；和 Kind 的 task_stop 走同一个服务方法。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskStopRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub mode: StopMode,
}

/// 停下任务当前这一轮；任务和 Attempt 都留着。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskInterruptRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 页面看到的那一轮；旧调用不带，按接纳点当前在跑的一轮绑定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    /// 页面看到的 Attempt 序号（第几次）；旧调用不带，按任务库当前 Attempt 绑定。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt: Option<u64>,
}

/// 停下这一轮的结果。没在跑时 interrupted 为 false，message 是固定原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskInterruptResponse {
    pub interrupted: bool,
    /// 给页面的固定说明。
    pub message: String,
    /// 按轮停止的正式结论；旧服务或没触发停止时不带，旧页忽略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<TurnStopReceiptView>,
}

/// 一轮停止里一个受管命令的正式结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TurnStopJobView {
    /// 原 job owner 的作业键。
    pub id: String,
    /// 原 owner 的正式收束分类。
    pub outcome: TurnStopJobOutcomeView,
}

/// 原 job owner 对一次停止的正式结果；只增枚举值，旧页忽略。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum TurnStopJobOutcomeView {
    /// 原 job owner 从成功 wait 确认进程已结束。
    Terminated,
    /// 未确认：记录读不出、仍在活动或观察失败。
    Unconfirmed,
}

/// 一轮停止的正式结论；只作附加回执，旧布尔仍只表示接纳。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum TurnStopSettlementView {
    /// 原轮结束记录已提交，本次取消让它以 aborted 收尾，范围内命令都确认结束。
    Stopped,
    /// 原轮在本次停止送达前已自行结束；原结局保留。
    TurnEnded,
    /// 结算未确认：结束记录未提交、命令未确认或观察缺失。
    Unconfirmed,
    /// 没有可停的目标。
    NoTarget,
}

/// 一轮停止的附加回执：目标、结论和本次停掉的命令。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TurnStopReceiptView {
    /// 接纳点绑定的原轮；没有可停目标时不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
    pub settlement: TurnStopSettlementView,
    /// 给页面/终端的固定说明。
    pub message: String,
    /// 本次停止涉及的受管命令；没有命令时为空，由 settlement 说明是否正面确认。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<TurnStopJobView>,
}

/// 任务对话里说一句。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TaskSayRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub text: String,
    /// 用户粘贴的段；和 Kind 对话的 SendRequest 同名同形。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pastes: Vec<String>,
    /// 用户拖进来的文件（已经存进附件仓库）；规则和 Kind 对话一样。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<SendAttachment>,
    /// @ 选中的任务/报告/项目引用片（只增字段）。
    #[serde(default, rename = "objectRefs", skip_serializing_if = "Vec::is_empty")]
    pub object_refs: Vec<SendObjectRef>,
    /// 选中的文字引用（带来源/选区）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub quotes: Vec<SendQuote>,
}

/// 说一句的结果：输入 id 和新 Attempt 编号（在跑时没有新 Attempt）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskSayResponse {
    #[serde(rename = "inputId")]
    pub input_id: String,
    #[serde(
        default,
        rename = "newAttempt",
        skip_serializing_if = "Option::is_none"
    )]
    pub new_attempt: Option<u64>,
}

/// 停任务的结果。没在跑时 stopped 为 false，message 是固定原因；
/// 收尾停插进去之后 stopped 为 true，message 是停法和当前阶段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct TaskStopResponse {
    pub stopped: bool,
    /// 停下之后的阶段（needs_conditions 等），没停下时是当前阶段。
    pub stage: String,
    /// 给页面和 Kind 的完整说明；原因句是固定的。
    pub message: String,
}

/// 失败原因分类：页面失败块按这个分类写文案，不按 code 猜。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum FailureCause {
    /// 凭证问题（401 / 没配 key）；Keyring 问题另算。
    Credential,
    /// 模型侧失败（重试用完/超时/服务错误等）。
    Model,
    /// Keyring 读不出/无法签发；页面失败块说 Keyring 原因、指去设置。
    Keyring,
    /// 模型在设置里被屏蔽：失败块给「换模型」和「去设置」，不重试。
    Masked,
    /// 当前任务的授权暂时不能确认：这一轮没有继续，页面不说成模型故障。
    TaskAuthorizationUnavailable,
}

/// 服务事件：严格来自会话日志事实（seq 连续、type 是日志事件类型、data 是事件字段）。
/// cause 是只增的派生字段：只有 turn/end 的 error 事件带，取值来自日志里的 code，
/// 页面拿它选失败块文案，不在页面上推算。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ServiceEvent {
    pub seq: u64,
    /// 日志事件发生时间（unix 毫秒；页面工作过程开始时间从这里取）。
    pub time: u64,
    #[serde(rename = "type")]
    pub event_type: String,
    #[ts(type = "Record<string, unknown>")]
    pub data: serde_json::Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<FailureCause>,
}

/// 设置页读模型连接（空请求体）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ModelSettingsRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ModelSettingsResponse {
    /// Keyring 视图：旧字段原样保留，页面照旧读。
    pub settings: credentials::KeyringView,
    /// 屏蔽规则的整表（保存时的顺序）。
    #[serde(rename = "disabledModels")]
    pub disabled_models: Vec<String>,
    /// settings.json 读不出来、而且这个进程从没读到过：不知道哪些被屏蔽（所有模型都拒）。
    /// 坏文件但上次读到过为 false：沿用上次读到的表。
    #[serde(rename = "disabledUnknown")]
    pub disabled_unknown: bool,
    /// 与 disabledModels 等长同序：每条规则现在命中的「连接/模型」；一条都不命中的给空表。
    #[serde(rename = "disabledHits")]
    pub disabled_hits: Vec<Vec<String>>,
    /// 每个连接现在存下的厂商列表，键是连接 id（没存过的连接不出现）。
    pub listed: std::collections::BTreeMap<String, ListedModels>,
    /// 看图模型链（顺序即尝试顺序）；空表 = 没填。
    #[serde(rename = "visionModels", default)]
    pub vision_models: Vec<VisionModelRefView>,
    /// 截桌面隐私开关；默认关。
    #[serde(rename = "screenCapture", default)]
    pub screen_capture: bool,
    /// 每个连接每个可选模型的取值和来源（只增可选；旧页忽略）。
    #[serde(
        rename = "resolvedModels",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub resolved_models: Vec<ResolvedModelRow>,
    /// 会断下一轮消息缓存的项和现在受影响的模型（只增可选；旧页忽略）。
    #[serde(
        rename = "cacheInvalidation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_invalidation: Option<CacheInvalidationView>,
    /// 后台用的模型：压缩、做梦各是跟对话/Kind 还是指定一个（只增可选；旧页忽略）。
    #[serde(
        rename = "backgroundModels",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub background_models: Option<BackgroundModelsView>,
}

/// 后台用的模型（压缩、做梦）的读面：每项是跟着还是指定一个，现在实际用谁。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundModelsView {
    pub compaction: BackgroundChoiceView,
    pub dream: BackgroundChoiceView,
}

/// 一个后台用途：设置本身（mode/connection/model/effort）、现在实际会用的和用不了的原因。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundChoiceView {
    /// follow（跟这段对话 / Kind）或 model（指定一个）。
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    /// 现在实际会用的连接/模型/档；follow 时是这段对话（压缩）或 Kind（做梦）的。
    pub current_connection: String,
    pub current_model: String,
    pub current_effort: String,
    /// 指定的和对话这一轮不一致时：「这次用不上对话缓存」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_note: Option<String>,
    /// 指定了但现在用不了的原因（连接没了/没密钥/被屏蔽）；能用的不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// 改后台用的模型：只带要改的那一项；不带 = 这项不动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundModelsUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction: Option<BackgroundChoiceInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dream: Option<BackgroundChoiceInput>,
}

/// 一个后台用途的写入值；mode=follow 时三个字段忽略并清掉。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct BackgroundChoiceInput {
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

/// 会断下一轮消息缓存的几项（推理类型、档位表、选的档）和同一句事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CacheInvalidationView {
    /// 固定一句「下一轮的消息缓存会失效」；设置页和 Kind 卡用同一份。
    pub notice: String,
    /// 哪几项会断缓存（camelCase 字段名；"effort" 指选的档）。
    pub fields: Vec<String>,
    /// 现在这些项被用户改过的模型（只读面填）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub models: Vec<CacheInvalidationModel>,
}

impl CacheInvalidationView {
    pub fn new(fields: Vec<String>, models: Vec<CacheInvalidationModel>) -> Self {
        Self {
            notice: model::resolve::CACHE_BREAK_NOTICE.to_owned(),
            fields,
            models,
        }
    }
}

/// 一个模型的哪几项会断缓存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CacheInvalidationModel {
    pub connection: String,
    pub model: String,
    pub fields: Vec<String>,
}

/// 改一个模型的设置：changes 的键是字段名，值是原始 JSON；null = 恢复目录/下一层。
///
/// 字段名：name/contextWindow/maxTokens/priceInput/priceOutput/priceCacheRead/
/// priceCacheWrite/images/reasoningKind/efforts/effortTable。一次可以改多项；
/// 某一项写坏只退回该项，其他项照写。
///
/// 只写草稿里动过的项：没出现在 changes 的项原样保留（包括打开以后 Kind 改的）。
/// expected 是打开时看到的值（键和 changes 一样），只对 changes 里出现的项比较；
/// 对不上说明打开后被改过，该项不写，回 conflicts。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettingsUpdateRequest {
    pub connection: String,
    pub model: String,
    /// 幂等键：同一个 requestId 只落一次；重复发送返回第一次的回执（duplicate=true）。
    pub request_id: String,
    #[ts(type = "Record<string, unknown>")]
    pub changes: std::collections::BTreeMap<String, serde_json::Value>,
    /// 打开时看到的值（键和 changes 一样）；只比较 changes 里出现的项。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    #[ts(type = "Record<string, unknown>")]
    pub expected: std::collections::BTreeMap<String, serde_json::Value>,
    /// 这次是谁改的：you（用户/设置页）或 kind（Kind 卡）；没带 = you。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<model::resolve::By>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettingsUpdateResponse {
    pub connection: String,
    pub model: String,
    /// 同一 requestId 之前已经落过：这次没写。
    pub duplicate: bool,
    /// 这次真的写进去的项（camelCase 字段名）。
    pub applied: Vec<String>,
    /// 这次恢复成下一层的项。
    pub restored: Vec<String>,
    /// 写坏、没有应用的项和原因；其他项不受影响。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<ModelSettingFailure>,
    /// 打开后被改过、这次没写的项和原因（「已经变了」）；其他项照写。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub conflicts: Vec<ModelSettingFailure>,
    /// 写完之后这一轮会用的取值（读面和 begin_turn 同一个解析）。
    pub resolution: model::resolve::ModelResolution,
    /// 改的是会断消息缓存的项时带同一句事实。
    #[serde(
        rename = "cacheInvalidation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_invalidation: Option<CacheInvalidationView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ModelSettingFailure {
    pub field: String,
    pub reason: String,
}

/// 一个 (连接, 模型) 的这一轮取值；读面和 begin_turn 用同一个解析函数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedModelRow {
    pub connection: String,
    pub model: String,
    pub resolution: model::resolve::ModelResolution,
    /// 每项去掉覆盖以后的值和来源；单项恢复的写命令（null）走同一条解析。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restore: Option<model::resolve::RestoreView>,
}

/// 设置页的一个看图后端：连接 id + 模型 id + 这一条的档和输出上限。
///
/// 读面给实际值（缺省也填上）和来源；写面只认值，填成缺省按「没改」存。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct VisionModelRefView {
    pub connection: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(rename = "maxTokens", default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u64>,
    /// 读面：档的来源（user/default）；写面忽略。
    #[serde(
        rename = "effortSource",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub effort_source: Option<model::resolve::Source>,
    /// 读面：输出上限的来源（user/default）；写面忽略。
    #[serde(
        rename = "maxTokensSource",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub max_tokens_source: Option<model::resolve::Source>,
}

/// 测试看图：对一个链内模型发一张内置测试图，不走备用（协议 36）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct VisionTestRequest {
    pub connection: String,
    pub model: String,
}

/// 测试看图结果：正常（带秒数）/只认文字/限流/超时；不写设置、不写会话。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct VisionTestResponse {
    /// normal | text-only | rate-limited | timeout | error
    pub state: String,
    #[serde(rename = "elapsedMs", default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
    #[serde(
        rename = "retryAfterMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub retry_after_ms: Option<u64>,
    /// 失败态稳定码：VISION_AUTH_FAILED | VISION_BACKEND_ERROR。
    #[serde(rename = "errorCode", default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// 录屏权限状态（协议 36 只读；打开开关时的请求走同一形状）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum ScreenPermissionState {
    Granted,
    Denied,
    Unknown,
}

/// 读/再查一次录屏权限；不弹系统框。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ScreenPermissionRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ScreenPermissionResponse {
    pub state: ScreenPermissionState,
    /// 打开系统设置隐私页的深链。
    #[serde(rename = "settingsUrl")]
    pub settings_url: String,
}

/// 包状态（没装/下载/核对/已装/失败）；设置页和安装卡读同一份。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackageStatusView {
    pub id: String,
    /// 清单里的展示字段（协议 68 只增；旧页忽略）。
    #[serde(default)]
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub license: String,
    /// not-installed | downloading | verifying | installed | failed
    pub state: String,
    #[serde(rename = "doneBytes", default)]
    pub done_bytes: u64,
    #[serde(rename = "totalBytes", default)]
    pub total_bytes: u64,
    /// 装好后占的字节数（tgz 按解开后算）。
    #[serde(rename = "unpackedBytes", default)]
    pub unpacked_bytes: u64,
    #[serde(
        rename = "installedAt",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub installed_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackageStatusRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackageStatusResponse {
    pub packages: Vec<PackageStatusView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackageUninstallRequest {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PackageUninstallResponse {
    pub removed: bool,
}

/// 确认卡动作的进度（协议 36：ActionOutcome 的 note/progress 走这里）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct ActionProgress {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub progress: Option<f64>,
}

/// 一个连接存下的厂商模型列表（获取时按连接存；页面小标签用它）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ListedModels {
    /// 存下这份列表的时间（Unix 秒）。
    #[serde(rename = "fetchedAt")]
    pub fetched_at: u64,
    pub models: Vec<model::catalog::ModelInfo>,
}

/// 整表替换屏蔽规则（空表 = 都不屏蔽）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DisabledModelsSetRequest {
    #[serde(default)]
    pub models: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DisabledModelsSetResponse {
    /// 规范化后的整表：去首尾空白、丢空规则、不分大小写去重，保持原来的顺序。
    pub models: Vec<String>,
}

/// 查一条规则现在匹配到哪些模型、谁在用。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DisabledModelsCheckRequest {
    #[serde(default)]
    pub pattern: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct DisabledModelsCheckResponse {
    /// 现在匹配到的「连接/模型」。
    pub hits: Vec<String>,
    pub users: Vec<DisabledModelUser>,
}

/// 谁在用（只列当前 Kind 对话与新会话；任务、角色、日历以后加）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DisabledModelUser {
    /// 当前 Kind 对话；`running` = 有一轮正在跑。
    KindChat { running: bool },
    /// 新会话会用上一次的选择。
    NewSessions,
}

/// 存/换连接；apiKey 只在请求体里，任何响应不带。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, TS)]
#[ts(optional_fields)]
pub struct ConnectionSaveRequest {
    pub id: String,
    pub name: String,
    pub model: String,
    pub endpoint: String,
    #[serde(rename = "apiKey")]
    pub api_key: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<credentials::ModelRow>>,
    #[serde(default)]
    pub auth_header: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionSaveResponse {
    pub connection: credentials::ConnectionInfo,
}

/// 这一次 `available-models` 是页面「看一眼」，还是用户按了「获取可用模型」。
///
/// 看一眼只补目录字段（价格、窗口、档）：不写盘，也不挪动「新」的基准；获取成功才把这次
/// 的厂商列表存下来。两者混在一起的话，打开选择器或设置页就会把列表存掉，用户看不到「新」。
/// 缺这个字段的旧页面按「获取」处理：它们只有「获取」这一个入口，行为不变。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
#[serde(rename_all = "kebab-case")]
pub enum AvailableModelsMode {
    /// 用户按了「获取可用模型」：厂商返回成功就存下这次的列表，下一次拿它当基准。
    #[default]
    Fetch,
    /// 页面只是要目录字段（价格/窗口/档）：只读，不落盘。
    Query,
}

/// 获取某连接的可用模型。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, TS)]
pub struct AvailableModelsRequest {
    pub id: String,
    /// 看一眼还是获取；见 [`AvailableModelsMode`]。
    #[serde(default)]
    pub mode: AvailableModelsMode,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AvailableModelsResponse {
    pub models: Vec<AvailableModelRow>,
    /// 厂商 /v1/models 是否成功；失败时只给目录/用户模型。
    pub live: bool,
}

/// 可用模型的一行：目录字段（camelCase）不变，另加这次的「新」。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AvailableModelRow {
    #[serde(flatten)]
    pub model: model::catalog::ModelInfo,
    /// 厂商这次给的模型里，上一次存下的列表没见过的那个（从没存过时：内置提供方
    /// 和目录比，自定义地址一条都不标）。
    pub fresh: bool,
    /// 这一行的取值和来源（只增可选；旧页忽略）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolution: Option<model::resolve::ModelResolution>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionDeleteRequest {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionDeleteResponse {
    pub deleted: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct KeyringRelocateRequest {
    pub to: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct KeyringRelocateResponse {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct KeyringReopenRequest {
    pub at: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct KeyringReopenResponse {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct KeyringRestartRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct KeyringRestartResponse {
    pub settings: credentials::KeyringView,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct IssuesRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct IssuesResponse {
    #[serde(rename = "issuedToday")]
    pub issued_today: u64,
    pub issues: Vec<credentials::IssueRecord>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FirstUseRequest {}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FirstUseResponse {
    #[serde(rename = "firstUse")]
    pub first_use: bool,
    #[serde(rename = "keyFile")]
    pub key_file: credentials::KeyFileInfo,
}

/// 查询连接余额/套餐余量（查不到不报错，字段为空）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ConnectionQuotaRequest {
    pub id: String,
}

/// 余额（厂商币种）与套餐余量（MiniMax：5 小时窗口/每周剩余百分比）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionQuotaResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub balance: Option<quota::BalanceInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plan: Option<quota::PlanQuota>,
    /// 查询时间（Unix 秒）。
    #[serde(rename = "checkedAt")]
    pub checked_at: u64,
}

/// 设置页「联网搜索」：读/验证/删 Exa 凭证（空请求体）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExaKeyRequest {}

/// 存/换 Exa 的 key；只在这一次请求体里，任何响应不带正文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExaKeySaveRequest {
    pub key: String,
}

/// Exa 凭证的视图：存没存、保存时间、上次验证结果。没有 key 正文。
pub type ExaKeyResponse = credentials::ToolKeyView;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct AboutReadRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct AboutReadResponse {
    pub version: String,
    pub data_dir: String,
    pub logs_dir: String,
    pub license: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NotificationSettingsReadRequest {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NotificationSettingsUpdateRequest {
    #[serde(default)]
    pub system: Option<bool>,
    #[serde(default)]
    pub decide: Option<bool>,
    #[serde(default)]
    pub know: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct NotificationSettingsResponse {
    pub system: bool,
    pub decide: bool,
    pub know: bool,
    pub permission: String,
    pub platform: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsExportRequest {
    pub range: String,
    #[serde(default)]
    pub include_logs: bool,
    #[serde(default)]
    pub include_records: bool,
    #[serde(default)]
    pub confirmed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct DiagnosticsOpenRequest {
    pub path: String,
}

/// 「在 Finder 中显示」：只接受有本机路径的文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FileRevealRequest {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FileRevealResponse {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct DiagnosticsExportResponse {
    pub path: String,
    pub files: Vec<String>,
    pub bytes: u64,
}

/// 规则只读请求。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RulesReadRequest {}

/// 新建/修改一条规则；id 为空时客户端应自己给稳定 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RuleSaveRequest {
    pub rule: crate::rules::Rule,
}

/// 删除一条规则。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct RulesDeleteRequest {
    pub id: String,
}

/// 规则读回：版本、全部规则、当前冲突。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct RulesReadResponse {
    pub version: u64,
    pub rules: Vec<crate::rules::Rule>,
    pub conflicts: Vec<crate::rules::RuleConflict>,
}

/// 联网搜索的只读请求（读状态/检测都只带空体）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchReadRequest {}

/// 开/关一家服务商（保留 key/地址）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchOpenRequest {
    pub id: String,
}

/// 优先顺序（只保留开着的 id；服务端补全没列的）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchPrioritySetRequest {
    pub ids: Vec<String>,
}

/// 没点名时每家取几条：perProvider=3|5|10（用哪家照 priority）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchScheduleSetRequest {
    pub per_provider: u8,
}

/// 引用一家服务商（删 key/查地址等）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchKeyRequest {
    pub id: String,
}

/// 存/换一家服务商的 key；只在请求体里，响应不回显。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchKeySaveRequest {
    pub id: String,
    pub key: String,
}

/// 改一家的地址；空字符串 = 用内置默认。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchHostSetRequest {
    pub id: String,
    pub host: String,
}

/// 改 SearXNG 的 Basic 认证；密码只进 Keyring，空 = 不改密码。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct WebSearchAuthSetRequest {
    pub id: String,
    #[serde(default)]
    pub user: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// 设置页看到的每家服务商事实；没有 key 正文。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchProviderView {
    pub id: String,
    pub name: String,
    pub key_need: String,
    pub key_site: String,
    pub site: String,
    pub default_host: String,
    pub host: String,
    pub key_saved: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_saved_at: Option<u64>,
    #[serde(default)]
    pub basic_supported: bool,
    #[serde(default)]
    pub basic_user: String,
    #[serde(default)]
    pub basic_saved: bool,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub price_per_search: String,
    #[serde(default)]
    pub domain_filter: bool,
    pub check: credentials::CheckState,
    /// 冷却到几点（Unix 秒）；没有冷却就不写。来源清单和搜索调度用同一份 health。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_until: Option<u64>,
    /// 最近一次失败的原因；成功也不清，页面照实写「最近失败过」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
}

/// 联网搜索设置页的状态。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchReadResponse {
    pub enabled: Vec<String>,
    pub priority: Vec<String>,
    pub schedule: WebSearchScheduleView,
    pub providers: Vec<WebSearchProviderView>,
}

/// 没点名时每家取几条的视图。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct WebSearchScheduleView {
    pub per_provider: u8,
}

impl From<&crate::settings::WebSearchSchedule> for WebSearchScheduleView {
    fn from(value: &crate::settings::WebSearchSchedule) -> Self {
        Self {
            per_provider: value.per_provider,
        }
    }
}

/// 写非密钥设置（settings.json）；只碰非密钥设置，不碰 Keyring/连接。
///
/// 全部字段为 None 时只读当前值（设置页打开时用），不写文件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, TS)]
pub struct SettingsUpdateRequest {
    /// 全局暂停；None = 不改。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused: Option<bool>,
    /// 席位（1–16）；None = 不改。越界由服务拒绝，不写文件。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seats: Option<u8>,
    /// 默认角色的 bash 开关（D85）；None = 不改。只影响之后派的任务。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bash: Option<bool>,
    /// 看图模型链；None = 不改，空表 = 清空。
    #[serde(
        default,
        rename = "visionModels",
        skip_serializing_if = "Option::is_none"
    )]
    pub vision_models: Option<Vec<VisionModelRefView>>,
    /// 截桌面开关；None = 不改。
    #[serde(
        default,
        rename = "screenCapture",
        skip_serializing_if = "Option::is_none"
    )]
    pub screen_capture: Option<bool>,
}

/// 设置 › 执行 的当前值（页面读回用；席位已夹在 1–16）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ExecSettingsView {
    pub paused: bool,
    pub seats: u8,
    /// 默认角色的 bash 开关（D85）；默认关。
    pub bash: bool,
    #[serde(rename = "yellowPct")]
    pub yellow_pct: u8,
    #[serde(rename = "redPct")]
    pub red_pct: u8,
    pub color: bool,
    pub notify: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SettingsUpdateResponse {
    #[serde(rename = "exec")]
    pub exec: ExecSettingsView,
    #[serde(rename = "visionModels", default)]
    pub vision_models: Vec<VisionModelRefView>,
    #[serde(rename = "screenCapture", default)]
    pub screen_capture: bool,
}

/// 页面异常 / 事件流重连上报：只记 web 的 ops，不进会话日志；正文限长由载体截。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorReportRequest {
    /// 上报种类；未知值按 page-error 记。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// 上报结果（页面不读内容；ok = 已记下）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorReportResponse {
    pub ok: bool,
}

/// 选模型（连接、模型、想要的档）；只影响下一轮（D26）。
///
/// 三个字段都可选（协议只增）：None = 保持当前值。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, TS)]
pub struct SessionModelSelectRequest {
    /// 连接 id（Keyring 里的连接）；None = 保持当前连接。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub connection: Option<String>,
    /// 模型 id；None = 保持当前模型。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// 想要的思考档（模型自己的字符串）；None = 保持当前。
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        rename = "effortWanted"
    )]
    pub effort_wanted: Option<String>,
}

/// 选择结果：生效的目标选择（下一轮开始用）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct SessionModelSelectResponse {
    pub connection: String,
    pub model: String,
    #[serde(rename = "effortWanted")]
    pub effort_wanted: String,
    /// 这一轮实际会发的档（没有想要的档时是最近档；页面据此显示并告诉用户）。
    #[serde(rename = "effortActual")]
    pub effort_actual: String,
    /// 换了选的档时带同一句「下一轮的消息缓存会失效」。
    #[serde(
        rename = "cacheInvalidation",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub cache_invalidation: Option<CacheInvalidationView>,
}

/// 确认卡/结果卡上的一个动作：确认一项、暂不，或者门判定的通过/需修正。
///
/// 卡片由 propose_action 或 relay 的 call id 定位；option 是选项 id（暂不、判定不需要）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CardActRequest {
    #[serde(rename = "callId")]
    pub call_id: String,
    pub verb: CardVerb,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub option: Option<String>,
    /// 门「需修正」时用户原话（原样存）；其他动作不用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// T054：结果卡上的报告 id（接受时用卡上那份，不再拿最近报告猜）。
    #[serde(default, rename = "reportId", skip_serializing_if = "Option::is_none")]
    pub report_id: Option<String>,
}

/// 确认卡/结果卡上的按钮；按钮文案和动作由程序定，模型给不了。
///
/// T053：门结果卡用 Pass/NeedsFix 两个程序按钮（needs-fix 带用户原话 note）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum CardVerb {
    Confirm,
    Dismiss,
    Pass,
    NeedsFix,
}

/// 动作的受理结果：已经记过的决定原样带回（重复点击不重复执行）；没有动作时为 None。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct CardActResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<session::CardDecision>,
}

/// T053：门判定的结论（协议层，映射到任务库的 GateConclusion）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
pub enum GateJudgeConclusion {
    Pass,
    NeedsFix,
}

/// T053：用户在一个门结果卡上判定（内部操作；Kind 没有判定工具）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct GateJudgeRequest {
    #[serde(rename = "gateTask")]
    pub gate_task: String,
    #[serde(rename = "gateReport")]
    pub gate_report: String,
    pub conclusion: GateJudgeConclusion,
    /// 需修正时的用户原话；空白当没有。原样存，不截断不改写。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// T053：Kind 让一个任务在原要求里接着做（task_continue）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TaskContinueRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    /// 需要用户原样转交的话（需修正时）；空白当没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 接着做的受理结果：新 Attempt 编号。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct TaskContinueResponse {
    #[serde(rename = "attemptId")]
    pub attempt_id: u64,
}

/// 一条已记下的判定（给页面/测试看的事实）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct GateVerdictView {
    #[serde(rename = "gateReport")]
    pub gate_report: String,
    #[serde(rename = "candidateReport")]
    pub candidate_report: String,
    #[serde(rename = "requirementVersion")]
    pub requirement_version: u32,
    pub conclusion: GateJudgeConclusion,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// T057：判定者（用户/程序）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judged_by: Option<String>,
    /// T057：判定绑定的程序门命令版本；用户判门为 0。
    #[serde(default)]
    pub commands_version: u32,
    pub at: i64,
}

/// 判定结果；「已经变了」时 changed=true、verdict=None（不记判定）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct GateJudgeResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<GateVerdictView>,
    pub changed: bool,
    pub duplicate: bool,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released: Vec<String>,
}

/// 存一份文字附件（data 是 base64 的原始字节）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AttachmentPutRequest {
    pub name: String,
    /// base64 编码的内容；不规范直接拒收（request/invalid）。
    pub data: String,
}

/// 存好后的附件 id（sha256:<64hex>）与字节数。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AttachmentPutResponse {
    pub id: String,
    pub name: String,
    pub bytes: u64,
}

/// 按 id 读回附件。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AttachmentGetRequest {
    pub id: String,
}

/// 读回的附件（文字文件附全文；二进制不进仓库，text 为 None 兼容旧数据）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct AttachmentGetResponse {
    pub name: String,
    pub bytes: u64,
    /// 附件原类型（按扩展名兜底；旧数据没有）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    /// 文字文件附全文；非文字为 None（旧数据兼容口径）。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// 二进制 base64（图片预览/发送用；文字文件不回，避免重复）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
}

/// @ 文件候选（query 是 @ 后面那段；空就是列前面的）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, TS)]
pub struct FileReferencesListRequest {
    #[serde(default)]
    pub query: String,
}

/// 一个候选（绝对路径 + 内容字节数）；Kind 没有工作目录，@ 直接插入绝对路径。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct FileReferenceEntry {
    pub path: String,
    pub bytes: u64,
}

/// @ 菜单里的一个 AIOS 对象候选（只增分组；任务/报告/项目共用）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FileReferenceObject {
    /// task / report / project。
    pub kind: String,
    pub id: String,
    pub title: String,
    /// 任务/报告的要求版本；项目没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    /// 报告所属任务；其他没有。
    #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    /// 项目目标；其他没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal: Option<String>,
}

/// @ 文件候选列表。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default, TS)]
pub struct FileReferencesListResponse {
    pub references: Vec<FileReferenceEntry>,
    /// 任务/报告/项目分组（只增字段，旧页面忽略）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub objects: Vec<FileReferenceObject>,
}

/// 编辑连接，只改 endpoint/model（不换 key）。
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, TS)]
#[ts(optional_fields)]
pub struct ConnectionUpdateRequest {
    pub id: String,
    pub endpoint: String,
    pub model: String,
    #[serde(default)]
    pub preset: Option<String>,
    #[serde(default)]
    pub models: Option<Vec<credentials::ModelRow>>,
    #[serde(default)]
    pub auth_header: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionUpdateResponse {
    pub connection: credentials::ConnectionInfo,
}

/// 撤销 key（连接保留，之后签发失败）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionRevokeRequest {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct ConnectionRevokeResponse {
    pub connection: credentials::ConnectionInfo,
}

/// 记忆页读取（13 篇 4.1 的 M02/M05/M11 查询面）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryReadRequest {
    /// 搜索词；给空就是只读全量视图。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub query: Option<String>,
    /// 页面筛选：personal / project:<id>；None = 全量。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    /// 条目详情：给出时响应里带这一条的修订历史。
    #[serde(default, rename = "itemId", skip_serializing_if = "Option::is_none")]
    pub item_id: Option<String>,
    /// 页面上正显示的小卡 ref：请求按 ref 从库读状态（撤销/已允许/删了）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub refs: Vec<String>,
}

/// 记忆条目（页面/卡片用；字段和库里的视图一一对应）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryItemView {
    pub id: String,
    pub layer: String,
    pub binding: String,
    pub scope: String,
    /// 项目范围时的项目 id；个人/角色为空。
    #[serde(default, rename = "projectId", skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub title: String,
    pub summary: String,
    pub body: String,
    #[serde(rename = "sourceKind")]
    pub source_kind: String,
    #[serde(rename = "sourceRef")]
    pub source_ref: String,
    pub status: String,
    pub revision: u64,
    #[serde(rename = "updatedAt")]
    pub updated_at: i64,
    pub pinned: bool,
    #[serde(rename = "validFrom")]
    pub valid_from: i64,
    #[serde(
        rename = "validUntil",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub valid_until: Option<i64>,
    #[serde(
        rename = "invalidReason",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub invalid_reason: Option<String>,
    #[serde(
        rename = "supersededBy",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub superseded_by: Option<String>,
    #[serde(rename = "possiblyStale")]
    pub possibly_stale: bool,
}

/// 一条日记（只读）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryDiaryView {
    pub id: String,
    pub day: String,
    pub text: String,
    #[serde(rename = "sourceRef")]
    pub source_ref: String,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
}

/// 一条修订（条目详情的历史）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryRevisionView {
    pub revision: u64,
    pub title: String,
    pub body: String,
    pub reason: String,
    /// 这一版是谁改的（user/kind/dream/system）。
    pub actor: String,
    #[serde(
        rename = "dreamRunId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub dream_run_id: Option<String>,
    #[serde(rename = "createdAt")]
    pub created_at: i64,
}

/// 搜索命中：记忆/日记/对话，带出处。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryHitView {
    /// memory / diary / conversation
    pub kind: String,
    /// 记忆或日记的 id；对话命中是会话 id（seq 指回那一轮）。
    pub id: String,
    pub title: String,
    pub snippet: String,
    #[serde(
        rename = "conversationId",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub conversation_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

/// 一张程序卡按 ref 现在的状态（active/accepted/deleted/revoked/failed/running）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryCardStateView {
    pub reference: String,
    pub state: String,
    /// 失败类卡片的一行原因（目前是没跑成的做梦 run.error）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// 做梦的一处改动（明细里能逐处撤）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryDreamChangeView {
    #[serde(rename = "memoryId")]
    pub memory_id: String,
    pub title: String,
    pub action: String,
    pub reason: String,
    #[serde(rename = "beforeRevision")]
    pub before_revision: u64,
    #[serde(rename = "afterRevision")]
    pub after_revision: u64,
    /// 这一处的当前修订还是这次做梦写的那版（用户后来改过就不可撤）。
    pub reversible: bool,
    /// 这一处已经撤销过（整次或单独撤）。
    pub undone: bool,
}

/// 一次做梦的记录（页面明细）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryDreamRunView {
    pub id: String,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(rename = "endedAt")]
    pub ended_at: i64,
    pub outcome: String,
    pub error: String,
    pub model: String,
    /// 这次做梦实际用的档；旧记录没有就空。
    #[serde(default)]
    pub effort: String,
    /// 这次做梦的实际花费；没有用量或没有价格时 None，不补 0。
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    /// 有用量但没价格（页面标未知）。
    #[serde(default)]
    pub unpriced: bool,
    #[serde(rename = "reportJson")]
    pub report_json: String,
    pub changes: Vec<MemoryDreamChangeView>,
}

/// 记忆页的做梦一节。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryDreamView {
    pub enabled: bool,
    pub permit: bool,
    #[serde(rename = "intervalHours")]
    pub interval_hours: u64,
    #[serde(rename = "lastSuccessAt")]
    pub last_success_at: i64,
    #[serde(rename = "nextAt", default, skip_serializing_if = "Option::is_none")]
    pub next_at: Option<i64>,
    /// 现在有没有在做梦（页面「正在整理」用）。
    pub running: bool,
    pub runs: Vec<MemoryDreamRunView>,
}

/// 记忆页读取的完整响应。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MemoryReadResponse {
    pub version: u64,
    #[serde(rename = "aboutYou")]
    pub about_you: Vec<MemoryItemView>,
    pub entries: Vec<MemoryItemView>,
    pub notes: Vec<MemoryItemView>,
    pub diary: Vec<MemoryDiaryView>,
    pub quarantine: Vec<MemoryItemView>,
    pub search: Vec<MemoryHitView>,
    pub cards: Vec<MemoryCardStateView>,
    pub dream: MemoryDreamView,
    #[serde(rename = "itemRevisions")]
    pub item_revisions: Vec<MemoryRevisionView>,
}

/// 一次记忆变更（13 篇 4.1：一次只改一个对象/一处动作）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MemoryActionKind {
    /// 更正一条（出新修订）。
    Correct {
        id: String,
        title: String,
        summary: String,
        body: String,
        reason: String,
    },
    /// 删到隔离区（7 天内能恢复）。
    Delete {
        id: String,
    },
    Restore {
        id: String,
    },
    /// 立即彻底删除（留无明文 tombstone）。
    Forget {
        id: String,
    },
    /// 把一条笔记定下来（产生有约束力的条目，原笔记标记）。
    Pin {
        id: String,
    },
    /// 撤销做梦：只给 memoryId 撤一处；都不给撤最近一次成功。
    UndoDream {
        #[serde(rename = "runId", default, skip_serializing_if = "Option::is_none")]
        run_id: Option<String>,
        #[serde(rename = "memoryId", default, skip_serializing_if = "Option::is_none")]
        memory_id: Option<String>,
    },
    SetDreamEnabled {
        enabled: bool,
    },
    SetDreamInterval {
        hours: u64,
    },
    /// 观察许可：允许/暂不。
    SetPermit {
        allow: bool,
    },
    /// 用户说「马上整理一次」。
    DreamNow,
    /// 替换卡：替换 / 两条都留；在库里的卡状态上原子生效一次。
    ResolveReplace {
        card: String,
        replace: bool,
    },
    /// 关于你草稿卡：保存 / 不用；在库里的卡状态上原子生效一次。
    ResolveAboutDraft {
        card: String,
        save: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryActionRequest {
    pub action: MemoryActionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MemoryActionResponse {
    pub version: u64,
    pub message: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ActionDescribeRequest {
    pub action: String,
    #[ts(type = "Record<string, unknown>")]
    pub details: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ActionFact {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ActionDescribeResponse {
    pub action: String,
    pub facts: Vec<ActionFact>,
    /// 确认身份：预览时由动作算好、原样交回 action-act 的 details（不展示给用户）。
    /// 旧响应没有这个字段，旧页照读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(type = "Record<string, unknown> | undefined")]
    pub details: Option<serde_json::Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ActionActRequest {
    pub action: String,
    #[ts(type = "Record<string, unknown>")]
    pub details: serde_json::Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ActionActResponse {
    pub summary: String,
    #[ts(type = "Record<string, unknown>")]
    pub data: serde_json::Value,
}

/// 能力页：技能列表（不带参数）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillListRequest {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillListResponse {
    pub skills: Vec<SkillRowView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillRowView {
    pub id: String,
    pub name: String,
    #[serde(rename = "when")]
    pub when_text: String,
    pub source_kind: String,
    pub managed: bool,
    pub copies: u32,
    pub uses: u64,
    pub returned: u64,
    pub has_upstream: bool,
    /// Kind / 默认角色 自己用的；步骤候选要排除（.4 只给这一件事）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
    /// 谁在用：角色当前版的技能 + 流程当前版的步骤技能，每次现算，不另存（D129）。
    #[serde(default)]
    pub used_by: SkillUsedByView,
}

/// 能力「谁在用」：角色和流程步骤两处；页面和 Kind 读同一份。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsedByView {
    #[serde(default)]
    pub roles: Vec<SkillUsedByRoleView>,
    #[serde(default)]
    pub steps: Vec<SkillUsedByStepView>,
}

/// 一个角色在用：记 id 和现在的名字；改名后重读就是新名，角色没了照 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsedByRoleView {
    pub role_id: String,
    pub role_name: String,
    /// 停用的角色照列（档案还在），页面在名字后面跟「停用了」；旧数据没有按空读。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TeamRoleStatus>,
}

/// 流程的一步在用：流程 id/名字、步骤 id/名字，都取当前版。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUsedByStepView {
    pub flow_id: String,
    pub flow_name: String,
    pub step_id: String,
    pub step_name: String,
}

/// 能力页：一个技能；place = origin / personal / project:<id>。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillReadRequest {
    #[serde(rename = "skillId")]
    pub skill_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillReadResponse {
    pub skill: SkillReadView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillReadView {
    pub id: String,
    pub name: String,
    pub place: String,
    pub version: u32,
    pub version_label: String,
    pub source_kind: String,
    pub managed: bool,
    pub whole_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_file: Option<String>,
    #[serde(rename = "when")]
    pub when_text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<ObjectNoteView>,
    pub stats: SkillStatsView,
    pub opens: Vec<String>,
    pub files: Vec<SkillFileEntryView>,
    pub missing: Vec<String>,
    pub outside: Vec<String>,
    pub copies: Vec<SkillCopyView>,
    pub origin_versions: Vec<SkillVersionUsageView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream: Option<SkillUpstreamView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub upstream_decision: Option<SkillUpstreamDecisionView>,
    pub acts: Vec<SkillActView>,
    pub rejected_acts: u64,
    pub recent_uses: Vec<SkillUseView>,
    /// Kind / 默认角色 自己用的；页面「给角色配上」和步骤候选都不列。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_by: Option<String>,
    /// 谁在用：角色当前版的技能 + 流程当前版的步骤技能，每次现算，不另存（D129）。
    #[serde(default)]
    pub used_by: SkillUsedByView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUseView {
    pub at: i64,
    pub attempt_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub target_kind: String,
    pub target_id: String,
    pub version: u32,
    pub event: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub judged_by: Option<String>,
    /// 任务标题；任务已经不在时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
    /// 项目名；个人任务为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// 这次 Attempt 的结果（done / fail / returned）；在跑的不列。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// 谁做的（角色 id，取这次 Attempt 实际用的）；个人任务/默认角色为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<String>,
    /// 角色现在的名字（改名后是新名）；角色没了照 id；默认角色写「默认角色」。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillStatsView {
    pub uses: u64,
    pub returned: u64,
    pub copies: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileEntryView {
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub binary: bool,
    pub previewable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopyView {
    pub id: String,
    pub place: String,
    pub version: u32,
    pub base_origin_version: u32,
    pub whole_hash: String,
    pub changes: Vec<SkillChangeView>,
    pub versions: Vec<SkillCopyVersionUsageView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillChangeView {
    pub version: u32,
    pub previous_version: u32,
    pub what: String,
    pub why: String,
    pub from: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
    pub at: i64,
    pub files: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillVersionUsageView {
    pub version: u32,
    pub whole_hash: String,
    pub version_label: String,
    pub created_at: i64,
    pub uses: u64,
    pub returned: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopyVersionUsageView {
    pub version: u32,
    pub whole_hash: String,
    pub base_origin_version: u32,
    pub created_at: i64,
    pub uses: u64,
    pub returned: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamView {
    pub id: i64,
    pub from_version: u32,
    pub to_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_commit: Option<String>,
    pub version_label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    pub title: String,
    pub notes: String,
    pub to_hash: String,
    pub risky: u32,
    pub files: Vec<SkillUpstreamFileView>,
    pub touches: Vec<SkillUpstreamTouchView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamFileView {
    pub path: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_hash: Option<String>,
    pub risky: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamTouchView {
    #[serde(rename = "copyId")]
    pub copy_id: String,
    pub place: String,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillActView {
    pub kind: String,
    pub what: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when_text: Option<String>,
    pub file: String,
    pub quote: String,
    pub runs: Vec<String>,
    pub stale: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamDecisionView {
    pub upstream_id: i64,
    pub origin_id: String,
    pub places: Vec<SkillUpstreamPlaceView>,
    pub never: Vec<String>,
    pub resolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamPlaceView {
    pub place: String,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub choice: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamDecideRequest {
    /// 页面写命令幂等键；旧页面不带也能用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    pub upstream_id: i64,
    pub place: String,
    pub choice: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillUpstreamDecisionResponse {
    pub state: SkillUpstreamDecisionView,
    /// waiting / applied / skipped / needs_merge / needs_pin。
    pub outcome: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_version: Option<u32>,
    pub needs_merge: Vec<String>,
    /// needs_pin 时要先钉住「留旧版」的地方。
    pub needs_pin: Vec<String>,
}

/// 能力页：读一条待确认的导入预览。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportReadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub import_id: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportReadResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview: Option<SkillImportView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportView {
    pub import_id: i64,
    #[serde(rename = "sourceKind")]
    pub source_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, rename = "gitRef", skip_serializing_if = "Option::is_none")]
    pub git_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    pub package_path: String,
    pub created_at: i64,
    pub installed: bool,
    pub skills: Vec<SkillImportSkillView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportSkillView {
    pub skill_id: i64,
    pub scope_path: String,
    pub entry_file: String,
    pub entry_kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_name: Option<String>,
    pub total_bytes: u64,
    pub files: Vec<SkillImportFileEntryView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub draft: Option<SkillImportDraftView>,
    /// 草稿里的名字已经有同名原件。
    pub name_taken: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportFileEntryView {
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub binary: bool,
    pub symlink: bool,
    pub previewable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportDraftView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(rename = "when", default, skip_serializing_if = "Option::is_none")]
    pub when_text: Option<String>,
    pub acts: Vec<SkillActView>,
    pub notes: Vec<String>,
    pub refs: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    pub added: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportFileReadRequest {
    pub import_id: i64,
    pub skill_id: i64,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportFileReadResponse {
    pub file: SkillImportFileView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportFileView {
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub binary: bool,
    pub symlink: bool,
    pub previewable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportSelectionView {
    pub skill_id: i64,
    /// new / save_as / new_version。
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportInstallRequest {
    pub request_id: String,
    pub import_id: i64,
    pub selections: Vec<SkillImportSelectionView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillImportInstallResponse {
    pub installed: Vec<SkillInstalledView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillInstalledView {
    pub origin_id: String,
    pub version: u32,
    pub choice: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub copy_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_upstream_id: Option<i64>,
}

/// 能力页：改一份复制版的一个文本文件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopyChangeRequest {
    pub request_id: String,
    pub copy_id: String,
    pub path: String,
    pub text: String,
    pub what: String,
    pub why: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reference: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopyChangeResponse {
    pub copy_id: String,
    pub version: u32,
    pub change: SkillChangeView,
}

/// 能力页：撤销一份复制版最近一次改动。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopyUndoRequest {
    pub request_id: String,
    pub copy_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillCopyUndoResponse {
    pub copy_id: String,
    pub from_version: u32,
    pub to_version: u32,
    pub copy_removed: bool,
}

/// 能力页：按一版读一个文件；place 同 SkillReadRequest。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileReadRequest {
    #[serde(rename = "skillId")]
    pub skill_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub place: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileReadResponse {
    pub file: SkillFileReadView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SkillFileReadView {
    pub path: String,
    pub size: u64,
    pub executable: bool,
    pub binary: bool,
    pub previewable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// 服务协议版本：只增不改的对外面每次扩展都记在这里，Web ready 帧里带上。
///
/// - 4：第一版；
/// - 5：settings-update（写非密钥设置）。
/// - 6：attachment-put / attachment-get / file-references-list 三个 op，
///   以及 send 的 pastes / attachments 两个字段（后两项随后实现，形状已定）。
/// - 7：tool-call-delta + send.canvas（send.canvas 先加字段）。
/// - 8：屏蔽的模型——`disabled-models-set`、`disabled-models-check`；
///   `model-settings` 的 disabledModels / disabledUnknown / disabledHits / listed；
///   `available-models` 每行的 fresh；`FailureCause` 的 masked；
///   新错误码 settings/unreadable（码表 16）。全是只增字段/值，旧页忽略。
/// - 9：status 带会话的 cwd（页面把工作过程里的路径显示成相对路径）；
///   确认卡的 card-act 操作与 card/decision 事件也是只增的，跟着这个版本一起发
/// - 11：send 加 resultCard（结果卡「要求修改」进 Kind 输入框；消息内容块加 result-card，
///   投给模型是一行「用户要求修改这张结果卡：任务 <id>「标题」，第 N 版要求的结果」）
/// - 12：work（工作页和「现在」共用一份工作快照：全部任务事实 + 五种「等你」项；
///   组接受 task-accept-many 与它同批出）。旧页忽略新增方法，旧服务按未知方法拒绝。
///   （旧页不会发 card-act；旧服务读到这个操作按 request/invalid-json 拒绝）。
///   Exa 凭证的四个操作（exa-key、exa-key-save、exa-key-check、exa-key-delete）和
///   exa/no-key、exa/invalid-key 两个错误码同属只增面，也随这个版本发。
///   旧页忽略新增字段，旧服务的 status 没有它时页面照绝对路径显示。
/// - 10：删 connection-verify；连接的 check 改由保存时拉一次厂商列表写
///   （新连接/换 key 才拉；旧页发这个方法按未知方法拒绝）。
/// - 22：记忆替换卡/关于你草稿卡的两种 resolve 动作（ResolveReplace/ResolveAboutDraft）；
///   记忆条目视图加成立/失效/被替换字段。只增，旧页忽略。
/// - 16：记忆页——memory-read（读关于你/条目/日记/隔离区/做梦/搜索/卡状态）、
///   memory-action（更正/删/恢复/彻底删/定下来/撤销做梦/开关/间隔/许可/马上整理）；
///   推送 memory/changed { version }（seq=0 的合成事件，页面收到重读）。只增，旧页忽略。
///
/// - 52：项目视图带 note {text, writtenAt}（D182 项目说明；只增字段，旧页忽略）。
/// - 55：删联网搜索调度的 mode（平衡/质量/省钱）；WebSearchScheduleSetRequest 与
///   WebSearchScheduleView 只留 perProvider。旧页再发 mode 由 serde 当未知字段忽略，
///   旧设置文件里的 mode 也在读取时忽略。WebSearchProviderView 补 cooldownUntil 与
///   lastFailure（只增字段，旧页忽略）。
/// - 56：里程碑门检查事实（D183/D184）——TaskReadGate.checks 版本链、检查项；
///   TaskReadGateCheck 加 kind/text/passed（只增可选字段，旧页忽略）。
/// - 57：file-reveal 请求/响应；MonitorSnapshotResponse 加 project_rings（只增字段，旧页忽略）。
/// - 58：MonitorSnapshotResponse 加 personalRings（个人任务的环；只增字段，旧页忽略）。
/// - 59：RewindApplied 加 files（恢复文件后的照实说明；只增可选字段，旧页忽略）。
/// - 60：RewindRequest 加 taskId（任务对话的双 Esc 恢复连文件一起退；只增可选字段，
///   旧页忽略，根会话不带它）。
/// - 61：TaskDeliveryRequest 加 includeDiff、TaskDeliveryResponse 加 diff（结果卡浮框读同一份
///   开始快照的逐文件差异；只增可选字段，旧页忽略）。
/// - 62：能力页读口——skill-list / skill-read / skill-file-read；只增，旧页忽略。
/// - 63：能力页上游决定——skill-upstream-decide；只增，旧页忽略。
/// - 64：能力页导入/复制版写命令——skill-import-read / skill-import-file-read /
///   skill-import-install / skill-copy-change / skill-copy-undo；skill-upstream-decide
///   加 requestId 幂等和 needs_pin 结果。只增，旧页忽略。
/// - 65：上下文事实——ContextUsage 加 compactAt/maxOutput/estimated 和八块逐项 sections；
///   assistant/message 的 contextParts 带 used/window/同一份逐项。均为只增可选字段，
///   旧页/旧日志忽略或降级。
/// - 66：能力页「最近用到」——SkillUseView 加 taskTitle/projectName/result（只增可选字段，
///   旧页忽略；页面照原型一个 Attempt 一行）。
/// - 67：压缩后上下文——compaction/summary 加 context（used/window/compactAt/maxOutput/
///   estimated/blocks/sections，只增可选字段；旧页/旧日志忽略，页面等压缩后第一条
///   assistant/message）。
/// - 68：包状态推送——package/status 事件（seq=0，data 是 PackageStatusView；下载进度、
///   核对中、已装、失败都推，设置页的预览插件包行直接用它更新）；PackageStatusView 加
///   name/source/license/unpackedBytes（只增字段，旧页忽略）；另加 office_preview
///   读命令（七态，不另开读字节命令，版本仍是 68）。
/// - 69：团队页首次接内核——team-read（名册；带 roleId 读一个角色的当前版/版本链，
///   带 projectId 只看项目专属）、team-action（入职写第 1 版；同一请求号幂等）和
///   team/changed 事件（只带改了的 roleId）。只增，旧页忽略；69 还含后续角色/流程/能力
///   命令（同一 69 里只追加，不重复升号）。流程页接内核：flow-read / flow-check / flow-action、
///   flows/changed（只带 flowId）和 flow_create/flow_save/flow_archive/flow_restore/
///   flow_replace_role/flow_apply_fixes 六个登记动作；技能变化只发 abilities/changed（只带改了的能力 id）。
///   69 内只增：TeamRoleView 加入职日/履历/手上的事/
///   计数/用不了的技能（TeamRoleWorkView、TeamRoleStatsView、TeamSkillProblemView），
///   TeamRecentView 加交付摘要，TeamExperienceView 加来源任务标题，TeamActionRequest 加
///   decidedBy（改版是谁定的）和 update/set-status 的新动作；SkillRowView/SkillReadView 加 heldBy；
///   再加「谁在用」——SkillRowView/SkillReadView 的 usedBy（SkillUsedByView：roles 的
///   roleId/roleName、steps 的 flowId/flowName/stepId/stepName，只增字段）和 SkillUseView 的
///   roleId/roleName（最近用到第二行，只增可选字段）。用流程：TaskReadHeader.flow（TaskFlowView）
///   /flowResult（TaskFlowResultView）、TaskFact.flow（TaskFlowRef），FlowListView.running/used/
///   projectIds、FlowView.instances（FlowInstanceView，含 values 计数）、FlowNodeView.lastRun
///   （FlowLastRunView）、FlowIssueView/FlowCheckIssueView.action（FlowIssueActionView），
///   flow_step_result 一个 Kind 工具；FlowCheckResponse.nextRuns（FlowNextRunsView：
///   runs 的 at/text 和算不出来的 problem，按起点 id）；全部只增，旧任务按空读。
///   69 内再只增导出导入：share-export/share-import-preview/share-import/share-read/
///   share-delete 五个命令和 share/changed 事件（只带 batchId），Share*View 全是新类型；
///   TeamPersonView 加 knowledge（角色当前版资料 id，只增字段）；导入记录写 share.sqlite。
///
/// - 72：FailureCause 加 task-authorization-unavailable（任务记录暂时读不出来时这一轮
///   以稳定原因失败；不是模型故障，页面不给换模型/重试。只增枚举值，旧页忽略）。
/// - 71：task-read 可选头部投影——TaskReadRequest 加 view（TaskReadView："header"），
///   TaskReadResponse 加 view（只在该投影带）。缺省仍是原完整读（task/events/lastSeq/
///   stats/ledger、翻页和错误语义不变）；显式 header 复用同一份 TaskReadHeader 和用量，
///   不组装/传输事件页、会话统计和账本，events 空列表、stats 缺省、ledger 空形状，
///   lastSeq 仍是真实日志末端；header 与 beforeSeq 互斥并报可读错误。只增可选字段，
///   旧页忽略。
///
/// - 70：模型设置每轮取值——model-settings 加 resolvedModels（ResolvedModelRow：
///   connection/model/resolution）；available-models 每行加 resolution；ModelResolution 含
///   contextWindow/maxTokens/reasoning（kind/efforts/source）/effortTable（variants 的
///   name/body/headers、source）/images，每项带四选一来源 user/catalog/borrowed/default。
///   只增可选字段，旧页忽略。
///   70 内再追加用户改设置：model-settings-update 写命令（ModelSettingsUpdateRequest/
///   Response：requestId 幂等、changes 逐项改或 null 恢复、applied/restored/failed、改后的
///   resolution）；ModelRow 加 reasoningKind/efforts/effortTable（只增可选）；model-settings
///   和 session-model-select 加 cacheInvalidation（CacheInvalidationView：notice/fields/models），
///   只在改推理类型/档位表/选的档时带。只增可选，旧页忽略。
///   70 内再追加读面补齐：ModelResolution 加 name（用户/目录/模型 id）、price
///   （四格各带 user/catalog 来源，不借不默认）和 by（字段→you/kind，只列 user 来源），
///   effortTable 加 edited（和按类型生成的默认表比改过几档）；ResolvedModelRow 加 restore
///   （每项恢复后的值和来源，和写命令 null 恢复同一解析）；model-settings-update 加
///   expected（逐项打开时的值，对不上回 conflicts「已经变了」）和 by（you/kind，默认
///   you），回执加 conflicts；ModelRow 加 overridesBy（只增可选，没写按 you 读）。
///   70 内再追加后台用的模型：model-settings 加 backgroundModels（BackgroundModelsView：
///   compaction/dream 各带 mode/connection/model/effort、现在实际会用的 currentConnection/
///   currentModel/currentEffort、cacheNote「这次用不上对话缓存」和 problem）；
///   background-models-update 写命令（只带要改的 compaction/dream，回同一份读面）；
///   看图每条的 VisionModelRefView 加 effort/maxTokens 和来源 effortSource/maxTokensSource。
///   只增可选字段，旧页忽略。
///   70 内再追加后台花费与用量：MonitorUsageRow/MonitorDayGroup 加 isDream/
///   usageKind（做梦在模型排行/每日组单列）；MemoryDreamRunView 加 effort/costUsd/unpriced
///   （该次做梦的模型档和花费，和监控同源）；会话日志新增 background/usage 事件（看图自动
///   描述的实际连接/模型/档/用量，会话统计从同一份日志读）；tool/result meta 加 visionUsage
///   （看图工具用量）。只增可选字段/新事件，旧页忽略。
///   70 内再追加任务指定模型和档：TaskReadHeader 加 modelChoice（TaskModelChoiceView：
///   connection/model/effort 和三项来源 connectionSource/modelSource/effortSource =
///   specified/role/kind），只在新派的任务上有；task_accept/task_graph_propose 子任务加可选
///   connection/model/effort 参数（Kind 工具参数，不是线上协议类型）；约定触发任务的指定模型存在日历库里、不新增线上字段；旧任务按空读、照旧跑。
///
/// 连接上的旧价格乘数后来整条删掉，不升版本：两个请求里的这个字段本来就可省略，旧页再发
/// 由 serde 当未知字段忽略；响应里少了它，旧页读到 undefined 也不会拿去定价。
///
/// 73：WorkResponse 只增 controls——每个总任务一条到线暂停控制摘要（rootTaskId /
/// requestId（旧行缺省）/ cause / at / state / reason），默认空，旧页忽略；Kind 的
/// aios_query(work) 序列化同一份列表。只增字段，不改既有字段和等待排序。
///
/// 75：取消总任务图只增可选确认身份与结算——cancel_tasks 的 details 可带 scope
/// （预览生成的受影响任务身份集合）；action-describe 请求可带 preview，响应加可选
/// details（原样交给 action-act 回传）；TaskReadHeader 和 Kind 的 TaskFact 加可选
/// cancellation（state / message：settling、cancelled、unconfirmed）；FlowInstanceView
/// 用既有 stateText 显示收束中/未确认/已取消。WorkResponse 只增 rootCancellations
/// （原根 taskId/title + 同一 cancellation state/message：根不在上板 tasks 里，Kind 的
/// aios_query(work) 序列化同一份；旧取消记录为空，不把根放进看板）。旧输入不带 scope
/// 仍只走原授权范围，旧取消记录不带结算照读，旧页忽略新字段。
///
/// 74：停这一轮只增按轮回执——cancel 请求加可选 turn、task-interrupt 请求加可选 turn/attempt
/// （页面带上看到的目标，旧调用仍按接纳点绑定），两个响应加可选 stop（TurnStopReceiptView：
/// turn / settlement（stopped、turn-ended、unconfirmed、no-target）/ message / jobs（id +
/// terminated 或 unconfirmed））。旧布尔 cancelled / interrupted 仍只表示接纳，旧响应缺 stop
/// 照读，旧页忽略新字段；其余停止入口和字段含义不变。
pub const PROTOCOL_VERSION: u64 = 75;

/// 日历读取：不带 appointmentId 读全部；带 week 时额外给那周的计划点。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarReadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub appointment_id: Option<String>,
    /// 区间起点（毫秒，含）；None = 不带区间事实。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<i64>,
    /// 区间终点（毫秒，含）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarReadResponse {
    pub generated_at: i64,
    pub appointments: Vec<CalendarAppointmentView>,
    /// 区间里的运行块（起止/状态词/task_id/turn；约定状态不限）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ranges: Vec<CalendarRunBlock>,
    /// 区间里的计划块（只在用、不密的规则）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub plans: Vec<CalendarPlanBlock>,
    /// 密规则每天计数（跑了几次/没变几次）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dense: Vec<CalendarDenseDay>,
    /// 每条规则的颜色序号（按约定创建先后，6 色循环）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub colors: Vec<CalendarRuleColor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarRunBlock {
    pub id: i64,
    pub appointment_id: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    /// 派出任务的阶段 key；有它时页面用看板同一张词表出词。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage: Option<String>,
    /// 不是派出任务时的固定词（自办块：已完成/在做）。
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarPlanBlock {
    pub appointment_id: String,
    pub title: String,
    pub start: i64,
    pub end: i64,
    pub color: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarDenseDay {
    pub appointment_id: String,
    pub title: String,
    /// 当天本地 0 点（毫秒）。
    pub day: i64,
    pub runs: u32,
    pub unchanged: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarRuleColor {
    pub appointment_id: String,
    pub color: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarAppointmentView {
    pub id: String,
    pub title: String,
    pub condition: String,
    /// 用户原话（创建时用户消息全文）；旧记录没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_text: Option<String>,
    pub rule: String,
    /// 服务翻好的中文触发事实（一次/每天/工作日/…；认不出时是规则原文）。
    pub trigger: String,
    pub timezone: String,
    /// active / paused / ended / cancelled。
    pub status: String,
    pub version: u32,
    /// kind / task。
    pub binding: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bound_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_trigger_at: Option<i64>,
    /// 用户说过的时长（分钟）；没说就没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_minutes: Option<u32>,
    /// 暂停原因（程序写；恢复后清空视图，但版本历史留着）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_reason: Option<String>,
    /// 盯变化的来源（url / file / taskFacts）与目标；没盯就没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watch_target: Option<String>,
    /// 循环任务绑的任务与最多轮数；不是循环就没有。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cycle_max_rounds: Option<u32>,
    /// 发起这条约定的 Kind 轮号；旧记录/迁移可空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_turn: Option<u64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub runs: Vec<CalendarRunView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarRunView {
    pub id: i64,
    pub nominal_at: i64,
    pub manual: bool,
    /// due / manual / changed / report。
    pub trigger: String,
    /// queued / sent / skipped / failed。
    pub result: String,
    pub reason: String,
    pub merged_count: u32,
    pub created_at: i64,
    pub updated_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent_turn: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarWeekPoint {
    pub at: i64,
    pub appointment_id: String,
    /// run（过去有结果的运行）/ plan（以后按规则算的计划点）。
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum CalendarActionKind {
    Pause,
    Resume,
    RunNow,
    Cancel,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarActionRequest {
    pub appointment_id: String,
    pub action: CalendarActionKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct CalendarActionResponse {
    pub appointment: CalendarAppointmentView,
}

/// 根会话不可用的种类：服务照常起，ready 报出来，方法一律拒绝。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum RootUnavailableKind {
    /// 状态文件记过会话 id，但会话日志不见了。
    Lost,
    /// 状态文件损坏 / 版本未知。
    Corrupt,
    /// 另一个进程正持有会话写锁。
    Busy,
    /// 其他打开失败（IO/底层错误）。
    Other,
}

/// 根会话状态：ready 里原样给页面，用于五种说明页。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(tag = "state", rename_all = "kebab-case")]
pub enum RootState {
    Ok,
    Unavailable {
        kind: RootUnavailableKind,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        path: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        line: Option<u64>,
        message: String,
    },
}

/// 上下文占用：服务从日志里的 usage + 模型配置的窗口算，页面不推算。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct ContextUsage {
    pub used: u64,
    pub window: u64,
    /// 压缩点（内核预算算的阈值）；旧帧没有时 None，页面不画。
    #[serde(rename = "compactAt", default, skip_serializing_if = "Option::is_none")]
    pub compact_at: Option<u64>,
    /// 输出预留上限；旧帧没有时 None。
    #[serde(rename = "maxOutput", default, skip_serializing_if = "Option::is_none")]
    pub max_output: Option<u64>,
    /// 八块合计；旧帧没有时 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub estimated: Option<u64>,
    /// 八块上下文；旧服务/旧帧没有时 None，页面降级。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocks: Option<ContextBlocksView>,
    /// 八块逐项；旧服务/旧帧没有时 None，页面只显示总数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sections: Option<Vec<ContextBlockView>>,
}

/// 一块上下文里的一条逐项说明。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ContextBlockItemView {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// 一块上下文的逐项清单；key 决定颜色/块名，数组顺序就是页面顺序。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ContextBlockView {
    pub key: String,
    pub tokens: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<ContextBlockItemView>,
}

/// 八块上下文估算（token；只给页面显示，不进模型请求）。
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ContextBlocksView {
    pub basic: u64,
    pub capability: u64,
    pub role: u64,
    pub memory: u64,
    pub material: u64,
    pub annotations: u64,
    pub history: u64,
    pub tool_results: u64,
}

/// 宿主机的位置（ready 帧的 host）：页面只用 home 把路径缩写成 ~/…。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct HostLocation {
    /// 宿主进程的 HOME（没有就不给；页面只在有值时缩写）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
}

/// ready/status 里给页面的宿主信息（协议版本 + 根会话状态 + 上下文占用 + 宿主位置）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct HostInfo {
    #[serde(rename = "protocolVersion")]
    pub protocol_version: u64,
    #[serde(rename = "sessionId", default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub root: RootState,
    pub context: ContextUsage,
    /// ready 帧加 host: {home}；不加 clientId。
    pub host: HostLocation,
}

/// 监控消耗的范围口径：Today=用户时区当天 0 点起；Last7Days=含今天往前 7 天；Month=当月 1 日起。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum MonitorRange {
    Today,
    Last7Days,
    Month,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MonitorSnapshotRequest {
    pub range: MonitorRange,
    /// IANA 时区名（用户本机）；空/不认识时按 UTC。
    pub timezone: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MonitorTaskRequest {
    #[serde(rename = "taskId")]
    pub task_id: String,
    #[serde(rename = "attemptId", default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<u64>,
}

/// 一条任务/模型/工具/命令的耗用事实。金额没有价时为 None，unpriced=true。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorUsageRow {
    pub key: String,
    pub label: String,
    /// 排行按项目拆：项目 id；个人/Kind 为空。只增字段，旧页面忽略。
    #[serde(rename = "projectId", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 这一行是 Kind 对话（项目筛选要把它排除）。只增字段。
    #[serde(rename = "isKind", default)]
    pub is_kind: bool,
    /// 这一行是做梦用量（模型排行里单独一行；旧行 false）。
    #[serde(rename = "isDream", default)]
    pub is_dream: bool,
    /// 用量类。做梦行是 dream；旧行/普通行不写。
    #[serde(rename = "usageKind", default, skip_serializing_if = "Option::is_none")]
    pub usage_kind: Option<String>,
    pub requests: u64,
    #[serde(rename = "inputTokens")]
    pub input_tokens: u64,
    #[serde(rename = "outputTokens")]
    pub output_tokens: u64,
    #[serde(rename = "cacheReadTokens")]
    pub cache_read_tokens: u64,
    #[serde(rename = "cacheWriteTokens")]
    pub cache_write_tokens: u64,
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: bool,
    /// 工具行「最近一次」：最后一次工具调用的 unix 毫秒；只有工具行有，没采到就不写。
    #[serde(
        rename = "lastUsedAt",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub last_used_at: Option<i64>,
    /// 命令行的失败次数；只有命令行有，没采到就不写。
    #[serde(rename = "failed", default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<u64>,
    /// 命令行的合计时长（毫秒）；只有命令行有，没采到就不写。
    #[serde(
        rename = "durationMs",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub duration_ms: Option<u64>,
}

/// 任务卡/在跑卡共用的一条任务摘要；项目归属先留 Option（None=个人）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorTaskSummary {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub title: String,
    pub state: String,
    pub model: String,
    #[serde(rename = "projectId", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(rename = "attemptId", default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<u64>,
    pub running: bool,
    #[serde(rename = "startedAt", default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(rename = "endedAt", default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    pub requests: u64,
    #[serde(rename = "inputTokens")]
    pub input_tokens: u64,
    #[serde(rename = "outputTokens")]
    pub output_tokens: u64,
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: bool,
    #[serde(rename = "toolCalls")]
    pub tool_calls: u64,
    #[serde(rename = "contextUsed")]
    pub context_used: u64,
    #[serde(rename = "contextWindow")]
    pub context_window: u64,
}

/// 按项目分开的时间环（监控页选了项目时读这一份）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct MonitorProjectRings {
    pub project_id: String,
    pub rings: MonitorRings,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorProject {
    #[serde(rename = "projectId")]
    pub project_id: String,
    pub label: String,
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorRings {
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: bool,
    #[serde(rename = "busyMs")]
    pub busy_ms: u64,
    #[serde(rename = "requestMs")]
    pub request_ms: u64,
    #[serde(rename = "toolMs")]
    pub tool_ms: u64,
    /// 时间环「命令」段：bash call→result 的配对累加（与工具分开）。
    #[serde(rename = "commandMs")]
    pub command_ms: u64,
    pub tokens: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorAnomaly {
    pub kind: String,
    #[serde(rename = "taskId", default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    pub detail: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorRunning {
    pub seats: u64,
    pub running: u64,
    pub queue: u64,
    pub anomalous: u64,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tasks: Vec<MonitorTaskSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorDayGroup {
    /// 项目 id；个人和 Kind 对话为空，用 label 区分。
    #[serde(rename = "projectId", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub label: String,
    /// 这一组是做梦（每日柱/环单独一色）；旧组 false。
    #[serde(rename = "isDream", default)]
    pub is_dream: bool,
    /// 用量类。做梦组是 dream；旧组/普通组不写。
    #[serde(rename = "usageKind", default, skip_serializing_if = "Option::is_none")]
    pub usage_kind: Option<String>,
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorDay {
    /// 用户时区下的 YYYY-MM-DD。
    pub day: String,
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: u64,
    #[serde(rename = "inputTokens")]
    pub input_tokens: u64,
    #[serde(rename = "outputTokens")]
    pub output_tokens: u64,
    pub requests: u64,
    #[serde(rename = "toolCalls")]
    pub tool_calls: u64,
    #[serde(rename = "commandCalls")]
    pub command_calls: u64,
    /// 日柱按项目叠色：项目组 + 个人 + Kind 对话（projectId 空）分开算。
    #[serde(default)]
    pub groups: Vec<MonitorDayGroup>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorSnapshotResponse {
    pub range: MonitorRange,
    pub timezone: String,
    #[serde(rename = "generatedAt")]
    pub generated_at: i64,
    /// 用户时区下按事件 time 落天的模型/工具/命令事实；范围外的天不出现。
    #[serde(default)]
    pub days: Vec<MonitorDay>,
    #[serde(default)]
    pub tasks: Vec<MonitorTaskSummary>,
    #[serde(default)]
    pub projects: Vec<MonitorProject>,
    #[serde(default)]
    pub models: Vec<MonitorUsageRow>,
    #[serde(default)]
    pub tools: Vec<MonitorUsageRow>,
    #[serde(default)]
    pub commands: Vec<MonitorUsageRow>,
    pub rings: MonitorRings,
    /// 每个项目自己的时间环；Kind 对话不算进项目（10 篇 :561）。
    #[serde(
        rename = "projectRings",
        default,
        skip_serializing_if = "Vec::is_empty"
    )]
    pub project_rings: Vec<MonitorProjectRings>,
    /// 个人任务的环（无项目、不含 Kind）；E2：选「个人」时只读这一份。
    #[serde(rename = "personalRings", default)]
    pub personal_rings: MonitorRings,
    #[serde(default)]
    pub anomalies: Vec<MonitorAnomaly>,
    pub running: MonitorRunning,
    #[serde(default)]
    pub queue: Vec<MonitorTaskSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorTaskInfo {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub title: String,
    pub state: String,
    pub model: String,
    #[serde(rename = "projectId", default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    pub running: bool,
    #[serde(
        rename = "writeScope",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub write_scope: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorAttempt {
    #[serde(rename = "attemptId")]
    pub attempt_id: u64,
    #[serde(rename = "startedAt")]
    pub started_at: i64,
    #[serde(rename = "endedAt", default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    #[serde(rename = "sessionId", default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<String>,
    pub requests: u64,
    #[serde(rename = "inputTokens")]
    pub input_tokens: u64,
    #[serde(rename = "outputTokens")]
    pub output_tokens: u64,
    #[serde(rename = "costUsd", default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    pub unpriced: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct MonitorContextParts {
    #[serde(rename = "fixedBlock")]
    pub fixed_block: u64,
    #[serde(rename = "toolDefinitions")]
    pub tool_definitions: u64,
    #[serde(rename = "taskBookMessages")]
    pub task_book_messages: u64,
    #[serde(rename = "modelReplies")]
    pub model_replies: u64,
    #[serde(rename = "toolResults")]
    pub tool_results: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorTodo {
    pub content: String,
    pub status: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
pub struct MonitorTaskResponse {
    pub task: MonitorTaskInfo,
    #[serde(default)]
    pub attempts: Vec<MonitorAttempt>,
    #[serde(
        rename = "contextParts",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub context_parts: Option<MonitorContextParts>,
    #[serde(default)]
    pub todo: Vec<MonitorTodo>,
    #[serde(default)]
    pub events: Vec<ServiceEvent>,
}

/// 插件列表请求（无参数）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PluginListRequest {}

/// 打开/关掉一个插件；id 只认 office。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PluginSetRequest {
    pub id: String,
    pub enabled: bool,
}

/// 插件页的一张卡（只有官方 Office）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PluginView {
    pub id: String,
    pub name: String,
    pub description: String,
    /// 插件开着/关着。
    pub enabled: bool,
    /// Skill 摘要（进目录的那份说明）。
    pub skill_summary: String,
    /// 官方插件的数据目录（绝对路径；生成物在 library）。
    pub data_dir: String,
}

/// 插件列表。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct PluginListResponse {
    pub plugins: Vec<PluginView>,
}

/// 读一个 Office 文件字节；路径与附件 id 二选一。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FileReadBytesRequest {
    /// 根会话工作目录或 <data>/library/office 内的路径（相对 cwd；绝对路径也必须在受控根内）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 附件仓库 id（sha256:...）。
    #[serde(
        default,
        rename = "attachmentId",
        skip_serializing_if = "Option::is_none"
    )]
    pub attachment_id: Option<String>,
}

/// 文件字节与预览需要的元信息。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
pub struct FileReadBytesResponse {
    pub mime: String,
    /// base64 后的文件字节。
    pub bytes_base64: String,
    /// 原始字节数。
    pub size: u64,
    /// 内容版本（附件用 sha256；路径用 mtime+size）。
    pub content_version: String,
    /// docx/pptx 读到的文字（不含版式）；xlsx 或读不出来时 None。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

/// 预览一个 Office 文件；路径与附件 id 二选一（同 file_read_bytes）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OfficePreviewRequest {
    /// 根会话工作目录或 <data>/library/office 内的路径（相对 cwd；绝对路径也必须在受控根内）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// 附件仓库 id（sha256:...）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attachment_id: Option<String>,
    /// 交付记录/结果卡里的相对路径属于哪个任务：相对路径在 cwd 找不到时，
    /// 再按 <data>/library/office/<taskId>/ 找（同一份文件，仍在受控根内）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

/// 预览结果：七态之一。页面按 state 选文案；ready 的 PDF 字节走 file_read_bytes。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct OfficePreviewResponse {
    /// plugin-off | unsupported-format | unopenable | password | no-package | ready |
    /// not-converted
    pub state: String,
    /// 原文件字节数；插件没开/没读到文件时 0。
    #[serde(default)]
    pub size: u64,
    /// 原文件内容版本（sha256:<hex>）；引用时带版本用。
    #[serde(default)]
    pub content_version: String,
    /// 转好了的页数。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pages: Option<u32>,
    /// 文件声明但本机没有的字体（有替身也列）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing_fonts: Vec<String>,
    /// 缓存的 PDF 绝对路径；页面拿它走 file_read_bytes 读字节。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pdf_path: Option<String>,
    /// 打不开/没转成的原因。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// 团队页：读名册；带 roleId 时同时读一个角色的当前版和版本链；带 projectId 时只看该项目专属。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamReadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
}

/// 名册的一行：名册只读这一份，工作列和最近交付从带角色 id 的任务推。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamPersonView {
    pub id: String,
    pub name: String,
    pub color: String,
    pub summary: String,
    pub status: TeamRoleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    #[serde(default)]
    pub skills: Vec<String>,
    /// 当前版角色带的资料 id：导出时写「知识：××（没带）」用，只读。
    #[serde(default)]
    pub knowledge: Vec<String>,
    pub current_version: u32,
    /// 手上的事：有在跑/排队中的任务。
    #[serde(default)]
    pub working: bool,
    /// 在做的那件事（任务名）；空着为 None。
    #[serde(
        default,
        rename = "workingTask",
        skip_serializing_if = "Option::is_none"
    )]
    pub working_task: Option<String>,
    /// 最近交了什么；结果词只有通过、打回后通过、打回、在等你看。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent: Option<TeamRecentView>,
}

/// 名册上「最近交了什么」一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamRecentView {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub title: String,
    /// 结果词：通过 / 打回后通过 / 打回 / 在等你看。
    pub word: String,
    /// 交付时间（Unix 毫秒）。
    pub at: i64,
    /// 交了什么（报告摘要）；名册上「交了 …」用。
    #[serde(default)]
    pub summary: String,
}

/// 名册 + 可选的角色详情。角色详情和名册用同一份角色事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamReadResponse {
    pub generated_at: i64,
    pub people: Vec<TeamPersonView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<TeamRoleView>,
}

/// 一个角色的身份、版本链和档案六页的派生事实（履历/手上的事/计数/技能来源）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamRoleView {
    pub id: String,
    pub status: TeamRoleStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    pub current_version: u32,
    pub versions: Vec<TeamVersionView>,
    /// 第 1 版的写入时间（入职日）；草稿没有正式版本时为 0。
    #[serde(default)]
    pub joined_at: i64,
    /// 履历：从带这个角色 id 的任务推，新的在前。
    #[serde(default)]
    pub works: Vec<TeamRoleWorkView>,
    /// 手上的事：在做、在等你看的，和履历同一份事实。
    #[serde(default)]
    pub active: Vec<TeamRoleWorkView>,
    #[serde(default)]
    pub stats: TeamRoleStatsView,
    /// 当前版的技能：来源（内置/你装的/项目专属）和现在用不了的原因。
    #[serde(default)]
    pub skill_facts: Vec<TeamSkillFactView>,
}

/// 档案履历里的一个任务事实；从带角色 id 的任务推，不另存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamRoleWorkView {
    #[serde(rename = "taskId")]
    pub task_id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_name: Option<String>,
    /// 结果词：通过 / 打回后通过 / 打回 / 在等你看 / 在做。
    pub word: String,
    /// 在做 = 最近一次开跑的时间；交了的 = 交付或判定的时间。
    pub at: i64,
    /// 交了什么；还在做、没有报告时为空。
    #[serde(default)]
    pub gives: String,
    /// 打回时写的原因（用户原话）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    /// 流程「X」› 某一步；任务来源字段还没接时为空。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub where_text: Option<String>,
    /// 派这件活时的要求原文；试岗重做要按它再派一次。
    #[serde(default)]
    pub requirement: String,
    /// 派这件活时的 DoD 原文。
    #[serde(default)]
    pub dod: String,
}

/// 档案概况的三个数；和履历同一份派生。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamRoleStatsView {
    pub done: u32,
    pub delivered: u32,
    pub bounced: u32,
}

/// 当前版配的一项技能：来源和用不了的原因；都从能力库的现场读。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamSkillFactView {
    pub skill: String,
    /// 内置 / 你装的 / 项目专属 / 能力页里没有。
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

/// 一版角色的完整修订；每版都能读回当时写的全部字段。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamVersionView {
    pub version: u32,
    pub schema_version: u32,
    pub name: String,
    pub color: String,
    pub summary: String,
    pub responsible: String,
    pub how: String,
    pub self_check: String,
    pub not_do: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<TeamModelView>,
    #[serde(default)]
    pub write_files: bool,
    #[serde(default)]
    pub run_commands: bool,
    #[serde(default)]
    pub knowledge: Vec<TeamKnowledgeView>,
    #[serde(default)]
    pub experience: Vec<TeamExperienceView>,
    pub change: TeamChangeView,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamModelView {
    pub connection: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamKnowledgeView {
    pub material_id: String,
    pub mode: TeamKnowledgeMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamExperienceView {
    pub task_id: String,
    pub task_version: u32,
    #[serde(default)]
    pub note: String,
    /// 来源任务现在的标题；任务不在了为空，照 id 显示。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamChangeView {
    pub summary: String,
    pub reason: String,
    pub decided_by: TeamDecidedBy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum TeamRoleStatus {
    Probation,
    Active,
    Disabled,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum TeamDecidedBy {
    User,
    KindApproved,
    Onboarding,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
pub enum TeamKnowledgeMode {
    Look,
    Carry,
}

/// 角色写入：入职写第 1 版；update 改出一版；set-status 停用/启用（另有草稿动作）。
/// 页面按钮和 Kind 卡带同一份 details；同一个 requestId 重试只生效一次，不能为空。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamActionRequest {
    /// onboard（默认，新角色入职）/ probation（先试岗）/ onboard-draft / discard-draft /
    /// update（改一版）/ set-status（停用/启用）。
    #[serde(default = "default_team_action")]
    pub action: String,
    pub request_id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub summary: String,
    #[serde(default)]
    pub responsible: String,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub self_check: String,
    #[serde(default)]
    pub not_do: String,
    #[serde(default)]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<TeamModelView>,
    #[serde(default)]
    pub write_files: bool,
    #[serde(default)]
    pub run_commands: bool,
    #[serde(default)]
    pub knowledge: Vec<TeamKnowledgeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// 已有草稿的 id（onboard-draft / discard-draft / update / set-status 用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_id: Option<String>,
    /// 改版时要求匹配的期望版本；过期拒绝。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
    /// 改版的「改了什么」/「为什么」；为什么必填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_reason: Option<String>,
    /// set-status 的目标状态（只收在职/停用）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TeamRoleStatus>,
    /// 用户的原话，写进第 1 版的「为什么」；程序核过非空。
    #[serde(default)]
    pub original_words: String,
    /// 改版是谁定的：页面直接改 = user；Kind 起草、你点头 = kind-approved；缺省 user。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<TeamDecidedBy>,
}

fn default_team_action() -> String {
    "onboard".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamActionResponse {
    pub role_id: String,
    pub version: u32,
    /// 动作后的角色状态；旧调用方不用。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<TeamRoleStatus>,
    pub summary: String,
    pub receipt: TeamReceiptView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct TeamReceiptView {
    pub request_id: String,
    pub action: String,
    pub role_id: String,
    pub version: u32,
    pub created_at: i64,
}

/* ───────────────────────── 流程 ───────────────────────── */

/// 流程页：不带 flowId 读列表；带 flowId 同时读一张流程（同一份事实给页面和 Kind）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowReadRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
}

/// 列表 + 可选的编辑器事实。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowReadResponse {
    pub generated_at: i64,
    pub flows: Vec<FlowListView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow: Option<FlowView>,
}

/// 列表一张卡：名字、版本、来源、角色、在跑、用过、能做成的事、小线路图、零件。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowListView {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub source_kind: String,
    pub source: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub archived: bool,
    /// 图里出现的角色 id；页面照团队现在的名字显示。
    #[serde(default)]
    pub role_ids: Vec<String>,
    /// 在跑几轮——从带流程来源、已确认、还没全关的任务图推，不存实例。
    #[serde(default)]
    pub running: u32,
    /// 用过几次——从带流程来源、已经全关（完成或取消）的任务图推。
    #[serde(default)]
    pub used: u64,
    /// 这些实例落在哪些项目上（项目页右栏筛「用到的流程」用）。
    #[serde(default, rename = "projectIds")]
    pub project_ids: Vec<String>,
    /// 重算过线路的图（小线路图用）。
    pub graph: FlowGraphView,
    pub values: Vec<FlowValueView>,
}

/// 编辑器一张流程：当前版、版本链、检查、能做成的事和步骤里的角色/技能 id。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowView {
    pub id: String,
    pub name: String,
    pub version: u32,
    pub source_kind: String,
    pub source: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub archived: bool,
    pub versions: Vec<FlowVersionView>,
    /// 重算过线路的当前图；位置不在这里。
    pub graph: FlowGraphView,
    pub values: Vec<FlowValueView>,
    pub checks: FlowCheckView,
    #[serde(default)]
    pub role_ids: Vec<String>,
    #[serde(default)]
    pub skill_ids: Vec<String>,
    /// 照这个流程跑过的每一轮（从任务图推；全关的也算，最多最近 20 轮）。
    #[serde(default)]
    pub instances: Vec<FlowInstanceView>,
    /// 每个「到点开」起点的接下来 5 次，按节点 id；和 flow-check 同一份，页面和 Kind 照抄。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub next_runs: std::collections::BTreeMap<String, FlowNextRunsView>,
}

/// 一轮流程实例——总任务图的事实，不另存。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowInstanceView {
    /// 总任务 id（工作页按它打开这一轮）。
    pub id: String,
    pub name: String,
    /// 建图时固定的流程版本。
    pub version: u32,
    /// run / wait / done。
    pub state: String,
    pub state_text: String,
    #[serde(default, rename = "projectId", skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(
        default,
        rename = "projectName",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_name: Option<String>,
    #[serde(
        default,
        rename = "projectColor",
        skip_serializing_if = "Option::is_none"
    )]
    pub project_color: Option<String>,
    /// 每件事（起点 id）按任务计数：在途几件、这周交出几件。
    #[serde(default)]
    pub values: std::collections::BTreeMap<String, FlowValueCountView>,
    /// 实例态在图上标的进度：步骤 id → done / wait / run / todo。
    #[serde(default, rename = "nodeStates")]
    pub node_states: std::collections::BTreeMap<String, String>,
}

/// 一件事在一轮里的计数（只是任务条数，不是价值账，D112/D127）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowValueCountView {
    pub inflight: u32,
    pub done: u32,
    pub unit: String,
}

/// 一步「上次运行」——最近一次实际收到、交出、走了哪条（不会跑的空着）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowLastRunView {
    /// 最近一次报告 / Attempt 结束的时刻（毫秒）。
    pub at: i64,
    /// 那一次 Attempt 用了多久（毫秒）；没有结束时间按 0。
    #[serde(default, rename = "tookMs")]
    pub took_ms: u64,
    /// 收到：上游交给它的东西（一步一行）。
    #[serde(default)]
    pub ins: Vec<FlowRunRowView>,
    /// 交出：最近一份 ready 报告的摘要。
    #[serde(default)]
    pub outs: Vec<FlowRunRowView>,
    /// Kind 记的「走了哪条」；还没记为空。
    #[serde(default)]
    pub went: String,
    /// Kind 写的理由。
    #[serde(default)]
    pub why: String,
    /// 这一轮的那件任务（页面「完整过程在这一轮的任务里看」）。
    #[serde(default, rename = "taskId", skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowRunRowView {
    pub name: String,
    pub value: String,
}

/// 一条检查的修法不是自动补图，而是打开页面上的那个动作（例如换角色）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowIssueActionView {
    /// 现在只有 replace_role：把图里这个角色换掉并存新版本。
    pub kind: String,
    #[serde(rename = "roleId")]
    pub role_id: String,
    #[serde(rename = "roleName")]
    pub role_name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowVersionView {
    pub version: u32,
    pub schema_version: u32,
    pub note: String,
    pub decided_by: String,
    pub created_at: i64,
}

/// 能做成的一件事。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowValueView {
    pub id: String,
    pub index: u32,
    pub color: String,
    pub name: String,
    pub drafted: bool,
    pub trigger: String,
    pub takes: String,
    pub gives: String,
    pub steps: Vec<String>,
    pub shared: Vec<FlowSharedView>,
    pub feeds: Vec<String>,
    pub fed_by: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowSharedView {
    pub with: String,
    pub steps: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowCheckView {
    pub errors: Vec<FlowIssueView>,
    pub infos: Vec<FlowIssueView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowIssueView {
    pub id: String,
    pub ref_id: String,
    pub message: String,
    pub fix_label: String,
    /// error / info。
    pub kind: String,
    /// 这条检查的修法是页面上的一个动作（换角色），不是自动补图。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<FlowIssueActionView>,
}

/// 编辑器送一张图来算：能做成的事、十三条检查和每条的一键补结果。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowCheckRequest {
    pub graph: FlowGraphView,
    /// 流程名字：只有一个起点、起点又没写「这一轮做成什么」时，事情的名字用它。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowCheckResponse {
    /// 重算过线路的图；页面照着画，不自算。
    pub graph: FlowGraphView,
    pub values: Vec<FlowValueView>,
    pub errors: Vec<FlowCheckIssueView>,
    pub infos: Vec<FlowCheckIssueView>,
    /// 一键补全部之后的图；没有可补的不带。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_graph: Option<FlowGraphView>,
    /// 每个「到点开」起点的接下来 5 次，按节点 id；页面只显示，不算。
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub next_runs: std::collections::BTreeMap<String, FlowNextRunsView>,
}

/// 起点「接下来 5 次」的一次：时刻和按起点时区写好的显示。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowNextRunView {
    /// 时刻（毫秒，UTC 时间线）。
    pub at: i64,
    /// 按起点时区写好的写法，例如「12-04 周五 09:00」；页面照抄。
    pub text: String,
}

/// 一个「到点开」起点的接下来几次；算不出来时 runs 空着并带 problem。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowNextRunsView {
    #[serde(default)]
    pub runs: Vec<FlowNextRunView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowCheckIssueView {
    pub id: String,
    pub ref_id: String,
    pub message: String,
    pub fix_label: String,
    pub kind: String,
    /// 按这一条补完之后的图；补不了为空（例如要让 Kind 先补）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fixed_graph: Option<FlowGraphView>,
    /// 修法是页面上的动作（换角色）时给这一份。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<FlowIssueActionView>,
}

/// 流程写入：页面按钮和 Kind 确认卡带同一份 details；同一个 requestId 重试只生效一次。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowActionRequest {
    /// create（默认）/ save / archive / restore / replace-role / apply-fixes。
    #[serde(default = "default_flow_action")]
    pub action: String,
    pub request_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flow_id: Option<String>,
    /// save/archive/restore/replace-role/apply-fixes 要带；过期拒绝。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_version: Option<u32>,
    /// create/save 改名字用；save 不传就保留旧名字。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// create 的来源：builtin / user / imported；缺省 user。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// create/save 的整张图；create 不传就写一张只有起点和终点的空图。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph: Option<FlowGraphView>,
    /// 这一版改了什么；save 缺省写「手动改了 N 处」由页面填。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    /// user / kind-approved；缺省 user。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<String>,
    /// archive/restore 的目标。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived: Option<bool>,
    /// replace-role：把哪个角色 id 换成哪个。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_role: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_role: Option<String>,
}

fn default_flow_action() -> String {
    "create".to_owned()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowActionResponse {
    pub flow_id: String,
    pub version: u32,
    pub summary: String,
    pub receipt: FlowReceiptView,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowReceiptView {
    pub request_id: String,
    pub action: String,
    pub flow_id: String,
    pub version: u32,
    pub created_at: i64,
}

/// 一版流程的整张图（协议形状和原型 flows.ts 对齐；位置只在本机，读回时为空）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowGraphView {
    #[serde(default)]
    pub lines: Vec<FlowLineView>,
    #[serde(default)]
    pub nodes: Vec<FlowNodeView>,
    #[serde(default)]
    pub edges: Vec<FlowEdgeView>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowPositionView {
    pub x: f64,
    pub y: f64,
}

// 位置是有限坐标；Eq 只给包含它的图做相等比较用。
impl Eq for FlowPositionView {}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowLineView {
    pub id: String,
    pub index: u32,
    pub name: String,
    #[serde(default)]
    pub what: String,
    pub color: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowNodeView {
    pub id: String,
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<FlowPositionView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub who: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub skills: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recv: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub give: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dod: Vec<FlowDodView>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fan: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<FlowLimitView>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rhythm: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default)]
    pub user: bool,
    #[serde(default)]
    pub ext: bool,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "loop")]
    pub loop_: Option<FlowLoopView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub members: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub rule: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fail: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ins: Vec<FlowInView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outs: Vec<FlowOutView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outcomes: Vec<FlowOutcomeView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<FlowAskView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over: Option<FlowRefView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_fail: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub goal: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub goal_by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub schedule: Option<FlowScheduleView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub vars: Vec<FlowVarView>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub result: Vec<FlowInView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto: Option<String>,
    /// 这一步最近一次实际跑的事实（从任务推）；还没跑过为空。
    ///
    /// 只在读口下发：页面把图送回来算检查/保存时，这一份是派生物，不收。
    #[serde(
        default,
        rename = "lastRun",
        skip_serializing_if = "Option::is_none",
        skip_deserializing
    )]
    pub last_run: Option<FlowLastRunView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowDodView {
    pub text: String,
    pub auto: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowRefView {
    pub node: String,
    pub out: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowInView {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none", rename = "ref")]
    pub ref_: Option<FlowRefView>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowOutView {
    pub name: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub list: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowOutcomeView {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub when: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowAskView {
    #[serde(default)]
    pub show: String,
    #[serde(default)]
    pub fields: Vec<FlowOutView>,
    pub days: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowScheduleView {
    pub freq: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub every: Option<u32>,
    #[serde(default)]
    pub time: String,
    #[serde(default)]
    pub days: Vec<u32>,
    #[serde(default)]
    pub cron: String,
    #[serde(default)]
    pub tz: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowVarView {
    pub name: String,
    #[serde(rename = "type")]
    pub type_: String,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowLoopView {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<u32>,
    #[serde(default)]
    pub until: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowLimitView {
    pub max: u32,
    pub parallel: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct FlowEdgeView {
    pub id: String,
    pub source: String,
    pub target: String,
    #[serde(default)]
    pub line_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_ids: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
}
/// 设置›执行的新任务默认红线阈值/开关；None = 不改。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ExecLinesUpdateRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub yellow_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub red_pct: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notify: Option<bool>,
}

/* ───────────── 导出导入（.aios，09 篇 8.1，D138/D139） ───────────── */

/// 导出时页面选中的一项；用到的角色/技能由服务补齐。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SharePick {
    /// flow / role / skill。
    pub kind: String,
    pub id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareExportRequest {
    /// 同一个请求号重试只写一个文件（文件名里的时间取第一次）。
    #[serde(default)]
    pub request_id: String,
    #[serde(default)]
    pub items: Vec<SharePick>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareExportResponse {
    pub path: String,
    pub file_name: String,
    pub items: u32,
    #[serde(default)]
    pub files: Vec<String>,
    pub bytes: u64,
}

/// 导入预览/导入：给文件字节（base64），或者给一个内置模板的 key。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportPreviewRequest {
    #[serde(default)]
    pub file_name: String,
    /// 文件字节的 base64；template 有值时不用。
    #[serde(default)]
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
}

/// 「要连什么」的一行；have=false 就是「还没连上」。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareNeedView {
    pub what: String,
    #[serde(default)]
    pub how: String,
    #[serde(default)]
    pub used_by: String,
    #[serde(default)]
    pub have: bool,
}

/// 同名的一项：本地已有的是哪个、什么版本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareConflictView {
    pub local_id: String,
    #[serde(default)]
    pub version: String,
}

/// 预览里的一项。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct SharePreviewItemView {
    pub id: String,
    /// flow / role / skill。
    pub kind: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub knowledge: Vec<String>,
    #[serde(default)]
    pub permissions_included: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict: Option<ShareConflictView>,
    #[serde(default)]
    pub needs: Vec<ShareNeedView>,
}

/// 格式版本不对：整份拒收，什么都没写。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareRejectView {
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<u32>,
    pub supported: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportPreviewResponse {
    pub file_name: String,
    #[serde(default)]
    pub from_name: String,
    pub created_at: i64,
    pub format_version: u32,
    #[serde(default)]
    pub items: Vec<SharePreviewItemView>,
    #[serde(default)]
    pub needs: Vec<ShareNeedView>,
    #[serde(default)]
    pub missing: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rejected: Option<ShareRejectView>,
    #[serde(default)]
    pub template: bool,
}

/// 同名这一项怎么处理：copy = 另存一份，version = 作为新版本。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportChoice {
    /// 文件里那一项原来的 id。
    pub item_id: String,
    /// copy / version。
    pub mode: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportRequest {
    pub request_id: String,
    #[serde(default)]
    pub file_name: String,
    #[serde(default)]
    pub data: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub template: Option<String>,
    #[serde(default)]
    pub choices: Vec<ShareImportChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportedItemView {
    pub id: String,
    pub kind: String,
    pub name: String,
    pub local_id: String,
    /// created / new-version。
    pub mode: String,
    #[serde(default)]
    pub source_version: String,
    #[serde(default)]
    pub needs: Vec<ShareNeedView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareImportResponse {
    pub batch_id: String,
    #[serde(default)]
    pub items: Vec<ShareImportedItemView>,
    #[serde(default)]
    pub missing: u32,
    pub summary: String,
}

/// 来源标/「删掉这批」读的一行。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareBatchItemView {
    pub kind: String,
    pub name: String,
    pub local_id: String,
    #[serde(default)]
    pub source_version: String,
    pub mode: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub before_version: Option<u32>,
    #[serde(default)]
    pub needs: Vec<ShareNeedView>,
    /// 角色导入先落草稿：预览/结果里给「入职」；入职后这里是 active。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role_status: Option<TeamRoleStatus>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareBatchView {
    pub id: String,
    pub file: String,
    #[serde(default)]
    pub from_name: String,
    pub created_at: i64,
    #[serde(default)]
    pub items: Vec<ShareBatchItemView>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareTemplateView {
    pub key: String,
    pub title: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareReadRequest {}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareReadResponse {
    #[serde(default)]
    pub batches: Vec<ShareBatchView>,
    #[serde(default)]
    pub templates: Vec<ShareTemplateView>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareDeleteRequest {
    pub request_id: String,
    pub batch_id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
pub struct ShareDeleteResponse {
    pub batch_id: String,
    #[serde(default)]
    pub deleted: u32,
    pub summary: String,
}
