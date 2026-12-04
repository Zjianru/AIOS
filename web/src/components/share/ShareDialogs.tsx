/**
 * 导出、导入（.aios，09 篇 8.1，D138/D139）。流程页、团队页、能力页共用。
 *
 * 导出：选一个或几个，存成一个文件；用到的角色和技能一起带上，key 和能跑的代码不带。
 * 导入：先看预览（带了什么、缺什么、同名的怎么办），确认了才写；格式版本不对整份拒收。
 * 角色导入先落草稿、不进名册，结果里给「入职」；权限没带，写文件/跑命令都关着。
 * 每一项记来源，能按来源整批删；列表上的来源标和「还没连上」由 ImportMark 显示。
 */

import { useEffect, useMemo, useRef, useState } from 'react';
import { create } from 'zustand';
import { AlertTriangle, Check, FileDown, FileUp, Link2Off, Trash2 } from 'lucide-react';
import { toast } from 'sonner';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { cn } from '@/lib/utils';
import { actionAct } from '@/data/service';
import type { ShareBatchView } from '@/data/generated/ShareBatchView';
import type { ShareImportPreviewResponse } from '@/data/generated/ShareImportPreviewResponse';
import type { ShareImportResponse } from '@/data/generated/ShareImportResponse';
import { shareDelete, shareExport, shareImport, shareImportPreview } from '@/data/service';
import { useTeamStore } from '@/pages/team/teamStore';
import { importMissingMessage } from './missingNeed';
import { useShareImportStore } from './shareStore';

export type ShareKind = 'flow' | 'role' | 'skill';

const KIND_NAME: Record<ShareKind, string> = { flow: '流程', role: '角色', skill: '技能' };

export interface ShareNeed {
  what: string;
  how: string;
  usedBy: string;
}

export interface ShareItem {
  id: string;
  kind: ShareKind;
  name: string;
  version: string;
  brings: string[];
  needs: ShareNeed[];
  knowledge: string[];
}

type Choice = 'copy' | 'version';

interface ShareState {
  exporting: { kind: ShareKind; items: ShareItem[] } | null;
  importing: { kind: ShareKind; template?: string } | null;
  openExport: (kind: ShareKind, items: ShareItem[]) => void;
  openImport: (kind: ShareKind, template?: string) => void;
  close: () => void;
}

export const useShareDialogs = create<ShareState>()((set) => ({
  exporting: null,
  importing: null,
  openExport: (kind, items) => set({ exporting: { kind, items }, importing: null }),
  openImport: (kind, template) => set({ importing: { kind, template }, exporting: null }),
  close: () => set({ exporting: null, importing: null }),
}));

const btn =
  'rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover hover:text-ink';
const primary = (on: boolean) =>
  cn(
    'inline-flex items-center gap-1.5 rounded-btn px-3 py-1.5 text-2 transition-opacity',
    on ? 'bg-ink text-content hover:opacity-90' : 'cursor-not-allowed bg-hover text-ink-3',
  );
function ver(version: string): string {
  return /^\d/.test(version) ? 'v' + version : version;
}

function mergeNeeds(needs: ShareNeed[]): ShareNeed[] {
  const out = new Map<string, ShareNeed>();
  for (const need of needs) {
    const prev = out.get(need.what);
    if (!prev) out.set(need.what, { ...need });
    else if (!prev.usedBy.split('、').includes(need.usedBy)) prev.usedBy += '、' + need.usedBy;
  }
  return [...out.values()];
}

function bytesToBase64(bytes: Uint8Array): string {
  let binary = '';
  const chunk = 0x8000;
  for (let index = 0; index < bytes.length; index += chunk) {
    binary += String.fromCharCode(...bytes.subarray(index, index + chunk));
  }
  return btoa(binary);
}

function Block({ title, note, children }: { title: string; note?: string; children: React.ReactNode }) {
  return (
    <div className="mt-3">
      <div className="flex items-baseline gap-2 text-1 text-ink-3">
        <span className="font-medium text-ink-2">{title}</span>
        {note ? <span>{note}</span> : null}
      </div>
      <div className="mt-1">{children}</div>
    </div>
  );
}

/* ───────────── 导出 ───────────── */

function ExportDialog() {
  const exporting = useShareDialogs((state) => state.exporting);
  const close = useShareDialogs((state) => state.close);
  const [picked, setPicked] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const items = useMemo(() => exporting?.items ?? [], [exporting]);

  useEffect(() => {
    if (items.length === 1) setPicked([items[0].id]);
    else setPicked([]);
  }, [items]);

  const chosen = items.filter((item) => picked.includes(item.id));
  const brings = [...new Set(chosen.flatMap((item) => item.brings))].filter(
    (name) => !chosen.some((item) => KIND_NAME[item.kind] + ' · ' + item.name === name),
  );
  const needs = mergeNeeds(chosen.flatMap((item) => item.needs));
  const knowledge = chosen.filter((item) => item.kind === 'role' && item.knowledge.length);

  if (!exporting) return null;
  const kindName = KIND_NAME[exporting.kind];

  const save = async () => {
    if (!chosen.length || busy) return;
    setBusy(true);
    setError(null);
    try {
      const response = await shareExport({
        requestId: 'share-export-' + String(Date.now()),
        items: chosen.map((item) => ({ kind: item.kind, id: item.id })),
      });
      toast.success('存好了：' + response.fileName, {
        description: '在 ~/Downloads。文件里没有 key，也没有能跑的代码。',
      });
      setPicked([]);
      close();
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };

  return (
    <Dialog open onOpenChange={(next) => (next ? null : close())}>
      <DialogContent className="max-h-[86vh] max-w-[600px] overflow-y-auto p-5" data-kind="share-export-dialog">
        <DialogTitle className="text-4 font-medium text-ink">导出{kindName}</DialogTitle>
        <DialogDescription className="mt-1 text-2 text-ink-3">
          选一个或几个，存成一个文件。用到的角色和技能一起带上；key 和能跑的代码不带。
        </DialogDescription>

        <Block title={'选' + kindName} note={picked.length ? '已选 ' + picked.length : undefined}>
          <div className="max-h-[220px] overflow-y-auto rounded-card border border-line">
            {items.map((item) => {
              const on = picked.includes(item.id);
              return (
                <label
                  key={item.kind + item.id}
                  data-kind="share-export-item"
                  className="flex cursor-pointer items-center gap-2 border-b border-line px-3 py-1.5 last:border-b-0 hover:bg-hover/60"
                >
                  <input
                    type="checkbox"
                    checked={on}
                    onChange={() =>
                      setPicked(on ? picked.filter((id) => id !== item.id) : [...picked, item.id])
                    }
                    className="accent-[var(--ink)]"
                  />
                  <span className="min-w-0 truncate text-3 text-ink">{item.name}</span>
                  <span className="brand-type shrink-0 text-1 text-ink-3">{ver(item.version)}</span>
                  {item.brings.length ? (
                    <span className="ml-auto shrink-0 text-1 text-ink-3">带上 {item.brings.length} 项</span>
                  ) : null}
                </label>
              );
            })}
            {!items.length ? <div className="px-3 py-4 text-2 text-ink-3">这里没有能导出的项。</div> : null}
          </div>
        </Block>

        {chosen.length ? (
          <>
            <Block title="一起带上" note="你装的、项目专属的；内置的对方本来就有">
              {brings.length ? (
                <div className="flex flex-wrap gap-1.5">
                  {brings.map((name) => (
                    <span key={name} className="rounded-badge border border-line px-1.5 text-2 leading-5 text-ink-2">
                      {name}
                    </span>
                  ))}
                </div>
              ) : (
                <div className="text-2 text-ink-3">不用另带。</div>
              )}
            </Block>

            <Block title="要连什么" note="只写名字，值是空的；对方导入时会看到这一份">
              {needs.length ? (
                <ul className="space-y-0.5">
                  {needs.map((need) => (
                    <li key={need.what} className="flex gap-2 text-2 leading-5">
                      <span className="shrink-0 text-ink">{need.what}</span>
                      <span className="shrink-0 text-ink-3">{need.how}</span>
                      <span className="min-w-0 truncate text-ink-3">用到的：{need.usedBy}</span>
                    </li>
                  ))}
                </ul>
              ) : (
                <div className="text-2 text-ink-3">不用连别的。</div>
              )}
            </Block>

            {knowledge.length ? (
              <Block title="知识" note="默认不带">
                <ul className="space-y-0.5">
                  {knowledge.map((item) => (
                    <li key={item.id} className="text-2 leading-5 text-ink-2">
                      {item.name}：{item.knowledge.slice(0, 2).join('、')}
                      {item.knowledge.length > 2 ? ' 等 ' + item.knowledge.length + ' 份' : ''}
                      <span className="text-ink-3">（没带）</span>
                    </li>
                  ))}
                </ul>
              </Block>
            ) : null}

            {chosen.some((item) => item.kind === 'role') ? (
              <p className="mt-3 text-1 text-ink-3">角色带的是档案，不带权限：对方导入后写文件、跑命令都关着，要用自己开。</p>
            ) : null}
          </>
        ) : null}

        {error ? <p className="mt-2 text-2 text-fail">{error}</p> : null}
        <div className="mt-5 flex justify-end gap-2">
          <button type="button" onClick={close} className={btn}>
            取消
          </button>
          <button
            type="button"
            disabled={!chosen.length || busy}
            onClick={() => void save()}
            className={primary(chosen.length > 0 && !busy)}
            data-kind="share-export-save"
          >
            <FileDown className="size-3.5" />
            {busy ? '写文件中…' : '存成文件'}
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}

/* ───────────── 导入 ───────────── */

function ImportDialog() {
  const importing = useShareDialogs((state) => state.importing);
  const close = useShareDialogs((state) => state.close);
  const batches = useShareImportStore((state) => state.batches);
  const templates = useShareImportStore((state) => state.templates);
  const refresh = useShareImportStore((state) => state.refresh);
  const fileRef = useRef<HTMLInputElement | null>(null);
  const [source, setSource] = useState<{ fileName: string; data: string } | null>(null);
  const [template, setTemplate] = useState<string | null>(null);
  const [preview, setPreview] = useState<ShareImportPreviewResponse | null>(null);
  const [choices, setChoices] = useState<Record<string, Choice>>({});
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [imported, setImported] = useState<ShareImportResponse | null>(null);
  const [removing, setRemoving] = useState<string | null>(null);

  useEffect(() => {
    if (!importing) return;
    setSource(null);
    setTemplate(importing.template ?? null);
    setPreview(null);
    setChoices({});
    setError(null);
    setImported(null);
    setRemoving(null);
    void refresh();
    if (importing.template) void loadTemplate(importing.template);
    // loadTemplate 只在打开时用一次；它自己读当前模板列表。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [importing]);

  const loadTemplate = async (key: string) => {
    setBusy(true);
    setError(null);
    try {
      const result = await shareImportPreview({ fileName: '', data: '', template: key });
      setPreview(result);
      setSource(null);
      setTemplate(key);
      setChoices({});
      setImported(null);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };

  const pickFile = async (file: File) => {
    setBusy(true);
    setError(null);
    try {
      const buffer = await file.arrayBuffer();
      const data = bytesToBase64(new Uint8Array(buffer));
      const result = await shareImportPreview({ fileName: file.name, data });
      setPreview(result);
      setSource({ fileName: file.name, data });
      setTemplate(null);
      setChoices({});
      setImported(null);
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };

  if (!importing) return null;

  const clash = (preview?.items ?? []).filter((item) => item.conflict);
  const ready = clash.every((item) => choices[item.id]);
  const missing = preview?.needs.filter((need) => !need.have) ?? [];

  const confirm = async () => {
    if (!preview || busy) return;
    if (!ready) {
      setError('同名的那几项还没选：另存一份，还是作为新版本。');
      return;
    }
    setBusy(true);
    setError(null);
    try {
      const response = await shareImport({
        requestId: 'share-import-' + String(Date.now()),
        fileName: source?.fileName ?? '',
        data: source?.data ?? '',
        ...(template ? { template } : {}),
        choices: Object.entries(choices).map(([itemId, mode]) => ({ itemId, mode })),
      });
      setImported(response);
      setPreview(null);
      setSource(null);
      setTemplate(null);
      setChoices({});
      await refresh();
      await useTeamStore.getState().refresh();
      toast.success('导进来了', {
        description: response.summary + '。列表上标着来源；缺的标「还没连上」。',
      });
    } catch (caught) {
      setError(caught instanceof Error ? caught.message : String(caught));
    } finally {
      setBusy(false);
    }
  };

  const onboard = async (localId: string) => {
    try {
      await actionAct('team_onboard_draft', {
        requestId: 'share-onboard-' + localId + '-' + String(Date.now()),
        roleId: localId,
      });
      toast.success('入职了，第 1 版。');
      await refresh();
      await useTeamStore.getState().refresh();
    } catch (caught) {
      toast.error(caught instanceof Error ? caught.message : String(caught));
    }
  };

  const remove = async (batch: ShareBatchView) => {
    try {
      const response = await shareDelete({
        requestId: 'share-delete-' + String(Date.now()),
        batchId: batch.id,
      });
      toast.success(response.summary);
      setRemoving(null);
      await refresh();
      await useTeamStore.getState().refresh();
    } catch (caught) {
      toast.error(caught instanceof Error ? caught.message : String(caught));
    }
  };

  return (
    <Dialog open onOpenChange={(next) => (next ? null : close())}>
      <DialogContent className="max-h-[86vh] max-w-[620px] overflow-y-auto p-5" data-kind="share-import-dialog">
        <DialogTitle className="text-4 font-medium text-ink">导入</DialogTitle>
        <DialogDescription className="mt-1 text-2 text-ink-3">
          选一个别人发来的、或者你从别的项目导出的文件。先看预览，确认了才写进来。
        </DialogDescription>

        <input
          ref={fileRef}
          type="file"
          accept=".aios,application/zip"
          className="hidden"
          data-kind="share-import-file"
          onChange={(event) => {
            const file = event.target.files?.[0];
            if (file) void pickFile(file);
            event.currentTarget.value = '';
          }}
        />
        <div className="mt-3 flex gap-2">
          <button
            type="button"
            data-kind="share-import-pick"
            onClick={() => fileRef.current?.click()}
            className="flex flex-1 items-center justify-center gap-1.5 rounded-card border border-dashed border-line-2 px-3 py-3 text-2 text-ink-2 hover:bg-hover/60 hover:text-ink"
          >
            <FileUp className="size-4" />
            选文件（.aios）
          </button>
        </div>

        {templates.length ? (
          <Block title="从模板" note="内置模板随产品带；走同一份预览，带的角色要你入职">
            <div className="flex flex-wrap gap-1.5">
              {templates.map((item) => (
                <button
                  key={item.key}
                  type="button"
                  data-kind={'share-template-' + item.key}
                  onClick={() => void loadTemplate(item.key)}
                  className="rounded-btn border border-line-2 px-2 py-1 text-2 text-ink-2 hover:bg-hover hover:text-ink"
                  title={item.description}
                >
                  {item.title}
                </button>
              ))}
            </div>
          </Block>
        ) : null}

        {error ? <p className="mt-2 text-2 text-fail">{error}</p> : null}

        {preview?.rejected ? (
          <div
            className="mt-3 flex gap-2 rounded-card border border-line bg-pane/40 px-3 py-2.5 text-2 leading-5 text-ink-2"
            data-kind="share-import-reject"
          >
            <AlertTriangle className="mt-0.5 size-4 shrink-0 text-ink-3" />
            <div>
              {preview.rejected.reason}
              <div className="text-ink-3">整个文件没收，什么都没写进来。</div>
            </div>
          </div>
        ) : null}

        {preview && !preview.rejected ? (
          <>
            <div className="mt-3 text-2 text-ink-2">
              <span className="text-ink">{preview.fileName}</span>
              <span className="text-ink-3">
                {' '}
                · 来自 {preview.fromName || '对方'} · 格式 {preview.formatVersion}
                {preview.template ? ' · 内置模板' : ''}
              </span>
            </div>

            <Block title="带了什么" note={preview.items.length + ' 项'}>
              <ul className="divide-y divide-line rounded-card border border-line">
                {preview.items.map((item) => (
                  <li key={item.kind + item.id} className="px-3 py-1.5" data-kind="share-preview-item">
                    <div className="flex items-center gap-2 text-2">
                      <span className="w-8 shrink-0 text-1 text-ink-3">{KIND_NAME[item.kind as ShareKind]}</span>
                      <span className="text-ink">{item.name}</span>
                      <span className="brand-type text-1 text-ink-3">{ver(item.version)}</span>
                      {item.conflict ? (
                        <span className="ml-auto inline-flex shrink-0 overflow-hidden rounded-btn border border-line-2 text-1" role="radiogroup">
                          {(['copy', 'version'] as Choice[]).map((choice) => (
                            <button
                              key={choice}
                              type="button"
                              role="radio"
                              aria-checked={choices[item.id] === choice}
                              data-kind={'share-choice-' + choice}
                              onClick={() => setChoices({ ...choices, [item.id]: choice })}
                              className={cn(
                                'px-2 py-0.5',
                                choices[item.id] === choice ? 'bg-ink text-content' : 'text-ink-2 hover:bg-hover',
                              )}
                            >
                              {choice === 'copy' ? '另存一份' : '作为新版本'}
                            </button>
                          ))}
                        </span>
                      ) : (
                        <span className="ml-auto shrink-0 text-1 text-ink-3">新的</span>
                      )}
                    </div>
                    {item.conflict ? (
                      <div className="mt-0.5 pl-10 text-1 text-ink-3">
                        你这里有同名的（{ver(item.conflict.version)}）。
                        {choices[item.id] === 'version'
                          ? '作为它的新版本，旧版留着。'
                          : choices[item.id] === 'copy'
                            ? '另存一份，你的不动。'
                            : '选一个：不会悄悄覆盖你的。'}
                      </div>
                    ) : null}
                    {item.kind === 'role' ? (
                      <div className="mt-0.5 pl-10 text-1 text-ink-3">
                        权限没带，自己开（写文件、跑命令都关着）。
                        {item.knowledge.length ? ' 知识：' + item.knowledge.slice(0, 2).join('、') + '（没带）' : ''}
                      </div>
                    ) : null}
                    {item.needs.map((need) => (
                      <div key={need.what} className="mt-0.5 pl-10 text-1 text-ink-3">
                        {need.what} · {need.how}
                      </div>
                    ))}
                  </li>
                ))}
              </ul>
            </Block>

            <Block title="要连什么" note={missing.length ? missing.length + ' 样你这里还没有' : '你这里都有'}>
              {preview.needs.length ? (
                <ul className="space-y-0.5">
                  {preview.needs.map((need) => (
                    <li key={need.what} className="flex items-center gap-2 text-2 leading-5">
                      {need.have ? (
                        <Check className="size-3.5 shrink-0 text-done" />
                      ) : (
                        <Link2Off className="size-3.5 shrink-0 text-wait" />
                      )}
                      <span className="shrink-0 text-ink">{need.what}</span>
                      <span className={cn('shrink-0', need.have ? 'text-ink-3' : 'text-wait')}>
                        {need.have ? '有了' : '还没连上 · ' + need.how}
                      </span>
                      <span className="min-w-0 truncate text-ink-3">用到的：{need.usedBy}</span>
                    </li>
                  ))}
                </ul>
              ) : (
                <div className="text-2 text-ink-3">不用连别的。</div>
              )}
              {missing.length ? (
                <div className="mt-1 text-1 text-ink-3">
                  缺的照样导进来，标「还没连上」；用到它的那几步先跑不了，别的照常。
                </div>
              ) : null}
            </Block>

            <div className="mt-3 text-1 text-ink-3">导进来的每一项都记着：来自 {preview.fromName || '对方'}、这个文件、今天。</div>

            <div className="mt-5 flex items-center gap-2">
              <button
                type="button"
                onClick={() => {
                  setPreview(null);
                  setSource(null);
                  setTemplate(null);
                  setChoices({});
                }}
                className="rounded-btn px-2 py-1.5 text-2 text-ink-3 hover:bg-hover hover:text-ink"
              >
                ← 换一个文件
              </button>
              <button type="button" onClick={close} className={cn(btn, 'ml-auto')}>
                取消
              </button>
              <button
                type="button"
                disabled={!ready || busy}
                onClick={() => void confirm()}
                className={primary(ready && !busy)}
                data-kind="share-import-confirm"
                title={ready ? undefined : '同名的几项还没选怎么办'}
              >
                {busy ? '正在写…' : '导入 ' + preview.items.length + ' 项'}
              </button>
            </div>
          </>
        ) : null}

        {imported ? (
          <div className="mt-4 rounded-card border border-line bg-pane/40 p-3" data-kind="share-import-result">
            <div className="text-2 text-ink">{imported.summary}</div>
            <ul className="mt-1 divide-y divide-line">
              {imported.items.map((item) => (
                <li key={item.kind + item.localId} className="flex items-center gap-2 py-1.5 text-2">
                  <span className="w-8 shrink-0 text-1 text-ink-3">{KIND_NAME[item.kind as ShareKind]}</span>
                  <span className="text-ink">{item.name}</span>
                  {item.kind === 'role' && item.mode === 'created' ? (
                    <button
                      type="button"
                      data-kind="share-onboard"
                      onClick={() => void onboard(item.localId)}
                      className="ml-auto rounded-btn border border-line-2 px-2 py-0.5 text-1 text-ink-2 hover:bg-hover hover:text-ink"
                    >
                      入职
                    </button>
                  ) : null}
                  {item.needs.some((need) => !need.have) ? (
                    <span className="text-1 text-wait">还没连上</span>
                  ) : null}
                </li>
              ))}
            </ul>
          </div>
        ) : null}

        <Block title="导入过的" note="每一项都记着从哪来；不要了能整批删掉">
          {batches.length ? (
            <ul className="divide-y divide-line rounded-card border border-line" data-kind="share-import-history">
              {batches.map((batch) => (
                <li key={batch.id} className="px-3 py-2">
                  <div className="flex items-center gap-2 text-2">
                    <span className="text-ink">{batch.file}</span>
                    <span className="text-ink-3">
                      来自 {batch.fromName || '对方'} · {batch.items.length} 项
                    </span>
                    <button
                      type="button"
                      data-kind="share-delete-batch"
                      onClick={() => setRemoving(removing === batch.id ? null : batch.id)}
                      className="ml-auto inline-flex items-center gap-1 rounded-btn px-1.5 py-0.5 text-1 text-ink-3 hover:bg-hover hover:text-ink"
                    >
                      <Trash2 className="size-3" />
                      删掉这批
                    </button>
                  </div>
                  <div className="mt-1 flex flex-wrap gap-x-3 gap-y-0.5 text-1 text-ink-3">
                    {batch.items.map((item) => (
                      <span key={item.kind + item.localId}>
                        {KIND_NAME[item.kind as ShareKind]} · {item.name}
                        {item.mode === 'new-version' ? '（新版本）' : ''}
                        {item.roleStatus === 'probation' ? '（待入职）' : ''}
                        {item.needs.some((need) => !need.have) ? ' · 还没连上' : ''}
                      </span>
                    ))}
                  </div>
                  {batch.items.some((item) => item.kind === 'role' && item.roleStatus === 'probation') ? (
                    <div className="mt-1 flex flex-wrap gap-1.5">
                      {batch.items
                        .filter((item) => item.kind === 'role' && item.roleStatus === 'probation')
                        .map((item) => (
                          <button
                            key={item.localId}
                            type="button"
                            data-kind="share-onboard"
                            onClick={() => void onboard(item.localId)}
                            className="rounded-btn border border-line-2 px-2 py-0.5 text-1 text-ink-2 hover:bg-hover hover:text-ink"
                          >
                            入职「{item.name}」
                          </button>
                        ))}
                    </div>
                  ) : null}
                  {removing === batch.id ? (
                    <div className="mt-1.5 rounded-btn bg-hover/60 px-2.5 py-2 text-2 text-ink-2">
                      会删掉这 {batch.items.length} 项：{batch.items.map((item) => KIND_NAME[item.kind as ShareKind] + ' · ' + item.name).join('、')}。
                      作为新版本的退回导入前那一版；用到它们的任务、成果和你自己的文件不动。
                      <div className="mt-1.5 flex justify-end gap-2">
                        <button
                          type="button"
                          onClick={() => setRemoving(null)}
                          className="rounded-btn px-2 py-0.5 text-1 text-ink-3 hover:bg-hover"
                        >
                          算了
                        </button>
                        <button
                          type="button"
                          data-kind="share-delete-confirm"
                          onClick={() => void remove(batch)}
                          className="rounded-btn bg-ink px-2 py-0.5 text-1 text-content hover:opacity-90"
                        >
                          删掉
                        </button>
                      </div>
                    </div>
                  ) : null}
                </li>
              ))}
            </ul>
          ) : (
            <div className="text-2 text-ink-3">还没导入过。</div>
          )}
        </Block>
      </DialogContent>
    </Dialog>
  );
}

/* ───────────── 页头按钮和列表来源标 ───────────── */

export function ShareButtons({
  kind,
  items,
  className,
}: {
  kind: ShareKind;
  items: ShareItem[];
  className?: string;
}) {
  const openExport = useShareDialogs((state) => state.openExport);
  const openImport = useShareDialogs((state) => state.openImport);
  const small =
    'inline-flex shrink-0 items-center gap-1 rounded-btn border border-line-2 px-2 py-1 text-2 text-ink-2 hover:bg-hover hover:text-ink';
  return (
    <span className={cn('inline-flex items-center gap-1.5', className)}>
      <button
        type="button"
        onClick={() => openImport(kind)}
        className={small}
        data-kind={'share-import-' + kind}
      >
        <FileUp className="size-3.5" />
        导入
      </button>
      <button
        type="button"
        onClick={() => openExport(kind, items)}
        className={small}
        data-kind={'share-export-' + kind}
      >
        <FileDown className="size-3.5" />
        导出
      </button>
    </span>
  );
}

/** 列表上的来源标和「还没连上」；按导入后本地 id 对，不按名字。 */
export function ImportMark({ kind, id }: { kind: ShareKind; id: string }) {
  const batches = useShareImportStore((state) => state.batches);
  const loaded = useShareImportStore((state) => state.loaded);
  const refresh = useShareImportStore((state) => state.refresh);
  useEffect(() => {
    if (!loaded) void refresh();
  }, [loaded, refresh]);
  const batch = batches.find((entry) =>
    entry.items.some((item) => item.kind === kind && item.localId === id),
  );
  const item = batch?.items.find((entry) => entry.kind === kind && entry.localId === id);
  if (!batch || !item) return null;
  const missing = item.needs.filter((need) => !need.have);
  const openPageKind = () => {
    const group = kind === 'flow' ? 'flow' : kind === 'role' ? 'team' : 'ability';
    const text = importMissingMessage(item.name, batch.fromName, batch.file, missing);
    window.dispatchEvent(
      new CustomEvent('aios:page-kind-send', { detail: { group, text } }),
    );
  };
  return (
    <>
      <span
        className="shrink-0 rounded-badge border border-line px-1 text-1 leading-[16px] text-ink-3"
        title={'来自 ' + (batch.fromName || '对方') + ' 的「' + batch.file + '」'}
        data-kind="import-origin"
      >
        导入 · 来自 {batch.fromName || '对方'}
      </span>
      {missing.length ? (
        <span
          role="button"
          tabIndex={0}
          onClick={(event) => {
            // 来源标常常嵌在整行按钮里：点它只开 Kind，不要顺带打开编辑器。
            event.stopPropagation();
            openPageKind();
          }}
          onKeyDown={(event) => {
            if (event.key !== 'Enter' && event.key !== ' ') return;
            event.preventDefault();
            event.stopPropagation();
            openPageKind();
          }}
          className="inline-flex shrink-0 cursor-pointer items-center gap-1 rounded-badge px-1 text-1 leading-[16px] text-wait hover:bg-hover"
          title={'缺：' + missing.map((need) => need.what).join('、') + '；点一下让 Kind 带着补'}
          data-kind="import-missing"
        >
          <Link2Off className="size-3" />
          还没连上
        </span>
      ) : null}
    </>
  );
}

export function ShareDialogs() {
  return (
    <>
      <ExportDialog />
      <ImportDialog />
    </>
  );
}
