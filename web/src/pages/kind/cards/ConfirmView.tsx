/**
 * 确认卡的视图：一条标题、一段说明、几个单选选项（每项带服务端填的事实行）、
 * 「暂不」「确认」两个按钮。点过以后收成回执，写着选了哪一项和结果。
 *
 * 卡片不知道具体动作：按钮只有 confirm / dismiss 两个，选项 id 原样交给程序操作。
 */

import { useEffect, useState } from 'react';
import { Check, CircleCheck, CircleHelp, TriangleAlert } from 'lucide-react';
import type { CardViewProps, ConfirmFactSlot, ConfirmOptionSlot, ConfirmSlots } from './model';
import { cardTone } from './model';
import { BodyText } from './BodyText';
import { visionPackageStatus } from '@/data/service';
import type { PackageStatusView } from '@/data/generated/PackageStatusView';
import { cn } from '@/lib/utils';

function FactRows({ facts }: { facts: ConfirmFactSlot[] }) {
  if (facts.length === 0) return null;
  return (
    <ul className="mt-1 space-y-0.5" data-kind="confirm-facts">
      {facts.map((fact, index) => (
        <li
          key={fact.name + '-' + String(index)}
          data-kind="confirm-fact"
          className="flex min-w-0 flex-wrap items-start gap-x-2 gap-y-0 text-1 leading-4"
        >
          <span data-kind="confirm-fact-name" className="min-w-0 break-words text-ink-3">
            {fact.name}
          </span>
          <span
            data-kind="confirm-fact-value"
            className="min-w-0 grow basis-40 break-words text-ink-2"
          >
            {fact.value}
          </span>
        </li>
      ))}
    </ul>
  );
}

function OptionRow({
  option,
  selected,
  onSelect,
}: {
  option: ConfirmOptionSlot;
  selected: boolean;
  onSelect: () => void;
}) {
  return (
    <div
      role="radio"
      aria-checked={selected}
      tabIndex={0}
      data-action="card-option"
      data-option-id={option.id}
      onClick={onSelect}
      onKeyDown={(event) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        onSelect();
      }}
      className={cn(
        'flex w-full cursor-pointer items-start gap-2.5 rounded-btn border px-2.5 py-2 text-left transition-colors',
        selected ? 'border-ink-3/70 bg-hover' : 'border-line hover:bg-hover',
      )}
    >
      <span
        className={cn(
          'mt-[3px] grid size-3.5 shrink-0 place-items-center rounded-full border',
          selected ? 'border-ink bg-ink text-content' : 'border-line-2',
        )}
      >
        {selected ? <i className="size-1.5 rounded-full bg-content" /> : null}
      </span>
      <span className="min-w-0 flex-1">
        <span data-kind="confirm-option-label" className="block text-3 leading-5 text-ink">
          {option.label}
        </span>
        {option.description ? (
          <BodyText slot={option.description} className="text-2 leading-5 text-ink-3" />
        ) : null}
        <FactRows facts={option.facts} />
      </span>
    </div>
  );
}

function PendingCard({ envelope, slots, host }: CardViewProps<ConfirmSlots>) {
  // 单选：只有一个选项时它就是选中的那个，用户只需要确认或暂不。
  const [selected, setSelected] = useState<string | null>(() =>
    slots.options.length === 1 ? (slots.options[0]?.id ?? null) : null,
  );
  // 点了以后先置灰，等 card/decision 回执把它换成回执卡；请求失败就恢复，能再点。
  const [submitting, setSubmitting] = useState(false);
  // 安装包：确认后轮询同一份 package-status，在卡上显示进度；不在卡片里另算一套。
  const [install, setInstall] = useState<PackageStatusView | null>(null);
  const selectedOption = slots.options.find((option) => option.id === selected);
  const installId = selectedOption?.details?.id === 'pp-ocrv6-small' ? 'pp-ocrv6-small' : null;
  useEffect(() => {
    if (!submitting || !installId) return;
    let alive = true;
    const tick = async () => {
      try {
        const response = await visionPackageStatus();
        if (alive) setInstall(response.packages.find((item) => item.id === installId) ?? null);
      } catch {
        // 读不到就保持「处理中」，不挡动作本身。
      }
    };
    void tick();
    const timer = window.setInterval(() => void tick(), 500);
    return () => {
      alive = false;
      window.clearInterval(timer);
    };
  }, [submitting, installId]);
  const submit = (action: (() => Promise<void> | void) | undefined) => {
    if (submitting || !action) return;
    setSubmitting(true);
    void Promise.resolve(action()).catch(() => setSubmitting(false));
  };
  const tone = cardTone(envelope.role, envelope.state);
  return (
    <div
      className={cn('mt-2 rounded-card border p-3', tone.border, tone.background)}
      data-kind="confirm-card"
      data-card-id={envelope.id}
      data-card-type={envelope.type}
      data-role={envelope.role}
      data-state={envelope.state}
    >
      <div className={cn('flex items-center gap-1.5 text-2', tone.text)}>
        <CircleHelp className="size-3.5" />
        <span>Kind 提议，你点了才做</span>
        <span className="ml-auto text-1 text-ink-3">不点就什么都不做</span>
      </div>
      {slots.title ? <div className="mt-3 text-3 leading-5 text-ink">{slots.title}</div> : null}
      <BodyText slot={slots.brief} className="mt-1 text-2 leading-5 text-ink-2" />
      <div className="mt-2 space-y-1" role="radiogroup">
        {slots.options.map((option) => (
          <OptionRow
            key={option.id}
            option={option}
            selected={selected === option.id}
            onSelect={() => setSelected(option.id)}
          />
        ))}
      </div>
      {submitting && installId ? (
        <div className="mt-2 rounded-btn bg-content px-2.5 py-2 text-1 leading-4 text-ink-2" data-kind="install-progress">
          {install?.state === 'downloading'
            ? '正在下载 ' + Math.round((install.doneBytes / Math.max(1, install.totalBytes)) * 100) + '%（' + install.doneBytes + ' / ' + install.totalBytes + ' 字节）'
            : install?.state === 'verifying'
              ? '下载完了，正在核对三个文件的 sha256…'
              : install?.state === 'installed'
                ? '装好了；回执会写三个文件 sha256 都对上'
                : '正在开始下载…'}
        </div>
      ) : null}
      <div className="mt-3 flex items-center gap-2">
        <span className="text-1 text-ink-3">{selected ? '选好了' : '先选一项'}</span>
        <button
          type="button"
          data-action="card-dismiss"
          disabled={submitting}
          onClick={() => submit(host.dismissCard)}
          className="ml-auto rounded-btn px-2.5 py-1 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink disabled:cursor-not-allowed disabled:opacity-60"
        >
          暂不
        </button>
        <button
          type="button"
          data-action="card-confirm"
          disabled={!selected || submitting}
          onClick={() => {
            if (selected) submit(() => host.confirmCard?.(selected));
          }}
          className={cn(
            'rounded-btn px-3 py-1 text-2 transition-opacity',
            selected && !submitting
              ? 'bg-ink text-content hover:opacity-90'
              : 'cursor-not-allowed bg-hover text-ink-3',
          )}
        >
          {submitting ? '处理中…' : '确认'}
        </button>
      </div>
    </div>
  );
}

function ReceiptCard({ envelope, slots }: CardViewProps<ConfirmSlots>) {
  const tone = cardTone(envelope.role, envelope.state);
  const failed = envelope.state === 'failed';
  return (
    <div
      className={cn('mt-2 border-l pl-3 text-2 leading-5', tone.border)}
      data-kind="confirm-card"
      data-card-id={envelope.id}
      data-card-type={envelope.type}
      data-role={envelope.role}
      data-state={envelope.state}
      data-receipt={envelope.receipt?.outcome ?? ''}
    >
      <div className={cn('flex items-center gap-1.5', tone.text)} data-kind="confirm-receipt">
        {failed ? (
          <TriangleAlert className="size-3.5" />
        ) : envelope.receipt?.outcome === 'success' ? (
          <CircleCheck className="size-3.5" />
        ) : (
          <Check className="size-3.5" />
        )}
        {envelope.receipt?.summary}
      </div>
      {slots.title ? <div className="mt-1 text-1 text-ink-3">{slots.title}</div> : null}
    </div>
  );
}

/** 确认卡：没点时是一张带选项的卡；点过、被替换、失败都收成回执。 */
export function ConfirmCardView(props: CardViewProps<ConfirmSlots>) {
  if (props.envelope.state === 'pending') return <PendingCard {...props} />;
  return <ReceiptCard {...props} />;
}
