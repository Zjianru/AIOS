/**
 * 流程编辑器样例数据。
 *
 * 界面只从这里取样例；组件里不再内联流程、版本、实例或新建草稿。
 * 位置是「整理后」的初始位置；localStorage 里有记录时以记录为准。
 */

/* ───────────────────────── 类型 ───────────────────────── */

export type FlowNodeKind = 'station' | 'ask' | 'stack' | 'gate' | 'pool' | 'join' | 'start' | 'end';

/** 汇合规则只有三种：全部成功（默认）、全部做完（不管成败）、任一成功。 */
export type FlowJoinMode = 'all' | 'done' | 'any';

export type FlowInstanceState = 'run' | 'wait' | 'done' | 'todo';

export type FlowDiff = 'add' | 'del' | 'chg';

export interface FlowPoint {
  x: number;
  y: number;
}

export interface FlowDod {
  text: string;
  /** true = 程序可查，false = 要人看。 */
  auto: boolean;
}

/**
 * 每一步的设置照低代码产品（D126；调研 aios-work/research/flow-node-config.md）。
 * 内容只从四处来：引用上游的输出、手写、从已有的里选（角色、技能）、起点的变量。
 * 这些内容由 Kind 起草（by: 'kind'），你看合不合心意；改过的行就是你的。
 */

/** 引用上游某一步的一个输出；node = 起点时 out 是起点的变量。 */
export interface FlowRef {
  node: string;
  out: string;
}

/** 输入一行：名字 + 值，值是引用上游，或者手写。 */
export interface FlowIn {
  name: string;
  ref?: FlowRef;
  text?: string;
  by?: 'kind';
}

/** 输出一行：名字 + 一句描述。下游按名字引用。list = 是一个列表（逐条展开能对它展开）。 */
export interface FlowOut {
  name: string;
  desc: string;
  list?: boolean;
  by?: 'kind';
}

/**
 * 结果分几种（照 Dify 问题分类器、Coze 意图识别）：每种一条出边，连线上记 outcome = id。
 * 站和逐条展开：跑完由模型单独判一次走哪条，记下理由；只能在这里列的里面选。
 * 门：「没过」由规则判。等你确认：按钮由你点。
 * 没连线的出边就是固定的「做好了 / 过了 / 批准」；「其他」和「超时」不连就停下问你。
 */
export interface FlowOutcome {
  id: string;
  label: string;
  /** 什么情况算这种（模型判的依据）。 */
  when: string;
  /** 往回走的，最多回几次；超了停下问你。 */
  max?: number;
  by?: 'kind';
}

/** 等你确认（照 Dify 人工节点、Coze 问答）。按钮放在 outcomes 里，第一个按钮走主线。 */
export interface FlowAsk {
  /** 给你看什么：可以写 {步骤.输出} 引用上游。 */
  show: string;
  /** 要你填的（可空），填的成为输出。 */
  fields: FlowOut[];
  /** 多少天不回算超时，默认 3。 */
  days: number;
}

/** 到点开一轮（照 Dify 定时触发）。 */
export interface FlowSchedule {
  freq: 'hour' | 'day' | 'week' | 'month' | 'cron';
  /** freq = hour：每几小时。 */
  every?: number;
  /** HH:MM；freq = hour 时只看分钟。 */
  time: string;
  /** freq = week：周几（1–7）；freq = month：几号。 */
  days?: number[];
  cron?: string;
  tz: string;
}

/** 起点的变量：你说开始时要填的。 */
export interface FlowVar {
  name: string;
  type: '文字' | '数字' | '文件' | '列表';
  required: boolean;
  by?: 'kind';
  /** 到点开时用的值（照 Coze 定时触发的「参数」）。你说开始时当默认值。 */
  value?: string;
}

/** 「上次运行」：这一步最近一次实际收到、交出、走了哪条（都从任务推，不存实例）。 */
export interface FlowLastRun {
  /** 最近一次报告 / Attempt 结束的时刻（毫秒）。 */
  at: number;
  /** 那一次 Attempt 用了多久（毫秒）。 */
  tookMs: number;
  ins: { name: string; value: string }[];
  outs: { name: string; value: string }[];
  /** Kind 记的「走了哪条」；还没记为空。 */
  went: string;
  why: string;
  /** 这一轮的那件任务。 */
  taskId?: string;
}

export interface FlowLoop {
  max: number | null;
  until: string;
}

export interface FlowLine {
  id: string;
  /** 线路标：1、2、3。 */
  index: number;
  name: string;
  what: string;
  color: string;
}

export interface FlowNode {
  id: string;
  kind: FlowNodeKind;
  name: string;
  /**
   * 经过这一步的「事」（起点 id）。不手标：显示前由 deriveValues 从起点顺着连线重算，
   * 存下的值不作数。两件以上都经过的步画成换乘站。
   */
  lines: string[];
  position: FlowPoint;
  /** 谁来做：团队角色的 id，或 Kind、你、程序。只记 id，显示时照团队现在的名字（07 篇第 5 节）。 */
  who?: string[];
  /** 这一步另配的技能：能力的 id。「谁在用」由这里和角色身上的技能推出来，不另存（D129）。 */
  skills?: string[];
  recv?: string;
  give?: string;
  dod?: FlowDod[];
  /** 逐条展开：每条怎么跑。 */
  fan?: string;
  /** 逐条展开的上限：一轮最多几份、同时跑几份。用流程时写在确认卡上；超了停下来问你。 */
  limit?: { max: number; parallel: number };
  rhythm?: string;
  note?: string;
  /** 每次等你点头。 */
  user?: boolean;
  /** 对外，发出去收不回。 */
  ext?: boolean;
  loop?: FlowLoop;
  /** 门里的人：同 who，记 id。 */
  members?: string[];
  rule?: string;
  fail?: string;
  /** 汇合：怎么汇合；null = 还没定。 */
  join?: FlowJoinMode | null;
  /** 起点：手动 / 定时。 */
  start?: 'manual' | 'cron';
  /** 输入、输出、结果分几种（D126）。 */
  ins?: FlowIn[];
  outs?: FlowOut[];
  outcomes?: FlowOutcome[];
  /** 等你确认。 */
  ask?: FlowAsk;
  /** 逐条展开：对哪个列表展开；一份失败怎么办。 */
  over?: FlowRef;
  onFail?: 'stop' | 'gap' | 'drop';
  /** 起点：这一轮做成什么，就是这件事的名字（Kind 起草，goalBy = 'kind'）。 */
  goal?: string;
  goalBy?: 'kind';
  /** 起点：到点的设法、开一轮要填的变量。 */
  schedule?: FlowSchedule;
  vars?: FlowVar[];
  /** 终点：这一轮交出什么。 */
  result?: FlowIn[];
  lastRun?: FlowLastRun;
  /** Kind 起草时自己加的说明。 */
  auto?: string;
  /** 修改提议里的标记，只出现在预览副本里。 */
  diff?: FlowDiff;
  diffOld?: Record<string, unknown>;
}

export interface FlowEdge {
  id: string;
  source: string;
  target: string;
  lineId: string;
  /**
   * 共用路段：一段路被几件事同时经过（由 deriveValues 算）。
   * 仍然是一条连线（检查、汇合、排版都按一条算），只是画的时候每条线各画一条并排的。
   */
  lineIds?: string[];
  /** 结果分支：这条线是某种结果（FlowOutcome.id，或 'other' / 'timeout'）。没有 = 主线。 */
  outcome?: string;
  /** 修改提议里的标记，只出现在预览副本里。 */
  diff?: FlowDiff;
}

export interface FlowVersion {
  version: number;
  at: string;
  note: string;
}

export interface FlowProjectBadge {
  name: string;
  code: string;
  color: string;
}

export interface FlowInstance {
  id: string;
  name: string;
  version: number;
  state: 'run' | 'wait' | 'done';
  stateText: string;
  project?: FlowProjectBadge;
  /** 实例态在图上标的进度（从这一步的任务推）。 */
  nodeStates?: Record<string, FlowInstanceState>;
  /** 这一轮在台账里的任务图（总任务）；工作页「任务图」按它打开。 */
  graphId?: string;
  /** 每件事（起点 id）：在途几件、这周交出几件。只按运行记录计数。 */
  values?: Record<string, { inflight: number; done: number; unit: string }>;
}

export interface Flow {
  id: string;
  name: string;
  version: number;
  draft?: boolean;
  archived?: boolean;
  source: string;
  used: number;
  lines: FlowLine[];
  nodes: FlowNode[];
  edges: FlowEdge[];
  versions: FlowVersion[];
  instances: FlowInstance[];
}

export interface FlowGraph {
  nodes: FlowNode[];
  edges: FlowEdge[];
}

export interface NewFlowSource {
  id: 'blank' | 'say' | 'distil' | 'template' | 'import';
  title: string;
  description: string;
}

export interface NewFlowTemplate {
  key: string;
  title: string;
  description: string;
  /** 复制哪份草稿；内容运营直接用现成流程的副本。 */
  flow: Flow;
}

export interface DistillOption {
  key: string;
  title: string;
  description: string;
}

/* ───────────────────────── 选项 ───────────────────────── */

export const JOIN_OPTIONS: { value: FlowJoinMode; label: string }[] = [
  { value: 'all', label: '全部成功' },
  { value: 'done', label: '全部做完' },
  { value: 'any', label: '任一成功' },
];

export const JOIN_LABEL: Record<FlowJoinMode, string> = {
  all: '全部成功',
  done: '全部做完',
  any: '任一成功',
};

export const NODE_KIND_LABEL: Record<FlowNodeKind, string> = {
  station: '站',
  ask: '等你确认',
  stack: '逐条展开',
  gate: '门',
  pool: '池',
  join: '汇合',
  start: '起点',
  end: '终点',
};

export const INSTANCE_STATE_LABEL: Record<FlowInstanceState, string> = {
  run: '进行中',
  wait: '等你',
  done: '完成',
  todo: '还没开始',
};

export const FLOW_LINE_COLORS = ['#1AA3BA', '#7C5CF5', '#B9764A', '#C77DBA'];

export const NEW_FLOW_SOURCES: NewFlowSource[] = [
  { id: 'blank', title: '空白开始', description: '从一站开始自己搭' },
  { id: 'say', title: '跟 Kind 说', description: '说一句要做什么，Kind 起草' },
  { id: 'distil', title: '从做过的事提炼', description: '挑一件做过几次的事，把做法整理出来' },
  { id: 'template', title: '从模板', description: '内置流程，复制一份再改' },
  { id: 'import', title: '导入', description: '别人给你的 .aios 文件，带上用到的角色和技能，不带权限' },
];

export const DISTILL_OPTIONS: DistillOption[] = [
  { key: 'weekly', title: '周报', description: '做过 6 次，最近 10-24' },
  { key: 'competitor', title: '竞品月报', description: '做过 2 次，最近 10-02' },
  { key: 'release', title: '发版说明', description: '做过 4 次，最近 10-25' },
];

export const SAY_DEFAULT = '每天早上把我关注的 5 个开源项目的新 issue 汇总一下，发给我。';

/** 拖到画布上时的默认零件。start / end 不放进零件栏，由新建流程自动给。 */
export interface PalettePart {
  kind: 'station' | 'user' | 'stack' | 'gate' | 'pool' | 'join';
  title: string;
  description: string;
  nodeKind: FlowNodeKind;
}

export const PALETTE_PARTS: PalettePart[] = [
  { kind: 'station', title: '站', description: '一个角色做一件事', nodeKind: 'station' },
  { kind: 'user', title: '等你确认', description: '停下给你看，按钮各走一条线', nodeKind: 'ask' },
  { kind: 'stack', title: '逐条展开', description: '每条跑一遍，条数运行时才知道', nodeKind: 'stack' },
  { kind: 'gate', title: '门', description: '几个人一起审，写明怎么算过', nodeKind: 'gate' },
  { kind: 'pool', title: '池', description: '上游攒着，下游按节奏来取', nodeKind: 'pool' },
  { kind: 'join', title: '汇合', description: '几支在这里并回来，写明怎么汇合', nodeKind: 'join' },
];

/** 一件能做成的事；服务端算好，页面只显示。 */
export interface FlowSharedStep {
  with: string;
  steps: string[];
}

export interface FlowValue {
  id: string;
  index: number;
  color: string;
  name: string;
  drafted: boolean;
  trigger: string;
  takes: string;
  gives: string;
  steps: string[];
  shared: FlowSharedStep[];
  feeds: string[];
  fedBy: string[];
}
