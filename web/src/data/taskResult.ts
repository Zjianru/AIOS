/**
 * 任务结果卡：relay 消息（Kind 会话里 request id 以 `task-report:` 或 `task-stop:` 开头的
 * user/message）→ 卡片信封。停止 relay 走同一种 JSON 形状，只是 request id 前缀和 state 不同。
 *
 * relay 正文是程序写的 JSON（任务、来源、状态、摘要、问题）。页面只认前缀和 JSON 的形状：
 * 解析不出来就退回普通文本气泡。状态文字由程序按 state + origin 给固定词（写任务当前
 * 要求版本的 ready 给「待你核」，Task 阶段仍是「待检查」），卡片不读摘要内容去改状态、
 * 文字或按钮（D73）；任何时候都不写「完成」。
 */

import { z } from 'zod';
import type { OfficeVisuals } from '@/office/visual';
import type { TaskReadReportOrigin } from './generated/TaskReadReportOrigin.ts';
import type { TaskReadReportState } from './generated/TaskReadReportState.ts';
import type { TaskReadUsageWait } from './generated/TaskReadUsageWait.ts';
import type {
  BodySlot,
  CardDefinition,
  CardEnvelope,
  LabelSlot,
} from '../lib/cardEnvelope.ts';
import { EMPTY_BODY, bodySlot, labelSlot, optionalBodySlot, textSlot } from '../lib/cardEnvelope.ts';

/** relay 消息的 request id 前缀（`task-report:<taskId>:<reportId>`）。 */
export const TASK_REPORT_PREFIX = 'task-report:';
/** 停止 relay 的 request id 前缀（`task-stop:<taskId>:<attemptId>`）。 */
export const TASK_STOP_PREFIX = 'task-stop:';
/** 启动扫描发给 Kind 的重启汇报的前缀（`restart:<bootId>`）。 */
export const TASK_RESTART_PREFIX = 'restart:';

export const TASK_REPORT_STATES = [
  'ready',
  'blocked',
  'failed',
  'waiting',
  'stopped',
  // 启动扫描打断、Kind 还没核实/用户还没确认：卡片和任务对话都用固定词「被打断了」。
  'interrupted',
] as const;
export type TaskReportState = (typeof TASK_REPORT_STATES)[number];

/**
 * 派发卡的状态键（不是 relay 的报告状态）：拿到 task id 前「派出中」；之后「进行中」；
 * T041 起「等待中」也走这里（task-read 说任务不在跑、没停、没被打断、还没交报告）。
 */
export const TASK_DISPATCH_STATES = ['dispatching', 'dispatched', 'pending'] as const;
export type TaskDispatchState = (typeof TASK_DISPATCH_STATES)[number];

/** T053：结果卡上的里程碑事实。 */
export interface GateCardFact {
  milestone: true;
  /** pending_verdict：等用户判；waiting：被把关任务等核查。 */
  state: 'pending_verdict' | 'waiting';
  id?: string;
  /** waiting 时是门的标题。 */
  title?: string;
  /** pending_verdict 时是被核查的任务。 */
  guarded?: { id: string; title: string };
  /** pending_verdict 时是这次核查的候选。 */
  candidate?: { report_id: string; requirement_version: number; ordinal: number };
  /** waiting 时：这不是门第一次核，自动行说「核查自动重跑」。 */
  recheck?: boolean;
  /** T057：这是程序门（等待它的命令检查）。 */
  program?: boolean;
  /** T057：程序门命令（只用于自动行/测试）。 */
  commands?: string[];
}

/** T057：程序门结果卡的一条命令检查结果。 */
export interface ProgramGateCheck {
  index: number;
  command: string;
  exit_code?: number | null;
  outcome: 'ran' | 'timed_out' | 'spawn_failed' | 'stopped' | 'skipped';
  duration_ms: number;
  tail?: string;
  spill?: string | null;
}

/** T057：程序门结果卡/任务页的命令、版本、判定和逐条检查。 */
export interface ProgramGateFact {
  commands: { command: string; timeout_ms?: number | null }[];
  commands_version: number;
  judged_by?: 'user' | 'program' | null;
  conclusion?: 'pass' | 'needs_fix' | 'undetermined' | null;
  checks: ProgramGateCheck[];
}

/** 里程碑检查的一条项（冻结版）。 */
export interface GateCheckItemFact {
  index: number;
  kind: 'executable' | 'criteria';
  text: string;
  command?: string | null;
}

/** 里程碑检查的一条逐条结果（形状照程序门：可执行项带退出码，判据项带证据）。 */
export interface GateCheckResultFact {
  index: number;
  kind?: 'executable' | 'criteria' | null;
  text?: string | null;
  passed?: boolean | null;
  exit_code?: number | null;
  outcome: 'ran' | 'timed_out' | 'spawn_failed' | 'stopped' | 'skipped';
  duration_ms: number;
  tail?: string;
  spill?: string | null;
}

/** 里程碑检查的一版（旧版留着的版本链）。 */
export interface GateCheckVersionFact {
  version: number;
  requirement_version: number;
  reason: string;
  at: number;
  items: GateCheckItemFact[];
}

/** 里程碑结果卡上的检查事实：冻结版、逐条结果、版本链。 */
export interface GateChecksFact {
  version: number;
  requirement_version: number;
  reason: string;
  items: GateCheckItemFact[];
  results: GateCheckResultFact[];
  versions: GateCheckVersionFact[];
}

/** 两版检查的差异：按「种类+文本+命令」比，新增/删掉的条目。 */
export function gateChecksDiff(
  previous: GateCheckItemFact[],
  next: GateCheckItemFact[],
): { added: string[]; removed: string[] } {
  const keyOf = (item: GateCheckItemFact) =>
    [item.kind, item.text, item.command ?? ''].join('\u0000');
  const before = new Set(previous.map(keyOf));
  const after = new Set(next.map(keyOf));
  return {
    added: next.filter((item) => !before.has(keyOf(item))).map((item) => item.text),
    removed: previous.filter((item) => !after.has(keyOf(item))).map((item) => item.text),
  };
}

/** 卡上的状态：报告状态 + 写任务当前版本 ready 的「待你核」（卡状态，不是 Task 阶段）+ 派发卡两态。 */
export const TASK_CARD_STATES = [...TASK_REPORT_STATES, 'review', ...TASK_DISPATCH_STATES] as const;
export type TaskCardState = (typeof TASK_CARD_STATES)[number];

export const TASK_REPORT_ORIGINS = ['package', 'agent', 'executor', 'program'] as const;
export type TaskReportOrigin = (typeof TASK_REPORT_ORIGINS)[number];

export type TaskAttentionKind = 'removed' | 'overwritten' | 'outside';

/** 交付第二层的一行：删掉/整个覆盖了不是任务建的文件，或世界外面没改的路径。 */
export interface TaskAttentionFact {
  kind: TaskAttentionKind;
  path: string;
  /** 世界外那条的建议；其余两种没有。 */
  suggestion?: string;
}

/** relay 解出来的事实：程序给的状态和文字都从这里来。 */
export interface TaskResultFact {
  /** 第二层提醒行；没有就空数组。 */
  attention?: TaskAttentionFact[];
  /** relay 的 request id（也是卡片的 id，日志里稳定）。 */
  id: string;
  taskId: string;
  /** 全文；卡上按标签槽截到 20 字，全文留给任务对话。 */
  title: string;
  /** relay 报告状态；派发卡在拿到 task id 前是 dispatching、之后是 dispatched。 */
  state: TaskReportState | TaskDispatchState;
  origin: TaskReportOrigin;
  summary: string;
  question?: string;
  /** relay 摘要被截到 600 字时，原文的总字数。 */
  chars?: number;
  /** 事件时间（秒）；卡上显示到达时间。 */
  at: number;
  /** 写任务的写入范围（相对任务 cwd 显示）；没有 = 只读调查任务。 */
  writeScope?: string;
  /** 写任务改过的文件（相对执行 cwd，服务去重后给）。 */
  changed?: string[];
  /** office_create 的结构化出图状态：服务随 relay 带任务最近一次回执，Kind 轮工具步也补。 */
  visuals?: OfficeVisuals;
  /** 服务给的固定一行「改了 N 个文件（写入范围 X）」。 */
  changedLine?: string;
  /** 开了 bash 的写任务，卡上的固定说明（服务给原文）。 */
  bashNote?: string;
  /** 工作树根路径（开了工作树的任务）。 */
  worktreePath?: string;
  /** T052：这份 ready 报告自动放出的下游标题（卡上固定一行「已自动开跑」）。 */
  autoStarted?: string[];
  /** 卡状态：写任务当前要求版本的 ready 报告给 review（卡上「待你核」）。 */
  cardState?: 'review';
  /** T053：里程碑门卡的里程碑事实（门卡 = pending_verdict，被把关卡 = waiting）。 */
  gate?: GateCardFact;
  /** T057：程序门事实。 */
  programGate?: ProgramGateFact;
  /** 里程碑检查事实（冻结版、逐条结果、版本链）。 */
  gateChecks?: GateChecksFact;
  /** T053：这张结果卡对应的报告 id（服务 relay 里的程序事实；旧日志可缺）。 */
  reportId?: string;
  /** T054：这份报告绑的要求版本（服务 relay 给；旧日志可缺）。 */
  reportVersion?: number;
  /** D115：这张结果卡对应要求的用户原话；子任务/门卡没有。 */
  quote?: { text: string; from: string | null };
  /** D115：改要求时你说的，按版本；没有改过就没有。 */
  laterQuotes?: { version: number; text: string }[];
  /** T054.2：这条 relay 事件的日志 seq（和 card/decision 的 seq 比先后；旧路径可缺）。 */
  seq?: number;
  /** T054：这张卡现在能点「接受」「要求修改」（由会话事实派生，kindStore 算）。 */
  acceptable?: boolean;
  /** T053：被把关任务卡的门判定结论（只匹配这张卡那份报告；刷新可重建）。 */
  gateVerdict?: 'pass' | 'needs_fix';
  /** T053：上游有新可放行结果，这张结果卡待按新结果核对（D95）。 */
  upstreamChanged?: boolean;
  /** 派发卡头那一行线与变色点（task-read 的生效值；没有线为空）。 */
  lineText?: string;
  /** 接受/判定决定（card/decision 事件派生）；还没点过是 undefined。 */
  decision?: {
    phase: 'confirmed' | 'dismissed' | 'refused' | 'failed';
    data?: Record<string, unknown>;
    at?: number;
  };
  /** 派活卡上的一句「谁做」（来自 task_accept 回执 meta）。 */
  assignee?: string;
  /** 这张卡最初是 task_accept 派生的派发卡（跨轮/跨页折卡时认它）。 */
  fromDispatch?: boolean;
  /** 当前用量等待的绝对恢复时刻（毫秒）；没有等待时不出现这一行。 */
  usageResumeAt?: number;
}

export interface TaskResultSlots {
  /** 打开任务对话要用的任务 id（来自 relay 的 request id 和 JSON，不是模型文字槽）。 */
  taskId: string;
  /** 谁做（「小禾 第 1 版」/「小禾（试岗草稿）」）；默认角色没有。 */
  assignee?: string;
  title: LabelSlot;
  /** 固定状态文字（有结果 / 待你核 / 没开跑 / 卡住了 / 失败 / 等报告）。 */
  status: LabelSlot;
  /** 程序用的状态键，视图按它选颜色和图标。 */
  state: TaskCardState;
  /** 用量等待的恢复时刻（毫秒）；普通等待没有这个字段。 */
  usageResumeAt?: number;
  summary: BodySlot;
  question?: BodySlot;
  at: number;
  /** 写任务：小标题「写任务」、清单和固定行都看它；调查任务是 false。 */
  write: boolean;
  /** 写入范围（服务显示用，相对任务 cwd）；只读任务为空串。 */
  writeScope: string;
  /** 改过的文件（服务去重后给）；只读任务为空。卡上不列清单，留给旧数据。 */
  changed: string[];
  /** 文件路径 → 出图页数/看没看过；没有工具的旧数据为空。 */
  visuals: OfficeVisuals;
  /** 第二层提醒行；没有就空数组。 */
  attention: TaskAttentionFact[];
  /** 固定一行；只读任务为空串。 */
  changedLine: string;
  /** 开了 bash 的固定说明；没开为空串。 */
  bashNote: string;
  /** 工作树路径；没开为空串。 */
  worktreePath: string;
  /** T052：自动开跑的下游标题；没有为空数组。 */
  autoStarted: string[];
  /** T053：里程碑事实；不是门相关卡为空。 */
  gate?: GateCardFact;
  /** T057：程序门事实；不是程序门为空。 */
  programGate?: ProgramGateFact;
  /** 里程碑检查事实；不是带检查的里程碑为空。 */
  gateChecks?: GateChecksFact;
  /** T053：门判定结论（从 card/decision 回填）。 */
  verdict?: 'pass' | 'needs_fix';
  /** 用户原话（需修正时）。 */
  verdictNote?: string;
  /** 判定回执时间（秒）。 */
  verdictAt?: number;
  /** T053：判定时发现已经变了（refused，没记判定）。 */
  verdictChanged: boolean;
  /** T053：上游有新结果，待按新结果核对。 */
  upstreamChanged: boolean;
  /** 这轮结果已经被用户接受（card/decision 的 confirmed）。 */
  accepted: boolean;
  /** T054：接受回执时间（秒）；没接受为空。 */
  acceptedAt?: number;
  /** T054：卡上的报告 id（接受时带回内核）；不是结果卡为空串。 */
  reportId: string;
  /** T054：这份报告的要求版本；旧日志为 0。 */
  reportVersion: number;
  /** D115：你说的原话；子任务/门卡没有。 */
  quote?: { text: string; from: string | null };
  /** D115：改要求时你说的，按版本。 */
  laterQuotes?: { version: number; text: string }[];
  /** T054：按钮是否出（当前版本最新结果、未接受、有门的已判通过）。 */
  acceptable: boolean;
  /** 派发卡头那一行线与变色点（task-read 的生效值；没有线为空串）。 */
  lineText?: string;
}

const gateCardSchema = z.object({
  milestone: z.literal(true),
  state: z.enum(['pending_verdict', 'waiting']),
  id: z.string().optional(),
  title: z.string().optional(),
  guarded: z.object({ id: z.string(), title: z.string() }).optional(),
  candidate: z
    .object({ report_id: z.string(), requirement_version: z.number(), ordinal: z.number() })
    .optional(),
  recheck: z.boolean().optional(),
  program: z.boolean().optional(),
  commands: z.array(z.string()).optional(),
});

export const taskResultSlotsSchema = z.object({
  taskId: textSlot,
  assignee: textSlot.optional(),
  title: labelSlot(''),
  status: textSlot,
  state: z.enum(TASK_CARD_STATES).catch('waiting'),
  usageResumeAt: z.number().optional(),
  summary: bodySlot,
  question: optionalBodySlot,
  at: z.number().int().catch(0),
  write: z.boolean().catch(false),
  writeScope: textSlot,
  changed: z.array(z.string()).catch([]),
  visuals: z
    .record(z.string(), z.object({ pages: z.number().catch(0), viewed: z.boolean().catch(false) }))
    .catch({}),
  attention: z
    .array(
      z.object({
        kind: z.enum(['removed', 'overwritten', 'outside']).catch('removed'),
        path: textSlot,
        suggestion: textSlot.optional(),
      }),
    )
    .catch([]),
  changedLine: textSlot,
  bashNote: textSlot,
  worktreePath: textSlot,
  autoStarted: z.array(z.string()).catch([]),
  lineText: textSlot.optional(),
  gate: gateCardSchema.optional(),
  programGate: z
    .object({
      commands: z.array(z.object({ command: z.string(), timeout_ms: z.number().optional() })),
      commands_version: z.number().int(),
      judged_by: z.enum(['user', 'program']).nullable().optional(),
      conclusion: z.enum(['pass', 'needs_fix', 'undetermined']).nullable().optional(),
      checks: z.array(
        z.object({
          index: z.number(),
          command: z.string(),
          exit_code: z.number().nullable().optional(),
          outcome: z.enum(['ran', 'timed_out', 'spawn_failed', 'stopped', 'skipped']),
          duration_ms: z.number(),
          tail: z.string().optional(),
          spill: z.string().nullable().optional(),
        }),
      ),
    })
    .optional(),
  gateChecks: z
    .object({
      version: z.number().int(),
      requirement_version: z.number().int(),
      reason: z.string().catch(''),
      items: z.array(
        z.object({
          index: z.number(),
          kind: z.enum(['executable', 'criteria']),
          text: z.string(),
          command: z.string().nullable().optional(),
        }),
      ),
      results: z.array(
        z.object({
          index: z.number(),
          kind: z.enum(['executable', 'criteria']).nullable().optional(),
          text: z.string().nullable().optional(),
          passed: z.boolean().nullable().optional(),
          exit_code: z.number().nullable().optional(),
          outcome: z.enum(['ran', 'timed_out', 'spawn_failed', 'stopped', 'skipped']),
          duration_ms: z.number(),
          tail: z.string().optional(),
          spill: z.string().nullable().optional(),
        }),
      ),
      versions: z.array(
        z.object({
          version: z.number().int(),
          requirement_version: z.number().int(),
          reason: z.string().catch(''),
          at: z.number().catch(0),
          items: z.array(
            z.object({
              index: z.number(),
              kind: z.enum(['executable', 'criteria']),
              text: z.string(),
              command: z.string().nullable().optional(),
            }),
          ),
        }),
      ),
    })
    .optional(),
  verdict: z.enum(['pass', 'needs_fix']).optional(),
  verdictNote: textSlot.optional(),
  verdictAt: z.number().optional(),
  verdictChanged: z.boolean().catch(false),
  upstreamChanged: z.boolean().catch(false),
  accepted: z.boolean().catch(false),
  acceptedAt: z.number().optional(),
  reportId: textSlot,
  reportVersion: z.number().int().catch(0),
  quote: z.object({ text: textSlot, from: z.string().nullable() }).optional(),
  laterQuotes: z.array(z.object({ version: z.number().int(), text: textSlot })).optional(),
  acceptable: z.boolean().catch(false),
});

const TASK_RESULT_FALLBACK_SLOTS: TaskResultSlots = {
  taskId: '',
  title: '',
  status: '等报告',
  state: 'waiting',
  summary: EMPTY_BODY,
  at: 0,
  write: false,
  writeScope: '',
  changed: [],
  visuals: {},
  attention: [],
  changedLine: '',
  bashNote: '',
  worktreePath: '',
  autoStarted: [],
  verdictChanged: false,
  upstreamChanged: false,
  accepted: false,
  reportId: '',
  reportVersion: 0,
  acceptable: false,
};

/** 状态词出现在哪：Kind 任务卡，还是任务对话页头。只有「在跑」那一格分两个词。 */
export type TaskStatusSurface = 'card' | 'head';

/**
 * relay 的 state + origin → 固定状态文字；不读摘要内容（D73）。
 *
 * 卡和页头同一张表；在跑那一格按看的地方分两个词（10 篇 §3、原型
 * TaskChatScene.tsx:396）：卡「进行中」，页头「执行中」。
 */
export function taskStatusOf(
  state: TaskReportState | TaskDispatchState,
  origin: TaskReportOrigin,
  surface: TaskStatusSurface = 'card',
  cardState?: 'review',
  accepted?: boolean,
  usageWait?: TaskReadUsageWait | null,
): string {
  // 写任务当前要求版本的 ready：卡状态是「待你核」，Task 阶段仍是「待检查」。
  // T054：用户接受以后任务关闭，状态词统一「已关闭」（回执从 card/decision 回填）。
  if (accepted) return '已关闭';
  if (cardState === 'review') return '待你核';
  if (usageWait) return '等待中';
  if (state === 'dispatching') return '派出中';
  if (state === 'dispatched') return surface === 'head' ? '执行中' : '进行中';
  if (state === 'pending') return '等待中';
  switch (state) {
    case 'ready':
      return '有结果';
    case 'failed':
      return '失败';
    case 'waiting':
      return '等报告';
    case 'stopped':
      // 停止是程序给的固定结果，和 stopping 的那一轮无关（D62、D68）。
      return '已停止';
    case 'interrupted':
      // 重启打断也是程序给的固定结果；不自动重跑（D84）。
      return '被打断了';
    case 'blocked':
      // 包缺项是没开跑：任务页头按票面写「待安排」（下面带原因）；卡片仍是「没开跑」。
      // 其余 blocked（agent 卡住、执行者派发失败）都算卡住了。
      return origin === 'package' ? (surface === 'head' ? '待安排' : '没开跑') : '卡住了';
  }
}

/**
 * 任务对话页头的状态词：和 Kind 任务卡同一张表（taskStatusOf）。
 *
 * 页头只有 task-read 的头部事实：在跑/停了/被打断，或最近一份报告的 state+origin；
 * 还在跑时多一个「收尾」后缀（卡片没有这个中间态）。
 */
export function taskHeadStatusOf(args: {
  running: boolean;
  winding: boolean;
  stopped: boolean;
  interrupted: boolean;
  report: { state: TaskReadReportState; origin: TaskReadReportOrigin } | null;
  review?: boolean;
  accepted?: boolean;
  usageWait?: TaskReadUsageWait | null;
}): string {
  if (args.running) {
    return taskStatusOf('dispatched', 'executor', 'head') + (args.winding ? ' · 收尾' : '');
  }
  if (args.stopped) return taskStatusOf('stopped', 'executor', 'head');
  if (args.interrupted) return taskStatusOf('interrupted', 'executor', 'head');
  if (args.report) {
    return taskStatusOf(
      args.report.state,
      args.report.origin,
      'head',
      args.review ? 'review' : undefined,
      args.accepted,
      args.usageWait,
    );
  }
  return taskStatusOf('pending', 'executor', 'head');
}

/** 卡片信封的状态：只影响外框颜色，按程序事实给。 */
function envelopeStateOf(state: TaskCardState): 'pending' | 'running' | 'done' | 'failed' {
  switch (state) {
    case 'dispatching':
    case 'dispatched':
      // 派发卡一出现就是活的（任务是程序接下的，不是等报告才有）。
      return 'running';
    case 'pending':
      // 派出去了但任务库说不在跑（停下这一轮等）：仍是活的，只是没在跑。
      return 'pending';
    case 'ready':
    case 'review':
      return 'done';
    case 'failed':
      return 'failed';
    case 'waiting':
      return 'running';
    case 'stopped':
      return 'pending';
    case 'interrupted':
      return 'pending';
    case 'blocked':
      return 'pending';
  }
}

/** 卡上固定一行：改了 N 个文件（写入范围 X）。服务没给时按同一句话拼。 */
function changedLineOf(count: number, scope: string): string {
  return `改了 ${count} 个文件（写入范围 ${scope}）`;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === 'object' && value !== null && !Array.isArray(value);
}

function isState(value: unknown): value is TaskReportState {
  return TASK_REPORT_STATES.includes(value as TaskReportState);
}

/** 卡状态的表：relay 只认报告状态，卡片事实还认派发卡两态。 */
function isCardState(value: unknown): value is TaskCardState {
  return TASK_CARD_STATES.includes(value as TaskCardState);
}

function isOrigin(value: unknown): value is TaskReportOrigin {
  return TASK_REPORT_ORIGINS.includes(value as TaskReportOrigin);
}

/** 事实 → 卡片信封；形状不对返回 null（调用方退回文本），不抛异常。 */
export function taskResultCardOf(
  fact: TaskResultFact | null | undefined,
): CardEnvelope<TaskResultSlots> | null {
  if (!fact || typeof fact !== 'object') return null;
  if (!fact.id || !isCardState(fact.state) || !isOrigin(fact.origin)) return null;
  const writeScope = fact.writeScope ?? '';
  const changed = fact.changed ?? [];
  const cardState = fact.cardState === 'review' ? 'review' : undefined;
  const state = cardState ?? fact.state;
  const decisionData = fact.decision?.data;
  const verdict =
    decisionData?.conclusion === 'pass' || decisionData?.conclusion === 'needs_fix'
      ? decisionData.conclusion
      : undefined;
  const verdictNote =
    typeof decisionData?.note === 'string' && decisionData.note !== ''
      ? decisionData.note
      : undefined;
  const gate = fact.gate;
  const reportId =
    fact.reportId ??
    (fact.id.startsWith('task-report:') ? (fact.id.split(':').pop() ?? '') : '');
  const reportVersion = fact.reportVersion ?? 0;
  const assignee = fact.assignee ?? '';
  const accepted =
    fact.decision?.phase === 'confirmed' &&
    !(gate?.state === 'pending_verdict' && verdict !== undefined);
  const decisionAt =
    fact.decision && typeof fact.decision.data?.at === 'number'
      ? fact.decision.data.at
      : undefined;
  const acceptedAt = accepted ? (fact.decision?.at ?? decisionAt) : undefined;
  let status = taskStatusOf(fact.state, fact.origin, 'card', cardState, accepted);
  if (fact.decision?.phase === 'refused') {
    status = '已经变了';
  } else if (gate?.state === 'pending_verdict' && verdict === undefined) {
    status = '等你判';
  } else if (verdict === 'pass') {
    status = '你判了通过';
  } else if (verdict === 'needs_fix') {
    status = '你判了需修正';
  } else if (gate?.state === 'waiting' && fact.gateVerdict) {
    // T053 状态词表：判后「任务要求已满足」或「需修正」。
    status = fact.gateVerdict === 'pass' ? '任务要求已满足' : '需修正';
  } else if (gate?.state === 'waiting') {
    status = '等核查';
  }
  // T057：程序门的四个状态词由程序事实给；没有判定按钮。
  if (fact.programGate) {
    switch (fact.programGate.conclusion) {
      case 'pass':
        status = '程序判了通过';
        break;
      case 'needs_fix':
        status = '程序判了需修正';
        break;
      case 'undetermined':
        status = '未确定';
        break;
      default:
        status = '程序在跑';
    }
  }
  // T054：接受后收成「已关闭」（门判定卡不算接受，上面已排除）。
  if (accepted) status = '已关闭';
  const parsed = taskResultSlotsSchema.safeParse({
    taskId: fact.taskId,
    ...(assignee === '' ? {} : { assignee }),
    title: fact.title,
    status,
    state,
    ...(fact.usageResumeAt === undefined ? {} : { usageResumeAt: fact.usageResumeAt }),
    summary: fact.summary,
    ...(fact.question === undefined ? {} : { question: fact.question }),
    at: fact.at,
    write: writeScope !== '',
    writeScope,
    changed,
    visuals: fact.visuals ?? {},
    attention: fact.attention ?? [],
    // 服务给的固定行优先；旧数据没有就按同一句话拼。
    changedLine:
      writeScope === '' ? '' : (fact.changedLine ?? changedLineOf(changed.length, writeScope)),
    bashNote: fact.bashNote ?? '',
    worktreePath: fact.worktreePath ?? '',
    autoStarted: fact.autoStarted ?? [],
    ...(fact.lineText === undefined ? {} : { lineText: fact.lineText }),
    ...(gate === undefined ? {} : { gate }),
    ...(fact.programGate === undefined ? {} : { programGate: fact.programGate }),
    ...(fact.gateChecks === undefined ? {} : { gateChecks: fact.gateChecks }),
    ...(verdict === undefined ? {} : { verdict }),
    ...(verdictNote === undefined ? {} : { verdictNote }),
    ...(fact.decision?.at === undefined ? {} : { verdictAt: fact.decision.at }),
    verdictChanged: fact.decision?.phase === 'refused',
    upstreamChanged: fact.upstreamChanged === true,
    accepted,
    ...(acceptedAt === undefined ? {} : { acceptedAt }),
    reportId,
    reportVersion,
    ...(fact.quote === undefined ? {} : { quote: fact.quote }),
    ...(fact.laterQuotes === undefined ? {} : { laterQuotes: fact.laterQuotes }),
    acceptable: fact.acceptable === true,
  });
  if (!parsed.success) return null;
  const programConclusion = fact.programGate?.conclusion;
  const envelopeState =
    programConclusion === 'pass'
      ? 'done'
      : programConclusion === 'needs_fix'
        ? 'pending'
        : programConclusion === 'undetermined'
          ? 'pending'
          : envelopeStateOf(state);
  return {
    id: fact.id,
    type: 'task-result',
    role: 'state',
    state: envelopeState,
    slots: parsed.data,
  };
}

/** 从一条 user/message 认 relay：request id 前缀 + JSON 形状；任一步不对都返回 null。 */
export function parseTaskRelay(
  message: unknown,
  at: number,
  seq?: number,
): TaskResultFact | null {
  if (!isRecord(message)) return null;
  const source = message.source;
  if (!isRecord(source) || source.kind !== 'user') return null;
  const rpcId = source.rpcId;
  if (typeof rpcId !== 'string') return null;
  const prefix = rpcId.startsWith(TASK_REPORT_PREFIX)
    ? TASK_REPORT_PREFIX
    : rpcId.startsWith(TASK_STOP_PREFIX)
      ? TASK_STOP_PREFIX
      : null;
  if (prefix === null) return null;
  // 两种前缀后面都是 <taskId>:<reportId|attemptId>，两段都不能空。
  const parts = rpcId.slice(prefix.length).split(':');
  if (parts.length < 2 || parts[0] === '' || parts[1] === '') return null;

  const content = message.content;
  if (!Array.isArray(content)) return null;
  const text = content
    .map((block) =>
      isRecord(block) && block.type === 'text' && typeof block.text === 'string' ? block.text : '',
    )
    .join('');
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    return null;
  }
  if (!isRecord(body) || body.kind !== 'task_report') return null;
  const task = body.task;
  if (!isRecord(task)) return null;
  const taskId = task.id;
  const title = task.title;
  if (typeof taskId !== 'string' || taskId === '') return null;
  if (typeof title !== 'string' || title === '') return null;
  const state = body.state;
  const origin = body.origin;
  if (!isState(state) || !isOrigin(origin)) return null;
  const summary = body.summary;
  if (typeof summary !== 'string') return null;
  const question = body.question;
  if (question !== undefined && typeof question !== 'string') return null;
  const chars = body.chars;
  if (chars !== undefined && typeof chars !== 'number') return null;
  // 写任务的卡数据（T030）：服务给什么画什么；坏字段逐项当没有，不整卡退回文本。
  const writeScope =
    typeof body.write_scope === 'string' && body.write_scope !== '' ? body.write_scope : undefined;
  const changed = Array.isArray(body.changed)
    ? body.changed.filter((path): path is string => typeof path === 'string')
    : undefined;
  const changedLine = typeof body.changed_line === 'string' ? body.changed_line : undefined;
  // F3：服务从任务最新 office_create 回执里带出的出图事实；坏项逐条丢掉。
  const visuals = parseVisuals(body.visuals);
  const attention = parseAttention(body.attention);
  const bashNote = typeof body.bash_note === 'string' ? body.bash_note : undefined;
  const worktreePath =
    typeof body.worktree_path === 'string' ? body.worktree_path : undefined;
  // T052：程序事实「已自动开跑：<下游标题>」；坏字段当没有。
  const autoStarted = Array.isArray(body.auto_started)
    ? body.auto_started.filter(
        (item): item is string => typeof item === 'string' && item !== '',
      )
    : undefined;
  const cardState = body.card_state === 'review' ? ('review' as const) : undefined;
  const gate = parseGateCard(body.gate);
  const programGate = parseProgramGate(body.program_gate);
  const gateChecks = parseGateChecks(body.gate_checks);
  const reportId = typeof body.report_id === 'string' ? body.report_id : undefined;
  const reportVersion =
    typeof body.requirement_version === 'number' &&
    Number.isInteger(body.requirement_version) &&
    body.requirement_version >= 1
      ? body.requirement_version
      : undefined;
  const quote = parseQuote(body.quote);
  const laterQuotes = Array.isArray(body.later_quotes)
    ? body.later_quotes.flatMap((item) => {
        if (!isRecord(item) || typeof item.version !== 'number' || typeof item.text !== 'string') {
          return [];
        }
        return [{ version: item.version, text: item.text }];
      })
    : undefined;

  return {
    id: rpcId,
    taskId,
    title,
    state,
    origin,
    summary,
    ...(question === undefined ? {} : { question }),
    ...(chars === undefined ? {} : { chars }),
    at: Number.isFinite(at) ? Math.floor(at) : 0,
    ...(writeScope === undefined ? {} : { writeScope }),
    ...(changed === undefined ? {} : { changed }),
    ...(changedLine === undefined ? {} : { changedLine }),
    ...(visuals === undefined ? {} : { visuals }),
    ...(attention === undefined ? {} : { attention }),
    ...(bashNote === undefined ? {} : { bashNote }),
    ...(worktreePath === undefined ? {} : { worktreePath }),
    ...(autoStarted === undefined ? {} : { autoStarted }),
    ...(gate === undefined ? {} : { gate }),
    ...(programGate === undefined ? {} : { programGate }),
    ...(gateChecks === undefined ? {} : { gateChecks }),
    ...(reportId === undefined ? {} : { reportId }),
    ...(reportVersion === undefined ? {} : { reportVersion }),
    ...(quote === undefined ? {} : { quote }),
    ...(laterQuotes === undefined || laterQuotes.length === 0 ? {} : { laterQuotes }),
    ...(typeof seq === 'number' && Number.isFinite(seq) ? { seq } : {}),
    ...(cardState === undefined ? {} : { cardState }),
  };
}

/** relay 带出的出图事实：路径 → 页数/看没看过；页数不是正数的项丢掉。 */
function parseVisuals(value: unknown): OfficeVisuals | undefined {
  if (!isRecord(value)) return undefined;
  const out: OfficeVisuals = {};
  for (const [path, item] of Object.entries(value)) {
    if (!isRecord(item)) continue;
    const pages = item.pages;
    if (typeof pages !== 'number' || !Number.isFinite(pages) || pages <= 0) continue;
    out[path] = { pages, viewed: item.viewed === true };
  }
  return Object.keys(out).length === 0 ? undefined : out;
}

/** relay 的第二层提醒行：坏项丢掉，不整卡退回文本。 */
function parseAttention(value: unknown): TaskAttentionFact[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const items: TaskAttentionFact[] = [];
  for (const item of value) {
    if (!isRecord(item) || typeof item.path !== 'string' || item.path === '') continue;
    const kind =
      item.kind === 'removed' || item.kind === 'overwritten' || item.kind === 'outside'
        ? item.kind
        : 'removed';
    const suggestion = typeof item.suggestion === 'string' && item.suggestion !== '' ? item.suggestion : undefined;
    items.push({ kind, path: item.path, ...(suggestion === undefined ? {} : { suggestion }) });
  }
  return items;
}

/** D115：结果卡上的用户原话；坏字段当没有。 */
function parseQuote(value: unknown): { text: string; from: string | null } | undefined {
  if (!isRecord(value) || typeof value.text !== 'string' || value.text.trim() === '') return undefined;
  const from = typeof value.from === 'string' && value.from !== '' ? value.from : null;
  return { text: value.text, from };
}

/** T053：结果卡上的里程碑事实；形状不对当没有。 */
function parseGateCard(value: unknown): GateCardFact | undefined {
  if (!isRecord(value) || value.milestone !== true) return undefined;
  const state =
    value.state === 'pending_verdict' || value.state === 'waiting' ? value.state : undefined;
  if (!state) return undefined;
  const guarded = isRecord(value.guarded)
    ? { id: String(value.guarded.id ?? ''), title: String(value.guarded.title ?? '') }
    : undefined;
  const candidate = isRecord(value.candidate)
    ? {
        report_id: String(value.candidate.report_id ?? ''),
        requirement_version: Number(value.candidate.requirement_version ?? 0),
        ordinal: Number(value.candidate.ordinal ?? 0),
      }
    : undefined;
  return {
    milestone: true,
    state,
    ...(typeof value.id === 'string' ? { id: value.id } : {}),
    ...(typeof value.title === 'string' ? { title: value.title } : {}),
    ...(guarded ? { guarded } : {}),
    ...(candidate ? { candidate } : {}),
    ...(value.recheck === true ? { recheck: true } : {}),
    ...(value.program === true ? { program: true } : {}),
    ...(Array.isArray(value.commands)
      ? { commands: value.commands.filter((item): item is string => typeof item === 'string') }
      : {}),
  };
}

/** T057：程序门 relay 事实；坏字段当没有，不整卡退回文本。 */
function parseProgramGate(value: unknown): ProgramGateFact | undefined {
  if (!isRecord(value)) return undefined;
  const commandsRaw = value.commands;
  if (!Array.isArray(commandsRaw)) return undefined;
  const commands = commandsRaw
    .filter((item): item is Record<string, unknown> => isRecord(item) && typeof item.command === 'string')
    .map((item) => ({
      command: item.command as string,
      ...(typeof item.timeout_ms === 'number' ? { timeout_ms: item.timeout_ms } : {}),
    }));
  if (commands.length === 0) return undefined;
  const version = value.commands_version;
  if (typeof version !== 'number' || !Number.isInteger(version)) return undefined;
  const outcomes = ['ran', 'timed_out', 'spawn_failed', 'stopped', 'skipped'] as const;
  const checksRaw = Array.isArray(value.checks) ? value.checks : [];
  const checks: ProgramGateCheck[] = checksRaw.flatMap((item, index) => {
    if (!isRecord(item)) return [];
    const outcome = outcomes.includes(item.outcome as (typeof outcomes)[number])
      ? (item.outcome as (typeof outcomes)[number])
      : null;
    if (!outcome) return [];
    return [
      {
        index: typeof item.index === 'number' ? item.index : index,
        command: typeof item.command === 'string' ? item.command : commands[index]?.command ?? '',
        ...(typeof item.exit_code === 'number' || item.exit_code === null
          ? { exit_code: item.exit_code as number | null }
          : {}),
        outcome,
        duration_ms: typeof item.duration_ms === 'number' ? item.duration_ms : 0,
        ...(typeof item.tail === 'string' ? { tail: item.tail } : {}),
        ...(typeof item.spill === 'string' || item.spill === null
          ? { spill: item.spill as string | null }
          : {}),
      },
    ];
  });
  const judgedBy =
    value.judged_by === 'user' || value.judged_by === 'program' ? value.judged_by : undefined;
  const conclusion =
    value.conclusion === 'pass' ||
    value.conclusion === 'needs_fix' ||
    value.conclusion === 'undetermined'
      ? value.conclusion
      : undefined;
  return {
    commands,
    commands_version: version,
    ...(judgedBy === undefined ? {} : { judged_by: judgedBy }),
    ...(conclusion === undefined ? {} : { conclusion }),
    checks,
  };
}

function parseGateCheckItems(value: unknown): GateCheckItemFact[] | undefined {
  if (!Array.isArray(value)) return undefined;
  return value.flatMap((item) => {
    if (!isRecord(item)) return [];
    const kind = item.kind === 'executable' || item.kind === 'criteria' ? item.kind : undefined;
    const index = typeof item.index === 'number' ? item.index : undefined;
    const text = typeof item.text === 'string' ? item.text : undefined;
    if (kind === undefined || index === undefined || text === undefined) return [];
    return [
      {
        index,
        kind,
        text,
        ...(typeof item.command === 'string' || item.command === null
          ? { command: item.command as string | null }
          : {}),
      },
    ];
  });
}

function parseGateCheckResults(value: unknown): GateCheckResultFact[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item) => {
    if (!isRecord(item)) return [];
    const outcome =
      item.outcome === 'ran' ||
      item.outcome === 'timed_out' ||
      item.outcome === 'spawn_failed' ||
      item.outcome === 'stopped' ||
      item.outcome === 'skipped'
        ? item.outcome
        : undefined;
    if (outcome === undefined || typeof item.index !== 'number') return [];
    const kind =
      item.kind === 'executable' || item.kind === 'criteria' ? item.kind : null;
    return [
      {
        index: item.index,
        ...(kind === null ? {} : { kind }),
        ...(typeof item.text === 'string' ? { text: item.text } : {}),
        ...(typeof item.passed === 'boolean' ? { passed: item.passed } : {}),
        ...(typeof item.exit_code === 'number' || item.exit_code === null
          ? { exit_code: item.exit_code as number | null }
          : {}),
        outcome,
        duration_ms: typeof item.duration_ms === 'number' ? item.duration_ms : 0,
        ...(typeof item.tail === 'string' ? { tail: item.tail } : {}),
        ...(typeof item.spill === 'string' || item.spill === null
          ? { spill: item.spill as string | null }
          : {}),
      },
    ];
  });
}

/** 结果卡上的里程碑检查事实；形状不对当没有（旧卡片照旧只画摘要）。 */
function parseGateChecks(value: unknown): GateChecksFact | undefined {
  if (!isRecord(value)) return undefined;
  const version = typeof value.version === 'number' ? value.version : undefined;
  const requirementVersion =
    typeof value.requirement_version === 'number' ? value.requirement_version : undefined;
  const items = parseGateCheckItems(value.items);
  if (version === undefined || requirementVersion === undefined || items === undefined) {
    return undefined;
  }
  const versions: GateCheckVersionFact[] = Array.isArray(value.versions)
    ? value.versions.flatMap((item) => {
        if (!isRecord(item)) return [];
        const itemVersion =
          typeof item.version === 'number' ? item.version : undefined;
        const itemRequirement =
          typeof item.requirement_version === 'number' ? item.requirement_version : undefined;
        const itemItems = parseGateCheckItems(item.items);
        if (itemVersion === undefined || itemRequirement === undefined || itemItems === undefined) {
          return [];
        }
        return [
          {
            version: itemVersion,
            requirement_version: itemRequirement,
            reason: typeof item.reason === 'string' ? item.reason : '',
            at: typeof item.at === 'number' ? item.at : 0,
            items: itemItems,
          },
        ];
      })
    : [];
  return {
    version,
    requirement_version: requirementVersion,
    reason: typeof value.reason === 'string' ? value.reason : '',
    items,
    results: parseGateCheckResults(value.results),
    versions,
  };
}

/** 重启汇报里一条被打断的任务（服务只给事实：标题、最后报到哪、第几次 Attempt）。 */
export interface RestartTaskFact {
  id: string;
  title: string;
  attempts: number;
  lastReport?: string;
}

/** 没有旧报告时卡上的固定摘要（程序事实，不是模型写的）。 */
export const INTERRUPTED_SUMMARY = 'AIOS 重启时这次 Attempt 还在跑，没交出结果。';

function restartTaskOf(value: unknown): RestartTaskFact | null {
  if (!isRecord(value)) return null;
  const id = value.id;
  const title = value.title;
  const attempts = value.attempts;
  const lastReport = value.last_report;
  if (typeof id !== 'string' || id === '') return null;
  if (typeof title !== 'string' || title === '') return null;
  if (typeof attempts !== 'number' || !Number.isFinite(attempts)) return null;
  if (lastReport !== undefined && typeof lastReport !== 'string') return null;
  return {
    id,
    title,
    attempts,
    ...(lastReport === undefined ? {} : { lastReport }),
  };
}

/**
 * 启动扫描发给 Kind 的 restart 消息 → 每个被打断的任务一张结果卡。
 *
 * 消息形状是 `{kind:"tasks_interrupted", tasks:[{id,title,attempts,last_report?}]}`；
 * 解析不出来返回空数组，调用方照普通用户消息显示（和坏 relay 一样，不吞原文）。
 */
export function parseRestartNotice(message: unknown, at: number): TaskResultFact[] {
  if (!isRecord(message)) return [];
  const source = message.source;
  if (!isRecord(source) || source.kind !== 'user') return [];
  const rpcId = source.rpcId;
  if (typeof rpcId !== 'string' || !rpcId.startsWith(TASK_RESTART_PREFIX)) return [];
  const content = message.content;
  if (!Array.isArray(content)) return [];
  const text = content
    .map((block) =>
      isRecord(block) && block.type === 'text' && typeof block.text === 'string' ? block.text : '',
    )
    .join('');
  let body: unknown;
  try {
    body = JSON.parse(text);
  } catch {
    return [];
  }
  if (!isRecord(body) || body.kind !== 'tasks_interrupted') return [];
  const tasks = body.tasks;
  if (!Array.isArray(tasks)) return [];
  const atSeconds = Number.isFinite(at) ? Math.floor(at) : 0;
  const facts: TaskResultFact[] = [];
  for (const value of tasks) {
    const task = restartTaskOf(value);
    if (!task) continue;
    facts.push({
      id: rpcId + ':' + task.id,
      taskId: task.id,
      title: task.title,
      state: 'interrupted',
      origin: 'executor',
      summary: task.lastReport ?? INTERRUPTED_SUMMARY,
      at: atSeconds,
    });
  }
  return facts;
}

/** 派发卡的 id 前缀（`task-dispatch:<callId>`）；relay 到达后同一张卡改用 relay 的 id。 */
export const TASK_DISPATCH_PREFIX = 'task-dispatch:';

/**
 * task_accept 的 tool/call 参数 → 派发卡事实：标题、写范围、要求都取自工具参数。
 * 任务 id 要等 tool/result 才拿得到，所以此时 state='dispatching'（派出中）。
 * 参数形状不对返回 null（调用方按普通工具调用显示，不吞错误）。
 */
export function taskDispatchFactOf(
  callId: string,
  args: Record<string, unknown>,
  at: number,
): TaskResultFact | null {
  const title = typeof args.title === 'string' ? args.title.trim() : '';
  if (!callId || !title) return null;
  const writeScope =
    typeof args.write_scope === 'string' && args.write_scope !== ''
      ? args.write_scope
      : undefined;
  const requirement = typeof args.requirement === 'string' ? args.requirement : '';
  return {
    id: TASK_DISPATCH_PREFIX + callId,
    taskId: '',
    title,
    state: 'dispatching',
    origin: 'executor',
    summary: requirement,
    at: Number.isFinite(at) ? Math.floor(at) : 0,
    ...(writeScope === undefined ? {} : { writeScope }),
    fromDispatch: true,
  };
}

/** task_accept 的 tool/result 文本里取任务 id：服务回执是「已派出任务 <id>。…」。 */
export function dispatchedTaskIdOf(output: string): string | null {
  const match = /已派出任务\s+([0-9a-zA-Z_-]+)/.exec(output);
  return match ? match[1] : null;
}

export const taskResultCard: CardDefinition<TaskResultFact, TaskResultSlots> = {
  schema: taskResultSlotsSchema,
  from: (fact) => taskResultCardOf(fact),
  fallback: TASK_RESULT_FALLBACK_SLOTS,
};
