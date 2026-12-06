/**
 * 设置 › 模型 › 后台用的模型：压缩、做梦各是跟着谁还是指定一个。
 *
 * 压缩缺省跟着这段对话（同一模型/档，能用对话缓存）；做梦缺省跟着 Kind。
 * 改了当场存，下一次压缩/做梦就用上；在跑的那一轮照开始时的设置跑完。
 * 读面只认 model-settings 的 backgroundModels 和记忆页的 runs[]，页面不自己解析模型。
 */

import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { toast } from 'sonner';
import { go } from '@/app/navigate';
import { cn } from '@/lib/utils';
import { backgroundModelsUpdate, memoryRead } from '@/data/service';
import { useModelSettingsStore } from '@/data/modelSettingsFacts';
import type { ModelSettingsView } from '@/data/keyring';
import type { BackgroundChoiceView } from '@/data/generated/BackgroundChoiceView';
import type { BackgroundChoiceInput } from '@/data/generated/BackgroundChoiceInput';
import type { BackgroundModelsUpdateRequest } from '@/data/generated/BackgroundModelsUpdateRequest';
import type { MemoryDreamRunView, MemoryReadResponse } from '@/data/service';
import {
  backgroundDefaultEffort, backgroundModelOptions, backgroundPickedOption,
} from './backgroundModels';
import type { BackgroundModelOption } from './backgroundModels';

const inputClass =
  'w-full rounded-btn border border-line-2 bg-content px-2.5 py-1.5 text-3 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3 disabled:cursor-not-allowed disabled:opacity-50';

type Use = 'compaction' | 'dream';

/** 做梦记录的 endedAt 是毫秒（记忆页同源）；照本地时间写，不套 seconds 的格式化。 */
function formatRunTime(at: number): string {
  if (!at) return '未知';
  const date = new Date(at);
  if (Number.isNaN(date.getTime())) return '未知';
  const pad = (part: number) => String(part).padStart(2, '0');
  return date.getFullYear() + '-' + pad(date.getMonth() + 1) + '-' + pad(date.getDate()) +
    ' ' + pad(date.getHours()) + ':' + pad(date.getMinutes());
}

function openDreamSettings(): void {
  go('memory');
  window.setTimeout(() => {
    document.getElementById('mem-dream')?.scrollIntoView({ block: 'start', behavior: 'smooth' });
  }, 250);
}

/** 读面只给连接/模型 id；显示名从同一条 resolvedModels 取，旧读面拼不出来就写 id。 */
function modelName(
  options: BackgroundModelOption[],
  connection: string,
  model: string,
): string {
  const option = options.find((item) => item.connection === connection && item.model === model);
  return option ? option.label.replace(/（[^）]*）$/, '') : model + ' · ' + connection;
}

function currentLine(choice: BackgroundChoiceView, options: BackgroundModelOption[]): string {
  const name = modelName(options, choice.currentConnection, choice.currentModel);
  return '现在是 ' + name + (choice.currentEffort ? ' · ' + choice.currentEffort : '');
}

function UseRow({
  use, title, followLabel, followHint, pickedHint, choice, options, busy, onChoose, failure, footer,
}: {
  use: Use;
  title: string;
  followLabel: string;
  followHint: string;
  pickedHint: string;
  choice: BackgroundChoiceView;
  options: BackgroundModelOption[];
  busy: boolean;
  onChoose: (input: BackgroundChoiceInput, say: string) => void;
  failure?: MemoryDreamRunView;
  footer?: React.ReactNode;
}) {
  const follow = choice.mode !== 'model';
  const picked = backgroundPickedOption(options, choice.connection, choice.model);
  const usable = options.filter((option) => !option.reason);
  const efforts = picked?.efforts ?? [];
  const selectedEffort = choice.effort && efforts.includes(choice.effort)
    ? choice.effort
    : backgroundDefaultEffort(picked, choice.currentEffort);

  const pick = (option: BackgroundModelOption, effort?: string) => {
    const nextEffort = effort ?? backgroundDefaultEffort(option, choice.effort ?? choice.currentEffort);
    const label = option.label.replace(/（[^）]*）$/, '');
    onChoose(
      { mode: 'model', connection: option.connection, model: option.model, effort: nextEffort },
      title + '改用 ' + label + (nextEffort ? ' · ' + nextEffort : ''),
    );
  };

  return (
    <div
      className="border-b border-line px-4 py-3 last:border-b-0"
      data-settings={use === 'compaction' ? 'background-compact' : 'background-dream'}
    >
      <div className="flex flex-wrap items-center gap-3">
        <div className="w-[72px] shrink-0 text-3 text-ink">{title}</div>
        <div className="inline-flex rounded-btn border border-line-2 p-0.5" role="radiogroup" aria-label={title + '用哪个模型'}>
          {[true, false].map((nextFollow) => (
            <button
              key={String(nextFollow)}
              type="button"
              role="radio"
              aria-checked={follow === nextFollow}
              disabled={busy || (!nextFollow && usable.length === 0)}
              onClick={() => {
                if (nextFollow) {
                  onChoose({ mode: 'follow' }, title + '改回' + followLabel);
                  return;
                }
                const option = picked && !picked.reason ? picked : usable[0];
                if (option) pick(option);
              }}
              className={cn(
                'rounded-[calc(var(--r-btn)-2px)] px-3 py-0.5 text-2 transition-colors disabled:cursor-not-allowed disabled:opacity-45',
                follow === nextFollow ? 'bg-ink text-content' : 'text-ink-2 hover:text-ink',
              )}
            >
              {nextFollow ? followLabel : '指定一个'}
            </button>
          ))}
        </div>
        {!follow ? (
          <>
            <select
              className={cn(inputClass, 'min-w-0 flex-1 disabled:opacity-60')}
              value={picked?.value ?? ''}
              disabled={busy}
              onChange={(event) => {
                const option = options.find((item) => item.value === event.target.value);
                if (option && !option.reason) pick(option);
              }}
              aria-label={title + '用的模型'}
              data-settings="background-model"
            >
              {picked ? null : <option value="">（原来选的模型不在了）</option>}
              {options.map((option) => (
                <option key={option.value} value={option.value} disabled={Boolean(option.reason)}>
                  {option.label}
                </option>
              ))}
            </select>
            {efforts.length ? (
              <select
                className={cn(inputClass, 'w-auto')}
                value={selectedEffort ?? ''}
                disabled={busy}
                onChange={(event) => {
                  if (!picked) return;
                  pick(picked, event.target.value);
                }}
                aria-label={title + '用的档'}
                data-settings="background-effort"
              >
                {efforts.map((effort) => (
                  <option key={effort} value={effort}>{effort}</option>
                ))}
              </select>
            ) : null}
          </>
        ) : null}
      </div>
      <div className="mt-1.5 pl-[84px] text-1 leading-5 text-ink-3">
        {follow ? followHint : pickedHint}
        {follow ? <span className="ml-2">（{currentLine(choice, options)}）</span> : null}
      </div>
      {!follow && choice.cacheNote ? (
        <div className="mt-1 pl-[84px] text-1 leading-5 text-wait" data-settings="background-cache-note">
          {choice.cacheNote}：整段对话要重新发给这个模型，按没有缓存的价算。
        </div>
      ) : null}
      {!follow && (failure || choice.problem) ? (
        <div className="mt-1 pl-[84px] text-1 leading-5 text-[var(--fail)]" data-settings="background-problem">
          {failure ? (
            <>
              上次{title}没跑成（{formatRunTime(failure.endedAt)}）：
              <span className="brand-type"> {failure.error}</span>
              {' '}· 模型 {failure.model}。不会换别的模型顶上；换一个，或者改回「{followLabel}」。
            </>
          ) : (
            <>现在用不了：{choice.problem}。不会换别的模型顶上；换一个，或者改回「{followLabel}」。</>
          )}
        </div>
      ) : null}
      {footer}
    </div>
  );
}

export function BackgroundModelsSection({ view, onChanged }: {
  view: ModelSettingsView;
  onChanged: () => void;
}) {
  const beginWrite = useModelSettingsStore((state) => state.beginWrite);
  // 正式读读不到时共享事实不能当新底稿：控件先别放开，等下一次同步成功。
  const loadError = useModelSettingsStore((state) => state.error);
  const [memory, setMemory] = useState<MemoryReadResponse | null>(null);
  // 两个用途各记各的进行中：一个回包或 finally 不能清掉另一个。
  const [busy, setBusy] = useState<Record<Use, boolean>>({ compaction: false, dream: false });
  const busyRef = useRef<Record<Use, boolean>>({ compaction: false, dream: false });
  const loadMemory = useCallback(async () => {
    try {
      setMemory(await memoryRead());
    } catch {
      // 记忆读不到不挡后台设置：失败行和链接的「开/关」只是少一块。
      setMemory(null);
    }
  }, []);
  useEffect(() => {
    void loadMemory();
  }, [loadMemory]);

  const options = useMemo(() => backgroundModelOptions(view), [view]);
  const runs = memory?.dream.runs ?? [];
  // 失败行只看最新一次（runs[0]）：最新一次成功就不提更早的失败。
  const latest = runs[0];
  const failure: MemoryDreamRunView | undefined =
    latest?.outcome === 'failed' && latest.error ? latest : undefined;

  const choose = async (use: Use, input: BackgroundChoiceInput, say: string) => {
    if (busyRef.current[use]) return;
    // 同范围即刻锁定；另一个用途有自己的正式底稿，可以交叉开始。
    const attempt = beginWrite(use);
    if (!attempt) return;
    busyRef.current[use] = true;
    setBusy((current) => ({ ...current, [use]: true }));
    try {
      const request: BackgroundModelsUpdateRequest = { [use]: input };
      // 写回执不并进共享事实：它和别处的写入没有共同排序，拿它判新旧会反盖。
      // 等一份写后正式读真正应用再放开控件；读不到就不放，下一笔也不会拿旧底稿写。
      await backgroundModelsUpdate(request);
      const settled = await attempt.finish();
      if (!settled) {
        toast.error('这笔保存已经写进去了，但没读到最新设置；先别接着改，等设置同步或刷新页面。');
        return;
      }
      toast(say, { description: use === 'compaction' ? '下一次压缩就用上' : '下一次做梦就用上' });
      onChanged();
      void loadMemory();
    } catch (error) {
      toast.error((error as Error).message);
      // 写失败也可能已经在服务端落地（例如回包丢了）：同样等一份正式读再放开。
      const settled = await attempt.finish();
      if (!settled) {
        toast.error('写没确认成功，也没读到最新设置：先别接着改，等同步好或刷新页面。');
      }
    } finally {
      busyRef.current[use] = false;
      setBusy((current) => ({ ...current, [use]: false }));
    }
  };

  if (!view.backgroundModels) {
    return (
      <section className="mt-10 scroll-mt-6" data-settings="background-models">
        <h2 className="text-3 font-medium text-ink">后台用的模型</h2>
        <div className="mt-2 rounded-card border border-line px-4 py-3 text-2 text-ink-3" data-settings="background-empty">
          这一轮还没有后台用的模型读面（压缩、做梦用谁）。等下一轮读到了再显示，页面不自己猜。
        </div>
      </section>
    );
  }

  const dreamFooter = (
    <div className="mt-1.5 pl-[84px] text-1 leading-5 text-ink-3" data-settings="dream-settings">
      {memory
        ? '做梦' + (memory.dream.enabled ? '开着，每 ' + memory.dream.intervalHours + ' 小时一次' : '关着') + '；开关和多久做一次在 '
        : '做梦的开关和多久做一次在 '}
      <button
        type="button"
        className="text-ink-2 underline decoration-line-2 underline-offset-2 hover:text-ink"
        onClick={openDreamSettings}
        data-settings="dream-link"
      >
        记忆 › 做梦
      </button>
      {' '}里设。
    </div>
  );

  return (
    <section className="mt-10 scroll-mt-6" data-settings="background-models">
      <h2 className="text-3 font-medium text-ink">后台用的模型</h2>
      <p className="mt-1 text-2 leading-5 text-ink-2">
        压缩对话、做梦不在对话里选模型，在这里定。花的钱算进触发它的那段对话、任务或项目；做梦单独记一类，监控 › 消耗 里看得到。
      </p>
      <div className="mt-3 rounded-card border border-line">
        <UseRow
          use="compaction"
          title="压缩对话"
          followLabel="跟着对话"
          followHint="用这段对话自己的模型和档来压缩，能用上对话缓存。"
          pickedHint="指定的模型用不上这段对话的缓存。"
          choice={view.backgroundModels.compaction}
          options={options}
          busy={busy.compaction || loadError !== null}
          onChoose={(input, say) => void choose('compaction', input, say)}
        />
        <UseRow
          use="dream"
          title="做梦"
          followLabel="跟着 Kind 对话"
          followHint="用 Kind 现在选的模型和档。"
          pickedHint="做梦整理笔记时用这个模型。"
          choice={view.backgroundModels.dream}
          options={options}
          busy={busy.dream || loadError !== null}
          onChoose={(input, say) => void choose('dream', input, say)}
          failure={failure}
          footer={dreamFooter}
        />
      </div>
      {loadError ? (
        <p className="mt-1.5 text-1 leading-4 text-wait" data-settings="background-stale">
          读不到最新设置：先别接着改，等它同步好或刷新页面。
        </p>
      ) : null}
      {options.some((option) => option.reason) ? (
        <p className="mt-1.5 text-1 leading-4 text-ink-3" data-settings="background-disabled">
          下拉里不能选的模型写了原因：{options.filter((option) => option.reason).map((option) => option.label).join('、')}
        </p>
      ) : null}
      <p className="mt-1.5 text-1 leading-4 text-ink-3">
        改了当场存；下一次压缩、下一次做梦就用上。在跑的那一轮照开始时的设置跑完。
      </p>
    </section>
  );
}
