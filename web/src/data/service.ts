// T007.3/4：页面与 aios-dev serve 的线上客户端（只加页面要用的方法/帧）。
// 协议事实：POST /api {method,...} → Response；WS /ws 先 ready 再事件/agent 帧。
// T025：线上类型由 Rust 生成（crates/service/src/protocol.rs、crates/web/src/connection.rs），
// 生成物在 ./generated/；这里只留页面自己的输入形状和请求胶水，不再手写协议字段。

import { apiErrorReason } from './errors';
import type { AttachmentGetResponse } from './generated/AttachmentGetResponse';
import type { AttachmentPutResponse } from './generated/AttachmentPutResponse';
import type { AvailableModelsResponse } from './generated/AvailableModelsResponse';
import type { BackgroundModelsUpdateRequest } from './generated/BackgroundModelsUpdateRequest';
import type { BackgroundModelsView } from './generated/BackgroundModelsView';
import type { Call } from './generated/Call';
import type { CardActResponse } from './generated/CardActResponse';
import type { CardVerb } from './generated/CardVerb';
import type { ConnectionInfo } from './generated/ConnectionInfo';
import type { ConnectionQuotaResponse } from './generated/ConnectionQuotaResponse';
import type { ConnectionSaveRequest } from './generated/ConnectionSaveRequest';
import type { ConnectionUpdateRequest } from './generated/ConnectionUpdateRequest';
import type { DisabledModelsCheckResponse } from './generated/DisabledModelsCheckResponse';
import type { EventsResponse } from './generated/EventsResponse';
import type { FileReferenceEntry } from './generated/FileReferenceEntry';
import type { FileReferenceObject } from './generated/FileReferenceObject';
import type { FirstUseResponse } from './generated/FirstUseResponse';
import type { Frame } from './generated/Frame';
import type { IssuesResponse } from './generated/IssuesResponse';
import type { MemoryActionKind } from './generated/MemoryActionKind';
import type { MemoryActionResponse } from './generated/MemoryActionResponse';
import type { MemoryReadResponse } from './generated/MemoryReadResponse';
import type { KeyringView } from './generated/KeyringView';
import type { ModelSettingsResponse } from './generated/ModelSettingsResponse';
import type { ModelSettingsUpdateRequest } from './generated/ModelSettingsUpdateRequest';
import type { ModelSettingsUpdateResponse } from './generated/ModelSettingsUpdateResponse';
import type { MonitorRange } from './generated/MonitorRange';
import type { MonitorSnapshotResponse } from './generated/MonitorSnapshotResponse';
import type { MonitorTaskResponse } from './generated/MonitorTaskResponse';
import type { ProjectCreateRequest } from './generated/ProjectCreateRequest';
import type { ProjectCreateResponse } from './generated/ProjectCreateResponse';
import type { ProjectListResponse } from './generated/ProjectListResponse';
import type { ProjectUpdateRequest } from './generated/ProjectUpdateRequest';
import type { ProjectUpdateResponse } from './generated/ProjectUpdateResponse';
import type { TaskSetProjectResponse } from './generated/TaskSetProjectResponse';
import type { TeamReadRequest } from './generated/TeamReadRequest';
import type { FlowActionRequest } from './generated/FlowActionRequest';
import type { ShareDeleteRequest } from './generated/ShareDeleteRequest';
import type { ShareDeleteResponse } from './generated/ShareDeleteResponse';
import type { ShareExportRequest } from './generated/ShareExportRequest';
import type { ShareExportResponse } from './generated/ShareExportResponse';
import type { ShareImportPreviewRequest } from './generated/ShareImportPreviewRequest';
import type { ShareImportPreviewResponse } from './generated/ShareImportPreviewResponse';
import type { ShareImportRequest } from './generated/ShareImportRequest';
import type { ShareImportResponse } from './generated/ShareImportResponse';
import type { ShareReadResponse } from './generated/ShareReadResponse';
import type { FlowActionResponse } from './generated/FlowActionResponse';
import type { FlowCheckRequest } from './generated/FlowCheckRequest';
import type { FlowCheckResponse } from './generated/FlowCheckResponse';
import type { FlowReadRequest } from './generated/FlowReadRequest';
import type { FlowReadResponse } from './generated/FlowReadResponse';
import type { TeamReadResponse } from './generated/TeamReadResponse';
import type { Response } from './generated/Response';
import type { RewindResponse } from './generated/RewindResponse';
import type { DiagnosticsExportResponse } from './generated/DiagnosticsExportResponse';
import type { NotificationSettingsResponse } from './generated/NotificationSettingsResponse';
import type { AboutReadResponse } from './generated/AboutReadResponse';
import type { Rule } from './generated/Rule';
import type { RulesReadResponse } from './generated/RulesReadResponse';
import type { RootState } from './generated/RootState';
import type { ServiceAnswer } from './generated/ServiceAnswer';
import type { SessionModelSelectRequest } from './generated/SessionModelSelectRequest';
import type { SessionModelSelectResponse } from './generated/SessionModelSelectResponse';
import type { ExecSettingsView } from './generated/ExecSettingsView';
import type { ExecLinesUpdateRequest } from './generated/ExecLinesUpdateRequest';
import type { SettingsUpdateRequest } from './generated/SettingsUpdateRequest';
import type { SettingsUpdateResponse } from './generated/SettingsUpdateResponse';
import type { PluginListResponse } from './generated/PluginListResponse';
import type { FileReadBytesRequest } from './generated/FileReadBytesRequest';
import type { FileReadBytesResponse } from './generated/FileReadBytesResponse';
import type { CancelResponse } from './generated/CancelResponse';
import type { OfficePreviewRequest } from './generated/OfficePreviewRequest';
import type { OfficePreviewResponse } from './generated/OfficePreviewResponse';
import type { PluginSetRequest } from './generated/PluginSetRequest';
import type { StatusResponse } from './generated/StatusResponse';
import type { StopMode } from './generated/StopMode';
import type { TaskDeliveryResponse } from './generated/TaskDeliveryResponse';
import type { TaskInterruptResponse } from './generated/TaskInterruptResponse';
import type { TaskAcceptManyResponse } from './generated/TaskAcceptManyResponse';
import type { TaskSayResponse } from './generated/TaskSayResponse';
import type { TaskStopResponse } from './generated/TaskStopResponse';
import type { ToolKeyView } from './generated/ToolKeyView';
import type { WorkResponse } from './generated/WorkResponse';
import type { SkillListResponse } from './generated/SkillListResponse';
import type { SkillReadResponse } from './generated/SkillReadResponse';
import type { SkillFileReadResponse } from './generated/SkillFileReadResponse';
import type { SkillUpstreamDecisionResponse } from './generated/SkillUpstreamDecisionResponse';
import type { SkillImportReadResponse } from './generated/SkillImportReadResponse';
import type { SkillImportFileReadResponse } from './generated/SkillImportFileReadResponse';
import type { SkillImportInstallRequest } from './generated/SkillImportInstallRequest';
import type { SkillImportInstallResponse } from './generated/SkillImportInstallResponse';
import type { SkillCopyChangeResponse } from './generated/SkillCopyChangeResponse';
import type { SkillCopyUndoResponse } from './generated/SkillCopyUndoResponse';
import type { WebSearchReadResponse } from './generated/WebSearchReadResponse';

// 页面从这里按名字取线上类型；类型本体只有 Rust 一份。
export type { AvailableModelRow } from './generated/AvailableModelRow';
export type { CardDecision } from './generated/CardDecision';
export type { DisabledModelUser } from './generated/DisabledModelUser';
export type { FailureCause } from './generated/FailureCause';
export type { KeyFileInfo } from './generated/KeyFileInfo';
export type { ModelRow } from './generated/ModelRow';
export type { RootState } from './generated/RootState';
export type { ServiceEvent } from './generated/ServiceEvent';
export type { CardVerb };
export type { ConnectionInfo };
export type { ConnectionQuotaResponse };
export type { ExecSettingsView };
export type { PluginView } from './generated/PluginView';
export type { FileReferenceEntry };
export type { FileReferenceObject };
export type { Frame };
export type { StopMode };
export type { TaskStopResponse };
export type { KeyringView };
export type { MemoryActionKind };
export type { MemoryActionResponse };
export type { MemoryDreamChangeView } from './generated/MemoryDreamChangeView';
export type { MemoryDreamRunView } from './generated/MemoryDreamRunView';
export type { MemoryDreamView } from './generated/MemoryDreamView';
export type { MemoryHitView } from './generated/MemoryHitView';
export type { MemoryItemView } from './generated/MemoryItemView';
export type { MemoryReadResponse };
export type { MemoryRevisionView } from './generated/MemoryRevisionView';
export type { ModelSettingsResponse };
export type { MonitorRange } from './generated/MonitorRange';
export type { MonitorSnapshotResponse } from './generated/MonitorSnapshotResponse';
export type { MonitorTaskResponse } from './generated/MonitorTaskResponse';
export type { MonitorTaskSummary } from './generated/MonitorTaskSummary';
export type { MonitorUsageRow } from './generated/MonitorUsageRow';
export type { MonitorContextParts } from './generated/MonitorContextParts';
export type { MonitorDay } from './generated/MonitorDay';
export type { MonitorAttempt } from './generated/MonitorAttempt';
export type { MonitorTaskInfo } from './generated/MonitorTaskInfo';
export type { MonitorTodo } from './generated/MonitorTodo';
export type { ServiceAnswer };
export type { StatusResponse };
export type { ToolKeyView };

// T009.5：ready 帧给的宿主 home；页面把显示的路径缩写成 ~/…，不改服务端事实。
let hostHomeValue: string | null = null;

export function setHostHome(home: string | null | undefined): void {
  hostHomeValue = home && home.length > 0 ? home.replace(/\/$/, '') : null;
}

/** 把宿主机上的绝对路径缩写成 ~/…（只用于显示；拼给服务端的路径不变）。 */
export function displayPath(raw: string | null | undefined): string {
  if (!raw) return '';
  const home = hostHomeValue;
  if (!home) return raw;
  if (raw === home) return '~';
  if (raw.startsWith(home + '/')) return '~' + raw.slice(home.length);
  return raw;
}

export class ServiceHttpError extends Error {
  status: number;
  code?: string;
  /** 服务端 error body 的 message（给「原因」这类要带事实的降级文案用）。 */
  detail?: string;
  constructor(status: number, message: string, code?: string, detail?: string) {
    super(message);
    this.status = status;
    this.code = code;
    this.detail = detail;
  }
}

// T008 r4 #1：页面任何调用拿到 401 都进令牌说明页；401 的判断只在这一处。
let onUnauthorized: (() => void) | null = null;

export function setUnauthorizedHandler(handler: () => void): void {
  onUnauthorized = handler;
}

export interface ServiceTarget {
  origin: string;
  token: string;
}

/** 页面访问同源服务；认证靠首页换到的签名 cookie（D49/T006.F2）。 */
export function serviceTarget(): ServiceTarget {
  return { origin: window.location.origin, token: '' };
}

/** 按方法从生成的调用面取请求/返回；方法名或字段写错，tsc 直接报。 */
type CallOf<M extends Call['method']> = Extract<Call, { method: M }>;
type ResponseOf<M extends Call['method']> = Extract<Response, { method: M }>;

async function post<M extends Call['method']>(body: CallOf<M>): Promise<ResponseOf<M>> {
  const target = serviceTarget();
  const response = await fetch(`${target.origin}/api`, {
    method: 'POST',
    credentials: 'same-origin',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify(body),
  });
  if (response.status === 401) {
    onUnauthorized?.();
    throw new ServiceHttpError(response.status, '登录已失效：请重新打开终端里打印的地址');
  }
  if (!response.ok) {
    // T009.2：/api 错误体是 {code,message,details?}；页面只显示对照表的中文原因，不显示码/状态。
    let code: string | undefined;
    let detail: string | undefined;
    try {
      const body = (await response.json()) as { code?: unknown; message?: unknown };
      if (typeof body.code === 'string') code = body.code;
      if (typeof body.message === 'string') detail = body.message;
    } catch {
      // 非 JSON 错误体：走通用原因。
    }
    throw new ServiceHttpError(response.status, apiErrorReason(code), code, detail);
  }
  // 线上入口的断言之一：响应体就是 Response 里这个方法的分支。
  return (await response.json()) as ResponseOf<M>;
}

/** T011.6：页面没接住的异常、事件流重连，报给服务记监控（限长；失败静默，不阻塞页面）。 */
export async function reportMonitor(
  kind: 'page-error' | 'page-reconnect',
  message: string,
): Promise<void> {
  try {
    await post({ method: 'monitor-report', kind, message: message.slice(0, 512) });
  } catch {
    // 监控是尽力而为；页面不因上报失败改变行为。
  }
}

/** 发消息（requestId 是幂等键：重发同一个 id 不会让 Kind 收到两次）。 */
/** T013.4：发消息时可选带粘贴段与附件引用（服务端拼成用户消息的块）。 */
export interface SendAttachmentRef {
  id: string;
  name: string;
  bytes: number;
  /** 原类型（旧页面/旧日志没有）。 */
  mime?: string | null;
  /** 发出那一刻的转述状态（omitted / paraphrased:<model>）；历史展示用。 */
  sentAs?: string | null;
}

export interface SendOptions {
  /** 用户粘贴的段（每段一个块）。 */
  pastes?: string[];
  /** 用户拖进来的文件（已存进附件仓库）。 */
  attachments?: SendAttachmentRef[];
  /** @ 选中的任务/报告/项目引用片。 */
  objectRefs?: ObjectRefRef[];
  /** 选中文字引用：带来源的走服务端 Quote 块；不带来源的仍拼进正文（旧路）。 */
  quotes?: { text: string; source?: ObjectRefRef | null }[];
  /** T015.4：画布按钮放进输入框的那一句带着画布身份（id + 标题）；自己写的不带。 */
  canvas?: { id: string; title: string };
  /** T054.2：结果卡「要求修改」带进输入框的那张卡。 */
  resultCard?: SendResultCardRef;
  /** （N2）：一次放回多条结果卡/画布标记，按顺序发送。 */
  resultCards?: SendResultCardRef[];
  canvases?: { id: string; title: string }[];
  /** D118：页面 Kind 的程序来源标记（只带路径/标题/组，不塞页面数据）。 */
  source?: { path: string; title: string; group: string };
}

/** @ 选中的一个 AIOS 对象（任务/报告/项目）；消息里画成引用片。 */
export interface ObjectRefRef {
  kind: string;
  id: string;
  title: string;
  version?: number | null;
  taskId?: string | null;
}

/** T054.2：随消息带进 Kind 输入框的结果卡（任务 id + 标题 + 要求版本）。 */
export interface SendResultCardRef {
  taskId: string;
  title: string;
  version: number;
}

/** T013.7：把一段文字文件存进附件仓库（base64）；二进制会拒收。 */
export async function attachmentPut(name: string, base64Data: string): Promise<AttachmentPutResponse> {
  return post({ method: 'attachment-put', name, data: base64Data });
}

/** T013.7：按 id 读回附件（文字文件给全文；二进制 text 为空）。 */
export async function attachmentGet(id: string): Promise<AttachmentGetResponse> {
  return post({ method: 'attachment-get', id });
}

/** T013.7：按打的字列 @ 文件候选（服务端 BFS + 排序）。 */
export async function fileReferences(
  query: string,
): Promise<{ references: FileReferenceEntry[]; objects: FileReferenceObject[] }> {
  const response = await post({ method: 'file-references-list', query });
  return { references: response.references ?? [], objects: response.objects ?? [] };
}

/** 在 Finder 里显示一个有本机路径的文件（内核只定位，不打开内容）。 */
export async function fileReveal(path: string): Promise<{ path: string }> {
  return post({ method: 'file-reveal', path });
}

export async function sendMessage(
  content: string,
  requestId: string,
  options: SendOptions = {},
): Promise<void> {
  await post({
    method: 'send',
    requestId,
    content,
    // 服务端缺省就是 follow-up；显式给，生成的请求类型要求这个字段。
    delivery: 'follow-up',
    pastes: options.pastes ?? [],
    attachments: options.attachments ?? [],
    objectRefs: options.objectRefs ?? [],
    quotes: options.quotes ?? [],
    // （N2）：多条放回按顺序走列表；单条旧字段不再重复发（服务端两套都收）。
    resultCards: options.resultCards ?? [],
    canvases: options.canvases ?? [],
    ...(options.source ? { source: options.source } : {}),
  });
}

/** 记忆页读取（M02/M05/M11）：关于你/条目/日记/隔离区/做梦/搜索/小卡状态。 */
export async function memoryRead(
  request: { query?: string; itemId?: string; refs?: string[]; scope?: string } = {},
): Promise<MemoryReadResponse> {
  return post({
    method: 'memory-read',
    ...(request.query !== undefined ? { query: request.query } : {}),
    ...(request.itemId !== undefined ? { itemId: request.itemId } : {}),
    ...(request.scope !== undefined ? { scope: request.scope } : {}),
    refs: request.refs ?? [],
  });
}

/** 记忆变更（一次一个对象/一处动作）。 */
export async function memoryAction(action: MemoryActionKind): Promise<MemoryActionResponse> {
  return post({ method: 'memory-action', action });
}

/** 取消当前轮（T007.5 停止按钮 / Esc；服务端取消正在跑的一轮并保留已做的）。 */
export async function cancelTurn(turn?: number): Promise<CancelResponse> {
  return post({ method: 'cancel', ...(turn === undefined ? {} : { turn }) });
}

/** question/answered 的回答形状（按问题 id）；线上回答用 ServiceAnswer（questionId）。 */
export interface AskAnswer {
  id: string;
  selected: string[];
  custom?: string;
}

/** 整批回答（T007.6）：每题 {questionId, selected[], custom?}，一次调用覆盖一批。 */
export async function answerQuestions(answers: ServiceAnswer[]): Promise<void> {
  await post({ method: 'answer', answers });
}

/** 整批不答（T007.6）：撤掉当前全部待答问题，模型收到用户没答后照常收尾。 */
export async function dismissQuestions(): Promise<void> {
  await post({ method: 'dismiss-questions' });
}

/** 点确认卡：服务跑核对和执行，记一条 card/decision；重复点击返回已经记下的那条。 */
export async function cardAct(
  callId: string,
  verb: CardVerb,
  option?: string,
  note?: string,
  reportId?: string,
): Promise<CardActResponse> {
  return post({
    method: 'card-act',
    callId,
    verb,
    ...(option ? { option } : {}),
    ...(note === undefined ? {} : { note }),
    ...(reportId === undefined || reportId === '' ? {} : { reportId }),
  });
}

/** 手动压缩（T007.8）：把之前的对话换成一份摘要，原文留在日志里。 */
export async function compactThread(commandId: string): Promise<void> {
  await post({ method: 'compact', commandId });
}

/** 回退菜单的候选（最后一次压缩之后、可见的用户消息，最新在下）。 */
export async function rewindList(taskId?: string): Promise<RewindResponse> {
  return post({
    method: 'rewind',
    action: 'list',
    ...(taskId === undefined ? {} : { taskId }),
  });
}

/** 执行一个回退动作；被拒时服务端回可读原因。taskId 只在任务对话里给。 */
export async function rewindApply(
  action: 'restore' | 'summarize-from' | 'summarize-up-to',
  fromSeq: number,
  taskId?: string,
): Promise<RewindResponse> {
  return post({
    method: 'rewind',
    action,
    fromSeq,
    ...(taskId === undefined ? {} : { taskId }),
  });
}

export async function recheckRoot(): Promise<RootState> {
  const response = await post({ method: 'recheck' });
  // T009.5：根不可用时页面没有 ready 帧；recheck 也带 host.home，说明页的路径照样缩写。
  setHostHome(response.host.home);
  return response.root;
}

/** task-read：任务对话的头部 + 一页事件（只读；beforeSeq 往回翻，省略 = 日志末端）。 */
export async function taskRead(taskId: string, beforeSeq?: number) {
  return post({
    method: 'task-read',
    taskId,
    ...(beforeSeq === undefined ? {} : { beforeSeq }),
  });
}

/** task-read 的头部投影：同一个命令，只要头部，不传输事件页、统计和账本。 */
export async function taskReadHeader(taskId: string) {
  return post({ method: 'task-read', taskId, view: 'header' as const });
}

/** T058：读一份交付记录（只读；不挂 task-read，页面按需读一次）。 */
export async function taskDelivery(
  taskId: string,
  includeDiff = false,
): Promise<TaskDeliveryResponse> {
  return post({ method: 'task-delivery', taskId, includeDiff });
}

/** 停一个任务；Kind 的 task_stop 走同一个服务方法。 */
export async function taskStop(taskId: string, mode: StopMode): Promise<TaskStopResponse> {
  return post({ method: 'task-stop', taskId, mode });
}

/** T028.5：任务对话里的粘贴段与附件（和 Kind 对话的 SendOptions 同名同形）。 */
export type TaskSayOptions = Pick<SendOptions, 'pastes' | 'attachments' | 'objectRefs' | 'quotes'>;

/**
 * T028.5：在任务对话里说一句。在跑时插进这一轮；停了/失败了就在原会话开新 Attempt。
 * 全局暂停时服务端先把这句话排着（响应照收）。
 */
export async function taskSay(
  taskId: string,
  text: string,
  options: TaskSayOptions = {},
): Promise<TaskSayResponse> {
  const pastes = options.pastes ?? [];
  const attachments = options.attachments ?? [];
  const objectRefs = options.objectRefs ?? [];
  const quotes = options.quotes ?? [];
  return post({
    method: 'task-say',
    taskId,
    text,
    ...(pastes.length > 0 ? { pastes } : {}),
    ...(attachments.length > 0 ? { attachments } : {}),
    ...(objectRefs.length > 0 ? { objectRefs } : {}),
    ...(quotes.length > 0 ? { quotes } : {}),
  });
}

/** 停下这一轮（不结束 Attempt、不出卡）；Esc 和输入框旁的停止都走这里。
 *  页面带上它看到的那一轮/Attempt；旧调用不带，服务端按接纳点绑定。 */
export async function taskInterrupt(
  taskId: string,
  seen: { turn?: number; attempt?: number } = {},
): Promise<TaskInterruptResponse> {
  return post({
    method: 'task-interrupt',
    taskId,
    ...(seen.turn === undefined ? {} : { turn: seen.turn }),
    ...(seen.attempt === undefined ? {} : { attempt: seen.attempt }),
  });
}

/** events：往回翻一页日志（T006.16c 的轮对齐预算；打开/往上翻用）。 */
export async function fetchEventsPage(options: {
  beforeSeq?: number;
  maxMessages?: number;
  minMessages?: number;
  minTurns?: number;
}): Promise<EventsResponse> {
  return post({ method: 'events', ...options });
}

/* ───────────────────────── T008 设置 › 模型与连接（Keyring） ───────────────────────── */

/** 设置页读取（不含 key 正文）。 */
export async function fetchModelSettings(): Promise<ModelSettingsResponse> {
  return post({ method: 'model-settings' });
}

/** 改一个模型的设置：只带草稿里动过的项和打开时的 expected；回执带 conflicts。 */
export async function modelSettingsUpdate(
  input: ModelSettingsUpdateRequest,
): Promise<ModelSettingsUpdateResponse> {
  return post({ method: 'model-settings-update', ...input });
}

/** 改后台用的模型（压缩/做梦）：只带要改的那一项；回同一份读面。 */
export async function backgroundModelsUpdate(
  input: BackgroundModelsUpdateRequest,
): Promise<BackgroundModelsView> {
  return post({ method: 'background-models-update', ...input });
}

/** 整表替换屏蔽规则；返回规范化后的整表（去空白/空规则/不分大小写去重，保持顺序）。 */
export async function setDisabledModels(models: string[]): Promise<string[]> {
  const response = await post({ method: 'disabled-models-set', models });
  return response.models;
}

/** 一条规则现在匹配哪些模型、谁在用（确认框用；页面不自己匹配）。 */
export async function checkDisabledModels(pattern: string): Promise<DisabledModelsCheckResponse> {
  return post({ method: 'disabled-models-check', pattern });
}

/** 存/换连接；key 只在这一次请求体里。 */
export async function saveConnection(input: ConnectionSaveRequest): Promise<ConnectionInfo> {
  const response = await post({ method: 'connection-save', ...input });
  return response.connection;
}

export async function deleteConnection(id: string): Promise<boolean> {
  const response = await post({ method: 'connection-delete', id });
  return response.deleted;
}

export async function relocateKeyring(to: string): Promise<void> {
  await post({ method: 'keyring-relocate', to });
}

export async function reopenKeyring(at: string): Promise<void> {
  await post({ method: 'keyring-reopen', at });
}

export async function restartKeyring(): Promise<KeyringView> {
  const response = await post({ method: 'keyring-restart' });
  return response.settings;
}

/* ───────────────── 设置页「联网搜索」：Exa 凭证（D73） ───────────────── */

/** Exa 凭证的线上视图：存没存、保存时间、上次验证结果。没有 key 正文。 */
export async function fetchExaKey(): Promise<ToolKeyView> {
  return post({ method: 'exa-key' });
}

/** 存/换 Exa 的 key；key 只在这一次请求体里，响应不带。 */
export async function saveExaKey(key: string): Promise<ToolKeyView> {
  return post({ method: 'exa-key-save', key });
}

/** 用已存的 key 向 Exa 发一次最小搜索，结果写回 Keyring。 */
export async function checkExaKey(): Promise<ToolKeyView> {
  return post({ method: 'exa-key-check' });
}

/** 读关于页信息（版本/数据目录/日志目录/许可）。 */
export async function aboutRead(): Promise<AboutReadResponse> {
  return post({ method: 'about-read' });
}

/** 改设置›执行的新任务默认红线阈值/开关。 */
export async function execLinesUpdate(input: ExecLinesUpdateRequest): Promise<ExecSettingsView> {
  return post({ method: 'exec-lines-update', ...input });
}

/** 读通知设置/权限。 */
export async function notificationSettingsRead(): Promise<NotificationSettingsResponse> {
  return post({ method: 'notification-settings-read' });
}

/** 改通知开关。 */
export async function notificationSettingsUpdate(input: {
  system?: boolean | null;
  decide?: boolean | null;
  know?: boolean | null;
}): Promise<NotificationSettingsResponse> {
  // 生成的请求类型三个字段都可为 null；null 等于「不改」。
  return post({
    method: 'notification-settings-update',
    system: input.system ?? null,
    decide: input.decide ?? null,
    know: input.know ?? null,
  });
}

/** 再查一次权限（不弹系统框）。 */
export async function notificationPermissionCheck(): Promise<NotificationSettingsResponse> {
  return post({ method: 'notification-permission-check' });
}

/** 导出诊断包到 ~/Downloads；confirmed 未勾不导出。 */
export async function diagnosticsExport(
  range: string,
  includeLogs: boolean,
  includeRecords: boolean,
  confirmed: boolean,
): Promise<DiagnosticsExportResponse> {
  return post({ method: 'diagnostics-export', range, includeLogs, includeRecords, confirmed });
}

/** 在 Finder 里打开诊断包位置。 */
export async function diagnosticsOpen(path: string): Promise<DiagnosticsExportResponse> {
  return post({ method: 'diagnostics-open', path });
}

/** 读规则（含版本与冲突）。 */
export async function rulesRead(): Promise<RulesReadResponse> {
  return post({ method: 'rules-read' });
}

/** 新建/修改一条规则。 */
export async function ruleSave(rule: Rule): Promise<RulesReadResponse> {
  return post({ method: 'rule-save', rule });
}

/** 删除一条规则。 */
export async function ruleDelete(id: string): Promise<RulesReadResponse> {
  return post({ method: 'rule-delete', id });
}

/** 读联网搜索设置（每家的 key 存没存/地址/认证/检查状态；没有 key 正文）。 */
export async function webSearchRead(): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-read' });
}

/** 开一家搜索服务商（保留 key/地址）。 */
export async function webSearchOpen(id: string): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-open', id });
}

/** 关一家搜索服务商（保留 key/地址）。 */
export async function webSearchClose(id: string): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-close', id });
}

/** 改优先顺序。 */
export async function webSearchPrioritySet(ids: string[]): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-priority-set', ids });
}

/** 改调度（没点名时每家取几条；用哪家照优先顺序）。 */
export async function webSearchScheduleSet(
  perProvider: number,
): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-schedule-set', perProvider });
}

/** 存/换一家的 key；响应不回显。 */
export async function webSearchKeySave(id: string, key: string): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-key-save', id, key });
}

/** 删一家的 key。 */
export async function webSearchKeyDelete(id: string): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-key-delete', id });
}

/** 改一家的地址；空 = 回内置默认。 */
export async function webSearchHostSet(id: string, host: string): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-host-set', id, host });
}

/** 改 SearXNG 的 Basic 用户/密码（密码只进 Keyring）。 */
export async function webSearchAuthSet(
  id: string,
  user: string,
  password?: string,
): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-auth-set', id, user, ...(password ? { password } : {}) });
}

/** 用选中那家发一次最小搜索，结果写回检查状态。 */
export async function webSearchCheck(): Promise<WebSearchReadResponse> {
  return post({ method: 'web-search-check' });
}

export async function deleteExaKey(): Promise<ToolKeyView> {
  return post({ method: 'exa-key-delete' });
}

export async function fetchIssues(): Promise<IssuesResponse> {
  return post({ method: 'issues' });
}

export async function fetchFirstUse(): Promise<FirstUseResponse> {
  return post({ method: 'first-use' });
}

/** 选模型/思考档：下一轮生效，正在跑的轮不换（D26）。T012.9：可同时给连接/模型/想要的档。 */
export async function selectSessionModel(
  input: SessionModelSelectRequest,
): Promise<SessionModelSelectResponse> {
  return post({ method: 'session-model-select', ...input });
}

/** 连 WS 的本体：ready → 补齐/直播的日志事件（event）与不落日志的 agent 帧（流式文本等）。 */
function openSocket(
  path: string,
  onFrame: (frame: Frame) => void,
  onClose: () => void,
): WebSocket {
  const target = serviceTarget();
  const socket = new WebSocket(target.origin.replace('http', 'ws') + path);
  socket.onmessage = (message) => {
    try {
      // 线上入口的断言之二：WS 帧就是生成的 Frame。
      onFrame(JSON.parse(String(message.data)) as Frame);
    } catch {
      // 坏帧不打断页面；真正缺事件由重连补齐。
    }
  };
  socket.onclose = onClose;
  socket.onerror = onClose;
  return socket;
}

/** 连根会话：Kind 对话。 */
export function connectSession(
  lastSeq: number,
  onFrame: (frame: Frame) => void,
  onClose: () => void,
): WebSocket | null {
  return openSocket(`/ws?lastSeq=${lastSeq}`, onFrame, onClose);
}

/** 连监控：ready 后各在跑任务的 TaskEvent/task-changed；lastSeq 用于重连补齐。 */
export function connectMonitorSession(
  lastSeq: number,
  onFrame: (frame: Frame) => void,
  onClose: () => void,
): WebSocket {
  return openSocket(`/ws?monitor=1&lastSeq=${lastSeq}`, onFrame, onClose);
}

/** 连任务对话：服务端把它接到这个任务当前 Attempt 的会话；没在跑时只补齐。 */
export function connectTaskSession(
  taskId: string,
  lastSeq: number,
  onFrame: (frame: Frame) => void,
  onClose: () => void,
): WebSocket {
  return openSocket(
    `/ws?task=${encodeURIComponent(taskId)}&lastSeq=${lastSeq}`,
    onFrame,
    onClose,
  );
}

/** T008.3/T012.4：改连接（endpoint/model 必填；preset/models 只增），保留已存 key。 */
export async function updateConnectionInfo(
  id: string,
  patch: Omit<ConnectionUpdateRequest, 'id'>,
): Promise<ConnectionInfo> {
  const response = await post({ method: 'connection-update', id, ...patch });
  return response.connection;
}

/** T008.3 增补：撤销 key（连接保留）。 */
export async function revokeConnectionKey(id: string): Promise<ConnectionInfo> {
  const response = await post({ method: 'connection-revoke', id });
  return response.connection;
}

/* ───────────────── T012.9：统计 / 模型目录 / 余额余量 / 设置 ───────────────── */

export async function fetchStatus(): Promise<StatusResponse> {
  return post({ method: 'status' });
}

/// T055：工作页 /「现在」共用的一份工作快照（全部任务事实 + 五种「等你」项）。
/** 监控消耗快照：range 按用户时区口径，服务端现算。 */
export async function monitorSnapshot(
  range: MonitorRange,
  timezone: string,
): Promise<MonitorSnapshotResponse> {
  return post({ method: 'monitor-snapshot', range, timezone });
}

/** 监控诊断：一件任务的 Attempt/五块/todo/事件；Kind 没有任务可诊断。 */
export async function monitorTask(
  taskId: string,
  attemptId?: number,
): Promise<MonitorTaskResponse> {
  return post({ method: 'monitor-task', taskId, attemptId });
}

export async function getWork(): Promise<WorkResponse> {
  return post({ method: 'work' });
}

/** 能力页：技能列表。 */
export async function skillList(): Promise<SkillListResponse> {
  return post({ method: 'skill-list' });
}

/** 能力页：一份 SkillRead（三标签共用）。 */
export async function skillRead(
  skillId: string,
  place?: string,
): Promise<SkillReadResponse> {
  return post({
    method: 'skill-read',
    skillId,
    ...(place ? { place } : {}),
  });
}

/** 能力页：上游新版选一处；requestId 让重复点击不重复执行。 */
export async function skillUpstreamDecide(
  upstreamId: number,
  place: string,
  choice: string,
  requestId: string = crypto.randomUUID(),
): Promise<SkillUpstreamDecisionResponse> {
  return post({ method: 'skill-upstream-decide', requestId, upstreamId, place, choice });
}

/** 能力页：最近一条待确认的导入预览；带 id 读那一条。 */
export async function skillImportRead(importId?: number): Promise<SkillImportReadResponse> {
  return post({ method: 'skill-import-read', ...(importId !== undefined ? { importId } : {}) });
}

/** 能力页：读导入预览里的一个文件；二进制/超大只回元数据。 */
export async function skillImportFileRead(
  importId: number,
  skillId: number,
  path: string,
): Promise<SkillImportFileReadResponse> {
  return post({ method: 'skill-import-file-read', importId, skillId, path });
}

/** 能力页：确认安装勾选的候选；requestId 幂等。 */
export async function skillImportInstall(
  input: Omit<SkillImportInstallRequest, 'requestId'>,
  requestId: string = crypto.randomUUID(),
): Promise<SkillImportInstallResponse> {
  return post({ method: 'skill-import-install', requestId, ...input });
}

/** 能力页：改一份复制版的一个文本文件；requestId 幂等。 */
export async function skillCopyChange(
  copyId: string,
  path: string,
  text: string,
  what: string,
  why: string,
  requestId: string = crypto.randomUUID(),
): Promise<SkillCopyChangeResponse> {
  return post({ method: 'skill-copy-change', requestId, copyId, path, text, what, why });
}

/** 能力页：撤销一份复制版最近一次改动；requestId 幂等。 */
export async function skillCopyUndo(
  copyId: string,
  requestId: string = crypto.randomUUID(),
): Promise<SkillCopyUndoResponse> {
  return post({ method: 'skill-copy-undo', requestId, copyId });
}

export async function skillFileRead(
  skillId: string,
  path: string,
  place?: string,
  version?: number,
): Promise<SkillFileReadResponse> {
  return post({
    method: 'skill-file-read',
    skillId,
    path,
    ...(place ? { place } : {}),
    ...(version !== undefined ? { version } : {}),
  });
}

/** 项目清单（页面和侧栏共用）。 */
export async function projectList(): Promise<ProjectListResponse> {
  return post({ method: 'project_list' });
}

/** 建项目；创建/更新共用服务端校验。 */
export async function projectCreate(input: ProjectCreateRequest): Promise<ProjectCreateResponse> {
  return post({ method: 'project_create', ...input });
}

export async function projectUpdate(input: ProjectUpdateRequest): Promise<ProjectUpdateResponse> {
  return post({ method: 'project_update', ...input });
}

/** 团队页：名册；带 roleId 读一个角色，带 projectId 只看项目专属。 */
/** 流程页：列表；带 flowId 读一张流程的当前版、版本链、检查和能做成的事。 */
export async function flowRead(input: FlowReadRequest = {}): Promise<FlowReadResponse> {
  return post({
    method: 'flow-read',
    ...(input.flowId ? { flowId: input.flowId } : {}),
  });
}

/** 流程编辑器：编辑中的图送同一份核算（能做成的事 + 十三条检查 + 一键补结果）。 */
export async function flowCheck(input: FlowCheckRequest): Promise<FlowCheckResponse> {
  return post({ method: 'flow-check', ...input });
}

/** 流程写：新建、保存新版本、归档/恢复、换角色、按建议补上；同一个 requestId 幂等。 */
export async function flowAction(input: FlowActionRequest): Promise<FlowActionResponse> {
  return post({ method: 'flow-action', ...input });
}

export async function teamRead(input: TeamReadRequest = {}): Promise<TeamReadResponse> {
  return post({
    method: 'team-read',
    ...(input.roleId ? { roleId: input.roleId } : {}),
    ...(input.projectId ? { projectId: input.projectId } : {}),
  });
}


/** 导出流程/角色/技能成一个 .aios，写到 ~/Downloads。 */
export async function shareExport(input: ShareExportRequest): Promise<ShareExportResponse> {
  return post({ method: 'share-export', ...input });
}

/** 导入前先看：带了什么、缺什么、同名的怎么办；不写。 */
export async function shareImportPreview(
  input: ShareImportPreviewRequest,
): Promise<ShareImportPreviewResponse> {
  return post({ method: 'share-import-preview', ...input });
}

/** 确认导入；格式版本不对整份拒收，不写。 */
export async function shareImport(input: ShareImportRequest): Promise<ShareImportResponse> {
  return post({ method: 'share-import', ...input });
}

/** 读导入过的批次、来源和内置模板。 */
export async function shareRead(): Promise<ShareReadResponse> {
  return post({ method: 'share-read' });
}

/** 按来源删一批；只撤这批带进来的。 */
export async function shareDelete(input: ShareDeleteRequest): Promise<ShareDeleteResponse> {
  return post({ method: 'share-delete', ...input });
}

/** 任务归属；projectId 为空 = 个人。任务图整张一起改由服务端做。 */
export async function taskSetProject(
  taskId: string,
  projectId: string | null,
): Promise<TaskSetProjectResponse> {
  return post({ method: 'task_set_project', taskId, projectId });
}

/// T055.2：组接受（每项带勾选那一刻看到的报告与版本）。
export async function acceptMany(
  picks: { taskId: string; reportId: string; version: number }[],
): Promise<TaskAcceptManyResponse> {
  return post({ method: 'task-accept-many', picks });
}

/** T012.9：写非密钥设置；返回生效的值（币种 + 执行设置）。 */
export async function updateSettings(input: SettingsUpdateRequest): Promise<SettingsUpdateResponse> {
  return post({ method: 'settings-update', ...input });
}

/** 设置 › 执行：读当前值（全空请求只读，不写文件）。 */
export async function loadExecSettings(): Promise<ExecSettingsView> {
  return (await post({ method: 'settings-update' })).exec;
}

/** 设置 › 执行：只改给出的项；返回生效后的值。 */
export async function saveExecSettings(patch: {
  paused?: boolean;
  seats?: number;
  /** D85：默认角色的 bash 开关；只影响之后派的任务。 */
  bash?: boolean;
}): Promise<ExecSettingsView> {
  return (await post({ method: 'settings-update', ...patch })).exec;
}

/** 设置 › 插件：官方插件列表。 */
export async function pluginList(): Promise<PluginListResponse> {
  return post({ method: 'plugin_list' });
}

/**  设置 › 插件：打开/关掉一个插件；返回同一份列表视图。 */
export async function pluginSet(input: PluginSetRequest): Promise<PluginListResponse> {
  return post({ method: 'plugin_set', ...input });
}

/** 只读读一个文件的字节（路径或附件 id；预览用）。 */
export async function fileReadBytes(input: FileReadBytesRequest): Promise<FileReadBytesResponse> {
  return post({ method: 'file_read_bytes', ...input });
}

/** Office 预览：一个读接口返回七态；转好了的 PDF 字节仍走 fileReadBytes。 */
export async function officePreview(input: OfficePreviewRequest): Promise<OfficePreviewResponse> {
  return post({ method: 'office_preview', ...input });
}

/** 只看一眼可用模型（打开选择器、补价格/窗口/档）：服务端不落盘，「新」的基准也不动。 */
export async function peekAvailableModels(id: string): Promise<AvailableModelsResponse> {
  return post({ method: 'available-models', id, mode: 'query' });
}

/** 用户按了「获取可用模型」：厂商这次的列表由服务端存下，下次拿它当「新」的基准。 */
export async function discoverAvailableModels(id: string): Promise<AvailableModelsResponse> {
  return post({ method: 'available-models', id, mode: 'fetch' });
}

/** T012.8b：连接余额（厂商币种）或套餐余量（MiniMax：5 小时窗口/每周剩余百分比）。 */
export async function fetchConnectionQuota(id: string): Promise<ConnectionQuotaResponse> {
  return post({ method: 'connection-quota', id });
}

// 日历读/动作。
import type { CalendarReadResponse } from './generated/CalendarReadResponse';
import type { CalendarActionRequest } from './generated/CalendarActionRequest';
import type { CalendarActionResponse } from './generated/CalendarActionResponse';

export type { CalendarReadResponse } from './generated/CalendarReadResponse';
export type { CalendarActionResponse } from './generated/CalendarActionResponse';
export type { CalendarActionKind } from './generated/CalendarActionKind';

export async function getCalendar(from?: number, to?: number): Promise<CalendarReadResponse> {
  return post({ method: 'calendar-read', from, to });
}

export async function calendarAction(
  appointmentId: string,
  action: CalendarActionRequest['action'],
): Promise<CalendarActionResponse> {
  return post({ method: 'calendar-action', appointmentId, action });
}

// T077.5：任务页菜单走登记动作，读事实后确认执行。
import type { ActionDescribeRequest } from './generated/ActionDescribeRequest';
import type { ActionDescribeResponse } from './generated/ActionDescribeResponse';
import type { ActionActResponse } from './generated/ActionActResponse';

export async function actionDescribe(
  action: string,
  details: ActionDescribeRequest['details'],
): Promise<ActionDescribeResponse> {
  return (await post({ method: 'action-describe', action, details } as never)) as unknown as ActionDescribeResponse;
}

export async function actionAct(
  action: string,
  details: ActionDescribeRequest['details'],
): Promise<ActionActResponse> {
  return (await post({ method: 'action-act', action, details } as never)) as unknown as ActionActResponse;
}

// 设置 › 看图的协议入口。
import type { PackageStatusResponse as VisionPackageStatusResponse } from './generated/PackageStatusResponse';
import type { PackageUninstallRequest as VisionPackageUninstallRequest } from './generated/PackageUninstallRequest';
import type { PackageUninstallResponse as VisionPackageUninstallResponse } from './generated/PackageUninstallResponse';
import type { ScreenPermissionResponse } from './generated/ScreenPermissionResponse';
import type { VisionTestRequest } from './generated/VisionTestRequest';
import type { VisionTestResponse } from './generated/VisionTestResponse';

export async function visionTest(input: VisionTestRequest): Promise<VisionTestResponse> {
  return post({ method: 'vision-test', ...input });
}

export async function screenPermission(): Promise<ScreenPermissionResponse> {
  return post({ method: 'screen-permission' });
}

export async function visionPackageStatus(): Promise<VisionPackageStatusResponse> {
  return post({ method: 'package-status' });
}

export async function visionPackageUninstall(input: VisionPackageUninstallRequest): Promise<VisionPackageUninstallResponse> {
  return post({ method: 'package-uninstall', ...input });
}

/** 设置 › 插件：包状态/卸载和看图那一节读同一份协议。 */
export async function packageStatus(): Promise<VisionPackageStatusResponse> {
  return post({ method: 'package-status' });
}

export async function packageUninstall(input: VisionPackageUninstallRequest): Promise<VisionPackageUninstallResponse> {
  return post({ method: 'package-uninstall', ...input });
}
