/** T055：「等你」列表（工作页右栏 /「现在」的等你决定共用）。
 * T055.2：结果接受可以勾选成组接受；勾时存 report_id+version，变了逐项回原因；接受后立刻重取。
 */
import { toast } from 'sonner';
import { go } from '@/app/navigate';
import type { TaskAcceptManyResponse } from '@/data/generated/TaskAcceptManyResponse';
import type { WaitItem } from '@/data/generated/WaitItem';
import type { WorkControlFact } from '@/data/generated/WorkControlFact';
import { useKindStore, waitForKindChange, waitForKindLoad } from '@/pages/kind/kindStore';
import { openAppointment } from '@/pages/calendar/CalendarPane';
import { cn } from '@/lib/utils';
import { WAIT_ACTION, WAIT_LABEL, formatAt, stageLabel } from './workModel';
import type { ControlNoteView } from './workModel';
import { plainText } from '@/lib/plain';
import { RichBody } from '@/components/RichBody';
import { useWorkStore } from './workStore';

async function revealKindTurn(turn: number): Promise<boolean> {
  for (;;) {
    if (await useKindStore.getState().revealTurnNumber(turn)) return true;
    await waitForKindChange();
  }
}

/** 点「去看/去判/去答」：先回 Kind 滚到那一轮；找不到再退回任务对话或提示。 */
export async function openWaitItem(
  item: WaitItem,
  options: { acceptToTaskchat?: boolean } = {},
): Promise<void> {
  // 日历循环暂停项带约定 id，「去看」打开日历详情。
  if (item.appointmentId) {
    openAppointment(item.appointmentId);
    return;
  }
  // T058：右栏「等你」接受项的按钮是「看交付记录」，直接去任务页；看板 compact 仍走旧路径。
  if (options.acceptToTaskchat && item.kind === 'accept' && item.taskId) {
    go('taskchat:' + item.taskId);
    return;
  }
  // 有问题要你答的项即使服务还没把轮号补上（relay 刚落库）也回 Kind：
  // 按 taskId 找最新结果卡，不退回任务对话。
  if (item.turn != null || item.kind === 'answer') {
    const before = useKindStore.getState().loadCount;
    go('kind');
    // 等 Kind 页新一屏加载完再滚，别拿上一次的旧视图滚。
    await waitForKindLoad(before);
    // T055 审计 F3：用 wait 项的轮号选同一任务的最新结果卡（不能按 taskId 选最早旧卡）；
    // 任务本身没有结果卡（例如绑总任务的确认卡）再按轮号滚。
    if (item.taskId) {
      for (;;) {
        if (await useKindStore.getState().revealTaskResult(item.taskId, item.turn ?? undefined)) {
          return;
        }
        await waitForKindChange();
      }
    }
    if (item.turn != null && (await revealKindTurn(item.turn))) return;
  }
  if (item.taskId) {
    go('taskchat:' + item.taskId);
    return;
  }
  toast('那一轮更早，不在当前历史里');
}

function AcceptReceipt({ receipt }: { receipt: TaskAcceptManyResponse }) {
  const accepted = receipt.outcomes.filter((outcome) => !outcome.refused);
  const refused = receipt.outcomes.filter((outcome) => outcome.refused);
  return (
    <div
      data-kind="accept-receipt"
      className="rounded-info border border-done/30 bg-done-soft/30 px-2.5 py-2 text-1 leading-4"
    >
      <p className="text-ink-2" data-kind="accept-receipt-summary">
        接受了 {accepted.length} 项{accepted.length ? '，已关闭' : ''}
        {refused.length ? '；没记 ' + refused.length + ' 项' : ''}
      </p>
      {refused.length ? (
        <ul className="mt-1 space-y-0.5 text-ink-3" data-kind="accept-receipt-refused">
          {refused.map((outcome) => (
            <li key={outcome.taskId} className="break-words">
              <span className="text-ink-2">{outcome.title}</span>：{outcome.refused}
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

export function WaitRow({ item, className }: { item: WaitItem; className?: string }) {
  const action = WAIT_ACTION[item.kind];
  const task = useWorkStore((state) =>
    state.work?.tasks.find((candidate) => candidate.id === item.taskId),
  );
  // 到线暂停/控制结果按原根 id 挂在同一条等待行上；页面只读摘要，不重算红线。
  const control = useWorkStore((state) =>
    state.work?.controls?.find((candidate) => candidate.rootTaskId === item.taskId),
  );
  const pick = item.pick;
  const selected = useWorkStore((state) => (pick ? Boolean(state.selection[pick.taskId]) : false));
  const accepting = useWorkStore((state) => state.accepting);
  const togglePick = useWorkStore((state) => state.togglePick);
  const acceptOne = useWorkStore((state) => state.acceptOne);
  return (
    <article
      data-kind="wait-item"
      data-wait-kind={item.kind}
      data-task-id={item.taskId ?? undefined}
      data-control-state={control?.state}
      data-control-request={control?.requestId ?? undefined}
      data-control-cause={control?.cause}
      className={cn(
        'rounded-info border border-line bg-pane/50 px-2.5 py-2 transition-colors hover:bg-raised',
        pick && selected && 'border-done/40 bg-done-soft/20',
        className,
      )}
    >
      <div className="flex flex-wrap items-baseline gap-x-1.5 gap-y-0.5 text-1 text-ink-3">
        {pick ? (
          <input
            type="checkbox"
            data-kind="wait-pick"
            aria-label={'勾选接受：' + item.title}
            checked={selected}
            disabled={accepting}
            onChange={() => togglePick(pick)}
            className="mr-0.5 size-3 accent-[var(--done)]"
          />
        ) : null}
        <span data-kind="wait-word" className="font-medium text-wait">
          {WAIT_LABEL[item.kind] ?? item.kind}
        </span>
        {item.stage ? (
          <span data-kind="wait-stage" className="rounded-badge bg-hover px-1.5 py-[1px]">
            {stageLabel(item.stage)}
          </span>
        ) : null}
        <span className="ml-auto brand-type">
          {item.turn !== undefined && item.turn !== null ? '第 ' + item.turn + ' 轮' : ''}
        </span>
      </div>
      <div className="mt-0.5 truncate text-2 text-ink" title={item.title} data-kind="wait-title">
        {item.title}
      </div>
      <div className="mt-0.5 line-clamp-2 text-1 leading-4 text-ink-2" data-kind="wait-body">
        {plainText(item.body)}
      </div>
      {item.also?.length ? (
        <div className="mt-0.5 text-1 text-ink-3" data-kind="wait-also">
          还有：{item.also.map((kind) => WAIT_LABEL[kind] ?? kind).join('、')}
        </div>
      ) : null}
      {item.need ? (
        <div className="mt-0.5 truncate text-1 text-ink-3" data-kind="wait-need">
          {item.need}
        </div>
      ) : null}
      {task?.note ? (
        <RichBody
          text={task.note.text}
          foldAt={600}
          dataKind="work-card-note"
          className="mt-0.5 break-words text-1 leading-4 text-ink-2"
        />
      ) : null}
      <div className="mt-1 flex flex-wrap items-center justify-end gap-2">
        {pick ? (
          <button
            type="button"
            data-action="wait-accept"
            disabled={accepting}
            onClick={() => void acceptOne(pick)}
            className="shrink-0 whitespace-nowrap rounded-btn bg-ink px-2 py-0.5 text-1 text-content transition-opacity hover:opacity-90 disabled:opacity-50"
            style={{ color: 'var(--content)' }}
          >
            接受
          </button>
        ) : null}
        {action ? (
          <button
            type="button"
            data-action="wait-open"
            onClick={() => void openWaitItem(item, { acceptToTaskchat: true })}
            className="flex shrink-0 items-center gap-0.5 whitespace-nowrap rounded-btn px-1.5 py-0.5 text-1 text-ink-3 transition-colors hover:bg-hover hover:text-ink-2"
          >
            {action} <span aria-hidden="true">›</span>
          </button>
        ) : null}
      </div>
    </article>
  );
}

function AcceptGroupHeader({ items }: { items: WaitItem[] }) {
  const selection = useWorkStore((state) => state.selection);
  const accepting = useWorkStore((state) => state.accepting);
  const selectAll = useWorkStore((state) => state.selectAllAccept);
  const clearSelection = useWorkStore((state) => state.clearSelection);
  const acceptSelected = useWorkStore((state) => state.acceptSelected);
  const count = Object.keys(selection).length;
  const picks = items.filter((item) => item.pick);
  return (
    <div className="ml-auto flex flex-wrap items-center justify-end gap-1 text-1">
      {picks.length ? (
        <button
          type="button"
          data-action="wait-select-all"
          disabled={accepting}
          onClick={selectAll}
          className="rounded-btn px-1.5 py-0.5 text-ink-3 transition-colors hover:bg-hover hover:text-ink-2 disabled:opacity-50"
        >
          勾选全部 {picks.length} 项结果
        </button>
      ) : null}
      {count ? (
        <>
          <button
            type="button"
            data-action="wait-clear"
            disabled={accepting}
            onClick={clearSelection}
            className="rounded-btn px-1.5 py-0.5 text-ink-3 transition-colors hover:bg-hover hover:text-ink-2 disabled:opacity-50"
          >
            取消勾选
          </button>
          <button
            type="button"
            data-action="wait-accept-selected"
            disabled={accepting}
            onClick={() => void acceptSelected()}
            className="rounded-btn bg-ink px-2 py-0.5 text-content transition-opacity hover:opacity-90 disabled:opacity-50"
            style={{ color: 'var(--content)' }}
          >
            {accepting ? '正在接受…' : '接受选中的 ' + String(count) + ' 项'}
          </button>
        </>
      ) : null}
    </div>
  );
}

/**
 * 读/写反馈分开：最近一次正式 Work 读失败时，有缓存就标「上次已知」，不冒充当前；
 * 接受写失败只报写回执，不伪装成快照失联。
 */
export function WorkFeedback({ className }: { className?: string }) {
  const work = useWorkStore((state) => state.work);
  const error = useWorkStore((state) => state.error);
  const acceptError = useWorkStore((state) => state.acceptError);
  if (!error && !acceptError) return null;
  return (
    <div className={cn('space-y-1 text-1 leading-4', className)} data-kind="work-feedback">
      {error ? (
        <p
          role="status"
          data-kind="work-read-feedback"
          className="rounded-info border border-wait/60 bg-wait-soft/30 px-2.5 py-1.5 text-ink-2"
        >
          {work
            ? '最近一次读取没成功：' + error + '；下面是上次已知（' + formatAt(work.generatedAt) + '），不代表当前。'
            : '读取失败：' + error}
        </p>
      ) : null}
      {acceptError ? (
        <p
          role="status"
          data-kind="work-write-feedback"
          className="rounded-info border border-fail/50 bg-fail-soft/30 px-2.5 py-1.5 text-ink-2"
        >
          <span className="text-fail">接受没记上：</span>
          {acceptError}
        </p>
      ) : null}
    </div>
  );
}

/**
 * 一条无等待控制摘要：有原任务身份就写身份，再写结论原因；工作/现在共用这一行。
 */
export function ControlNote({
  control,
  title,
  className,
}: {
  control: WorkControlFact;
  /** 原任务身份；进度卡上已经有标题时不重复传。 */
  title?: string;
  className?: string;
}) {
  return (
    <p
      data-kind="work-control-note"
      data-task-id={control.rootTaskId}
      data-control-state={control.state}
      data-control-request={control.requestId ?? undefined}
      data-control-cause={control.cause}
      className={cn(
        'rounded-info border border-line bg-pane/50 px-2.5 py-1.5 text-ink-2',
        className,
      )}
    >
      {title ? <span className="text-ink-3">{title}：</span> : null}
      {control.reason}
    </p>
  );
}

/**
 * 控制摘要里没有「等你」项的状态（收束中、请求写失败、旧记录）：只占状态行，
 * 不造等待项、不加按钮。有「已暂停/控制结果待确认」等待项的根不在这里重复。
 */
export function ControlNotes({
  notes,
  className,
}: {
  notes: ControlNoteView[];
  className?: string;
}) {
  if (notes.length === 0) return null;
  return (
    <div className={cn('space-y-1 text-1 leading-4 text-ink-3', className)} data-kind="work-control-notes">
      {notes.map(({ control, title }) => (
        <ControlNote
          key={control.rootTaskId + ':' + (control.requestId ?? String(control.at))}
          control={control}
          title={title}
        />
      ))}
    </div>
  );
}

/**
 * 工作/现在的状态行：读失败（含上次已知）、接受写失败、调用方一次选好的无等待控制摘要。
 * 摘要不在这个组件里另选一份。
 */
export function WorkStatus({
  notes,
  className,
}: {
  notes: ControlNoteView[];
  className?: string;
}) {
  const error = useWorkStore((state) => state.error);
  const acceptError = useWorkStore((state) => state.acceptError);
  if (!error && !acceptError && notes.length === 0) return null;
  return (
    <div className={cn('space-y-1.5', className)} data-kind="work-status">
      <WorkFeedback />
      <ControlNotes notes={notes} />
    </div>
  );
}

/**
 * 「等你」：照内核给的顺序平铺（D160/D180），不再按原因分组——分组会把内核排好的
 * 红线优先级拆散，和现在页的顺序也不一致。原因仍在每行的词里。
 */
export function WaitList({ items, emptyText }: { items: WaitItem[]; emptyText?: string }) {
  const receipt = useWorkStore((state) => state.receipt);
  if (items.length === 0 && !receipt) {
    return <p className="px-1 py-2 text-1 text-ink-3">{emptyText ?? '没有要你的事。'}</p>;
  }
  const acceptItems = items.filter((item) => item.kind === 'accept');
  return (
    <div className="space-y-1.5" data-kind="wait-list">
      {receipt ? <AcceptReceipt receipt={receipt} /> : null}
      {acceptItems.length ? (
        <div className="flex justify-end px-0.5">
          <AcceptGroupHeader items={acceptItems} />
        </div>
      ) : null}
      {items.map((item, index) => (
        <WaitRow
          key={item.kind + ':' + (item.taskId ?? item.title) + ':' + String(index)}
          item={item}
        />
      ))}
    </div>
  );
}
