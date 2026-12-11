/**
 * 任务对话（#taskchat:<taskId>）：一个任务的 ThinAgent 会话只读快照。
 *
 * - 头部是任务事实（TaskRead 的 task：标题、要求、DoD、cwd、冻结的模型、Attempt 数）。
 * - 轮次复用 Kind 对话的 TurnRow；第一条 assignment 是程序消息，不画成用户气泡。
 * - 没有输入框、不能发送、不能停止；打开时 TaskRead 拿头部和第一页，再用 lastSeq 连
 *   `/ws?task=` 收实时帧；翻页用 task-read 的 beforeSeq。
 * - 离开/换任务就关连接，旧连接的帧按 socket 身份丢掉；会话日志缺失/损坏时给固定的
 *   降级说明，原因照服务给的事实写，页面不编。
 */

import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { ChevronDown, FilePen, FolderOpen, PauseCircle, PlugZap, SendHorizontal, Square } from 'lucide-react';
import { toast } from 'sonner';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { useTaskChromeStore } from '@/app/taskChrome';
import { actionAct, actionDescribe, connectTaskSession, displayPath, rewindApply, rewindList, taskDelivery, taskInterrupt, taskRead, taskSay, taskStop } from '@/data/service';
import type { Frame, SendAttachmentRef, ServiceEvent } from '@/data/service';
import { ServiceHttpError } from '@/data/service';
import type { DeliveryRecord } from '@/data/generated/DeliveryRecord';
import type { TaskReadHeader } from '@/data/generated/TaskReadHeader';
import type { TaskReadLedger } from '@/data/generated/TaskReadLedger';
import type { SessionStats } from '@/data/generated/SessionStats';
import { useStreamStore } from '@/pages/kind/kindStore';
import { DeliveryBlock } from './DeliveryBlock';
import { officeVisualsFromEvents } from '@/office/visual';
import { TurnRow, UserCards } from '@/pages/kind/TurnRow';
import type { TurnUserView } from '@/pages/kind/turnViews';
import { Composer } from '@/pages/kind/composer/Composer';
import { RewindPanel } from '@/pages/kind/RewindPanel';
import type { RewindAction } from '@/pages/kind/RewindPanel';
import type { RewindRow } from '@/pages/kind/rewind';
import { rewindSourceOfMessage } from '@/pages/kind/rewind';
import { SelectionQuote } from '@/pages/kind/SelectionQuote';
import type { ComposerHandle, ComposerSendOptions } from '@/pages/kind/composer/Composer';
import { mergeLiveEvent, taskTurnState } from './taskLive';
import { TaskStatsDock } from './TaskStatsDock';
import { cn } from '@/lib/utils';

import { CancelTaskDialog } from './CancelTaskDialog';
import { TaskMenu } from './parts/menu';
import { Brief } from './parts/brief';
import { Said } from './parts/said';
import { Ledger } from './parts/ledger';
import { ProgramSection, ProgramState } from './parts/program';
import { ReviewSection } from './parts/review';
import { TaskState } from './parts/state';
import { TaskProjectPicker } from './parts/project';
import { NO_CANVAS, reasonOf } from './parts/helpers';
import { subscribeRootFrames } from '@/data/liveRoot';
import { usageResumeLine } from '@/data/usageWait.ts';
import { reconnectDelayMs } from '@/data/reconnect';
import { usageText } from '@/data/redLines';
import { LineProgress } from '@/components/LineProgress';
import { RichBody } from '@/components/RichBody';
import { useTaskChatSideData } from './parts/useTaskChatSideData';
import { releaseTaskSocketRefs } from './parts/taskStream';
import {
  beginTaskHeaderRead,
  commitTaskHeader,
  currentTaskHeader,
  currentTaskHeaderSeq,
  useTaskHeader,
} from '@/data/taskHeaderFacts';
import type { TaskHeaderReadTicket } from '@/data/taskHeaderCache';


/**
 * 完整读回来先按同任务代际交头部；更晚开始的投影/完整读已经落地时，
 * 页面选字段用共享的当前事实，不拿这份晚到的旧包。
 */
function settleHeader(
  taskId: string,
  ticket: TaskHeaderReadTicket,
  header: TaskReadHeader,
): TaskReadHeader {
  return commitTaskHeader(ticket, header) ? header : (currentTaskHeader(taskId) ?? header);
}

/**
 * 这次接受的正式身份。accepted 只说「当前要求版本和最近这份报告已被接受」；
 * 改了要求再交一份新报告、再次接受时它仍是 true。报告 Attempt + 报告写入时间
 * 能把两轮接受分开，不用加协议字段。
 */
function acceptanceOf(task: TaskReadHeader): string | null {
  if (!task.accepted) return null;
  return String(task.report?.attempt ?? task.attempts) + ':' + String(task.reportedAt ?? 0);
}

/** 旧取消记录没有结算事实：只报登记和原执行未确认，不补签终态。 */
const LEGACY_CANCELLED_MESSAGE =
  '取消已登记；原执行未确认，不当作已经停下。要再做，让 Kind 新派一个。';

export function TaskChatScene() {
  const taskId = useRouteStore((state) => state.route.id);
  // 金额和别的页面同一份每任务头部事实。首屏这次挂载不另发窄读：下面那次完整
  // task-read 会把头部按同一代际交进来，一次挂载只为同一份事实取一次。
  const sharedHeader = useTaskHeader(taskId, { initialRead: false });
  const sharedUsage = sharedHeader?.usage;
  const setTaskTitle = useTaskChromeStore((state) => state.setTaskTitle);
  const rememberTitle = useTaskChromeStore((state) => state.rememberTitle);
  const [phase, setPhase] = useState<'loading' | 'ready' | 'error'>('loading');
  /** 连接闭包里的 refreshHeader 可能是挂载那一帧的：补读判据读 ref，不读旧 phase。 */
  const phaseRef = useRef<'loading' | 'ready' | 'error'>('loading');
  useEffect(() => {
    phaseRef.current = phase;
  }, [phase]);
  const [task, setTask] = useState<TaskReadHeader | null>(null);
  /**
   * 当前页头事实的最新一份。帧处理器在 effect 闭包里看不到最后渲染的 state：
   * 守卫门 id（交付记录跟着门判定重读）从这里取。
   */
  const taskRef = useRef<TaskReadHeader | null>(null);
  /** 最新一份头部事实（投影或完整读）：补读判据看它，不等 setTask 后的 effect。 */
  const latestHeaderRef = useRef<TaskReadHeader | null>(null);
  useEffect(() => {
    taskRef.current = task;
  }, [task]);
  const [ledger, setLedger] = useState<TaskReadLedger | null>(null);
  const [delivery, setDelivery] = useState<DeliveryRecord | null>(null);
  const [deliveryNonce, setDeliveryNonce] = useState(0);
  const [upstreamOpen, setUpstreamOpen] = useState(false);
  // T051：统计由服务端 task-read 给（和 Kind status 同一个 session_stats），页面只显示。
  const [attemptStats, setAttemptStats] = useState<SessionStats | null>(null);
  const [winding, setWinding] = useState(false);
  /** 取消任务的产品确认框（照原型；下游由 cancel_tasks describe 的任务图事实给）。 */
  const [cancelPrompt, setCancelPrompt] = useState<{
    open: boolean;
    title: string;
    running: boolean;
    downstream: string[];
    reason: string | null;
    /** 预览时服务端算好的确认身份；点取消时原样交回，范围和预览同源。 */
    details: Record<string, unknown> | null;
  }>({
    open: false,
    title: '',
    running: false,
    downstream: [],
    reason: null,
    details: null,
  });
  const [cancelling, setCancelling] = useState(false);
  const [events, setEvents] = useState<ServiceEvent[]>([]);
  /** 双 Esc 的菜单：任务对话里恢复连文件一起退。 */
  const [rewindPhase, setRewindPhase] = useState<'closed' | 'list' | 'actions'>('closed');
  const [rewindRows, setRewindRows] = useState<RewindRow[]>([]);
  const [rewindSelected, setRewindSelected] = useState<number | null>(null);
  const [rewindNotice, setRewindNotice] = useState<string | null>(null);
  const [escHint, setEscHint] = useState<string | null>(null);
  const lastEscRef = useRef(0);
  const [error, setError] = useState('');
  const [hasOlder, setHasOlder] = useState(false);
  const [loadingOlder, setLoadingOlder] = useState(false);
  /** T028.5：说的是不是正在送；送的时候按钮不重复触发。 */
  const [saying, setSaying] = useState(false);
  /** T028.5：已经受理、还没出现在会话日志里的输入（排队或正在送）。 */
  const [queued, setQueued] = useState<
    {
      inputId: string;
      text: string;
      pastes: string[];
      attachments: SendAttachmentRef[];
      quotes: { text: string; source?: { kind: string; id: string; title: string; version?: number | null; taskId?: string | null } | null }[];
      objectRefs: { kind: string; id: string; title: string; version?: number | null; taskId?: string | null }[];
    }[]
  >([]);
  const composerRef = useRef<ComposerHandle | null>(null);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const contentRef = useRef<HTMLDivElement | null>(null);
  /** 钉底走 scrollTo，不直接写 scrollTop：流式追加时内容高度布局后才定。 */
  const pinToLatest = useCallback(() => {
    const scroller = scrollRef.current;
    scroller?.scrollTo({ top: scroller.scrollHeight, behavior: 'auto' });
  }, []);
  const requestToken = useRef(0);
  /** T039：页头事实请求的序号——断线重连可能连拉几次，只认最新一次的回包。 */
  const headerRequest = useRef(0);
  const bottomPinned = useRef(false);
  const loadingOlderRef = useRef(false);
  /** 到顶时上一页还没装好：装好后按新的位置再判一次，不把这次到顶丢掉。 */
  const pendingOlderRef = useRef(false);
  const restoreRef = useRef<{ height: number; top: number } | null>(null);
  const socketRef = useRef<WebSocket | null>(null);
  /** 主动断开时等 onclose（放开服务端的会话写者）。 */
  const socketClosedRef = useRef<(() => void) | null>(null);
  /** 当前的连接函数（停下来以后说一句话：先断、发完再接）。 */
  const connectRef = useRef<(() => void) | null>(null);
  const lastSeqRef = useRef(0);
  // 这里只管实时文字接在哪一轮；回退/停止由合并后的正式轮次事实判定。
  const streamTurnRef = useRef<number | null>(null);
  const streamTextRef = useRef('');
  const resetStream = useCallback((turn: number | null) => {
    streamTextRef.current = '';
    streamTurnRef.current = turn;
    useStreamStore.setState({
      turnId: turn === null ? null : 'turn-' + String(turn),
      itemId: null,
      text: '',
    });
  }, []);
  const followBottomRef = useRef(true);
  /**
   * 页面正文（事件、账本、统计）已经按正式读对到的日志末端。
   * 和 lastSeqRef 分开：live 帧能让事件先到，但统计/账本还没读到那一段。
   */
  const bodySeqRef = useRef(0);
  /** 已经收到、正文还没读到的末端；在途旧包结束后补一次正式读。 */
  const pendingFillRef = useRef<number | null>(null);
  /** 已经为哪个末端发过补读：同一目标不重复发，不轮询。 */
  const fillTargetRef = useRef<number | null>(null);
  /**
   * 页面上一次应用过账本的接受身份。内核把接受记录绑在「当前要求版本 + 最近这份报告」上：
   * 同一任务改过要求、再出结果并再次接受时 accepted 仍是 true，只有报告换了。
   * 账本是否要换一份正式读按这个身份比，不能只看 false→true，否则上一轮的 true 会吞掉新一轮。
   */
  const acceptedAppliedRef = useRef<string | null>(null);
  /** 共享投影看到的当前接受身份；和已应用的不同 = 账本要用一份正式读换。 */
  const acceptedProjectedRef = useRef<string | null>(null);
  /** 已经为哪个接受身份发过正式读，等回包落地；同一身份不重复发。 */
  const acceptedRequestedRef = useRef<string | null>(null);
  /** 在途完整读没带新接受时允许一次收尾补读，不反复查。 */
  const acceptedRetryRef = useRef(0);
  /** 在途的 refreshHeader 数：缺口读不和已经在跑的完整读抢。 */
  const fullReadInFlightRef = useRef(0);
  /** 报告收尾窗口的那次缺口读还在等：这一段归它，投影那边先不抢。 */
  const tailWatchRef = useRef(false);

  // 同 id 的 task-changed 只走共享投影：金额和会变的头部字段跟着这一份事实走。
  // 事件、账本、统计仍归页面自己的完整读（会话缺口、恢复、翻页时才发）。
  useEffect(() => {
    if (!sharedHeader) return;
    latestHeaderRef.current = sharedHeader;
    // 外部接受结果会关掉全部在用叙述条；它不写会话日志，金额也不变，但账本确实变了。
    // 按回包里的正式报告身份记这一轮接受：再次接受是另一个身份，不能被上一轮的 true 吞掉。
    acceptedProjectedRef.current = acceptanceOf(sharedHeader);
    setTask((current) => {
      if (!current || current.id !== sharedHeader.id || current.attempts > sharedHeader.attempts) return current;
      // running 是读那一刻的「宿主正在跑」，不是终态事实：同一条变化的投影可能比
      // 页面刚收到的 live turn/start 还晚到，读到的又正是 agent 尚未跑起来的一瞬。
      // 没有停止/打断/取消这些终态证据时，不用一次「没在跑」把 live 点亮的执行中
      // 盖回去；报告是历史事实（续跑时旧报告还在），不拿它判这一轮。
      const terminal =
        sharedHeader.stopped ||
        sharedHeader.interrupted ||
        sharedHeader.cancelledAt != null;
      return {
        ...current,
        running: sharedHeader.running || (current.running && !terminal),
        backgroundRunning: sharedHeader.backgroundRunning,
        stopped: sharedHeader.stopped,
        interrupted: sharedHeader.interrupted,
        restartPending: sharedHeader.restartPending,
        reportedAt: sharedHeader.reportedAt,
        attempts: sharedHeader.attempts,
        report: sharedHeader.report,
        review: sharedHeader.review,
        accepted: sharedHeader.accepted,
        usageWait: sharedHeader.usageWait,
        cancelledAt: sharedHeader.cancelledAt,
        cancellation: sharedHeader.cancellation,
        line: sharedHeader.line,
        progress: sharedHeader.progress,
      };
    });
    if (phase !== 'ready') return;
    requestSettledRead();
  }, [sharedHeader, phase, taskId]);

  useEffect(() => {
    const token = ++requestToken.current;
    let disposed = false;
    let reconnectAttempt = 0;
    /** 首屏的完整读在连之前就落；第一次连上不再重复拉，之后的重连才是恢复。 */
    let openedOnce = false;
    /** 这条任务 WS 全程不因同 id 的普通变化拆掉；真开跑由服务端在原连接上接 live。 */
    let reconnectTimer: ReturnType<typeof setTimeout> | null = null;

    setPhase('loading');
    setTask(null);
    setLedger(null);
    // 标题要等 TaskRead 的事实；加载前先清掉，免得还带着上一个任务的名字。
    setTaskTitle(null);
    setWinding(false);
    setEvents([]);
    setError('');
    setHasOlder(false);
    setLoadingOlder(false);
    setQueued([]);
    loadingOlderRef.current = false;
    pendingOlderRef.current = false;
    bottomPinned.current = false;
    restoreRef.current = null;
    followBottomRef.current = true;
    lastSeqRef.current = 0;
    resetStream(null);
    latestHeaderRef.current = null;
    bodySeqRef.current = 0;
    pendingFillRef.current = null;
    fillTargetRef.current = null;
    acceptedAppliedRef.current = null;
    acceptedProjectedRef.current = null;
    acceptedRequestedRef.current = null;
    acceptedRetryRef.current = 0;
    tailWatchRef.current = false;
    const previous = socketRef.current;
    socketRef.current = null;
    previous?.close();

    if (!taskId) {
      setError('地址里没有任务 id');
      setPhase('error');
      return;
    }

    /** 用户停在底部时跟着新事件走；往上翻的人不被打断。 */
    const stickToBottom = () => {
      const scroller = scrollRef.current;
      followBottomRef.current =
        scroller === null ||
        scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80;
    };

    // T039：任务会话里 task_report/task_handback 是终态事件；它们落盘后立刻重拉页头事实。
    const toolNameOfCall = new Map<string, string>();

    const onFrame = (frame: Frame) => {
      if (disposed) return;
      if (frame.type === 'task-changed') {
        // /ws?task= 的 changed 是整库任务 id 的广播（executor 的 changed 通道不按任务筛）：
        // 别的任务、项目变化（空 id）都跟这页无关，不为它们读本页。
        if (frame.taskId !== taskId) {
          // 例外：被这页任务的门（guardingGate）判了。门判定写的是门任务 id，
          // 交付记录的事实跟着它变；只重读交付记录，不取本页完整读或头部投影。
          if (frame.taskId && frame.taskId === taskRef.current?.guardingGate?.id) {
            setDeliveryNonce((value) => value + 1);
          }
          return;
        }
        // 同 id 的头部/金额由共享头部事实失效补读（一条投影），这里不再另发完整读；
        // 完整读只留给确有会话缺口、恢复和翻页。
        setDeliveryNonce((value) => value + 1);
        // 改归属这类普通变化也发同 id，但不是开跑：不在这里拆连接。
        // 真开跑时服务端会在同一条任务 WS 上补 follow 并接 live（宿主就绪才挂得上）。
        return;
      }
      if (frame.type === 'event') {
        const event = frame.event;
        // 注意：follow 补帧也会把历史 turn/start 当普通事件送来；它只说明日志里有这一轮，
        // 不是「本连接已挂上 live」的证据。页面不为它拆/重开任务 WS。
        // seq=0 是设置变化的合成事件：不在任务日志里，和任务对话无关。
        if (event.seq === 0 || event.seq <= lastSeqRef.current) return;
        lastSeqRef.current = event.seq;
        const turn = typeof event.data?.turn === 'number' ? Number(event.data.turn) : null;
        // 页头的「在跑」跟着这一轮的起止走；停止后的收尾 turn/end 也会到这里。
        if (event.type === 'turn/start') {
          setTask((current) => (current ? { ...current, running: true } : current));
          resetStream(turn);
        }
        if (event.type === 'tool/call') {
          const callId = String(event.data?.call_id ?? event.data?.callId ?? '');
          if (callId) toolNameOfCall.set(callId, String(event.data?.name ?? ''));
          resetStream(streamTurnRef.current);
        }
        if (event.type === 'tool/result') {
          const callId = String(
            (event.data?.message as { toolCallId?: string; tool_call_id?: string } | undefined)
              ?.toolCallId ??
              (event.data?.message as { tool_call_id?: string } | undefined)?.tool_call_id ??
              '',
          );
          const name = callId ? toolNameOfCall.get(callId) : undefined;
          if (name === 'task_report' || name === 'task_handback') {
            // 报告落库后执行者会关掉会话（可能没有 turn/end），这里补一次刷新。
            setTimeout(() => {
              if (!disposed) void refreshHeader();
            }, 200);
          }
        }
        if (event.type === 'turn/end') {
          // 终帧只结束自己那一轮；别的轮收尾不动这页的实时文字和「在跑」。
          if (turn !== null && turn === streamTurnRef.current) {
            setTask((current) => (current ? { ...current, running: false } : current));
            resetStream(null);
          }
          // 页头仍按任务库刷新：报告先落库会把流清掉，终帧就匹配不上这一轮，
          // 但页头要读到 turn/end 之后的正式事实。
          void refreshHeader();
        }
        stickToBottom();
        setEvents((current) => mergeLiveEvent(current, event));
        return;
      }
      if (frame.type !== 'agent') return;
      if (frame.event.type === 'tool-call-delta' || frame.event.type === 'retrying') {
        resetStream(streamTurnRef.current);
        return;
      }
      if (frame.event.type !== 'text-delta' || streamTurnRef.current === null) return;
      streamTextRef.current += frame.event.text;
      stickToBottom();
      useStreamStore.setState({
        turnId: 'turn-' + String(streamTurnRef.current),
        itemId: null,
        text: streamTextRef.current,
      });
    };

    const connect = () => {
      if (disposed) return;
      if (reconnectTimer !== null) {
        clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
      let socket: WebSocket;
      socket = connectTaskSession(taskId, lastSeqRef.current, onFrame, () => {
        // 主动断开时先放行等待的人（发送前要让服务端放开会话写者）。
        const released = socketClosedRef.current;
        socketClosedRef.current = null;
        released?.();
        // 离开/换任务时旧 socket 的关闭不算断线；只有当前连接断了才重新跟。
        if (disposed || socketRef.current !== socket) return;
        socketRef.current = null;
        // T039：断线先按任务库刷一次（服务真没了就是失败，refreshHeader 自己吞掉）；
        // 断线期间任务被停/被打断/交报告，页面不靠重新打开也能自愈。
        void refreshHeader();
        reconnectAttempt += 1;
        reconnectTimer = setTimeout(connect, reconnectDelayMs(reconnectAttempt));
      });
      socketRef.current = socket;
      // T039：连上（含重启后的重连成功）先拉一次任务库事实，别等下一条日志事件。
      // 但首屏那次完整读已经在连之前落了，第一次连上再拉一遍就是同一份事实取两次；
      // 断线重连/主动断开后再连才是缺口恢复，照旧重读。窗口里的日志由 lastSeq 补齐，不靠这次读。
      socket.addEventListener('open', () => {
        if (disposed || socketRef.current !== socket) return;
        if (!openedOnce) {
          openedOnce = true;
          return;
        }
        void refreshHeader();
      });
      connectRef.current = connect;
    };

    const headerRead = beginTaskHeaderRead(taskId);
    void taskRead(taskId)
      .then((response) => {
        if (disposed) return;
        const header = settleHeader(taskId, headerRead, response.task);
        if (token !== requestToken.current) return;
        // 连接紧跟着这次读：连上时页头事实以这一份为准（帧处理器从这里判断）。
        taskRef.current = header;
        latestHeaderRef.current = header;
        // 这次首屏读实际带回来的正文末端和接受身份；投影若比它新，下面 effect 补一次。
        bodySeqRef.current = response.lastSeq;
        acceptedAppliedRef.current = acceptanceOf(response.task);
        acceptedProjectedRef.current = acceptanceOf(header);
        acceptedRequestedRef.current = null;
        setTask(header);
        setLedger(response.ledger);
        setTaskTitle(header.title);
        // 顶栏「← 来处」在切走之后还要写任务名：标题按 id 留一份（D181，还是这份 task-read 事实）。
        rememberTitle(taskId, header.title);
        setAttemptStats(response.stats ?? null);
        setEvents(response.events);
        setHasOlder(response.events.length > 0);
        lastSeqRef.current = response.lastSeq;
        // 第一页末尾可能正处在一轮中间：在线帧到达前也能接上实时文字。
        resetStream(taskTurnState(response.events, header).runningTurn);
        setPhase('ready');
        connect();
        // 首屏读在途时投影先到：这里不拿旧 events/stats 当已补，交给 phase 变化的 effect
        // 按正式 lastSeq 补一次正文（账本同理）。
        // 任务已交报告但会话可能还在收尾：等这个任务的 task-changed 补读尾巴（会话缺口），
        // 不再按 [600,1600,3200] 固定补拉；这一窗里保留一次 10 秒兜底。
        // 首屏最后一条已经是 turn/end 时尾巴是齐的，不为一个「可能」再读一次。
        const lastEvent = response.events[response.events.length - 1];
        if (
          response.task.reportedAt != null &&
          !response.task.running &&
          lastEvent?.type !== 'turn/end'
        ) {
          tailWatchRef.current = true;
          let settled = false;
          let timer: number | null = null;
          const unsubscribe = subscribeRootFrames((frame) => {
            if (frame.type !== 'task-changed' || frame.taskId !== taskId) return;
            settled = true;
            tailWatchRef.current = false;
            unsubscribe();
            if (timer !== null) window.clearTimeout(timer);
            if (!disposed) void refreshHeader();
          });
          timer = window.setTimeout(() => {
            if (settled) return;
            settled = true;
            tailWatchRef.current = false;
            unsubscribe();
            if (!disposed) void refreshHeader();
          }, 10_000);
        }
      })
      .catch((reason: unknown) => {
        if (disposed || token !== requestToken.current) return;
        setError(reasonOf(reason));
        setPhase('error');
      });

    return () => {
      disposed = true;
      if (reconnectTimer !== null) clearTimeout(reconnectTimer);
      connectRef.current = null;
      const socket = socketRef.current;
      socketRef.current = null;
      socket?.close();
      const released = socketClosedRef.current;
      socketClosedRef.current = null;
      released?.();
      tailWatchRef.current = false;
      setTaskTitle(null);
      useStreamStore.setState({ turnId: null, itemId: null, text: '' });
    };
  }, [taskId, resetStream]);

  // 首屏落到最新一条。
  useLayoutEffect(() => {
    if (phase !== 'ready' || bottomPinned.current) return;
    bottomPinned.current = true;
    pinToLatest();
  }, [phase, pinToLatest]);

  // 往上翻：新页插在前面，保持原来的阅读位置；装好后再消化一次加载期间收到的「到顶了」。
  useLayoutEffect(() => {
    const restore = restoreRef.current;
    if (!restore) return;
    restoreRef.current = null;
    const scroller = scrollRef.current;
    if (!scroller) return;
    scroller.scrollTo({
      top: scroller.scrollHeight - restore.height + restore.top,
      behavior: 'auto',
    });
    if (pendingOlderRef.current) {
      pendingOlderRef.current = false;
      if (scroller.scrollTop <= 64) void loadOlder();
    }
  }, [events]);

  // live 新事件：用户停在底部时跟着走。
  useLayoutEffect(() => {
    if (!followBottomRef.current) return;
    pinToLatest();
  }, [events, pinToLatest]);

  // 流式长高时再钉一次：内容高度在布局后才定，只看 events 会落在旧高度上。
  useEffect(() => {
    const content = contentRef.current;
    if (phase !== 'ready' || !content) return;
    const observer = new ResizeObserver(() => {
      if (followBottomRef.current) pinToLatest();
    });
    observer.observe(content);
    return () => observer.disconnect();
  }, [phase, pinToLatest]);

  const { paused, runningTurn, reportClosedTurn, views, upstreamResults, queuedVisible } = useTaskChatSideData({
    events,
    task,
    reportHeader: sharedHeader ?? task,
    taskId,
    saying,
    queued,
    refreshHeader,
    stopTurn,
  });
  // HTTP 补帧或正式报告也会推进同一轮次；不留下旧流式文字供下一轮接着拼。
  useLayoutEffect(() => {
    if (streamTurnRef.current !== runningTurn) resetStream(runningTurn);
  }, [runningTurn, resetStream]);

  /**
   * T028.5：新 Attempt 起来以后再接回实时帧。
   *
   * 发完立刻重连会撞上「Attempt 还没登记在跑表」：服务端只给一份只读快照、
   * 不出 live 帧，新 Attempt 的过程就永远不进来。这里短轮询 TaskRead 直到看见
   * running（或超时），顺带把轮询读到的日志补进列表，再接 WS。
   */
  async function reopenTaskStream(token: number) {
    // 新 Attempt 登记会先落库并发 task-changed；等它再重连，不短轮询。
    if (token !== requestToken.current) return;
    try {
      const headerRead = beginTaskHeaderRead(taskId);
      const response = await taskRead(taskId);
      const header = settleHeader(taskId, headerRead, response.task);
      if (token !== requestToken.current) return;
      taskRef.current = header;
      latestHeaderRef.current = header;
      bodySeqRef.current = response.lastSeq;
      acceptedAppliedRef.current = acceptanceOf(response.task);
      acceptedProjectedRef.current = acceptanceOf(header);
      acceptedRequestedRef.current = null;
      setTask(header);
      setLedger(response.ledger);
      const fresh = response.events.filter((event) => event.seq > lastSeqRef.current);
      if (fresh.length > 0) {
        lastSeqRef.current = fresh[fresh.length - 1].seq;
        setEvents((current) => current.concat(fresh));
      }
      requestSettledRead();
      if (!header.running) {
        await new Promise<void>((resolve) => {
          let timer: number | null = null;
          const finish = () => {
            unsubscribe();
            if (timer !== null) window.clearTimeout(timer);
            resolve();
          };
          const unsubscribe = subscribeRootFrames((frame) => {
            if (frame.type === 'task-changed' && frame.taskId === taskId) finish();
          });
          timer = window.setTimeout(finish, 10_000);
        });
      }
    } catch {
      // 读不到也让后面重连接一次。
    }
    if (token !== requestToken.current) return;
    connectRef.current?.();
  }

  /** T028.5：说一句（Composer 的发送；粘贴和附件照 Kind 对话一起送；成功才清草稿）。 */
  async function say(text: string, options: ComposerSendOptions) {
    if (!taskId || saying) return false;
    setSaying(true);
    try {
      // 停了/失败了的任务：先放开这条连接，服务端才能重新打开同一个会话。
      if (!task?.running) await releaseTaskSocketRefs(socketRef, socketClosedRef);
      const pastes = options.pastes;
      const attachments = options.attachments;
      const objectRefs = options.objectRefs ?? [];
      const quotes = options.quotes ?? [];
      const response = await taskSay(taskId, text, { pastes, attachments, objectRefs, quotes });
      // 说了以后（尤其新 Attempt）等它真的跑起来再接回实时帧。
      if (!socketRef.current) void reopenTaskStream(requestToken.current);
      setQueued((current) =>
        current.concat({ inputId: response.inputId, text, pastes, attachments, quotes, objectRefs }),
      );
      if (typeof response.newAttempt === 'number') {
        const attempt = response.newAttempt;
        setTask((current) => (current ? { ...current, attempts: attempt } : current));
      }
      // 暂停时消息先压着：横幅之外，刚说的那句以「排队中」的样子留在对话里。
      if (paused) {
        toast('先说上了，先排着', { description: '全局暂停中；开闸后送到 ThinAgent' });
      }
      return true;
    } catch (error) {
      toast('这句话没送到', { description: reasonOf(error) });
      return false;
    } finally {
      setSaying(false);
    }
  }

  /** T028.5：停下这一轮（不结束 Attempt、不出卡）；再说一句还是这次 Attempt 接着做。 */
  async function stopTurn() {
    try {
      const response = await taskInterrupt(taskId, {
        turn: runningTurn ?? undefined,
        attempt: task?.attempts,
      });
      const stop = response.stop;
      if (stop?.settlement === 'unconfirmed') {
        toast('停下没确认', { description: stop.message });
      } else if (stop?.settlement === 'turn-ended') {
        toast('这一轮已经结束', { description: stop.message });
      } else if (!response.interrupted) {
        toast('这个任务没在跑', { description: stop?.message ?? response.message });
      }
      await refreshHeader();
    } catch (error) {
      toast('这一轮没停下来', { description: reasonOf(error) });
    }
  }

  const closeRewind = useCallback(() => {
    setRewindPhase('closed');
    setRewindNotice(null);
    setRewindSelected(null);
    requestAnimationFrame(() => composerRef.current?.focus());
  }, []);

  const openRewind = useCallback(async () => {
    if (!taskId) return;
    try {
      const response = await rewindList(taskId);
      const rows = response.messages ?? [];
      setRewindRows(rows);
      setRewindSelected(rows.length > 0 ? (rows[rows.length - 1]?.seq ?? null) : null);
      setRewindNotice(null);
      setRewindPhase('list');
    } catch (error) {
      toast('回退菜单没打开', {
        description: error instanceof Error ? error.message : '再试一次',
      });
    }
  }, [taskId]);

  /**
   * 四个动作照 Kind 的 RewindPanel；恢复这一项的服务端会把文件按这一步之前的快照退回。
   * 正在流式输出时先拒绝（服务端也不让退）；文件退成什么样照服务回的说明说。
   */
  const applyRewind = useCallback(
    async (action: RewindAction) => {
      const seq = rewindSelected;
      if (seq === null || !taskId) return;
      const token = requestToken.current;
      if (runningTurn !== null) {
        setRewindNotice('任务正在做事。先点停止，再选。');
        setRewindPhase('list');
        return;
      }
      const source =
        action === 'restore'
          ? null
          : rewindSourceOfMessage(
              events.find((event) => event.seq === seq && event.type === 'user/message')?.data
                ?.message,
            );
      try {
        // 任务停了/结束以后，这条 live WS 还握着会话宿主：服务端恢复要拿会话写者，
        // 等不到就拒。和 say() 一样先放开连接，退完再按新的 lastSeq 接回来。
        if (!task?.running || reportClosedTurn) await releaseTaskSocketRefs(socketRef, socketClosedRef);
        const response = await rewindApply(action, seq, taskId);
        if (!response.applied) throw new Error('服务没有回写入结果');
        if (action === 'restore') {
          const startSeq = response.applied.startSeq;
          // 恢复事件是日志新的末尾：接着它读，重连时不会把刚收起的旧轮又补回页面。
          lastSeqRef.current = response.applied.eventSeq;
          setEvents((current) => current.filter((event) => event.seq < startSeq));
          closeRewind();
          // 服务端的会话日志已经退回；断开后按新的 lastSeq 重连。
          socketRef.current?.close();
          toast('对话和文件退回去了', {
            description: response.applied.files ?? '文件退回到这句之前',
          });
          return;
        }
        if (source) composerRef.current?.putBack(source);
        closeRewind();
      } catch (error) {
        const detail =
          error instanceof ServiceHttpError
            ? (error.detail ?? error.message)
            : error instanceof Error
              ? error.message
              : '这句现在回退不了';
        setRewindNotice(detail);
        setRewindPhase('list');
      } finally {
        // 放开过连接：成功、被拒都接回来，页面别停在断线状态；换了任务就不再接。
        if (token === requestToken.current && !socketRef.current) connectRef.current?.();
      }
    },
    [closeRewind, events, rewindSelected, task?.running, runningTurn, reportClosedTurn, taskId],
  );

  // 双 Esc 开面板：有弹层/菜单开着时让它们先处理 Esc。
  useEffect(() => {
    let timer = 0;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || event.defaultPrevented || event.isComposing) return;
      if (document.querySelector('[role="dialog"],[role="menu"]')) return;
      // 真有活轮时交给同一判定驱动的停止监听；报告收尾后双 Esc 才开菜单。
      if (runningTurn !== null) return;
      event.preventDefault();
      window.clearTimeout(timer);
      const now = Date.now();
      if (now - lastEscRef.current < 500) {
        lastEscRef.current = 0;
        setEscHint(null);
        void openRewind();
        return;
      }
      lastEscRef.current = now;
      setEscHint('再按一次 Esc 回到之前说过的一句');
      timer = window.setTimeout(() => setEscHint(null), 500);
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.clearTimeout(timer);
      window.removeEventListener('keydown', onKey);
    };
  }, [openRewind, runningTurn]);

  /**
   * 会话收尾后，投影已经看到变更、但页面正文（事件/账本/统计）还没对到那个末端：
   * 用原 task-read 补一次。判据是回包自己的 lastSeq 和接受身份，不拿金额增减当差距；
   * 同一目标只发一次，不设轮询。
   */
  function requestSettledRead() {
    if (phaseRef.current !== 'ready' || !taskId) return;
    if (tailWatchRef.current || fullReadInFlightRef.current > 0) return;
    const current = latestHeaderRef.current;
    // 还没收尾/还在跑：live 帧会继续送，别用一次正式读抢；收尾后由 effect/回包再触发。
    if (!current || current.id !== taskId || current.reportedAt == null || current.running) return;
    const projected = currentTaskHeaderSeq(taskId) ?? 0;
    // live 帧可能先把事件带到更后面；统计/账本仍要一次正式读才能对上，所以取三者的最大末端。
    const target = Math.max(projected, lastSeqRef.current, pendingFillRef.current ?? 0);
    const needBody = target > bodySeqRef.current;
    // 已经应用过的是哪一轮接受；投影看到新的一轮（哪怕 accepted 从头到尾都是 true）
    // 也要换一份正式读，才拿得到新账本。
    const projectedAcceptance = acceptedProjectedRef.current;
    const needLedger =
      projectedAcceptance !== null &&
      projectedAcceptance !== acceptedAppliedRef.current &&
      projectedAcceptance !== acceptedRequestedRef.current;
    const bodyBlocked = needBody && fillTargetRef.current === target;
    if (!needLedger && (!needBody || bodyBlocked)) return;
    if (needBody && !bodyBlocked) {
      fillTargetRef.current = target;
      pendingFillRef.current = target;
    }
    if (needLedger) acceptedRequestedRef.current = projectedAcceptance;
    void refreshHeader();
  }

  /**
   * 刷新页头事实：running/stopped/interrupted/reportedAt 一律以任务库为准，页面不自己猜。
   * 断线重连可能连拉几次，只认最新一次的回包（旧回包不把新状态盖回去）。
   *
   * 旧末页在途时，回包自带的 lastSeq 可能比已经收到的投影/ live 末端旧：这份 events/stats
   * 不能当「正文已补」签字，也不能拿它把统计盖回写前；正文留缺口，等在途结束后按正式末端补一次。
   */
  async function refreshHeader() {
    const token = requestToken.current;
    const seq = ++headerRequest.current;
    fullReadInFlightRef.current += 1;
    const headerRead = beginTaskHeaderRead(taskId);
    const knownAtStart = Math.max(lastSeqRef.current, currentTaskHeaderSeq(taskId) ?? 0);
    try {
      const response = await taskRead(taskId);
      // 共享事实先按同任务代际裁决，再看页面自己的新旧：旧完整包不能盖掉新投影。
      const header = settleHeader(taskId, headerRead, response.task);
      if (token !== requestToken.current || seq !== headerRequest.current || header.id !== taskId ||
          header.attempts < (taskRef.current?.attempts ?? 0)) return;
      const projectedNow = currentTaskHeaderSeq(taskId) ?? 0;
      const knownAtEnd = Math.max(knownAtStart, projectedNow);
      // 回包快照比已经收到的正式末端旧：正文这半份不算数。
      const staleBody = response.lastSeq < knownAtEnd;
      const acceptedHere = response.task.accepted;
      taskRef.current = header;
      latestHeaderRef.current = header;
      // 接受关账本不写会话日志、也不改金额；回包自己已经看到 accepted 时就应用它的账本，
      // 不因为正文末端旧而把这条账本事实一起丢掉。
      if (!staleBody || acceptedHere) setLedger(response.ledger);
      // 重拉不只是页头：断线/关会话后晚落盘的尾巴（最后一句话、turn/end）也在这份里，
      // 按 seq 把缺口并回事件流（和 WS follow 的补齐幂等，重复的自然丢掉）。
      const fresh = response.events.filter((event) => event.seq > lastSeqRef.current);
      if (fresh.length > 0) {
        lastSeqRef.current = Math.max(lastSeqRef.current, response.lastSeq);
        setEvents((current) =>
          fresh.reduce((acc, event) => mergeLiveEvent(acc, event), current),
        );
      }
      setTask((current) =>
        current
          ? {
              ...current,
              running: header.running,
              backgroundRunning: header.backgroundRunning,
              stopped: header.stopped,
              interrupted: header.interrupted,
              restartPending: header.restartPending,
              reportedAt: header.reportedAt,
              attempts: header.attempts,
              report: header.report,
              review: header.review,
              accepted: header.accepted,
              usageWait: header.usageWait,
              cancelledAt: header.cancelledAt,
              cancellation: header.cancellation,
              // D175：改执行默认后两条线/做到几成也以任务库为准重拉，不只在打开时取一次。
              line: header.line,
              progress: header.progress,
            }
          : header,
      );
      if (!staleBody) {
        // 统计也以服务端为准（task-read 每次都带当前 Attempt 的 stats）。
        setAttemptStats(response.stats ?? null);
        bodySeqRef.current = Math.max(bodySeqRef.current, response.lastSeq);
        const pending = pendingFillRef.current;
        if (pending !== null && response.lastSeq >= pending) {
          pendingFillRef.current = null;
          fillTargetRef.current = null;
        }
      } else {
        // 先记住这个末端；在途的旧包结束后由 finally 补一次，不丢已经收到的变化。
        pendingFillRef.current = Math.max(pendingFillRef.current ?? 0, knownAtEnd);
      }
      const acceptedKey = acceptanceOf(response.task);
      const projectedAcceptance = acceptedProjectedRef.current;
      if (acceptedHere) {
        acceptedAppliedRef.current = acceptedKey;
        if (projectedAcceptance === null || projectedAcceptance === acceptedKey) {
          acceptedRequestedRef.current = null;
          acceptedRetryRef.current = 0;
        } else if (acceptedRetryRef.current < 1) {
          // 回包是上一轮的接受（或投影已经看到新一轮）：账本照这份落，但身份不对，
          // 允许一次按投影重读；第二次还旧就等下一次通知，不连着读。
          acceptedRetryRef.current += 1;
          acceptedRequestedRef.current = null;
        } else {
          acceptedRequestedRef.current = projectedAcceptance;
        }
      } else if (
        projectedAcceptance !== null &&
        projectedAcceptance !== acceptedAppliedRef.current
      ) {
        // 这次读开始时这轮接受还没落库：允许一次收尾重读；第二次还旧就等下一次通知，不轮询。
        if (acceptedRetryRef.current < 1) {
          acceptedRetryRef.current += 1;
          acceptedRequestedRef.current = null;
        } else {
          acceptedRequestedRef.current = projectedAcceptance;
        }
      }
    } catch {
      // 服务没回来/读失败：保持现状（不清空、不覆盖成错误状态），等重连再拉。
    } finally {
      fullReadInFlightRef.current -= 1;
      requestSettledRead();
    }
  }

  async function stopNow() {
    try {
      const response = await taskStop(taskId, 'now');
      if (!response.stopped) {
        toast('这个任务没在跑', { description: response.message });
        await refreshHeader();
        return;
      }
      setWinding(false);
      // 先按响应把页头定成已停止，再以任务库为准刷新；菜单立刻变灰。
      setTask((current) =>
        current ? { ...current, running: false, stopped: true } : current,
      );
      await refreshHeader();
    } catch (error) {
      toast('没停下来', { description: reasonOf(error) });
    }
  }

  async function stopAfterReport() {
    try {
      const response = await taskStop(taskId, 'after_report');
      if (!response.stopped) {
        toast('这个任务没在跑', { description: response.message });
        await refreshHeader();
        return;
      }
      setWinding(true);
      toast('收尾停已插进去', {
        description: '做完手上这一步、交一份报告就结束；之前别的工具一律拒绝',
      });
      await refreshHeader();
    } catch (error) {
      toast('收尾停没插进去', { description: reasonOf(error) });
    }
  }

  /** 打开产品确认框（D114/原型 CancelTaskDialog）：下游由服务端 describe 按任务图事实给。 */
  async function cancelTask() {
    try {
      const requested = { task_ids: [taskId], preview: true };
      const described = (await actionDescribe('cancel_tasks', requested)) as unknown as {
        facts: { name: string; value: string }[];
        details?: Record<string, unknown>;
      };
      const downstreamFact = described.facts.find((fact) => fact.name === '连带下游');
      const blocked = described.facts.find((fact) => /已取消|已关闭|找不到/.test(fact.value));
      const title =
        described.facts.find((fact) => fact.name !== '连带下游')?.name ?? task?.title ?? '这个任务';
      setCancelPrompt({
        open: true,
        title,
        running: Boolean(task?.running || task?.backgroundRunning),
        downstream:
          downstreamFact && downstreamFact.value !== '无'
            ? downstreamFact.value.split('、').filter(Boolean)
            : [],
        reason: blocked ? blocked.value : null,
        details: described.details ?? { task_ids: [taskId] },
      });
    } catch (error) {
      toast('没取消', { description: reasonOf(error) });
    }
  }

  async function confirmCancel() {
    if (cancelling) return;
    setCancelling(true);
    try {
      const outcome = (await actionAct(
        'cancel_tasks',
        cancelPrompt.details ?? { task_ids: [taskId] },
      )) as unknown as {
        summary: string;
        data?: { cancelled?: unknown[] };
      };
      const cancelledCount = Array.isArray(outcome.data?.cancelled)
        ? outcome.data.cancelled.length
        : 0;
      if (cancelledCount === 0) {
        // 本次没有新增取消：整条服务 summary 单字段显示，只出现一次「没取消」，
        // 并原样带出服务已给的既有状态（如「已确认取消」）。
        toast(outcome.summary);
      } else {
        toast('取消已登记', { description: outcome.summary });
      }
      await refreshHeader();
    } catch (error) {
      toast('没取消', { description: reasonOf(error) });
    } finally {
      setCancelling(false);
    }
  }

  async function loadOlder() {
    // 这一页还在读：记下这次到顶，装好（或失败）后由恢复滚动的那一步再判。
    if (loadingOlderRef.current) {
      pendingOlderRef.current = true;
      return;
    }
    if (!hasOlder || events.length === 0) return;
    const token = requestToken.current;
    const scroller = scrollRef.current;
    const before = { height: scroller?.scrollHeight ?? 0, top: scroller?.scrollTop ?? 0 };
    const oldestSeq = events[0].seq;
    loadingOlderRef.current = true;
    setLoadingOlder(true);
    try {
      const headerRead = beginTaskHeaderRead(taskId);
      const response = await taskRead(taskId, oldestSeq);
      // 历史页只补正文前半段；它不替统计/账本签字，也不拿金额当「已补」。
      // 但回包自带正式 lastSeq：如果它比页面正文事实更后，说明确实有尾巴没读到。
      settleHeader(taskId, headerRead, response.task);
      if (token !== requestToken.current) return;
      if (response.lastSeq > bodySeqRef.current) {
        pendingFillRef.current = Math.max(pendingFillRef.current ?? 0, response.lastSeq);
      }
      if (response.events.length === 0) {
        setHasOlder(false);
        return;
      }
      restoreRef.current = before;
      setEvents((current) => [...response.events, ...current]);
    } catch (reason) {
      pendingOlderRef.current = false;
      if (token === requestToken.current) {
        toast('更早的记录没读出来', { description: reasonOf(reason) });
      }
    } finally {
      if (token === requestToken.current) {
        loadingOlderRef.current = false;
        setLoadingOlder(false);
        requestSettledRead();
      }
    }
  }

  function onScroll() {
    const scroller = scrollRef.current;
    if (!scroller) return;
    followBottomRef.current =
      scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 80;
    if (phase !== 'ready' || scroller.scrollTop > 64) return;
    void loadOlder();
  }

  const deliveryKey = task
    ? [
        task.reportedAt ?? 0,
        task.accepted ? 1 : 0,
        task.gate?.conclusion ?? '',
        task.gate?.runs?.[0]?.at ?? 0,
        task.guardingGate?.conclusion ?? '',
        task.guardingGate?.commandsVersion ?? 0,
        task.guardingGate?.at ?? 0,
      ].join('|')
    : '';
  useEffect(() => {
    if (!task || task.gate) {
      setDelivery(null);
      return;
    }
    let live = true;
    void taskDelivery(taskId)
      .then((response) => {
        if (live) setDelivery(response.delivery ?? null);
      })
      .catch(() => {
        if (live) setDelivery(null);
      });
    return () => {
      live = false;
    };
    // reportedAt/accepted/门判定变时重读；不挂轮询。
  }, [taskId, deliveryKey, deliveryNonce]);

  if (phase === 'loading') {
    return (
      <div
        className="flex h-full items-center justify-center bg-content px-6"
        data-pane="task-conversation"
      >
        <div className="text-2 text-ink-3" data-kind="task-loading">
          正在打开任务对话…
        </div>
      </div>
    );
  }

  if (phase === 'error' || task === null) {
    return (
      <div
        className="flex h-full items-center justify-center bg-content px-6"
        data-pane="task-conversation"
      >
        <div
          className="w-full max-w-[460px] rounded-card border border-line-2 bg-raised/60 p-4"
          data-kind="task-read-fallback"
        >
          <div className="text-4 font-medium leading-6 text-ink">任务对话打不开</div>
          <p className="mt-1.5 text-2 leading-5 text-ink-2">
            这个任务的对话现在打不开。回到 Kind 对话，稍后再点一次结果卡。
          </p>
          <p className="mt-2 break-words text-2 leading-5 text-ink-3" data-kind="task-read-reason">
            原因：{error || '未知原因'}
          </p>
        </div>
      </div>
    );
  }

  const program = task.gate && task.gate.commands.length > 0 ? task.gate : null;
  // 菜单和页脚读同一条取消事实：正式结算按结算说，旧记录只报登记。
  const cancelledMessage = task.cancellation?.message ?? LEGACY_CANCELLED_MESSAGE;
  return (
    <div className="flex h-full min-h-0 flex-col bg-content" data-pane="task-conversation">
      <div className="shrink-0 border-b border-line px-6 py-3">
        <div className="mx-auto w-full max-w-[680px]">
          <div className="mt-2 flex items-start gap-3">
            <h1
              className="min-w-0 flex-1 text-4 font-medium leading-6 text-ink"
              data-kind="task-full-title"
            >
              {task.title}
            </h1>
            {program ? (
              <ProgramState running={task.programRunning} gate={program} />
            ) : (
              <TaskState
                running={task.running}
                winding={winding}
                stopped={task.stopped}
                interrupted={task.interrupted}
                report={task.report ?? null}
                review={task.review}
                accepted={task.accepted}
                usageWait={task.usageWait ?? null}
              />
            )}
            <button
              type="button"
              data-kind="task-diagnose"
              onClick={() => go('monitor:task:' + task.id)}
              className="flex shrink-0 items-center gap-0.5 rounded-btn px-1.5 py-1 text-2 text-ink-3 transition-colors hover:bg-hover hover:text-ink"
            >
              {'诊断 ›'}
            </button>
            <TaskMenu
              running={task.running || task.backgroundRunning}
              winding={winding}
              program={program !== null}
              cancelled={Boolean(task.cancelledAt)}
              cancelledNote={cancelledMessage}
              onStopNow={() => void stopNow()}
              onStopAfterReport={() => void stopAfterReport()}
              onCancel={() => void cancelTask()}
            />
            <CancelTaskDialog
              open={cancelPrompt.open}
              onOpenChange={(open) => setCancelPrompt((current) => ({ ...current, open }))}
              title={cancelPrompt.title}
              running={cancelPrompt.running}
              downstream={cancelPrompt.downstream}
              reason={cancelPrompt.reason}
              busy={cancelling}
              onConfirm={() => void confirmCancel()}
            />
          </div>
          {task.usageWait ? (
            <div className="mt-1 text-2 text-wait" data-kind="task-usage-wait">
              {usageResumeLine(task.usageWait.resumeAt)}
            </div>
          ) : null}
          {task.missing?.length ? (
            <div className="mt-1 text-2 leading-5 text-wait" data-kind="task-arrangement">
              待安排：{task.missing.join('；')}
            </div>
          ) : null}
          <div className="mt-1">
            <TaskProjectPicker
              task={task}
              onChanged={(projectId) =>
                setTask((current) => (current ? { ...current, projectId: projectId ?? undefined } : current))
              }
            />
          </div>
          <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-1 text-2 text-ink-3">
            {task.writeScope ? (
              <span
                className="flex items-center gap-1 rounded-badge bg-wait-soft px-1.5 text-wait"
                data-kind="task-write-scope"
              >
                <FilePen className="size-3.5" />
                写任务 · 写入范围 <span className="process-path">{task.writeScope}</span>
                {task.bash ? ' · 开了 bash（不受写入范围约束）' : ''}
              </span>
            ) : (
              <span>调查任务 · 只读</span>
            )}
            <span className="flex items-center gap-1">
              <FolderOpen className="size-3.5" />
              <span className="process-path">{displayPath(task.cwd)}</span>
              {task.cwdSource === 'project' ? (
                <span data-kind="task-cwd-source">项目默认目录</span>
              ) : null}
            </span>
            <LineProgress line={task.line} parts="line" />
            {sharedUsage ? (
              <span data-kind="task-usage">{usageText(sharedUsage)}</span>
            ) : null}
            {task.parentId ? (
              <button
                type="button"
                data-kind="task-progress"
                onClick={() => go('taskchat:' + task.parentId)}
                className="underline decoration-line/60 underline-offset-2 hover:text-ink-2"
              >
                {task.parentTitle ? '总任务「' + task.parentTitle + '」' : '总任务'}
              </button>
            ) : (
              <LineProgress line={task.line} progress={task.progress} parts="progress" />
            )}
            <span>{program ? '程序门 · 自动检查' : 'ThinAgent · ' + task.model}</span>
            {!program && task.attempts > 1 ? (
              <span data-kind="task-attempt">第 {task.attempts} 次 Attempt</span>
            ) : null}
          </div>
          {task.note ? (
            <RichBody
              text={task.note.text}
              foldAt={600}
              dataKind="task-note"
              className="mt-1 break-words text-2 leading-5 text-ink-2"
            />
          ) : null}
          <Said task={task} />
          {program ? (
            <ProgramSection
              gate={program}
              running={task.programRunning}
              index={task.programIndex ?? null}
            />
          ) : (
            <>
              <Brief task={task} />
              {ledger ? <Ledger ledger={ledger} task={task} /> : null}
              {task.gate && !program ? <ReviewSection gate={task.gate} /> : null}
              <DeliveryBlock
                delivery={delivery}
                visuals={officeVisualsFromEvents(events)}
                taskId={taskId}
              />
            </>
          )}
        </div>
      </div>

      {paused ? (
        <div
          className="flex shrink-0 items-center gap-2 border-b border-wait/30 bg-wait-soft px-6 py-2 text-2 text-wait"
          data-kind="paused"
        >
          <PauseCircle className="size-3.5" />
          全局暂停中：你的消息会先排着；开闸后送到
        </div>
      ) : null}

      {task.restartPending ? (
        <div
          className="flex shrink-0 items-center gap-2 border-b border-wait/30 bg-wait-soft px-6 py-2 text-2 text-wait"
          data-kind="await-kind"
        >
          <PlugZap className="size-3.5" />
          被打断了 · 待 Kind 核实，尚未接续
        </div>
      ) : null}

      {upstreamResults.length > 0 ? (
        <div
          className="flex max-h-[35vh] shrink-0 flex-col border-b border-line bg-hover px-6 py-2"
          data-kind="upstream-results"
        >
          <div className="mx-auto flex min-h-0 w-full max-w-[680px] flex-col">
            <button
              type="button"
              className="flex w-full items-center gap-1 text-left text-1 text-ink-3 hover:text-ink"
              data-kind="upstream-toggle"
              onClick={() => setUpstreamOpen((open) => !open)}
            >
              <ChevronDown
                className={cn('size-3.5 transition-transform', upstreamOpen ? '' : '-rotate-90')}
              />
              上游结果 · {upstreamResults.length} 项
              <span className="ml-auto">{upstreamOpen ? '收起' : '展开'}</span>
            </button>
            {upstreamOpen ? (
              <div
                className="mt-1 min-h-0 overflow-y-auto overscroll-contain pr-1"
                data-kind="upstream-scroll"
              >
                <ul className="space-y-1 text-2 leading-5 text-ink-2">
                  {upstreamResults.map((item) => (
                    <li key={item.task_id}>
                      <div className="line-clamp-2 text-ink">
                        {item.title}
                        <span className="text-ink-3">（要求第 {item.requirement_version} 版）</span>
                      </div>
                      <div className="whitespace-pre-wrap break-words">{item.summary}</div>
                    </li>
                  ))}
                </ul>
              </div>
            ) : (
              <ul className="mt-0.5 space-y-0.5">
                {upstreamResults.map((item) => (
                  <li key={item.task_id} className="line-clamp-2 text-2 text-ink-2">
                    <span className="text-ink">{item.title}</span>
                    <span className="text-ink-3">（要求第 {item.requirement_version} 版）</span>
                  </li>
                ))}
              </ul>
            )}
          </div>
        </div>
      ) : null}

      {program ? null : (
      <div
        className="min-h-[40vh] flex-1 overflow-y-auto"
        data-kind="task-scroll"
        ref={scrollRef}
        onScroll={onScroll}
      >
        <div ref={contentRef} className="mx-auto w-full max-w-[680px] pb-6" data-conversation="task">
          <SelectionQuote
            source={{
              kind: 'task',
              id: taskId,
              title: task.title,
              version: task.requirementVersions?.length ?? 1,
            }}
            onQuote={(text, source) => composerRef.current?.putQuote({ text, source })}
          >
          {views.length === 0 ? (
            <div className="px-6 py-10 text-center text-3 leading-6 text-ink-3" data-kind="task-empty">
              这个任务的会话还没写下任何内容。
            </div>
          ) : (
            views.map((view) => (
              <TurnRow
                key={view.id}
                view={view}
                dayLabel={null}
                actor="ThinAgent"
                readOnly
                cwd={task.cwd}
                onCanvasMessage={NO_CANVAS}
              />
            ))
          )}
          {queuedVisible.map((item) => {
            const hasCards =
              item.pastes.length > 0 ||
              item.attachments.length > 0 ||
              item.quotes.length > 0 ||
              item.objectRefs.length > 0;
            const user: TurnUserView = {
              text: '',
              elements: [],
              pastes: item.pastes,
              files: item.attachments,
              images: [],
              objectRefs: item.objectRefs,
              quotes: item.quotes,
              canvas: null,
              resultCard: null,
              rpcId: null,
            };
            return (
              <div
                key={item.inputId}
                className="px-6 pb-2"
                data-kind="task-queued"
                data-state={paused ? 'paused' : 'sending'}
              >
                <div className="mt-3 flex flex-col items-end gap-1">
                  {hasCards ? <UserCards user={user} /> : null}
                  {item.text ? (
                    <div
                      className={cn(
                        'max-w-[82%] rounded-2xl rounded-br-md border border-line-2 bg-raised/60 px-3.5 py-2 text-4 leading-6 text-ink-2',
                        paused && 'border-dashed',
                      )}
                    >
                      {item.text}
                    </div>
                  ) : null}
                  <div className="text-1 text-ink-3">
                    {paused ? '排队中：全局暂停，开闸后送到' : '发送中…'}
                  </div>
                </div>
              </div>
            );
          })}
          {loadingOlder ? (
            <div className="px-6 py-2 text-center text-1 text-ink-3" data-kind="task-loading-older">
              正在读更早的记录…
            </div>
          ) : null}
          </SelectionQuote>
        </div>
      </div>
      )}

      {task.cancelledAt ? (
        <div className="shrink-0 border-t border-line px-6 py-3">
          <div className="mx-auto w-full max-w-[680px]">
            <p
              className="text-2 text-ink-3"
              data-kind="task-cancelled-input"
              data-state={task.cancellation?.state ?? 'legacy'}
            >
              {cancelledMessage}
            </p>
            {task.cancellation?.state === 'unconfirmed' ? (
              <p className="mt-1 text-1 text-wait">
                原执行可能还在跑；没确认前不当作已经停下。刷新或重开服务后再看一次。
              </p>
            ) : null}
          </div>
        </div>
      ) : program ? (
        <div className="shrink-0 border-t border-line px-6 py-3">
          <div className="mx-auto w-full max-w-[680px]">
            <p className="text-2 text-ink-3" data-kind="task-footer">
              程序门没有对话：命令是程序跑的，不经过模型。要改命令、要重跑，回 Kind 对话说；改命令会出一张新的确认卡。
            </p>
          </div>
        </div>
      ) : (
      <div className="shrink-0 border-t border-line px-6 pb-2 pt-3">
        <div className="mx-auto w-full max-w-[680px]">
          {escHint ? (
            <div className="pb-1 text-1 text-ink-3" data-kind="task-esc-hint">
              {escHint}
            </div>
          ) : null}
          <div className="relative">
            {rewindPhase !== 'closed' ? (
              <RewindPanel
                phase={rewindPhase}
                rows={rewindRows}
                views={views}
                selectedSeq={rewindSelected}
                notice={rewindNotice}
                onSelect={(seq) => {
                  setRewindSelected(seq);
                  setRewindPhase('actions');
                }}
                onBack={() => setRewindPhase('list')}
                onClose={closeRewind}
                onApply={(action) => void applyRewind(action)}
                restoreLabel="恢复对话和文件"
                restoreHint="这句和它后面的都收起，文件退回这句之前；被 git 忽略的文件、发到外面的退不回"
              />
            ) : null}
          <Composer
            ref={composerRef}
            offline={false}
            draftKey={'task-' + taskId}
            imagesOk={task.seesImages}
            placeholder={
              task.running
                ? '插一句给 ThinAgent（这一轮里就会看到）…'
                : '和 ThinAgent 说，它就接着做…'
            }
            onSend={say}
            onCanSendChange={() => undefined}
          >
            {task.running || task.backgroundRunning ? (
              <button
                type="button"
                onClick={() => void stopTurn()}
                title={
                  task.backgroundRunning
                    ? '停下报告后还在跑的后台命令'
                    : '停下这一轮（Esc）：任务不算停，接着说就接着做'
                }
                aria-label={task.backgroundRunning ? '停下后台命令' : '停下这一轮'}
                data-kind="task-stop-turn"
                className="grid size-7 place-items-center rounded-full bg-ink text-content transition-opacity hover:opacity-90"
              >
                <Square className="size-3 fill-current" />
              </button>
            ) : (
              <button
                type="button"
                onClick={() => composerRef.current?.submit()}
                title="发送"
                aria-label="发送"
                data-kind="task-send"
                className="grid size-7 place-items-center rounded-full bg-ink text-content transition-opacity hover:opacity-90"
              >
                <SendHorizontal className="size-3.5" />
              </button>
            )}
          </Composer>
          </div>
          {attemptStats === null ? null : (
            <TaskStatsDock
              stats={attemptStats}
              attempts={task.attempts}
            />
          )}
          <p className="mt-1 text-1 leading-4 text-ink-3" data-kind="task-footer">
            你在这里说的直接给 ThinAgent，同时抄送 Kind（不叫醒它）。要改任务要求或 DoD，回 Kind
            对话说。
          </p>
        </div>
      </div>
      )}
    </div>
  );
}
