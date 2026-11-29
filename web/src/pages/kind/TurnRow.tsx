/**
 * 一回合：你的消息 → 工作过程 → 画布 / 问题卡 → Kind 的回答（工作过程在回答上面，T013 验收 F2；
 * 画布是 T015.1 加的，排在问题卡前面，照原型）。
 * 依据 experience-spec-v1.md §6.2 + prototype-to-product-v1.md §6（思考要展示，照 Codex / Claude 应用的样子）。
 *
 * 性能：整轮用 memo（比较 view 引用）；只有正在流式的那一条会重绘，别的不跟着重建。
 */

import { memo, useState } from 'react';
import { toast } from 'sonner';
import { ChevronRight, CircleAlert, RotateCw, Square } from 'lucide-react';
import { CopyButton } from './CopyButton';
import { kindEmojiChar } from './kindOutput';
import { Markdown } from './Markdown';
import { MemoChip } from './MemoChip';
import { QuoteChip } from './QuoteChip';
import { FileReferenceChip } from './FileReferenceChip';
import { fileMentions } from './atGrammar';
import { QuestionCard } from './QuestionCard';
import { ConfirmCard } from './ConfirmCard';
import { TaskResultCard } from './TaskResultCard';
import { useKindStore, useStreamStore } from './kindStore';
import { processStepsOf } from './turnViews';
import { ProcessView } from './process/ProcessView';
import { CanvasView } from './CanvasView';
import { WakeStrip, parseWake } from './WakeStrip';
import {
  AttachmentPreview,
  FileCard,
  ImageCard,
  ObjectRefCard,
  QuoteCard,
  FromCanvasChip,
  PasteCard,
  ResultCardChip,
  pasteStats,
} from './composer/AttachmentCard';
import { attachmentGet } from '@/data/service';
import { imageSentAs, parseImageSentAs } from './visionSentAs';
import { PresentedImages, ToolImages, presentedImageIds } from './VisionImages';
import type { CompactionView, TurnUserView, TurnViewData } from './kindStore';
import type { CanvasViewDoc } from './turnViews';
import { go } from '@/app/navigate';
import type { TextElement } from '@/data/types';
import { cn } from '@/lib/utils';

function timeOf(seconds: number | null): string {
  if (!seconds) return '';
  const date = new Date(seconds * 1000);
  return String(date.getHours()).padStart(2, '0') + ':' + String(date.getMinutes()).padStart(2, '0');
}

/** 气泡里的引用块：开头的 `> ` 行（照 DSH QuotedUserText 的样子，左边框 + 弱一点的文字）。 */
function QuoteBlock({ lines }: { lines: string[] }) {
  return (
    <div
      data-kind="quote-block"
      className="my-1 border-l-2 border-line-2 pl-2 text-ink-2"
    >
      {lines.join(String.fromCharCode(10))}
    </div>
  );
}

/**
 * 你的消息带着的东西（T013 F1，照原型 app-v14 TurnRow UserBubble）：
 * 气泡上面一排卡片——粘贴卡和文件卡用输入框里的同一张卡；点开看全文。
 */
/** 你的消息里的粘贴卡和文件卡（Kind 的待发消息和任务对话的排队行共用）。 */
export function UserCards({ user }: { user: TurnUserView }) {
  const [openPaste, setOpenPaste] = useState<number | null>(null);
  const [openFile, setOpenFile] = useState<{ name: string; text: string } | null>(null);
  return (
    <div className="flex max-w-[82%] flex-wrap items-center justify-end gap-2" data-kind="user-cards">
      {user.pastes.map((paste, index) => (
        <PasteCard
          key={'paste-' + String(index)}
          paste={paste}
          onOpen={() => setOpenPaste(openPaste === index ? null : index)}
        />
      ))}
      {user.quotes.map((quote, index) => (
        <QuoteCard key={'quote-' + index} quote={quote.text} source={quote.source} />
      ))}
      {user.objectRefs.map((object) => (
        <ObjectRefCard key={'object-' + object.kind + '-' + object.id} object={object} />
      ))}
      {user.images.map((file) => (
        <ImageCard
          key={'image-' + file.id + '-' + file.name}
          file={file}
          sentAs={parseImageSentAs(file.sentAs) ?? imageSentAs(file.id)}
        />
      ))}
      {user.files.map((file) => (
        <FileCard
          key={file.id + '-' + file.name}
          file={file}
          onOpen={() => {
            void attachmentGet(file.id)
              .then((result) =>
                setOpenFile({ name: file.name, text: result.text ?? '（这个文件没有可显示的文字）' }),
              )
              .catch(() => toast('读不回这个文件', { description: file.name }));
          }}
        />
      ))}
      {openPaste !== null && user.pastes[openPaste] !== undefined ? (
        <AttachmentPreview
          kind="paste"
          title={'粘贴内容 · ' + pasteStats(user.pastes[openPaste]).lines + ' 行 · ' + pasteStats(user.pastes[openPaste]).chars + ' 字'}
          text={user.pastes[openPaste]}
          onClose={() => setOpenPaste(null)}
          className="w-full"
        />
      ) : null}
      {openFile ? (
        <AttachmentPreview
          kind="file"
          title={'文件全文 · ' + openFile.name}
          text={openFile.text}
          onClose={() => setOpenFile(null)}
          className="w-full"
        />
      ) : null}
    </div>
  );
}

/** 你说的话：普通行照旧（带内联引用片），`> ` 开头的行画成引用块。 */
/** T059 F4 B：Kind 自动发来的续改说明，拆成结构化块，不整段当用户气泡。 */
interface ContinueParts {
  title: string;
  requirement: string | null;
  userWords: string | null;
  kindNote: string | null;
  finding: string | null;
  notes: string[];
}

/// 只有 source.rpcId 是 continue: 的消息才走这里（按来源认，用户自己打的同样句子不算）。
function parseContinue(text: string): ContinueParts {
  let body = text;
  let title = 'Kind 让你接着改';
  if (body.startsWith('continue:')) {
    const end = body.indexOf(String.fromCharCode(10));
    body = end >= 0 ? body.slice(end + 1) : '';
  }
  const lines = body.split(String.fromCharCode(10));
  const first = lines[0]?.trim() ?? '';
  if (first === '上游有新结果，按新结果核对。') title = 'Kind 让你按新结果核对';
  else if (first === '接着做：上一次没交出可用的结果。') title = 'Kind 让你接着做';
  let requirement: string | null = null;
  let userWords: string | null = null;
  let kindNote: string | null = null;
  let finding: string | null = null;
  const notes: string[] = [];
  for (const line of lines.slice(1)) {
    if (line.startsWith('原要求不变：')) requirement = line.slice('原要求不变：'.length);
    else if (line.startsWith('用户原话：')) userWords = line.slice('用户原话：'.length);
    else if (line.startsWith('Kind 的说明：')) kindNote = line.slice('Kind 的说明：'.length);
    else if (line.startsWith('核查发现：')) finding = line.slice('核查发现：'.length);
    else if (line.startsWith('上游结果（')) finding = line;
    else if (line.startsWith('上一次报告（')) finding = line;
    else if (line.startsWith('写集不变：') || line.startsWith('改完用 ') || line.startsWith('核对完用 ') || line.startsWith('做完用 ')) {
      notes.push(line);
    } else if (finding !== null) {
      finding += String.fromCharCode(10) + line;
    } else if (line.trim()) {
      notes.push(line);
    }
  }
  return { title, requirement, userWords, kindNote, finding, notes };
}

function ContinueBlock({ parts }: { parts: ContinueParts }) {
  return (
    <div
      className="w-full rounded-card border border-line-2 bg-raised px-3.5 py-2.5 text-2 leading-5"
      data-kind="continue-block"
    >
      <div className="flex items-center gap-1.5 text-1 text-ink-3" data-kind="continue-title">
        <RotateCw className="size-3.5 text-run" />
        {parts.title}
      </div>
      {parts.userWords ? (
        <div className="mt-1.5 border-l-2 border-line-2 pl-2" data-kind="continue-user">
          <div className="text-1 text-ink-3">用户说的</div>
          <div className="whitespace-pre-wrap break-words text-3 text-ink">{parts.userWords}</div>
        </div>
      ) : null}
      {parts.kindNote ? (
        <div className="mt-1.5 border-l-2 border-line-2 pl-2" data-kind="continue-kind">
          <div className="text-1 text-ink-3">Kind 的说明</div>
          <div className="whitespace-pre-wrap break-words text-3 text-ink">{parts.kindNote}</div>
        </div>
      ) : null}
      {parts.finding ? (
        <div className="mt-1.5" data-kind="continue-finding">
          <div className="text-1 text-ink-3">核查发现</div>
          <Markdown text={parts.finding} />
        </div>
      ) : null}
      {parts.requirement ? (
        <div className="mt-1 text-1 text-ink-3" data-kind="continue-requirement">
          原要求不变：{parts.requirement}
        </div>
      ) : null}
      {parts.notes.length > 0 ? (
        <ul className="mt-1 space-y-0.5 text-1 text-ink-3" data-kind="continue-notes">
          {parts.notes.map((note, index) => (
            <li key={String(index)}>{note}</li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}


function UserBubbleText({ text, elements }: { text: string; elements: TextElement[] }) {
  const lines = text.split(String.fromCharCode(10));
  const nodes: React.ReactNode[] = [];
  let plain: string[] = [];
  let quote: string[] = [];
  const flushPlain = () => {
    if (plain.length === 0) return;
    const value = plain.join(String.fromCharCode(10));
    nodes.push(<RichText key={'plain-' + nodes.length} text={value} elements={elements} />);
    plain = [];
  };
  const flushQuote = () => {
    if (quote.length === 0) return;
    nodes.push(<QuoteBlock key={'quote-' + nodes.length} lines={quote} />);
    quote = [];
  };
  for (const line of lines) {
    if (line.startsWith('> ')) {
      flushPlain();
      quote.push(line.slice(2));
    } else {
      flushQuote();
      plain.push(line);
    }
  }
  flushPlain();
  flushQuote();
  return <>{nodes}</>;
}

/** 一段普通文字：把 @文件引用换成引用片，其余原样（F6：不显示 @"..." 生文本）。 */
function MentionText({ text }: { text: string }) {
  const mentions = fileMentions(text);
  if (mentions.length === 0) return <>{text}</>;
  const nodes: React.ReactNode[] = [];
  let cursor = 0;
  mentions.forEach((mention, index) => {
    if (mention.start > cursor) nodes.push(text.slice(cursor, mention.start));
    nodes.push(<FileReferenceChip key={'m' + index} path={mention.path} />);
    cursor = mention.end;
  });
  if (cursor < text.length) nodes.push(text.slice(cursor));
  return <>{nodes}</>;
}

/** 这一轮出的画布：最新版展开，旧版缩成一行（T015.2）；版本从日志折叠的 canvasTracks 来。 */
function CanvasBlock({
  doc,
  onCanvasMessage,
}: {
  doc: CanvasViewDoc;
  onCanvasMessage: (text: string, canvas: { id: string; title: string }) => void;
}) {
  const track = useKindStore((state) => state.canvasTracks[doc.id]);
  const revealTurn = useKindStore((state) => state.revealTurn);
  const latest = track?.latest ?? doc.n;
  const versions =
    track?.versions ?? [{ n: doc.n, title: doc.title, note: doc.note, html: doc.html }];
  return (
    <CanvasView
      doc={doc}
      latest={latest}
      versions={versions}
      onJumpLatest={() => {
        if (track) revealTurn(track.latestTurnId);
      }}
      onCanvasMessage={onCanvasMessage}
    />
  );
}

/** 纯文本 + 内联引用片（你说的话用这个，不走 markdown）。 */
function RichText({ text, elements }: { text: string; elements: TextElement[] }) {
  if (elements.length === 0) return <MentionText text={text} />;
  const nodes: React.ReactNode[] = [];
  let cursor = 0;
  elements.forEach((element, index) => {
    if (element.start < cursor) return;
    if (element.start > cursor) {
      nodes.push(<MentionText key={'t' + index} text={text.slice(cursor, element.start)} />);
    }
    nodes.push(<QuoteChip key={'q' + index} element={element} />);
    cursor = element.end;
  });
  if (cursor < text.length) nodes.push(<MentionText key="tail" text={text.slice(cursor)} />);
  return <>{nodes}</>;
}

/** 流式回答：订阅流式文本，只有这一条重绘。 */
function Answer({ view }: { view: TurnViewData }) {
  const streamed = useStreamStore((state) => (state.turnId === view.id ? state.text : null));
  const streamedParts = useStreamStore((state) =>
    state.turnId === view.id ? state.sayParts : null,
  );
  const liveReaction = useStreamStore((state) =>
    state.turnId === view.id ? state.reaction : null,
  );
  const text = streamed ?? view.answer?.text ?? '';
  const parts = streamedParts?.length ? streamedParts : (view.sayParts ?? []);
  const reaction = view.reaction ?? liveReaction;
  // 只表情/空文本：没有回答块，也不画「正在想…」占位。
  if (!text && parts.length === 0 && reaction) return null;
  // 模型有时把同一个表情又当普通文本回一遍；已经贴了表情就不再画重复的空回答。
  if (reaction && parts.length === 0 && text.trim() === kindEmojiChar(reaction)) return null;
  const busyElsewhere =
    view.status !== 'inProgress' ||
    view.delivery !== null ||
    view.retry !== null ||
    view.question?.status === 'pending' ||
    view.tools.some(
      (tool) =>
        tool.state === 'running' && tool.name !== 'kind_say' && tool.name !== 'kind_react',
    );
  if (!text && parts.length === 0 && busyElsewhere) return null;
  if (!text && parts.length === 0) {
    return (
      <div className="flex items-center gap-2 py-1 text-3 text-ink-3">
        <span className="inline-flex gap-1">
          <i className="size-1 animate-pulse rounded-full bg-ink-3" />
          <i className="size-1 animate-pulse rounded-full bg-ink-3 [animation-delay:150ms]" />
          <i className="size-1 animate-pulse rounded-full bg-ink-3 [animation-delay:300ms]" />
        </span>
        正在想…
      </div>
    );
  }
  if (parts.length > 0) {
    return (
      <div data-kind="assistant-answer" className="space-y-5">
        {parts.map((part, index) => (
          <div key={index} className="group/part relative" data-kind="assistant-say-part">
            <Markdown text={part} elements={[]} />
            <CopyButton
              text={part}
              className="absolute -right-8 top-0 opacity-0 transition-opacity group-hover/part:opacity-100"
            />
          </div>
        ))}
      </div>
    );
  }
  return (
    <div data-kind="assistant-answer">
      <Markdown text={text} elements={view.answer?.elements} />
    </div>
  );
}

/** 模型请求失败、内核在重试：说清楚第几次、为什么。 */
function RetryLine({ retry }: { retry: NonNullable<TurnViewData['retry']> }) {
  return (
    <div className="mt-2 flex items-center gap-1.5 text-2 text-wait" data-kind="retry">
      <RotateCw className="size-3.5 animate-spin [animation-duration:2s]" />
      {retry.reason}，第 {retry.attempt} 次重试
      <span className="text-ink-3">· {retry.inSeconds} 秒后</span>
    </div>
  );
}

/** 这一轮没做完：原因原样给出；密钥类给「去设置」，被屏蔽的给「换模型」「去设置」。 */
function FailureBlock({ view, readOnly }: { view: TurnViewData; readOnly: boolean }) {
  const send = useKindStore((state) => state.send);
  const streaming = useKindStore((state) => state.streamingTurnId);
  const setPickerOpen = useKindStore((state) => state.setPickerOpen);
  const failure = view.failure;
  if (!failure) return null;
  const masked = failure.cause === 'masked';
  // 任务对话是只读的：失败原因照写，但不给换模型/去设置/再发一次这些会动 Kind 的按钮。
  const showPick = !readOnly && masked;
  const showSettings =
    !readOnly && (failure.cause === 'keyring' || failure.cause === 'credential' || masked);
  const showResend = !readOnly && Boolean(view.user) && !masked;
  return (
    <div className="mt-2 flex items-start gap-2 rounded-card border border-fail/40 bg-fail-soft/50 px-3 py-2 text-2" data-kind="failure">
      <CircleAlert className="mt-[2px] size-3.5 shrink-0 text-fail" />
      <div className="min-w-0 flex-1">
        <div className="leading-5 text-fail">这一轮没做完：{failure.reason}</div>
        <div className="mt-0.5 leading-5 text-ink-3">
          {failure.cause === 'keyring'
            ? 'AIOS 不会改用别处的密钥。把钥匙文件找回来，或者在设置里重新填。'
            : failure.cause === 'credential'
              ? '换一把密钥，或者检查这个提供商的账户。'
              : masked
                ? '已经做的留着。换一个模型接着说，或者去设置解除屏蔽。'
                : '内核已经按规矩重试过了。过一会儿再发一次，或者换个模型。'}
        </div>
      </div>
      {showPick ? (
        <button
          type="button"
          data-kind="failure-pick"
          onClick={() => setPickerOpen(true)}
          className="shrink-0 rounded-btn border border-line-2 px-2.5 py-1 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
        >
          换模型
        </button>
      ) : null}
      {showSettings ? (
        <button
          type="button"
          onClick={() => go('settings:model')}
          className="shrink-0 rounded-btn border border-line-2 px-2.5 py-1 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink"
        >
          去设置 ›
        </button>
      ) : null}
      {showResend ? (
        <button
          type="button"
          disabled={Boolean(streaming)}
          // F1：粘贴和文件跟着一起再发一次（不是只剩打的字）。
          onClick={() =>
            view.user &&
            send(view.user.text, {
              pastes: view.user.pastes,
              attachments: view.user.files,
              canvas: view.user.canvas ?? undefined,
            })
          }
          className="shrink-0 rounded-btn border border-line-2 px-2.5 py-1 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:opacity-50"
        >
          再发一次
        </button>
      ) : null}
    </div>
  );
}

/** 压缩：对话里一条分隔线，点开看摘要。手动和自动都一样，只是标不同。 */
function CompactionDivider({ compaction }: { compaction: CompactionView }) {
  const [open, setOpen] = useState(false);
  return (
    <div className="px-6 py-3" data-kind="compaction" data-manual={compaction.manual}>
      <div className="flex items-center gap-3 text-1 text-ink-3">
        <span className="h-px flex-1 bg-line" />
        <button type="button" onClick={() => setOpen((value) => !value)} className="flex items-center gap-1.5 transition-colors hover:text-ink-2">
          <ChevronRight className={cn('size-3 transition-transform', open && 'rotate-90')} />
          {compaction.manual
            ? '已总结 · ' + (compaction.manual === 'from' ? '你选的那句到这里' : '你选的那句之前')
            : '上下文已压缩 · ' + (compaction.auto ? '快满了，自动' : '你手动')}
          {compaction.before !== undefined && compaction.after !== undefined ? (
            <>
              {' '}· 占用 <span className="brand-type">{compaction.before}%</span> →{' '}
              <span className="brand-type">{compaction.after}%</span>
            </>
          ) : null}
        </button>
        <span className="h-px flex-1 bg-line" />
      </div>
      {open ? (
        <div className="mx-auto mt-2 max-w-[560px] rounded-card border border-line bg-pane/60 px-3 py-2 text-2 leading-5 text-ink-2">
          <div className="mb-1 text-1 text-ink-3">之前的对话由这份摘要代替；原文都还在日志里。</div>
          <Markdown text={compaction.summary} />
        </div>
      ) : null}
    </div>
  );
}

function DeliveryLine({ view }: { view: TurnViewData }) {
  const resend = useKindStore((state) => state.resend);
  if (view.delivery === 'sending') {
    return <div className="-mt-1 mb-2 text-1 text-ink-3">发送中…</div>;
  }
  if (view.delivery === 'unsent') {
    return (
      <div className="-mt-1 mb-2 flex items-center gap-1.5 text-1 text-fail" data-kind="unsent">
        <CircleAlert className="size-3" />
        没送到内核
        <button type="button" onClick={() => resend(view.id)} className="rounded-btn px-1.5 py-[1px] text-ink-2 transition-colors hover:bg-hover hover:text-ink">
          重发
        </button>
        <span className="text-ink-3">· 重发不会让 Kind 收到两次</span>
      </div>
    );
  }
  return null;
}

interface TurnProps {
  view: TurnViewData;
  /** 换了一天就在这一轮上面画一条日期分隔。 */
  dayLabel: string | null;
  /** 「上次查看之后」的分隔线画在这一轮上面。 */
  showLastSeen: boolean;
  lastSeenCounts: { moved: number; waiting: number };
  /** 谁在说：Kind 对话默认 Kind；任务对话是 ThinAgent。 */
  actor?: string;
  /** 只读（任务对话）：不画换模型/去设置/再发一次/答题这些会动 Kind 的控件。 */
  readOnly?: boolean;
  /** 工作目录：任务对话用任务头部的 cwd；Kind 用 status 给的会话 cwd。 */
  cwd?: string;
  /** T015.4：画布里的按钮交上来的一句话（带画布 id 和标题）。 */
  onCanvasMessage: (text: string, canvas: { id: string; title: string }) => void;
}

export const TurnRow = memo(function TurnRow({
  view,
  dayLabel,
  showLastSeen,
  lastSeenCounts,
  actor = 'Kind',
  readOnly = false,
  cwd: cwdOverride,
  onCanvasMessage,
}: TurnProps) {
  const streaming = view.status === 'inProgress';
  // T015.5：这一轮正在画的画布标题（工作过程里「正在画 · 标题」）。
  const drawing = useKindStore((state) =>
    state.drawingCanvas?.turnId === view.id ? state.drawingCanvas.title : null,
  );
  const liveReaction = useStreamStore((state) =>
    state.turnId === view.id ? state.reaction : null,
  );
  const reaction = view.reaction ?? liveReaction;
  // 工作过程里的路径相对会话工作目录显示（Kind 用 status 给的 cwd；任务对话用任务头部）。
  const kindCwd = useKindStore((state) => state.cwd);
  const cwd = cwdOverride ?? kindCwd;
  // T028.5：抄送 Kind 的一行（D83）——不是用户气泡，下面也没有 Kind 的回答；点开任务对话。
  if (view.cc) {
    const cc = view.cc;
    const trimmed = typeof cc.chars === 'number' && cc.chars > cc.text.length;
    return (
      <div className="px-6 pb-2" data-kind="task-cc">
        <div className="mt-4 flex justify-end">
          <button
            type="button"
            onClick={() => go('taskchat:' + cc.taskId)}
            className="max-w-[82%] rounded-card border border-dashed border-line-2 px-3 py-1.5 text-left text-2 leading-5 transition-colors hover:bg-hover"
            data-kind="task-cc-open"
          >
            <span className="text-1 text-ink-3">
              你对 <span className="text-ink-2">{cc.title}</span> 说：
            </span>
            <span className="mt-0.5 block whitespace-pre-wrap break-words text-ink-2">
              {cc.text || '（没有文字，只有粘贴或附件）'}
              {trimmed ? '…' : ''}
            </span>
            <span className="mt-0.5 block text-1 text-ink-3">抄送 Kind，不叫醒它</span>
          </button>
        </div>
      </div>
    );
  }
  if (view.compaction) return <CompactionDivider compaction={view.compaction} />;
  const waitingForKernel = view.delivery !== null;
  return (
    <div className="px-6 pb-2">
      {dayLabel ? (
        <div className="mb-3 mt-4 flex items-center gap-3 text-1 text-ink-3">
          <span className="h-px flex-1 bg-line" />
          <span className="brand-type">{dayLabel}</span>
          <span className="h-px flex-1 bg-line" />
        </div>
      ) : null}
      {showLastSeen ? (
        <div className="mb-3 mt-4 flex items-center gap-2 rounded-lg border border-dashed border-line-2 px-3 py-1.5 text-2 text-ink-3">
          <span className="text-ink-3">◯</span>
          上次查看之后：{lastSeenCounts.moved} 件推进、{lastSeenCounts.waiting} 件等你
          <ChevronRight className="ml-auto size-3.5" />
        </div>
      ) : null}

      {view.user && parseWake(view.user.rpcId, view.user.text) ? (
        <WakeStrip wake={parseWake(view.user.rpcId, view.user.text)!} />
      ) : view.user ? (
        <div className="mb-2 mt-3 flex flex-col items-end gap-1.5" data-kind="user-message-row">
          {view.user.canvas ? <FromCanvasChip title={view.user.canvas.title} /> : null}
          {view.user.resultCard ? (
            <ResultCardChip
              title={view.user.resultCard.title}
              version={view.user.resultCard.version}
            />
          ) : null}
          {view.user.pastes.length > 0 ||
          view.user.files.length > 0 ||
          view.user.images.length > 0 ||
          view.user.objectRefs.length > 0 ||
          view.user.quotes.length > 0 ? (
            <UserCards user={view.user} />
          ) : null}
          {view.user.text ? (
            (() => {
              const continued = view.user.rpcId?.startsWith('continue:')
                ? parseContinue(view.user.text)
                : null;
              if (continued) return <ContinueBlock parts={continued} />;
              return (
                <div
                  className="group/user relative max-w-[82%] rounded-2xl rounded-br-md border border-line-2 bg-raised px-3.5 py-2 text-4 leading-6 text-ink"
                  data-kind="user-bubble"
                >
                  <UserBubbleText text={view.user.text} elements={view.user.elements} />
                  <CopyButton
                    text={view.user.text}
                    className="absolute -right-8 top-1 opacity-0 transition-opacity group-hover/user:opacity-100"
                  />
                </div>
              );
            })()
          ) : null}
          {reaction ? (
            <div
              className="mr-auto -mt-0.5 rounded-full bg-raised px-1.5 py-0.5 text-3"
              data-kind="kind-reaction"
              title={'Kind 回了 ' + kindEmojiChar(reaction)}
            >
              {kindEmojiChar(reaction)}
            </div>
          ) : null}
        </div>
      ) : view.taskResults.length > 0 ? null : (
        <div className="mb-2 mt-3 flex items-center gap-1.5 text-2 text-ink-3">
          <span className="inline-block size-2 rounded-full bg-brand" />
          {actor} · {timeOf(view.startedAt)}
        </div>
      )}

      {view.taskResults.map((fact) => (
        // relay 消息是程序生成的：按日志到达顺序各画一张结果卡，代替 relay 自己的消息气泡。
        <TaskResultCard key={fact.id} fact={fact} />
      ))}

      <DeliveryLine view={view} />

      {(view.user || view.taskResults.length > 0) && !waitingForKernel ? (
        <div className="mb-1 flex items-center gap-1.5 text-2 text-ink-3">
          <span className="inline-block size-2 rounded-full bg-brand" />
          {actor}
          <span className="brand-type">{timeOf(view.startedAt)}</span>
        </div>
      ) : null}

      {(view.memoCards ?? []).map((card) => (
        <div key={card.id} className="mb-1 mt-2 flex justify-start">
          <MemoChip card={{ kind: card.kind, id: card.id, ref: card.ref }} />
        </div>
      ))}

      {waitingForKernel ? null : (
        <>
          {streaming ? (
            <ProcessView
              steps={processStepsOf(view)}
              status={view.status}
              live
              startedAt={view.startedAt}
              durationMs={view.durationMs}
              cwd={cwd}
              answering={false}
              usage={view.tokens.input || view.tokens.output ? { model: view.model, ...view.tokens } : undefined}
              thinkingSeconds={view.thinkingSeconds}
              drawing={drawing}
              who={actor}
              alwaysShow
            />
          ) : null}
          {/* T013 验收 F2：完成轮的工作过程在回答上面（原型 a5d6f58 的顺序：过程 → 问题卡 → 回答）。 */}
          {!streaming &&
          (view.tools.length > 0 ||
            view.answer ||
            view.status === 'interrupted' ||
            view.status === 'failed') ? (
            <div className="mt-2">
              <ProcessView
                steps={processStepsOf(view)}
                status={view.status}
                live={false}
                startedAt={view.startedAt}
                durationMs={view.durationMs}
                cwd={cwd}
                answering
                usage={view.tokens.input || view.tokens.output ? { model: view.model, ...view.tokens } : undefined}
                thinkingSeconds={view.thinkingSeconds}
                who={actor}
                alwaysShow
              />
            </div>
          ) : null}
          {view.canvas ? <CanvasBlock doc={view.canvas} onCanvasMessage={onCanvasMessage} /> : null}

          {view.question && !readOnly ? <QuestionCard turnId={view.id} question={view.question} /> : null}
          {view.retry ? <RetryLine retry={view.retry} /> : null}

          {(() => {
            const imageTools = view.tools.filter((tool) => {
              if (tool.name === 'vision_present') return false;
              const raw = tool.meta ? (tool.meta.images ?? tool.meta.imageAttachments) : null;
              return Array.isArray(raw) && raw.some((id) => typeof id === 'string');
            });
            if (imageTools.length === 0) {
              const presented = presentedImageIds(view.tools);
              return presented.length > 0 ? <ToolImages ids={presented} /> : null;
            }
            return imageTools.map((tool) => {
              const raw = tool.meta ? (tool.meta.images ?? tool.meta.imageAttachments) : null;
              const ids = Array.isArray(raw) ? raw.filter((id): id is string => typeof id === 'string') : [];
              return ids.length > 0 ? <ToolImages key={tool.id} ids={ids} /> : null;
            });
          })()}
          <div className={cn('group/answer relative mt-1', streaming && 'min-h-[24px]')} data-kind="answer">
            <Answer view={view} />
            {view.answer ? (
              <CopyButton
                text={view.answer.text}
                className="absolute -right-8 top-0 opacity-0 transition-opacity group-hover/answer:opacity-100"
              />
            ) : null}
            <PresentedImages ids={presentedImageIds(view.tools)} />
          </div>

          {view.card && (view.answer || (view.sayParts?.length ?? 0) > 0) && !readOnly ? <ConfirmCard card={view.card} /> : null}

          {view.status === 'interrupted' && view.stoppedAt ? (
            <div className="mt-1 flex items-center gap-1.5 text-2 text-ink-3" data-kind="stopped">
              <Square className="size-3 fill-current" />
              你在 <span className="brand-type">{view.stoppedAt}</span> 停下了这一轮，已经做的留着
            </div>
          ) : null}
          <FailureBlock view={view} readOnly={readOnly} />
        </>
      )}
    </div>
  );
});