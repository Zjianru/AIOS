//! 场景 -> 回放脚本/路由文件的映射；宿主只认这里产出的文件名。

import type { FixtureOptions } from './options';

export interface ReplaySelection {
  file: string;
  override?: string;
  paceMs?: number;
}


/** ：场景 -> 录好的会话日志 + 覆盖文件（手写 SSE 已删除）。 */
export function replaySelection(options: FixtureOptions): ReplaySelection {
  if (options.failure === 'credential') return { file: 'text', override: 'failure-credential' };
  if (options.failure === 'model') return { file: 'text', override: 'failure-model' };
  if (options.failure === 'retry-then-succeed') return { file: 'text', override: 'failure-retry' };
  if (options.failure === 'unknown') return { file: 'text', override: 'failure-unknown' };
  if (options.realTurn) return { file: 'real', paceMs: 20 };
  if (options.usageTurn) return { file: 'usage', paceMs: 400 };
  if (options.tinyPercent) return { file: 'usage-tiny', paceMs: 400 };
  if (options.usageReadOnly) return { file: 'usage-read-only', paceMs: 400 };
  if (options.questionDegrade) return { file: 'question-degrade' };
  if (options.askTurn) return { file: 'ask', paceMs: options.askTurnPaceMs };
  if (options.toolTurn) return { file: 'tool' };
 // ：工具前说明 → read hello.txt → 最终答案；pace 150 让实时阶段能被观察到。
  if (options.pretextTurn) return { file: 't023-pretext', paceMs: 150 };
 // ：同一轮放慢到 400ms/帧，设置页往返后还有一段实时流可观察。
  if (options.pretextSlowTurn) return { file: 't023-pretext-slow', paceMs: 400 };
 // F5：内容超过视口的长流式回答，用来在流式追加中验证滚轮不被钉回底部。
  if (options.t059LongStream) return { file: 't059-long-stream', paceMs: 40 };
 // 同一句原话再记：两轮都是 memory_remember（第二轮用户消息 seq 22）。
  if (options.memoryAgain) return { file: 't061-memory-again', paceMs: 10 };
  if (options.t062MemoryCard) return { file: 't062-memory-tool-card', paceMs: 10 };
 // 记忆页联动的假模型脚本：记住/记一笔/5 个回合/做梦 apply+总结。
  if (options.memoryFlow) {
    if (options.memoryLiveCard) return { file: 't060-memory-live-card', paceMs: 10 };
    return options.memoryFailDream
      ? { file: 't060-memory', override: 't060-memory-fail-dream', paceMs: 10 }
      : { file: 't060-memory', paceMs: 10 };
  }
  if (options.codeBlock) return { file: 'tool-code' };
  if (options.toolCards) return { file: 'tool-cards' };
 // 只保留 Kind 现有工具（read/glob/grep）： 收窄后 Kind 没有 write/edit/bash。
  if (options.t013Interrupted) return { file: 'tool-interrupted-legal', paceMs: 800 };
  if (options.canvas) {
 // ：streaming 把 canvas 的参数拆成几段慢慢流（页面画「正在画 · 标题」）；
 // errors 是三个错误触发按钮的画布。
    if (options.canvas === 'streaming') return { file: 'canvas-streaming', paceMs: 120 };
    return { file: options.canvas === 'interactive' ? 'canvas' : 'canvas-' + options.canvas };
  }
  if (options.localFilePath) return { file: 'local-file-text' };
  if (options.highUsage) return { file: 'high-usage' };
  if (options.t014Query) return { file: 't014-query' };
  if (options.t014Confirm) return { file: 't014-confirm' };
  if (options.t103RuleCard) return { file: 't103-rule-card' };
  if (options.teamOnboard) return { file: 't110-team-onboard' };
  if (options.t123SettingsCard) return { file: 't123-settings-card' };
  if (options.t135ModelCards) return { file: 't135-model-cards' };
  if (options.t135CardTiers) return { file: 't135-card-tiers' };
  if (options.t135BackgroundCard) return { file: 't135-background-card' };
  if (options.t135HighContext) return { file: 't135-high-context' };
  if (options.t135TestBad) return { file: 'text', override: 't135-test-bad' };
  if (options.t135TestReasoning) return { file: 't135-test-reasoning' };
  if (options.t123PluginCard) return { file: 't123-plugin-card' };
  if (options.t014Mask) return { file: 't014-mask' };
  if (options.t014Web) return { file: 't014-web' };
  if (options.t014Search) return { file: 't014-search' };
  if (options.t014Fetch) return { file: 't014-fetch' };
  return {
    file: 'text',
    paceMs: options.slowMs ? Math.max(1, Math.round(options.slowMs / 6)) : undefined,
  };
}


/** ：重启接续夹具的初始路由文件（不含重启那一轮；测试拿到任务 id 后再生成完整路由）。 */
export function restartRouteFile(options: FixtureOptions): string | null {
  if (!options.t029Restart) return null;
  return 't029-routes-' + options.t029Restart + '.json';
}


/** ：双会话回放用哪份按请求体路由的文件；预写会话的两种不需要。 */
export function taskResultRouteFile(options: FixtureOptions): string | null {
  const scenario = options.taskResult;
  if (!scenario || scenario === 'missing' || scenario === 'bad-json') return null;
  if (scenario === 'usageWait') return 't024-routes-usage-wait.json';
 // ：三份新场景各有自己的路由文件；其余沿用 的。
  if (
    scenario === 'say' ||
    scenario === 'resume' ||
    scenario === 'handback' ||
    scenario === 'seats'
  ) {
    return 't028-routes-' + scenario + '.json';
  }
 // 同轮两张卡、任务对话的 say 步。
  if (scenario === 'two' || scenario === 'pretext') {
    return 't031-routes-' + scenario + '.json';
  }
  return 't024-routes-' + scenario + '.json';
}


/** ：任务图场景的回放路由（Kind 建图/出卡，ThinAgent 报 ready）。 */
export function t052RouteFile(options: FixtureOptions): string | null {
  if (options.t052Fail) return 't052-routes-graph-fail.json';
  if (!options.t052Graph) return null;
  return 't052-routes-graph.json';
}


/** ：程序门场景的回放路由（Kind 提程序门图，ThinAgent 交被把关结果）。 */
export function t057RouteFile(options: FixtureOptions): string | null {
  if (options.t057 === undefined) return null;
  return 't057-routes-' + options.t057 + '.json';
}


/** T110.3：员工档案六页的回放路由（Kind 派活/试岗重做或出改档卡）。 */
export function t1104RouteFile(options: FixtureOptions): string | null {
  if (options.t1104 === 'kind') return 't1104-routes-kind.json';
  return null;
}

/** T110.5：能力页最近用到（两件任务，各自加载 demo 后报 ready）。 */
export function t1105RouteFile(options: FixtureOptions): string | null {
  if (options.t1105 === 'recents') return 't1105-routes-recents.json';
  return null;
}

/** T110.6：用流程（Kind 照流程建图出卡，两个步骤任务各报 ready）。 */
export function t1106RouteFile(options: FixtureOptions): string | null {
  if (options.t1106 === 'use-flow') return 't1106-routes-use-flow.json';
  return null;
}

/** W49.3：用流程建图、取消顶层图。 */
export function w493RouteFile(options: FixtureOptions): string | null {
  if (options.w493) return 'w493-routes.json';
  return null;
}

export function t1103RouteFile(options: FixtureOptions): string | null {
  if (options.t1103 === 'revise') return 't1103-routes-revise.json';
  if (options.t1103 === 'profile') return 't1103-routes.json';
  return null;
}

/** T110.2：按角色派活/先试岗的回放路由（Kind 走脚本，ThinAgent 交 ready）。 */
export function t1102RouteFile(options: FixtureOptions): string | null {
  if (options.t1102Trial) return 't1102-routes-trial.json';
  if (options.t1102Dispatch) return 't1102-routes-dispatch.json';
  return null;
}

/** ：账本场景的回放路由（Kind 带约束派任务，ThinAgent 记账本再报 ready）。 */
export function t056RouteFile(options: FixtureOptions): string | null {
  if (options.t056 !== 'ledger') return null;
  return 't056-routes-ledger.json';
}


/** ：里程碑门场景的回放路由（Kind 提图/出卡，ThinAgent 按 B→门→C 报 ready）。 */
export function t053RouteFile(options: FixtureOptions): string | null {
  if (!options.t053Gate) return null;
  return 't053-routes-graph.json';
}


/** ：工作页读侧的回放路由（board/history/confirm）。 */
export function t055RouteFile(options: FixtureOptions): string | null {
  if (!options.t055) return null;
  return 't055-routes-' + options.t055 + '.json';
}


/** ：调查任务（Kind 受理只读任务，ThinAgent 报 ready）。 */
export function t054RouteFile(options: FixtureOptions): string | null {
  if (!options.t054) return null;
  return 't054-routes-' + options.t054 + '.json';
}


/** ：写任务/接受/bash/工作树这些场景的回放路由。 */
export function t073RouteFile(options: FixtureOptions): string | null {
  if (!options.t073Cards) return null;
  return 't073-cards-routes.json';
}

/** Office 生成任务夹具。 */
export function officeGenRouteFile(options: FixtureOptions): string | null {
  if (!options.officeGen) return null;
  return 'officegen-routes.json';
}

export function t030RouteFile(options: FixtureOptions): string | null {
  if (!options.t030) return null;
  return 't030-routes-' + options.t030 + '.json';
}

/** 任务头部投影：写任务流程 + 结束后总结的摘要回放。 */
export function t135TaskHeaderRouteFile(options: FixtureOptions): string | null {
  return options.t135TaskHeader ? 't135-task-header-routes.json' : null;
}

/** T135.14b F3：Kind 派写任务；ThinAgent 先跑一条等信号的 bash，再读文件、交报告。 */
export function t135TaskTurnRouteFile(options: FixtureOptions): string | null {
  if (!options.t135TaskTurn) return null;
  return 't135-task-turn-routes.json';
}

/** T135.14ab：任务写明连接/模型；后台做梦的回复也在同一份路由里。 */
export function t13514abRouteFile(options: FixtureOptions): string | null {
  if (!options.t13514ab) return null;
  return 't13514ab-routes.json';
}

/** T135.14af：指定 custom/MiniMax-M5 的写任务，跑完删 sub 后报 ready。 */
export function t13514afRouteFile(options: FixtureOptions): string | null {
  if (!options.t13514af) return null;
  return 't13514af-routes.json';
}

/** T132.8：任务对话删除后双 Esc 恢复文件的回放路由。 */
export function t132RouteFile(options: FixtureOptions): string | null {
  if (!options.t132Rewind) return null;
  return 't132-routes-rewind.json';
}

/** T132.6：交付里世界外一条 +「去做」的回放路由。 */
export function t132OutsideRouteFile(options: FixtureOptions): string | null {
  if (!options.t132Outside) return null;
  return 't132-routes-outside.json';
}


/** 修复：写任务 ThinAgent 的合法生产回放（write/edit/bash + task_report）。 */
export function t013RouteFile(options: FixtureOptions): string | null {
  if (!options.t013ProcessTask) return null;
  return 't013-routes-process.json';
}

/** T078.2：Kind 先 kind_react 再 kind_say 的分条/表情回放。 */
export function t078RouteFile(options: FixtureOptions): string | null {
  if (options.t078ReactEcho) return 't078-routes-react-echo.json';
  if (options.t078ReactText) return 't078-routes-react-text.json';
  if (options.t078ReactOnly) return 't078-routes-react.json';
  return options.t078Say ? 't078-routes.json' : null;
}
