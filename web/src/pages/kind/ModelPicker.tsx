/**
 * 模型和思考强度（docs 10 篇 §10.2：这里只选，不加不改；加连接、改连接去设置）。
 *
 * 照原型 app-v14 1f0c920：
 * - 放在输入框里、发送键旁边：按钮上是「模型 · 思考强度」；
 * - 上面一段选思考强度：列的是当前模型自己的档、厂商自己的叫法，从弱到强；
 * - 下面列已保存的连接和它们的模型；没存 key 的灰掉，说原因（列表拉不到不影响聊天）；
 * - 选了从下一轮开始用；正在跑的这一轮不换。模型只在用户自己选的时候换，出错也不自动换；
 * - 最下面一行去「设置 › 模型与连接」。
 *
 * 屏蔽（D67）：已屏蔽的模型照样列出、灰掉、标「已屏蔽」、选不了；当前模型被屏蔽时按钮上也标。
 */

import { useEffect } from 'react';
import { toast } from 'sonner';
import { Check, ChevronDown } from 'lucide-react';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from '@/components/ui/dropdown-menu';
import { selectSessionModel, ServiceHttpError } from '@/data/service';
import {
  modelBlocked,
  modelChoices,
  useModelSettingsLive,
  useModelSettingsStore,
} from '@/data/modelSettingsFacts';
import { go } from '@/app/navigate';
import { useKindStore } from './kindStore';
import { effortName } from './effortName';

export { effortName } from './effortName';

/** 强度图标（照 Magpie effortIcon）：四格由矮到高，亮到这一档在这个模型里排第几。 */
export function EffortIcon({ effort, levels, className }: { effort?: string; levels: string[]; className?: string }) {
  const index = effort ? levels.indexOf(effort) : -1;
  const lit = levels.length > 1 && index >= 0 ? Math.round(((index + 1) / levels.length) * 4) : 0;
  return (
    <svg viewBox="0 0 16 16" className={className ?? 'size-3.5'} aria-hidden>
      {[4, 7, 10, 13].map((height, bar) => (
        <rect
          key={height}
          x={1.25 + bar * 3.6}
          y={14.5 - height}
          width={2.6}
          height={height}
          rx={1}
          fill="currentColor"
          opacity={bar < lit ? 1 : 0.28}
        />
      ))}
    </svg>
  );
}

export function ModelPicker() {
  const model = useKindStore((state) => state.model);
  const wantedEffort = useKindStore((state) => state.wantedEffort);
  const open = useKindStore((state) => state.pickerOpen);
  const setPickerOpen = useKindStore((state) => state.setPickerOpen);
  const setEffort = useKindStore((state) => state.setEffort);
  const hydrateModel = useKindStore((state) => state.hydrateModel);
  const applySelection = useKindStore((state) => state.applySelection);
  // 设置事实只有一份：和设置页、角色选择器共用同一份读面和订阅。
  const view = useModelSettingsStore((state) => state.view);
  const loadError = useModelSettingsStore((state) => state.error);
  const refresh = useModelSettingsStore((state) => state.refresh);
  useModelSettingsLive();
  // 打开时重读设置：点触发器打开和失败块的「换模型」程序化打开都要走到这里。
  useEffect(() => {
    if (!open) return;
    void refresh();
    // 模型目录字段（档位/价格/窗口）还没到就补一次；不阻塞页面加载。
    const current = useKindStore.getState().model;
    if (!current.efforts?.length) {
      void hydrateModel({
        connectionId: current.connectionId,
        modelId: current.modelId,
        label: current.label,
        effort: current.effort,
      });
    }
  }, [open, hydrateModel, refresh]);
  // 用 store 的最新值（闭包里的 wantedEffort 可能还是上一次渲染的旧值）。
  const getWantedEffort = () => {
    const state = useKindStore.getState();
    return state.wantedEffort ?? state.model.effortActual ?? state.model.effort;
  };
  const choices = view ? modelChoices(view) : [];
  const currentChoice = choices
    .find((choice) => choice.connection.id === model.connectionId)
    ?.rows.find((row) => row.model === model.modelId);
  // 按钮上的名字走读面的解析名（和状态初始化时一样）；菜单行用连接行自己的显示名。
  const currentEntry = view?.resolvedModels?.find(
    (entry) => entry.connection === model.connectionId && entry.model === model.modelId,
  );
  const nowLabel = currentEntry?.resolution.name.value ?? model.label;
  // 用户改的档在设置行里；没改过时沿用当前模型的目录档。
  const nowEfforts = currentChoice?.efforts.length ? currentChoice.efforts : model.efforts ?? [];
  const nowMasked = view ? modelBlocked(view, model.connectionId, model.modelId) : false;
  // 目标模型没有用户要的档时，按钮显示服务给的实际档，并标「按实际档」。
  const effortFallback = Boolean(
    wantedEffort && model.effortActual && wantedEffort !== model.effortActual,
  );

  return (
    <DropdownMenu
      open={open}
      onOpenChange={(next) => setPickerOpen(next)}
    >
      <DropdownMenuTrigger asChild>
        <button
          type="button"
          className="flex h-7 max-w-[240px] items-center gap-1.5 rounded-btn px-2 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink data-[state=open]:bg-hover"
          data-kind="model-picker"
          title={nowMasked ? '当前模型在设置里屏蔽了；换一个模型，或者去设置解除' : undefined}
        >
          <span className={nowMasked ? 'truncate text-ink-3 line-through' : 'truncate'}>{nowLabel}</span>
          {nowMasked ? (
            <span className="shrink-0 text-1 text-fail" data-kind="model-masked">已屏蔽</span>
          ) : null}
          {model.effortActual ?? model.effort ? (
            <span className="flex shrink-0 items-center gap-1 text-ink-3" data-kind="effort-now">
              <span className="opacity-60">·</span>
              <EffortIcon effort={model.effortActual ?? model.effort} levels={nowEfforts} />
              {effortName(model.effortActual ?? model.effort ?? '')}
              {effortFallback ? (
                <span
                  data-kind="effort-fallback"
                  className="shrink-0 rounded bg-hover px-1 text-1 text-ink-3"
                  title={'目标模型没有「' + effortName(wantedEffort ?? '') + '」，按实际档'}
                >
                  按实际档
                </span>
              ) : null}
            </span>
          ) : null}
          <ChevronDown className="size-3 shrink-0 opacity-60" />
        </button>
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" side="top" className="w-72">
        <DropdownMenuLabel className="text-1 font-normal text-ink-3">思考强度</DropdownMenuLabel>
        {nowEfforts.length ? (
          <div className="flex gap-1 px-2 pb-1.5" data-kind="effort">
            {nowEfforts.map((effort) => {
              const on = (model.effortActual ?? model.effort) === effort;
              return (
                <button
                  key={effort}
                  type="button"
                  onClick={() => !on && void setEffort(effort)}
                  className={
                    'h-7 flex-1 rounded-btn text-2 transition-colors ' +
                    (on ? 'bg-ink text-content' : 'text-ink-2 hover:bg-hover hover:text-ink')
                  }
                  title={effortName(effort)}
                >
                  {effort}
                </button>
              );
            })}
          </div>
        ) : (
          <div className="px-2 pb-1.5 text-2 text-ink-3" data-kind="effort">
            {model.thinks === false ? '这个模型不思考' : '这个模型不能调思考强度'}
          </div>
        )}
        <p className="px-2 pb-1 text-1 leading-4 text-ink-3">
          从下一轮开始用；正在跑的这一轮不换。
        </p>
        <DropdownMenuSeparator />
        {!view && loadError ? (
          <div className="px-2 py-1.5 text-2 text-ink-3">读不到模型设置，稍后再试。</div>
        ) : !view ? (
          <div className="px-2 py-1.5 text-2 text-ink-3">正在读取…</div>
        ) : choices.length === 0 ? (
          <div className="px-2 py-1.5 text-2 text-ink-3">还没有接任何模型</div>
        ) : (
          choices.map(({ connection, usable, rows }) => (
            <div key={connection.id}>
              <DropdownMenuLabel className="flex items-center gap-2 text-1 font-normal text-ink-3">
                {connection.name}
                {usable.ok ? null : <span className="ml-auto text-fail">{usable.why}</span>}
              </DropdownMenuLabel>
              {rows.map((row) => {
                const on =
                  model.connectionId === connection.id && model.modelId === row.model;
                return (
                  <DropdownMenuItem
                    key={row.model}
                    data-model={connection.id + ':' + row.model}
                    disabled={!usable.ok || row.blocked}
                    onSelect={() => {
                      if (on) return;
                      void selectSessionModel({
                        connection: connection.id,
                        model: row.model,
                        effortWanted: getWantedEffort(),
                      })
                        .then((selected) =>
                          applySelection({
                            connectionId: selected.connection,
                            modelId: selected.model,
                            label: row.name,
                            effortWanted: selected.effortWanted,
                            effortActual: selected.effortActual,
                          }),
                        )
                        .catch((error: unknown) => {
                          const detail =
                            error instanceof ServiceHttpError ? error.message : '连不上服务，稍后再试';
                          toast.error('换模型没成：' + detail);
                        });
                    }}
                    className="gap-2 text-2"
                  >
                    <span
                      className={
                        row.blocked
                          ? 'min-w-0 flex-1 truncate text-ink-3 line-through'
                          : 'min-w-0 flex-1 truncate'
                      }
                    >
                      {row.name}
                    </span>
                    {row.blocked ? (
                      <span className="shrink-0 text-1 text-fail" title="在设置里屏蔽了；解除屏蔽才能选">
                        已屏蔽
                      </span>
                    ) : null}
                    {row.contextWindow ? (
                      <span className="brand-type text-1 text-ink-3">
                        {Math.round(row.contextWindow / 1000)}k
                      </span>
                    ) : null}
                    {on ? <Check className="size-3.5" /> : <span className="size-3.5" />}
                  </DropdownMenuItem>
                );
              })}
            </div>
          ))
        )}
        <DropdownMenuSeparator />
        <DropdownMenuItem onSelect={() => go('settings:model')} className="text-2 text-ink-2">
          添加或修改连接 ›
        </DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
