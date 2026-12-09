/**
 * Kind 对话的状态与分页（需求 §三.3）：
 * - 打开时只取最后一页（5 轮，sortDirection: 'desc'），照 web/server/bridge.mjs:887 的做法；
 * - 往上滚到顶再取更早的，每页 20 轮，保持当前阅读位置（Virtuoso 的 firstItemIndex）；
 * - 列表里不出现「在数组里找」：进列表前就把每轮整理成 view model，按 id 建索引。
 */

import { create } from 'zustand';
import { toast } from 'sonner';
import { answerQuestions, cancelTurn, cardAct, compactThread, connectSession, dismissQuestions, fetchEventsPage, fetchFirstUse, fetchStatus, peekAvailableModels, recheckRoot, reportMonitor, selectSessionModel, sendMessage, setUnauthorizedHandler } from '@/data/service';
import type { Frame, ServiceEvent } from '@/data/service';
import { effortName } from './effortName';
import { eventSelectionEffort, serviceSelectionEffort } from './effortSelection';

import { EMPTY_STATS } from './types';
import type { AgentFrame, KindState } from './types';
import { contextFromParts, contextPairFromParts } from './contextFacts';
import { applyAcceptEligibility, applyCardSignals, rememberCardSignals } from './cardSignals';
import { FIRST_INDEX_BASE, canvasTitleOf, decorate, indexOf } from './viewUtils';
import { addUnsentView, removeView, unsentSends } from './unsent';
import { applyInboxEvent, emptyProjection, loadProjection } from './inbox';
import { applyRootState } from './rootState';
import { mergeCcViews } from './ccViews';
import { catalogCache, useStreamStore } from './streams';
export { useStreamStore };
import { DEMO_MODEL } from './labels';
import type { GateState } from './KernelGate';
import type { TaskReadHeader } from '@/data/generated/TaskReadHeader';
import type { ContextUsage } from '@/data/generated/ContextUsage';
import type { TurnLabels } from './turnViews';
import type { TurnViewData } from './turnViews';
import { applyTaskCardStates } from './taskCardState';
import { canvasTracks, compactionViewOf, deriveTurnViews, manualSummaryOf, mergeCanvasTracks, placeManualDividers, prependOlderViews, reconcileTaskCards, taskCcFacts } from './turnViews';
import { rewindSourceOfMessage } from './rewind.ts';
import { contextTokens } from '@/data/turnUsage';
import { partialKindReactId, partialKindSayParts } from './kindOutput';
import { useModelSettingsStore } from '@/data/modelSettingsFacts';
import { go } from '@/app/navigate';
import { mark } from '@/lib/perf';
import { memoryChanged } from './memoryCards';
import { reconnectDelayMs } from '@/data/reconnect';
import { setHostHome } from '@/data/service';



export type { CompactionView, QuestionView, ToolStep, TurnUserView, TurnViewData } from './turnViews';

/** ：当前连接 + 重连状态；lastSeq 是页面已处理到的日志序号（重连补齐去重用）。 */
let activeSocket: WebSocket | null = null;
let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
let recheckTimer: ReturnType<typeof setTimeout> | null = null;
let reconnectAttempt = 0;
let lastSeq = 0;
/** 页面从日志折叠出的 inbox 投影；停止清队列时从这里找回被清的消息。 */
let inboxProjection = emptyProjection();
/** 按已处理到的 lastSeq 重连；失败后指数退避，横幅显示第几次。 */
function openSocket(): void {
  // 同一时刻只留一条连接：recheck → loadInitial 撞上已经连着的旧 socket 时，两条连接
  // 会把同一帧各收一次（实时文字因此重复）。旧连接先关掉，它的 onClose 看到
  // activeSocket 已经换人就直接忽略。
  const previous = activeSocket;
  const socket = connectSession(
    lastSeq,
    (frame) => {
      if (frame.type === 'ready') {
        applyRootState(frame.root);
        const reconnects = reconnectAttempt;
        reconnectAttempt = 0;
        if (reconnects > 0) {
          // 重连成功后把「断过几次」报给服务记监控。
          void reportMonitor('page-reconnect', 'attempts=' + String(reconnects));
        }
        if (recheckTimer !== null) {
          clearTimeout(recheckTimer);
          recheckTimer = null;
        }
        useKindStore.setState({ connection: { state: 'online' }, sessionId: frame.sessionId ?? null });
      }
      applyFrame(frame);
    },
    () => {
      if (activeSocket !== socket) return;
      activeSocket = null;
      reconnectAttempt += 1;
      useKindStore.setState({
        connection: { state: 'reconnecting', attempt: reconnectAttempt },
      });
      // #1：断线 5 秒还没连回来时做一次 recheck，把「服务换了令牌」与「服务连不上」分开
      // recheck 收到 401 时页面进入令牌说明页（页面开着、服务重启后的下一次调用）；
      // 短暂断线由横幅+重连补齐，不打断页面（reconnect.spec）。
      if (recheckTimer === null) {
        recheckTimer = setTimeout(() => {
          recheckTimer = null;
          void useKindStore.getState().recheck();
        }, 5000);
      }
      if (reconnectTimer === null) {
        const delay = reconnectDelayMs(reconnectAttempt);
        reconnectTimer = setTimeout(() => {
          reconnectTimer = null;
          openSocket();
        }, delay);
      }
    },
  );
  activeSocket = socket;
  if (previous && previous !== socket) previous.close();
}

/** 主动断开（离开 Kind 场景）：不触发重连；onClose 看到 activeSocket 已清就忽略。 */
function closeSocket(): void {
  const socket = activeSocket;
  activeSocket = null;
  if (reconnectTimer !== null) {
    clearTimeout(reconnectTimer);
    reconnectTimer = null;
  }
  if (recheckTimer !== null) {
    clearTimeout(recheckTimer);
    recheckTimer = null;
  }
  socket?.close();
}

/** /4：本轮已收到的日志事件（首屏页 + live）；实时帧按轮重算 view。 */
let liveEvents: ServiceEvent[] = [];
let pendingCompactionAuto = true;
let livePendingCompaction: { id: string; window?: number } | null = null;
/** 压缩 summary 带了压缩后 context：等成功的 compaction/end 到达再一起缩（失败不缩）。 */
let pendingCompactionContext: { id: string; compactionId: string; context: ContextUsage } | null =
  null;

/** 按日志 seq 取那一条用户消息的原文（恢复时放回输入框用）。 */
export function rewindSourceOf(seq: number) {
  const event = liveEvents.find((item) => item.seq === seq && item.type === 'user/message');
  if (!event) return null;
  const message = event.data?.message as { content?: unknown } | undefined;
  return rewindSourceOfMessage(message);
}
let liveTurn: number | null = null;
let liveStream = '';
/**
 * status 只认最新一次请求的回包。
 * 首屏、turn/end、recheck 三处都会刷 status，前一次（旧）的回包可能后到；
 * 每次发起领一个单调序号，回来时不是最新就整份丢掉（stats/cwd/币种/模型都不写），
 * 免得旧数据盖掉新状态。用序号不用 AbortController：被取代的那次也照样发出去了，
 * 服务端要答完，掐断只是把「旧回包」换成「被中断」，判定还得靠序号。
 */
let statusRequest = 0;
/**
 * 选择器的选择版本：applySelection 一变就 +1。首屏 status 可能在用户刚换完模型之后才回来，
 * 那次初始化不能把新选择盖回旧模型（和 statusRequest 同类的旧回包问题）。
 */
let selectionEpoch = 0;
/** ：这一轮正在流的工具参数（callId → 名字 + 拼起来的参数）；只给「正在画」用，不落日志。 */
const liveToolCalls = new Map<string, { name: string; arguments: string }>();

/**
 * T041：Kind 卡片的「未终态任务」状态用 task-read 事实补（和任务对话页头同源）。
 * 只在 Kind 页可见时由 TaskCardStateSync 拉取；终态卡（relay 已给结果状态）不覆盖。
 */
let taskCardStates: ReadonlyMap<string, TaskReadHeader> = new Map();

/** 折卡之后再套任务库事实（T038 折卡 + T041 状态映射 + T053 门判定/上游变了 + T054 接受按钮）。 */
function finishViews(views: TurnViewData[]): TurnViewData[] {
  return applyAcceptEligibility(
    applyCardSignals(applyTaskCardStates(reconcileTaskCards(views), taskCardStates)),
    liveEvents,
  );
}

/** 有确认卡的提议/决定到达：重推所有轮（新卡会把没动过的旧卡标成 replaced）。 */
function refreshCardViews(): void {
  const derived = new Map(deriveTurnViews(liveEvents, turnLabels()).map((view) => [view.id, view]));
  useKindStore.setState((state) => {
    const views = finishViews(state.views.map((view) => derived.get(view.id) ?? view));
    return { views, byId: indexOf(views), ...decorate(views) };
  });
}

/**
 * 首屏视图里还在跑的轮：和 live 的 refreshTurn 同一判据（这一轮 status === 'inProgress'）。
 * 只认最后一轮——首屏日志里已经有 turn/end 的轮不能回填成 running。
 */
function streamingTurnOf(views: TurnViewData[]): string | null {
  for (let index = views.length - 1; index >= 0; index -= 1) {
    const view = views[index];
    if (view.compaction) continue;
    return view.status === 'inProgress' ? view.id : null;
  }
  return null;
}

/**
 * 首屏日志 + 载入期间已收到的实时尾帧。
 * 初始响应可能是旧快照；同一轮 turn/end 若已经 live 到，不能又被旧视图盖回进行中。
 * 尾帧必须从首屏最后一页的 seq 紧接着开始（同一会话的 seq 连续）；接不上就不拼，
 * 交给重订阅按 lastSeq 补齐。
 */
function initialEventsOf(page: ServiceEvent[]): ServiceEvent[] {
  const lastSeqOfPage = page[page.length - 1]?.seq ?? 0;
  if (page.length === 0) return page;
  const tail = liveEvents.filter((event) => event.seq > lastSeqOfPage);
  if (tail.length === 0 || tail[0].seq !== lastSeqOfPage + 1) return page;
  return page.concat(tail);
}

/** 一轮的最新日志事件 → 重建这一个 view（其它轮不动）。 */
function refreshTurn(turn: number): void {
  // 记忆小卡是程序追加的一行，不带 turn；它属于当前最新一轮。turn/end 重建这一轮时
  // 要把它并回去，否则 live 到的许可卡在回合结束时被重建丢掉（真 key 复现过）。
  const latestTurn = useKindStore
    .getState()
    .views.reduce((max, view) => Math.max(max, Number(view.id.split('-')[1])), 0);
  const includeMemoryCards = turn >= latestTurn;
  const events = liveEvents.filter(
    (event) =>
      (typeof event.data.turn === 'number' && Number(event.data.turn) === turn) ||
      event.type === 'card/decision' ||
      (includeMemoryCards && event.type === 'memory/card'),
  );
  const derived = deriveTurnViews(events, turnLabels())[0];
  if (!derived) return;
  const existing = useKindStore.getState().byId.get(derived.id);
  const view =
    derived.compaction || !existing?.compaction
      ? derived
      : { ...derived, compaction: existing.compaction };
  useKindStore.setState((state) => {
    const views = state.views.slice();
    const index = views.findIndex((item) => item.id === view.id);
    if (index >= 0) {
      views[index] = view;
    } else {
      views.push(view);
      views.sort((left, right) => Number(left.id.split('-')[1]) - Number(right.id.split('-')[1]));
    }
    // T038：本轮新到的 relay 卡并回派发卡（派发卡在别的轮里，单轮 derive 看不到它）。
    // 刷新/追加后把总结分隔重新插回轮次之间。
    const reconciled = placeManualDividers(finishViews(views));
    return {
      views: reconciled,
      byId: indexOf(reconciled),
      ...decorate(reconciled),
      streamingTurnId: view.status === 'inProgress' ? view.id : null,
    };
  });
}

/**
 * 清掉「当前这一段」的实时文字，并把它钉在指定的一轮上。
 * 工具调用/重试开始时，前面流出来的只是这一步的说明，不是回答：清空后回答区不会把它
 * 累计进去，也不会回退显示 view.answer（那一段同样是工具前说明）。turn 为 null 表示
 * 本轮结束，解除钉住，回答区回到日志里的最终 assistant text。
 */
function resetLiveStream(turn: number | null): void {
  liveStream = '';
  useStreamStore.setState({
    turnId: turn === null ? null : 'turn-' + String(turn),
    itemId: null,
    text: '',
    sayParts: [],
    reaction: null,
  });
}

/**
 * 刷新时从日志判页面那份 context 来自哪里：最后一条带 usage 的事件要是成功的压缩
 * summary（且 summary 带压缩后 context），才是压缩后按字数估的；之后有回答就换回
 * 服务商报的实际用量。失败压缩不采用 summary.context，按服务商报的数算。
 */
function contextEstimatedFromLog(events: ServiceEvent[]): boolean {
  let last: ServiceEvent | null = null;
  for (const event of events) {
    if (
      (event.type === 'assistant/message' || event.type === 'compaction/summary') &&
      event.data?.usage !== undefined &&
      event.data?.usage !== null
    ) {
      last = event;
    }
  }
  if (!last || last.type !== 'compaction/summary') return false;
  const summary = last;
  if (summary.data.context === undefined || summary.data.context === null) return false;
  const compactionId = String(summary.data.compactionId ?? '');
  const end = events.find(
    (event) =>
      event.type === 'compaction/end' &&
      event.seq > summary.seq &&
      (compactionId === '' || String(event.data.compactionId ?? '') === compactionId),
  );
  return end !== undefined && (end.data.error === undefined || end.data.error === null);
}

/** 日志事件 live：追加进本轮事件，重建 view；turn/end 时收掉流式文本。 */
function applyLiveEvent(event: ServiceEvent): void {
  if (event.type === 'settings/changed') {
    // 设置变化是 seq=0 的合成事件：带改了哪些键；不进日志、不动 lastSeq。
    const keys = (event.data as { keys?: string[] } | undefined)?.keys ?? [];
    if (keys.some((key) => key.startsWith('model.') || key === 'exec' || key === 'vision')) {
      // 价格/窗口/连接变了，模型目录缓存必须重读；否则选择器还拿旧价和旧窗口。
      catalogCache.clear();
      useKindStore.setState({ modelWindows: {} });
    }
    return;
  }
  if (event.type === 'memory/changed') {
    // 记忆库变了（记忆页里删/改/允许/撤销等）：seq=0 合成事件，不进日志；
    // 让对话里的小卡按 ref 重读状态。
    memoryChanged();
    return;
  }
  if (event.seq <= lastSeq) return;
  lastSeq = event.seq;
  // 这一轮请求的上下文事实：右栏/圆环/分隔条只读这一份，不再各存百分比。
  if (event.type === 'assistant/message') {
    const data = event.data as { contextParts?: unknown; usage?: unknown } | undefined;
    const context = contextFromParts(data?.contextParts, useKindStore.getState().context);
    // 带 usage 的回答就是服务商报的数：压缩后估算这一页到此换回实际用量。
    const reported = data?.usage !== undefined && data?.usage !== null;
    if (context || reported) {
      useKindStore.setState({
        ...(context ? { context } : {}),
        ...(reported ? { contextEstimated: false } : {}),
      });
    }
  }
  rememberCardSignals([event]);
  liveEvents.push(event);
  // 停止清队列的 splice 只带坐标和数量，投影折叠后把被清的消息交给输入框恢复。
  const folded = applyInboxEvent(inboxProjection, event);
  if (folded.restores.length > 0) {
    useKindStore.setState((current) => ({
      queueRestores: current.queueRestores.concat(folded.restores),
    }));
  }
  if (folded.missing > 0) {
    // 页面已经开着时投影对不上（正常路径不会发生）：不静默，提示没找回来。
    useKindStore.setState({ restoreMissing: true });
  }
  // T028.5：抄送 Kind 的行（inbox/spliced 或领取后的 user/message）单独成行，不是一轮。
  if (event.type === 'agent/inbox/spliced' || event.type === 'user/message') {
    const facts = taskCcFacts([event]);
    if (facts.length > 0) {
      useKindStore.setState((current) => {
        const views = mergeCcViews(current.views, [event]);
        if (views === current.views) return {};
        return { views, byId: indexOf(views), ...decorate(views) };
      });
    }
  }
  // 日志里的模型选择是权威的：设置页或确认卡在别处改了模型，选择器跟着换。
  if (event.type === 'session/model') {
    const connection = typeof event.data.connection === 'string' ? event.data.connection : '';
    const model = typeof event.data.model === 'string' ? event.data.model : '';
    const wanted =
      typeof event.data.effortWanted === 'string' ? event.data.effortWanted : undefined;
    if (connection && model) {
      const label = useKindStore.getState().modelNames[model] ?? model;
      const effort = eventSelectionEffort(wanted);
      void useKindStore
        .getState()
        .applySelection(
          {
            connectionId: connection,
            modelId: model,
            label,
            effortWanted: effort.wanted,
            effortActual: effort.actual,
          },
          false,
        );
      // 事件不带实际档：实际档由 card-act 回执或下一次 status 补，不在这里猜测；
      // 也不在事件里现发 status——跨连接换模型会重建根 agent，并发 status 会占住会话写锁。
    }
    return;
  }
  // 卡片决定只带来回执：重推所有轮里的确认卡（被新卡替换的旧卡也在别的轮里）。
  if (event.type === 'card/decision') {
    refreshCardViews();
    return;
  }
  // 记忆小卡是程序追加的一行（id/kind/ref，不带 turn）：重推所有轮，让最后一轮挂上它。
  if (event.type === 'memory/card') {
    refreshCardViews();
    return;
  }
  if (
    event.type === 'tool/result' &&
    event.data.meta &&
    typeof event.data.meta === 'object' &&
    (event.data.meta as { card?: unknown }).card
  ) {
    refreshCardViews();
  }
  // 画布版本从日志折叠（旧版缩成一行、标题栏切版本、点旧版跳最新都用它）。
  if (event.type === 'tool/result' && event.data.meta) {
    useKindStore.setState((state) => ({
      canvasTracks: mergeCanvasTracks(state.canvasTracks, [event]),
    }));
  }
  // 工具结果回来，这一版已经能显示了；「正在画」那一行收掉（参数增量也不再留）。
  if (event.type === 'tool/result') {
    liveToolCalls.clear();
    useKindStore.setState({ drawingCanvas: null });
  }
  const turn = typeof event.data.turn === 'number' ? Number(event.data.turn) : null;
  if (event.type === 'compaction/start') {
    pendingCompactionAuto = !(event.data.sourceCommandId !== undefined && event.data.sourceCommandId !== null);
    return;
  }
  if (event.type === 'compaction/summary') {
    const manual = manualSummaryOf(event.data.sourceCommandId);
    const auto = manual
      ? false
      : event.data.sourceCommandId === undefined || event.data.sourceCommandId === null
        ? pendingCompactionAuto
        : false;
    const compaction = compactionViewOf(event.data, auto, manual);
    // 前后的窗口取同一份压缩后 context（旧日志没有时退回当前上下文/模型设置），只存 used/window。
    const current = useKindStore.getState();
    const summaryWindow = contextPairFromParts(
      (event.data as { context?: unknown }).context,
    )?.window;
    const window =
      summaryWindow ??
      current.context?.window ??
      current.modelWindows[String(event.data.model ?? '')];
    compaction.before =
      window !== undefined && window > 0
        ? { used: contextTokens(event.data.usage), window }
        : undefined;
    const compactionId = String(event.data.compactionId ?? String(event.seq));
    const dividerTurn = turn === null ? null : turn + 0.5;
    const dividerId =
      'turn-' + String(dividerTurn ?? current.views.length + 0.5) + '-compaction-' + compactionId;
    useKindStore.setState((state) => {
      const id = dividerId;
      const view: TurnViewData = {
        id,
        seqStart: event.seq,
        startedAt: null,
        durationMs: null,
        status: 'completed',
        user: null,
        taskResults: [],
        says: [],
        reasoning: null,
        tools: [],
        answer: null,
        thinkingSeconds: 0,
        tokens: { input: 0, output: 0 },
      model: '模型服务',
        cost: null,
        retry: null,
        failure: null,
        question: null,
        compaction,
        canvas: null,
        card: null,
        delivery: null,
        stoppedAt: null,
        stoppedBy: null,
      };
      const exists = state.views.some((item) => item.id === id);
      const merged = exists
        ? state.views.map((item) => (item.id === id ? view : item))
        : state.views.concat(view);
      // 两种总结的分隔按 targetSeq/seq 插回轮次之间（刷新/翻页同一条规则）。
      const placed = placeManualDividers(merged);
      return { views: placed, byId: indexOf(placed), ...decorate(placed) };
    });
    // summary 带压缩后 context 时，等紧随其后的成功 end 一起缩；
    // 旧日志没有 context，照旧等压缩后第一条 assistant/message。
    const summaryContext = contextFromParts(
      (event.data as { context?: unknown }).context,
      current.context,
    );
    if (summaryContext) {
      pendingCompactionContext = { id: dividerId, compactionId, context: summaryContext };
      livePendingCompaction = null;
    } else {
      pendingCompactionContext = null;
      livePendingCompaction = { id: dividerId, window };
    }
    return;
  }
  if (event.type === 'compaction/end') {
    const compactionId = String(event.data.compactionId ?? '');
    const failed = event.data.error !== undefined && event.data.error !== null;
    if (pendingCompactionContext && pendingCompactionContext.compactionId === compactionId) {
      const pending = pendingCompactionContext;
      pendingCompactionContext = null;
      if (!failed) {
        const after = { used: pending.context.used, window: pending.context.window };
        useKindStore.setState((state) => {
          const views = state.views.map((item) => {
            if (item.id !== pending.id || !item.compaction) return item;
            const before = item.compaction.before
              ? { used: item.compaction.before.used, window: after.window }
              : undefined;
            return {
              ...item,
              compaction: { ...item.compaction, after, ...(before ? { before } : {}) },
            };
          });
          return {
            views,
            byId: indexOf(views),
            context: pending.context,
            contextEstimated: true,
            ...decorate(views),
          };
        });
      }
    }
    return;
  }
  if (turn === null) return;
  // 压缩后第一条 assistant/message 算「压缩后」占用。
  if (event.type === 'assistant/message' && livePendingCompaction) {
    const pending = livePendingCompaction;
    livePendingCompaction = null;
    const pair = contextPairFromParts((event.data as { contextParts?: unknown }).contextParts);
    const fallback =
      pending.window !== undefined && pending.window > 0
        ? { used: contextTokens(event.data.usage), window: pending.window }
        : null;
    const after = pair ?? fallback;
    if (after) {
      useKindStore.setState((state) => {
        const views = state.views.map((item) => {
          if (item.id !== pending.id || !item.compaction) return item;
          // 前后同一个窗口：压缩前只保留 summary 的 used，窗口跟这次请求对齐。
          const before = item.compaction.before
            ? { used: item.compaction.before.used, window: after.window }
            : undefined;
          return {
            ...item,
            compaction: { ...item.compaction, after, ...(before ? { before } : {}) },
          };
        });
        return { views, byId: indexOf(views) };
      });
    }
  }
  if (event.type === 'turn/start') {
    liveTurn = turn;
    resetLiveStream(turn);
  }
  // 工具调用开始：这一步已经流出来的话只是「说明」，不能累计成回答。
  if (event.type === 'tool/call' && turn !== null && turn === liveTurn) {
    resetLiveStream(turn);
  }
  if (event.type === 'turn/end') {
    liveTurn = null;
    liveToolCalls.clear();
    useKindStore.setState({ drawingCanvas: null });
    resetLiveStream(null);
    // 一轮结束后从服务刷新统计（轮/步/token/花费由内核从日志算好）。
    void useKindStore.getState().refreshStats();
  }
  refreshTurn(turn);
}

/** agent 帧 live：流式文本先写进 useStreamStore（TurnRow 的 Answer 只重绘这一条）。 */
function applyAgentEvent(event: AgentFrame['event']): void {
  // canvas 的参数增量到了就先画「正在画 · 标题」；title 可能还没流到，先只画「正在画」。
  // 帧不落日志（日志里只有 assistant stream 的 tool-call-chunks 记录）。
  if (event.type === 'tool-call-delta') {
    if (typeof event.callId !== 'string' || !event.callId) return;
    if (!liveToolCalls.has(event.callId)) {
      // 工具调用开始：这一步已经流出来的文字是「说明」，清掉当前段，别拼进回答。
      resetLiveStream(liveTurn);
    }
    const call = liveToolCalls.get(event.callId) ?? { name: '', arguments: '' };
    if (typeof event.name === 'string' && event.name) call.name = event.name;
    if (typeof event.argumentsDelta === 'string') call.arguments += event.argumentsDelta;
    liveToolCalls.set(event.callId, call);
    if (liveTurn !== null && call.name === 'kind_say') {
      useStreamStore.setState({
        turnId: 'turn-' + String(liveTurn),
        sayParts: partialKindSayParts(call.arguments),
      });
    }
    if (liveTurn !== null && call.name === 'kind_react') {
      const reaction = partialKindReactId(call.arguments);
      if (reaction) useStreamStore.setState({ turnId: 'turn-' + String(liveTurn), reaction });
    }
    if (call.name !== 'canvas' || liveTurn === null) return;
    useKindStore.setState({
      drawingCanvas: { turnId: 'turn-' + String(liveTurn), title: canvasTitleOf(call.arguments) },
    });
    return;
  }
  if (event.type === 'retrying') {
    // 一次尝试失败准备重试：失败那次的半截文字不算回答，重试从空段重新流。
    resetLiveStream(liveTurn);
    return;
  }
  if (event.type !== 'text-delta' || typeof event.text !== 'string') return;
  if (liveTurn === null) return;
  liveStream += event.text;
  const id = 'turn-' + String(liveTurn);
  if (!useKindStore.getState().byId.has(id)) {
    refreshTurn(liveTurn);
  }
  useStreamStore.setState({ turnId: id, itemId: null, text: liveStream });
}

function applyFrame(frame: Frame): void {
  if (frame.type === 'ready') {
    // 记住宿主的 home，页面显示路径时缩写成 ~/…。
    setHostHome(frame.host?.home);
    useKindStore.setState({
      connection: { state: 'online' },
      context: frame.context,
    });
    return;
  }
  if (frame.type === 'event') {
    applyLiveEvent(frame.event);
    return;
  }
  if (frame.type === 'task-changed') return;
  if (frame.type === 'task-event') return;
  applyAgentEvent(frame.event);
}

/** 派生只拿事件和显示名表；node 用例不装 store 也能跑 turnViews。 */
export function turnLabels(): TurnLabels {
  const state = useKindStore.getState();
  return {
    connectionNames: state.connectionNames,
    modelWindows: state.modelWindows,
    modelNames: state.modelNames,
  };
}

export const useKindStore = create<KindState>()((set, get) => ({
  views: [],
  byId: new Map(),
  firstItemIndex: FIRST_INDEX_BASE,
  nextCursor: null,
  oldestSeq: null,
  hasOlder: false,
  loadingOlder: false,
  initialLoading: true,
  loadCount: 0,
  atBottom: true,
  streamingTurnId: null,
  dayLabels: new Map(),
  firstUse: false,
  gate: 'ok',
  gateDetail: null,
  connection: { state: 'online' },
  sessionId: null,
  cwd: '',
  context: null,
  contextEstimated: false,
  compacting: false,
  modelNames: {},
  modelWindows: {},
  connectionNames: {},
  model: DEMO_MODEL,
  stats: EMPTY_STATS,
  pickerOpen: false,
  modelInitialized: false,
  canvasTracks: {},
  drawingCanvas: null,
  pendingResultCard: null,
  composerResultCard: null,
  queueRestores: [],
  restoreMissing: false,
  dropViewsFromSeq: (startSeq, endSeq) =>
    set((state) => {
      //  F1：按 applied.startSeq 过滤已加载的 views（不依赖目标轮是否在首屏）。
      // 命中第一个「这一轮的用户消息 seq 或首事件 seq >= startSeq」的轮，从它起全部收起。
      const index = state.views.findIndex((view) => {
        if (view.compaction) return false;
        if (view.user?.seq !== undefined && view.user.seq >= startSeq) return true;
        return view.seqStart !== undefined && view.seqStart >= startSeq;
      });
      if (index < 0) return {};
      const views = state.views.slice(0, index);
      // 恢复区间里的历史不再参与画布当前版（第 2 版被收起，当前版回到第 1 版）。
      liveEvents = liveEvents.filter(
        (event) => event.seq < startSeq || event.seq > endSeq,
      );
      const tracks = canvasTracks(liveEvents);
      return { views, byId: indexOf(views), ...decorate(views), canvasTracks: tracks };
    }),
  reveal: null,
  revealTurn: (turnId) => set({ reveal: { turnId, at: Date.now() } }),
  revealTaskResult: async (taskId, preferredTurn) => {
    const viewTurn = (viewId: string): number => {
      const match = /^turn-(\d+)$/.exec(viewId);
      return match ? Number(match[1]) : -1;
    };
    for (let attempt = 0; attempt < 80; attempt += 1) {
      const state = get();
      if (state.initialLoading || state.loadingOlder) {
        await waitForKindIdle();
        continue;
      }
      const cardViews = state.views
        .filter((item) =>
          item.taskResults.some(
            (fact) => fact.taskId === taskId && fact.id.startsWith('task-report:'),
          ),
        )
        .map((item) => ({ view: item, turn: viewTurn(item.id) }));
      if (cardViews.length) {
        const notAfter = cardViews
          .filter((candidate) => preferredTurn === undefined || candidate.turn <= preferredTurn)
          .sort((left, right) => right.turn - left.turn);
        const chosen =
          notAfter[0] ?? [...cardViews].sort((left, right) => right.turn - left.turn)[0];
        set({ reveal: { turnId: chosen.view.id, at: Date.now() } });
        return true;
      }
      if (!state.hasOlder) return false;
      await state.loadOlder();
    }
    return false;
  },
  revealTurnNumber: async (turn) => {
    const turnId = 'turn-' + String(turn);
    for (let attempt = 0; attempt < 80; attempt += 1) {
      const state = get();
      if (state.initialLoading || state.loadingOlder) {
        await waitForKindIdle();
        continue;
      }
      if (state.byId.has(turnId)) {
        set({ reveal: { turnId, at: Date.now() } });
        return true;
      }
      if (!state.hasOlder) return false;
      await state.loadOlder();
    }
    const found = get().byId.has(turnId);
    if (found) set({ reveal: { turnId, at: Date.now() } });
    return found;
  },

  bootstrap: async () => {
    try {
      // 轮次上的模型名/窗口也从设置的那一份读面来，不另取一次 model-settings。
      const view = await useModelSettingsStore.getState().refresh();
      if (view) {
        const names: Record<string, string> = {};
        const windows: Record<string, number> = {};
        const connectionNames: Record<string, string> = {};
        for (const connection of view.connections) {
          for (const model of connection.models) {
            if (model.name) names[model.id] = model.name;
            if (model.contextWindow) windows[model.id] = model.contextWindow;
            connectionNames[model.id] = connection.name;
          }
        }
        for (const provider of view.catalog) {
          for (const model of provider.defaultModels) {
            if (model.name) names[model.id] = model.name;
            if (model.contextWindow) windows[model.id] = model.contextWindow;
          }
        }
        set({
          modelNames: names,
          modelWindows: windows,
          connectionNames,
        });
      }
    } catch {
      // 设置读不到时模型名退回 id、压缩占用不显示（日志里的事实还在）。
    }
    try {
      const first = await fetchFirstUse();
      if (first.firstUse) {
        set({ firstUse: true, initialLoading: false });
        return;
      }
    } catch {
      // 首次使用状态读不到时继续走对话加载；真正原因由 loadInitial 的 gate/横幅呈现。
    }
    await get().loadInitial();
    // 统计/模型信息异步补（不让目录网络请求拖慢页面首屏）。
    void get().refreshStats();
  },

  loadInitial: async () => {
    set({ initialLoading: true });
    try {
      const page = await fetchEventsPage({ maxMessages: 100, minMessages: 10, minTurns: 5 });
      rememberCardSignals(page.events);
      // 重建 inbox 投影；页面没开着时发生的取消，打开后从这里补放回。
      // canceled splice 要删的消息插在更早页时，用同一个 beforeSeq 读口往前翻，
      // 只折投影（不进对话列表、不改滚动位置），直到对上或读到日志开头。
      const folded = await loadProjection(page, async (beforeSeq) => {
        const older = await fetchEventsPage({
          beforeSeq,
          maxMessages: 400,
          minMessages: 100,
          minTurns: 20,
        });
        return { events: older.events, hasMore: older.hasMore };
      });
      // 先换上这页日志再折视图：T054.2 F1 的「改要求回执 seq」等派生要读到这一页里的
      // card/decision，否则刷新后旧结果卡的按钮会先按旧规则出来、之后也没人重算。
      // 旧快照接上载入期间已收到的实时尾帧：同一轮 turn/end 若已经到过，不能被首屏盖回进行中。
      const events = initialEventsOf(page.events);
      const liveTail = events.length > page.events.length ? events.slice(page.events.length) : [];
      // 这些尾帧不会再由重订阅重放（lastSeq 已越过它们），放回投影要在这里补上。
      inboxProjection = folded.projection;
      let queueRestores = folded.restores.slice();
      let restoreMissing = folded.missing > 0;
      for (const event of liveTail) {
        const tail = applyInboxEvent(inboxProjection, event);
        queueRestores = queueRestores.concat(tail.restores);
        if (tail.missing > 0) restoreMissing = true;
      }
      liveEvents = events;
      const views = placeManualDividers(
        finishViews(mergeCcViews(deriveTurnViews(events, turnLabels()), events)),
      );
      const oldestSeq = events[0]?.seq ?? null;
      const contextEstimated = contextEstimatedFromLog(events);
      // 首屏落在还在跑的轮时，停止入口和 live 投影同源：streamingTurnId 从这个视图初始化，
      // Esc/按钮/发送互斥都复用原有的 stop 写路径。首屏已有 turn/end 的轮不是 running。
      const streamingTurnId = streamingTurnOf(views);
      liveTurn = streamingTurnId === null ? null : Number(streamingTurnId.split('-')[1]);
      liveStream = '';
      liveToolCalls.clear();
      useStreamStore.setState({ turnId: null, itemId: null, text: '' });
      lastSeq = events[events.length - 1]?.seq ?? 0;
      openSocket();
      mark('turns:loaded');
      set({
        views,
        streamingTurnId,
        contextEstimated,
        queueRestores,
        restoreMissing,
        byId: indexOf(views),
        ...decorate(views),
        canvasTracks: canvasTracks(events),
        drawingCanvas: null,
        firstItemIndex: FIRST_INDEX_BASE - views.length,
        oldestSeq,
        hasOlder: page.hasMore,
        initialLoading: false,
        loadCount: get().loadCount + 1,
      });
    } catch {
      // 401 已由 service 请求层统一进令牌说明页；这里只标不可达，不覆盖 token。
      const gate: GateState = get().gate === 'token' ? 'token' : 'unreachable';
      set({ initialLoading: false, gate, gateDetail: null });
    }
  },

  loadOlder: async () => {
    const state = get();
    if (!state.hasOlder || state.loadingOlder || state.oldestSeq === null) return;
    set({ loadingOlder: true });
    mark('prepend:start');
    try {
      const page = await fetchEventsPage({
        beforeSeq: state.oldestSeq,
        maxMessages: 400,
        minMessages: 100,
        minTurns: 20,
      });
      const older = mergeCcViews(deriveTurnViews(page.events, turnLabels()), page.events);
      const oldestSeq = page.events[0]?.seq ?? state.oldestSeq;
      set((current) => {
        // 跨页的同一行（抄送的 spliced 与领取后的 user/message）只留已经在列表里的那条。
        // T038：同一任务的派发卡可能在更早的页里，relay 卡要并回去。
        const views = placeManualDividers(
          finishViews(prependOlderViews(older, current.views)),
        );
        return {
          views,
          byId: indexOf(views),
          ...decorate(views),
          canvasTracks: mergeCanvasTracks(current.canvasTracks, page.events),
          firstItemIndex: current.firstItemIndex - (views.length - current.views.length),
          oldestSeq,
          hasOlder: page.hasMore,
          loadingOlder: false,
        };
      });
      requestAnimationFrame(() => requestAnimationFrame(() => mark('prepend:painted')));
    } catch {
      set({ loadingOlder: false });
    }
  },

  setAtBottom: (value) => set({ atBottom: value }),

  setTaskCardStates: (tasks) => {
    taskCardStates = tasks;
    set((state) => {
      const views = applyTaskCardStates(state.views, tasks);
      if (views === state.views) return {};
      return { views, byId: indexOf(views), ...decorate(views) };
    });
  },

  disconnect: closeSocket,

  send: (text, options) => {
    // 真实发送；requestId 是幂等键（重发复用同一个）。
    // pastes/attachments 跟着发（服务端拼成用户消息的块）。
    // 返回是否受理成功（草稿只在成功时清）。
    const requestId = globalThis.crypto.randomUUID();
    const viewId = 'turn-999-unsent-' + requestId;
    // F1：没送到的那条也把粘贴和文件带着，重发时原样再发一次。
    const pastes = options?.pastes ?? [];
    const files = options?.attachments ?? [];
    const canvases = options?.canvases ?? [];
    const resultCards = options?.resultCards ?? [];
    return sendMessage(text, requestId, options).then(
      () => true,
      () => {
        unsentSends.set(viewId, {
          requestId,
          text,
          pastes,
          files,
          canvases,
          resultCards,
          source: options?.source,
        });
        addUnsentView(viewId, text, pastes, files, canvases, resultCards);
        return false;
      },
    );
  },

  resend: (turnId) => {
    const pending = unsentSends.get(turnId);
    if (!pending) return;
    const viewId = turnId;
    void sendMessage(pending.text, pending.requestId, {
      pastes: pending.pastes,
      attachments: pending.files,
      canvases: pending.canvases,
      resultCards: pending.resultCards,
      source: pending.source,
    })
      .then(() => {
        unsentSends.delete(viewId);
        removeView(viewId);
      })
      .catch(() => {
        toast('还是没送到', { description: '连上内核之后再试一次' });
      });
  },

  recheck: async () => {
    try {
      const root = await recheckRoot();
      applyRootState(root);
      if (root.state === 'ok') {
        useKindStore.setState({ gate: 'ok', gateDetail: null });
        await get().loadInitial();
        // 恢复时服务端可能刚接上新连接：把当前模型/档同步到选择器（首次初始化才写）。
        await get().refreshStats();
      }
    } catch {
      // 401 已由 service 请求层统一进令牌说明页；这里只标不可达，不覆盖 token。
      const gate: GateState = get().gate === 'token' ? 'token' : 'unreachable';
      set({ gate, gateDetail: null });
    }
  },

  stop: () => {
    // 真实取消；页面状态由日志 turn/end(aborted) 驱动（不本地猜）。
    // next-turn 的用户消息由 Agent::cancel 保留，停止不会吞掉已经排队的字。
    const turnId = get().streamingTurnId;
    const turn =
      turnId !== null && turnId.startsWith('turn-')
        ? Number(turnId.slice('turn-'.length))
        : undefined;
    void cancelTurn(Number.isFinite(turn) ? turn : undefined)
      .then((response) => {
        // 原响应给同一份按轮结论；正常停下由日志投影显示，不另弹提示。
        const stop = response.stop;
        if (!stop || stop.settlement === 'stopped') return;
        if (stop.settlement === 'turn-ended') {
          toast('这一轮已经结束', { description: stop.message });
        } else if (stop.settlement === 'unconfirmed') {
          toast('停下没确认', { description: stop.message });
        } else {
          toast('没在跑', { description: stop.message });
        }
      })
      .catch(() => {
        toast('停不下来', { description: '连上内核再试；或等这一轮自己结束' });
      });
  },

  answer: (_turnId, answers) => {
    // 整批真实回答；问题卡状态由 question/answered 事件回填。
    void answerQuestions(
      answers.map((answer) => ({
        questionId: answer.id,
        selected: answer.selected,
        custom: answer.custom,
      })),
    ).catch(() => {
      toast('答案没送到内核', { description: '连上之后再试一次' });
    });
  },

  dismiss: () => {
    // 整批不答；模型收到用户没答后照常收尾。
    void dismissQuestions().catch(() => {
      toast('没送达', { description: '连上之后再试一次' });
    });
  },

  confirmCard: (callId, optionId) => {
    // 卡片状态和回执由 card/decision 事件回填（页面不先改，服务和日志说了算）。
    return cardAct(callId, 'confirm', optionId).then(
      (response) => {
        // 换模型的回执带实际档：卡路径没有 session-model-select 的响应，用这条回填选择器。
        const decision = response.decision;
        const data = decision?.phase === 'confirmed' ? decision.data : undefined;
        const result =
          data && typeof data.result === 'object' && data.result !== null
            ? (data.result as Record<string, unknown>)
            : null;
        if (!result) return;
        const { connection, model, effortWanted, effortActual } = result;
        if (
          typeof connection !== 'string' ||
          typeof model !== 'string' ||
          typeof effortActual !== 'string'
        ) {
          return;
        }
        const wanted = typeof effortWanted === 'string' ? effortWanted : undefined;
        const label = get().modelNames[model] ?? model;
        void get().applySelection(
          {
            connectionId: connection,
            modelId: model,
            label,
            effortWanted: wanted,
            effortActual,
          },
          false,
        );
        if (wanted && wanted !== effortActual) {
          toast(
            '下一轮开始用 ' +
              label +
              ' · 思考 ' +
              effortName(effortActual) +
              '（没有「' +
              effortName(wanted) +
              '」，按实际档）',
          );
        }
      },
      (error: unknown) => {
        toast('确认没送到内核', { description: '连上内核再试一次' });
        throw error;
      },
    );
  },

  dismissCard: (callId) => {
    return cardAct(callId, 'dismiss').then(
      () => {},
      (error: unknown) => {
        toast('暂不没送到内核', { description: '连上内核再试一次' });
        throw error;
      },
    );
  },

  acceptTaskResult: (callId, reportId) => {
    // 卡片状态不先改：服务登记后由 card/decision 事件回填「你接受了」。
    return cardAct(callId, 'confirm', undefined, undefined, reportId).then(
      (response) => {
        const decision = response.decision;
        if (decision?.phase === 'confirmed') return;
        const summary =
          decision && typeof decision.data?.summary === 'string'
            ? decision.data.summary
            : '内核没有记下这次接受';
        toast('没接受成', { description: summary });
        throw new Error(summary);
      },
      (error: unknown) => {
        toast('接受没送到内核', { description: '连上内核再试一次' });
        throw error;
      },
    );
  },

  judgeGate: (callId, conclusion, note) => {
    // 判定回执由 card/decision 事件回填；这里只在服务没记下时报原因。
    return cardAct(callId, conclusion === 'pass' ? 'pass' : 'needs-fix', undefined, note).then(
      (response) => {
        const decision = response.decision;
        if (decision?.phase === 'confirmed' || decision?.phase === 'refused') return;
        toast('判定没记下', { description: '内核没有返回判定结果' });
        throw new Error('判定没记下');
      },
      (error: unknown) => {
        toast('判定没送到内核', { description: '连上内核再试一次' });
        throw error;
      },
    );
  },

  modifyTaskResult: (card) => set({ pendingResultCard: card }),
  clearPendingResultCard: () => set({ pendingResultCard: null }),
  setComposerResultCard: (card) => set({ composerResultCard: card }),

  compact: () => {
    // 真实手动压缩；分隔线由 compaction/* 日志事件回填（页面不预览假摘要）。
    void compactThread(globalThis.crypto.randomUUID()).catch(() => {
      toast('压缩没成功', { description: '连上内核再试；原文都还在日志里' });
    });
  },

  setModel: (model) => {
    set((state) => ({ model: { ...state.model, ...model } }));
    // 换模型后马上补目录字段（档位/价格/窗口），不等下一轮 refreshStats。
    void get().hydrateModel({
      connectionId: model.connectionId,
      modelId: model.modelId,
      label: model.label,
      effort: model.effort,
    });
    toast('下一轮开始用 ' + model.label);
  },

  applySelection: async (selection, announce = true) => {
    selectionEpoch += 1;
    const { connectionId, modelId, label, effortWanted, effortActual } = selection;
    const wanted = effortWanted ?? get().wantedEffort;
    // 实际档只认调用方给的服务值；没有就是未知，不能拿 wanted 顶替。
    const actual = serviceSelectionEffort(wanted, effortActual).actual;
    set((state) => ({
      wantedEffort: wanted,
      model: {
        ...state.model,
        connectionId,
        modelId,
        label,
        effort: actual ?? state.model.effort,
        effortActual: actual ?? state.model.effortActual,
      },
    }));
    await get().hydrateModel({
      connectionId,
      modelId,
      label,
      effort: actual ?? get().model.effort,
    });
    if (!announce || !actual) return;
    // F2：提示带档；实际档和想要的档对不上时写明「没有」。
    const wantedName = wanted ? effortName(wanted) : null;
    const actualName = actual ? effortName(actual) : null;
    if (wantedName && actualName && wanted !== actual) {
      toast('下一轮开始用 ' + label + ' · 思考 ' + actualName + '（没有「' + wantedName + '」，按「' + actualName + '」）');
    } else if (actualName) {
      toast('下一轮开始用 ' + label + ' · 思考 ' + actualName);
    } else {
      toast('下一轮开始用 ' + label);
    }
  },

  hydrateModel: async (selection) => {
    const { connectionId, modelId } = selection;
    // 目录补水是异步的，发起后当前模型可能已经被 status 初始化或用户换掉。
    // 和 refreshStats 的 selectionEpoch 同口径：回来时连接/模型/代次有一个对不上，
    // 这次补水就整个不写——目录字段宁可晚一次，也不能把新的当前模型盖回发起时的旧值。
    const epoch = selectionEpoch;
    let models = catalogCache.get(connectionId);
    if (models === undefined) {
      try {
        models = (await peekAvailableModels(connectionId)).models;
        catalogCache.set(connectionId, models);
      } catch {
        models = [];
      }
    }
    const current = get().model;
    if (
      selectionEpoch !== epoch ||
      current.connectionId !== connectionId ||
      current.modelId !== modelId
    ) {
      return;
    }
    const info = models.find((model) => model.id === modelId);
    // 对得上才写，而且只补目录字段：连接/模型/档位归当前选择，这里不碰。
    set((state) => ({
      model: {
        ...state.model,
        label: info?.name ?? state.model.label,
        price:
          info?.priceInput != null
            ? {
                input: info.priceInput,
                output: info.priceOutput ?? info.priceInput,
                cacheRead: info.priceCacheRead ?? undefined,
                cacheWrite: info.priceCacheWrite ?? undefined,
              }
            : undefined,
        contextWindow: info?.contextWindow ?? undefined,
        thinks: info?.thinks,
        efforts: info?.efforts,
      },
    }));
  },

  setPickerOpen: (open) => set({ pickerOpen: open }),

  refreshStats: async () => {
    statusRequest += 1;
    const request = statusRequest;
    const epoch = selectionEpoch;
    try {
      const status = await fetchStatus();
      // 这次已经被后来的请求取代了：整份丢掉，一点旧数据都不写。
      if (request !== statusRequest) return;
      // 工作过程里的路径按会话工作目录相对化；旧服务没给 cwd 时保持空串（照原样显示）。
      set({ cwd: status.cwd ?? '' });
      if (status.stats) {
        const stats = status.stats;
        set({
          stats: {
            turns: stats.turns,
            steps: stats.steps,
            input: stats.inputTokens,
            cacheRead: stats.cacheReadTokens,
            cacheWrite: stats.cacheWriteTokens,
            output: stats.outputTokens,
            cost: stats.costUsd ?? null,
            unpriced: stats.unpriced,
          },
        });
      }
      // 币种/汇率和设置页共用一个 store，换算只在那里做。
      // 当前模型（连接/模型/档由服务 status 给；价格/窗口/档位来自模型目录）：
      // 目录只是补字段，只读地问，不落盘、不动「新」的基准。
      // F2：只在首次初始化时写 model；之后由 applySelection 维护，避免 refreshStats 异步回来覆盖用户刚做的选择。
      if (status.stats && !get().modelInitialized) {
        const stats = status.stats;
        let models = catalogCache.get(stats.connection);
        if (models === undefined) {
          try {
            const catalog = await peekAvailableModels(stats.connection);
            models = catalog.models;
            catalogCache.set(stats.connection, models);
          } catch {
            models = [];
          }
        }
        // 补目录字段期间可能又刷了一次 status；被取代就别再写模型（旧回包不覆盖新状态）。
        if (request !== statusRequest) return;
        // 期间用户已经换过模型（事件/确认卡/选择器）：这次首屏初始化不能再写 model。
        if (selectionEpoch !== epoch) {
          set({ modelInitialized: true });
          return;
        }
        const info = models.find((model) => model.id === stats.model);
        set({
          model: {
            connectionId: stats.connection,
            modelId: stats.model,
            label: info?.name ?? stats.model,
            price:
              info?.priceInput != null
                ? {
                    input: info.priceInput,
                    output: info.priceOutput ?? info.priceInput,
                    cacheRead: info.priceCacheRead ?? undefined,
                    cacheWrite: info.priceCacheWrite ?? undefined,
                  }
                : undefined,
            contextWindow: info?.contextWindow ?? undefined,
            thinks: info?.thinks,
            efforts: info?.efforts,
            effort: stats.effortActual ?? stats.effortWanted,
            effortActual: stats.effortActual,
          },
          wantedEffort: stats.effortWanted,
          modelInitialized: true,
        });
      } else if (status.stats) {
        // 事件换模型只带 wanted：同一 (连接, 模型, wanted) 的 status 回来时补权威实际档。
        // wanted 对不上说明这是换档/换模型之前的旧回包，整块跳过（同口径）。
        const stats = status.stats;
        const current = get().model;
        if (
          stats.connection === current.connectionId &&
          stats.model === current.modelId &&
          stats.effortWanted === get().wantedEffort
        ) {
          set((state) => ({
            model: {
              ...state.model,
              effort: stats.effortActual,
              effortActual: stats.effortActual,
            },
          }));
        }
      }
    } catch {
      // 状态读不到时保留旧值（页面不显示假数据）。
    }
  },

  setEffort: async (effort) => {
    const state = get();
    try {
      const selected = await selectSessionModel({
        connection: state.model.connectionId,
        model: state.model.modelId,
        effortWanted: effort,
      });
      // F2：实际档由服务给（模型没有这一档时是最近档）；换档不弹提示。
      await get().applySelection(
        {
          connectionId: selected.connection,
          modelId: selected.model,
          label: state.model.label,
          effortWanted: selected.effortWanted,
          effortActual: selected.effortActual,
        },
        false,
      );
    } catch {
      toast('思考强度没送达', { description: '连上内核再试一次' });
    }
  },

}));
// r4 #1：任何调用拿到 401（service 请求层唯一判断）→ 令牌说明页，先于第一次使用页。
setUnauthorizedHandler(() => {
  useKindStore.setState({
    gate: 'token',
    gateDetail: null,
    firstUse: false,
    initialLoading: false,
  });
  go('kind:conversation');
});


/** 等 Kind 首屏/旧页加载完（订阅状态，不 100ms 轮询）。 */
export function waitForKindIdle(): Promise<void> {
  const idle = (state: { initialLoading: boolean; loadingOlder: boolean }) =>
    !state.initialLoading && !state.loadingOlder;
  if (idle(useKindStore.getState())) return Promise.resolve();
  return new Promise((resolve) => {
    const unsubscribe = useKindStore.subscribe((state) => {
      if (!idle(state)) return;
      unsubscribe();
      resolve();
    });
  });
}

/** 等 Kind 页这一屏加载完（loadCount 超过 before）；不 100ms 轮询。 */
export function waitForKindLoad(before: number): Promise<void> {
  if (useKindStore.getState().loadCount > before) return Promise.resolve();
  return new Promise((resolve) => {
    const unsubscribe = useKindStore.subscribe((state) => {
      if (state.loadCount <= before) return;
      unsubscribe();
      resolve();
    });
  });
}

/** 等 Kind store 任意一次变化（加载/新事件），不固定间隔轮询。 */
export function waitForKindChange(): Promise<void> {
  return new Promise((resolve) => {
    const unsubscribe = useKindStore.subscribe(() => {
      unsubscribe();
      resolve();
    });
  });
}
