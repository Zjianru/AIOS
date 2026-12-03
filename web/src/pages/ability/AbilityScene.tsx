import { useEffect, useMemo, useState } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { subscribeRootFrames } from '@/data/liveRoot';
import { setPendingDraft } from '@/lib/pendingDraft';
import {
  skillCopyChange,
  skillCopyUndo,
  skillFileRead,
  skillImportFileRead,
  skillImportInstall,
  skillImportRead,
  skillList,
  skillRead,
  skillUpstreamDecide,
} from '@/data/service';
import type { SkillFileReadView } from '@/data/generated/SkillFileReadView';
import type { SkillImportFileView } from '@/data/generated/SkillImportFileView';
import type { SkillImportSkillView } from '@/data/generated/SkillImportSkillView';
import type { SkillImportView } from '@/data/generated/SkillImportView';
import type { SkillCopyView } from '@/data/generated/SkillCopyView';
import type { SkillReadView } from '@/data/generated/SkillReadView';
import type { SkillUseView } from '@/data/generated/SkillUseView';
import type { SkillRowView } from '@/data/generated/SkillRowView';
import { recentUseTimeOf } from '@/lib/numbers';
import { cn } from '@/lib/utils';
import { ImportMark, ShareButtons, ShareDialogs, type ShareItem } from '@/components/share/ShareDialogs';
import { PageKind } from '@/components/kind/PageKind';
import { mountShareLive } from '@/components/share/shareStore';
import { GiveRoleDialog } from './GiveRoleDialog';

type SkillTab = 'overview' | 'files' | 'versions';

const UPSTREAM_CHOICES = [
  ['update_keep', '更新保留改动'],
  ['replace', '替换'],
  ['skip', '这次不更新'],
  ['never', '不再问'],
] as const;

function choiceLabel(choice: string): string {
  return UPSTREAM_CHOICES.find(([value]) => value === choice)?.[1] ?? choice;
}

const TAB_LABEL: Record<SkillTab, string> = {
  overview: '概况',
  files: '文件',
  versions: '版本',
};

function sourceLabel(kind: string): string {
  const labels: Record<string, string> = {
    local: '本地登记',
    github_release: 'GitHub 发布',
    tag: '标签',
    branch: '分支',
    commit: '固定提交',
    bundled: '内置',
    plugin: '插件',
    kind_written: 'Kind 写的',
  };
  return labels[kind] ?? kind;
}

/** 谁在用：heldBy（Kind/默认角色）+ 角色当前版里配着它的；步骤一行「流程 › 那一步」。 */
function holderNamesOf(skill: {
  heldBy?: string | null;
  usedBy: SkillRowView['usedBy'];
}): string[] {
  return [
    ...(skill.heldBy ? [skill.heldBy] : []),
    ...skill.usedBy.roles.map((role) => role.roleName),
  ];
}

function stepText(step: { flowName: string; stepName: string }): string {
  return step.flowName + ' › ' + step.stepName;
}

function stepDetailText(step: { flowName: string; stepName: string }): string {
  return '流程「' + step.flowName + '」› ' + step.stepName;
}

function SkillRow({ skill }: { skill: SkillRowView }) {
  const holders = holderNamesOf(skill);
  return (
    <button
      type="button"
      data-kind="skill-row"
      onClick={() => go('ability:' + skill.id)}
      className="flex w-full items-center gap-3 border-b border-line px-4 py-2.5 text-left transition-colors last:border-b-0 hover:bg-hover"
    >
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="truncate text-3 text-ink">{skill.name}</span>
          <ImportMark kind="skill" id={skill.id} />
          <span className="shrink-0 rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">
            {sourceLabel(skill.sourceKind)}
          </span>
          {skill.copies > 0 ? (
            <span className="shrink-0 rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">
              复制版 {skill.copies}
            </span>
          ) : null}
          {skill.hasUpstream ? (
            <span className="shrink-0 rounded-badge border border-wait px-1 py-[1px] text-1 text-wait">
              有新版
            </span>
          ) : null}
        </div>
        <div className="mt-0.5 truncate text-1 text-ink-3">
          {skill.when || '还没写什么时候用'}
        </div>
      </div>
      <div
        className="hidden w-[200px] shrink-0 text-2 leading-5 md:block"
        data-kind="skill-used-by-row"
      >
        <div className="truncate text-ink-2" title={holders.join('、')}>
          {holders.length ? (
            holders.join('、')
          ) : (
            <span className="text-ink-3">没配给角色</span>
          )}
        </div>
        <div className="truncate text-1 leading-4 text-ink-3">
          {skill.usedBy.steps.length
            ? skill.usedBy.steps.map(stepText).join('、')
            : '不在流程里'}
        </div>
      </div>
      <div className="flex shrink-0 items-center gap-3 text-2 text-ink-3">
        <span>用 {skill.uses}</span>
        <span>打回 {skill.returned}</span>
        <ChevronRight className="size-3.5" />
      </div>
    </button>
  );
}

function AbilityLibrary() {
  const [skills, setSkills] = useState<SkillRowView[] | null>(null);
  const [pendingImport, setPendingImport] = useState<SkillImportView | null>(null);
  // 装完那一下 abilities/changed 会把导入卡重读成 null；成功提示留在页面上，别让卡片把它一起带走。
  const [importNotice, setImportNotice] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);
  const shareItems = useMemo<ShareItem[]>(() =>
    (skills ?? [])
      .filter((skill) => skill.sourceKind !== 'bundled' && skill.sourceKind !== 'plugin')
      .map((skill) => ({
        id: skill.id,
        kind: 'skill' as const,
        name: skill.name,
        version: 'v1',
        brings: [],
        needs: [],
        knowledge: [],
      })),
  [skills]);

  useEffect(() => {
    return subscribeRootFrames((frame) => {
      if (frame.type !== 'event') return;
      // 「谁在用」从角色当前版和流程当前版推：团队/流程一改就重读，页面不自己拼。
      if (
        frame.event.type === 'abilities/changed' ||
        frame.event.type === 'team/changed' ||
        frame.event.type === 'flows/changed'
      ) {
        setReloadKey((value) => value + 1);
      }
    });
  }, []);

  useEffect(() => {
    let alive = true;
    void (async () => {
      const [skillRows, importResponse] = await Promise.all([skillList(), skillImportRead()]);
      if (!alive) return;
      setSkills(skillRows.skills);
      setPendingImport(importResponse.preview ?? null);
    })();
    return () => {
      alive = false;
    };
  }, [reloadKey]);

  return (
    <div className="h-full overflow-y-auto">
      <div className="mx-auto w-full max-w-[1000px] px-10 py-8">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div>
            <h1 className="text-6 font-medium leading-8 text-ink">能力</h1>
            <p className="mt-2 max-w-[620px] text-3 leading-5 text-ink-2">
              技能、工具、连接与组合工具都在这里。技能点开看原件、复制版和文件；要改就跟 Kind 说。
            </p>
          </div>
          <div className="flex items-center gap-2">
            <ShareButtons kind="skill" items={shareItems} />
            <button
              type="button"
              data-action="skill-install"
            onClick={() => {
              setPendingDraft('装技能：');
              go('kind');
            }}
              className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
            >
              装技能（和 Kind 说）
            </button>
          </div>
        </div>

        {pendingImport ? (
          <SkillImportCard
            key={pendingImport.importId}
            preview={pendingImport}
            skillNames={(skills ?? []).map((skill) => skill.name)}
            onDone={(text) => {
              setImportNotice(text);
              setReloadKey((value) => value + 1);
            }}
          />
        ) : null}
        {!pendingImport && importNotice ? (
          <div
            className="mt-3 rounded-card border border-line bg-pane/40 px-4 py-2.5 text-2 text-ink-2"
            data-import-notice="true"
          >
            {importNotice}
          </div>
        ) : null}

        <section className="mt-4" data-skill-group="true">
          <h2 className="flex items-center gap-2 text-3 font-medium text-ink">
            <ChevronRight className="size-3.5 rotate-90 text-ink-3" />
            技能
            <span className="brand-type text-2 font-normal text-ink-3">{skills ? skills.length : 0}</span>
            <span className="ml-1 text-1 font-normal text-ink-3">
              原件和复制版都从同一份读口来；点一条看概况、文件和版本
            </span>
          </h2>
          <div className="mt-2 overflow-hidden rounded-card border border-line bg-pane/40">
            {(skills ?? []).map((skill) => (
              <SkillRow key={skill.id} skill={skill} />
            ))}
            {skills && skills.length === 0 ? <div className="px-4 py-3 text-2 text-ink-3">还没有技能。</div> : null}
          </div>
        </section>

      </div>
      <PageKind page={{ path: 'ability', where: '能力', group: 'ability' }} />
      <ShareDialogs />
    </div>
  );
}


function SkillImportCard({
  preview,
  skillNames,
  onDone,
}: {
  preview: SkillImportView;
  skillNames: string[];
  onDone: (notice: string) => void;
}) {
  const [checked, setChecked] = useState<Record<number, boolean>>({});
  const [choices, setChoices] = useState<Record<number, 'save_as' | 'new_version'>>({});
  const [names, setNames] = useState<Record<number, string>>({});
  const [open, setOpen] = useState<{ skillId: number; path: string } | null>(null);
  const [file, setFile] = useState<SkillImportFileView | null>(null);
  const [fileError, setFileError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  function taken(skill: SkillImportSkillView): boolean {
    const name = skill.draft?.name?.trim();
    return Boolean(name && (skill.nameTaken || skillNames.includes(name)));
  }

  function ready(skill: SkillImportSkillView): boolean {
    return Boolean(skill.draft?.name?.trim() && skill.draft?.when?.trim());
  }

  async function openFile(skillId: number, path: string) {
    setOpen({ skillId, path });
    setFile(null);
    setFileError(null);
    try {
      const response = await skillImportFileRead(preview.importId, skillId, path);
      setFile(response.file);
    } catch (cause) {
      setFileError(cause instanceof Error ? cause.message : String(cause));
    }
  }

  async function install() {
    const selections = preview.skills
      .filter((skill) => checked[skill.skillId] && ready(skill))
      .map((skill) => {
        const same = taken(skill);
        const choice = same ? (choices[skill.skillId] ?? 'save_as') : 'new';
        const name = skill.draft?.name?.trim() ?? '';
        const finalName =
          same && choice === 'save_as' ? (names[skill.skillId] ?? '').trim() || name + '-copy' : undefined;
        return {
          skillId: skill.skillId,
          choice,
          ...(finalName ? { finalName } : {}),
        };
      });
    if (selections.length === 0) {
      setNotice('先勾一个补好名字和什么时候用的技能。');
      return;
    }
    setBusy(true);
    setNotice(null);
    try {
      const response = await skillImportInstall({
        importId: preview.importId,
        selections,
      });
      const text =
        response.installed.map((item) => item.originId + ' v' + item.version).join('、') + ' 装好了。';
      setNotice(text);
      onDone(text);
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="mt-4 rounded-card border border-wait/60 bg-pane/30 p-3" data-kind="skill-import">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="text-3 text-ink">导入预览 · {preview.skills.length} 个候选</div>
        <div className="text-1 text-ink-3">
          {preview.sourceKind}
          {preview.repo ? ' · ' + preview.repo : ''}
          {preview.gitRef ? ' · ' + preview.gitRef : ''}
          {preview.license ? ' · ' + preview.license : ''}
        </div>
      </div>
      <div className="mt-1 text-1 text-ink-3">
        Kind 取到本地包了。勾要装的技能；没补「什么时候用」的不能勾。装的时候整份复制，原件 hash 不变。
      </div>
      <div className="mt-3 space-y-3">
        {preview.skills.map((skill) => {
          const draft = skill.draft;
          const canCheck = ready(skill);
          const same = taken(skill);
          return (
            <div key={skill.skillId} data-import-skill={skill.skillId} className="rounded-card border border-line bg-pane/30 p-3">
              <label className="flex items-start gap-2">
                <input
                  type="checkbox"
                  data-import-check={skill.skillId}
                  checked={Boolean(checked[skill.skillId])}
                  disabled={!canCheck}
                  onChange={(event) =>
                    setChecked((value) => ({ ...value, [skill.skillId]: event.target.checked }))
                  }
                  className="mt-1"
                />
                <span className="min-w-0">
                  <span className="block text-2 text-ink">
                    {draft?.name?.trim() || skill.suggestedName || '还没名字'}
                    <span className="ml-2 text-1 text-ink-3">
                      {skill.entryKind === 'skill_md'
                        ? 'SKILL.md'
                        : '没有 SKILL.md，正文是 ' + skill.entryFile}
                    </span>
                  </span>
                  <span className="mt-1 block text-1 text-ink-2">
                    {draft?.when?.trim() || '还没补什么时候用'}
                  </span>
                  <span className="mt-1 block text-1 text-ink-3">
                    {skill.files.length} 个文件 · 共 {Bytes(skill.totalBytes)}
                  </span>
                  {!canCheck ? (
                    <span className="mt-1 block text-1 text-wait" data-import-when-missing={skill.skillId}>
                      缺名字或什么时候用，不能装。
                    </span>
                  ) : null}
                  {draft?.acts?.length ? (
                    <span className="mt-2 block space-y-1" data-import-acts={skill.skillId}>
                      <span className="block text-1 text-ink-3">它会让 Kind 做什么（装时逐条核原文）</span>
                      {draft.acts.map((act, index) => (
                        <span key={index} className="block text-1 text-ink-2">
                          {act.what} · {act.file}：{act.quote}
                          {act.runs.length > 0 ? ' · 会跑 ' + act.runs.join('、') : ''}
                        </span>
                      ))}
                    </span>
                  ) : null}
                </span>
              </label>
              {same ? (
                <div className="mt-2 rounded-btn border border-line p-2" data-import-same-name={skill.skillId}>
                  <div className="text-1 text-ink-2">
                    已经有同名技能。选一个：
                  </div>
                  <div className="mt-1 flex flex-wrap items-center gap-3 text-2 text-ink-2">
                    <label className="flex items-center gap-1">
                      <input
                        type="radio"
                        name={'skill-import-choice-' + skill.skillId}
                        data-import-choice={'save_as'}
                        checked={(choices[skill.skillId] ?? 'save_as') === 'save_as'}
                        onChange={() =>
                          setChoices((value) => ({ ...value, [skill.skillId]: 'save_as' }))
                        }
                      />
                      另存一份
                    </label>
                    <input
                      type="text"
                      data-import-name={skill.skillId}
                      value={names[skill.skillId] ?? ''}
                      placeholder={draft?.name ? draft.name + '-copy' : '新名字'}
                      onChange={(event) =>
                        setNames((value) => ({ ...value, [skill.skillId]: event.target.value }))
                      }
                      className="rounded-btn border border-line bg-transparent px-2 py-1 text-2 text-ink"
                    />
                    <label className="flex items-center gap-1">
                      <input
                        type="radio"
                        name={'skill-import-choice-' + skill.skillId}
                        data-import-choice={'new_version'}
                        checked={choices[skill.skillId] === 'new_version'}
                        onChange={() =>
                          setChoices((value) => ({ ...value, [skill.skillId]: 'new_version' }))
                        }
                      />
                      作为新版本
                    </label>
                  </div>
                  <div className="mt-1 text-1 text-ink-3">
                    作为新版本会先进「等你决定」；另存一份会在个人份建一份改名复制版。
                  </div>
                </div>
              ) : null}
              <div className="mt-2 space-y-1">
                {skill.files.map((entry) => (
                  <button
                    key={entry.path}
                    type="button"
                    data-import-file={skill.skillId + ':' + entry.path}
                    onClick={() => void openFile(skill.skillId, entry.path)}
                    className="flex w-full items-center justify-between gap-2 rounded-btn border border-line px-2 py-1 text-left text-1 text-ink-2 hover:bg-hover"
                  >
                    <span className="truncate">{entry.path}</span>
                    <span className="shrink-0 text-ink-3">
                      {Bytes(entry.size)}
                      {!entry.previewable ? ' · 不能预览' : ''}
                    </span>
                  </button>
                ))}
              </div>
              {open && open.skillId === skill.skillId ? (
                <div className="mt-2 rounded-btn border border-line bg-pane/30 p-2" data-import-preview={open.path}>
                  <div className="text-1 text-ink-3">{open.path}</div>
                  {fileError ? <div className="mt-1 text-1 text-red-600">{fileError}</div> : null}
                  {file ? (
                    file.text !== undefined && file.text !== null ? (
                      <pre className="mt-1 max-h-[40vh] overflow-auto whitespace-pre-wrap text-1 leading-4 text-ink-2">
                        {file.text}
                      </pre>
                    ) : (
                      <div className="mt-1 text-1 text-ink-2" data-import-file-meta="true">
                        不能预览（{file.binary ? '二进制' : '超过 256KiB'}）；{Bytes(file.size)}
                      </div>
                    )
                  ) : null}
                </div>
              ) : null}
            </div>
          );
        })}
      </div>
      <div className="mt-3 flex flex-wrap items-center gap-2">
        <button
          type="button"
          data-import-install="true"
          disabled={busy}
          onClick={() => void install()}
          className="rounded-btn border border-ink px-3 py-1.5 text-2 text-ink disabled:opacity-40"
        >
          装勾选的技能
        </button>
        {notice ? (
          <span className="text-1 text-ink-2" data-import-notice="true">
            {notice}
          </span>
        ) : null}
      </div>
    </div>
  );
}

function Bytes(size: number): string {
  if (size < 1024) return size + ' B';
  if (size < 1024 * 1024) return (size / 1024).toFixed(1) + ' KiB';
  return (size / 1024 / 1024).toFixed(1) + ' MiB';
}

const USE_RESULT: Record<string, { text: string; tone: string }> = {
  done: { text: '交了', tone: 'text-done' },
  fail: { text: '出错', tone: 'text-fail' },
  returned: { text: '被打回', tone: 'text-wait' },
};

/**
 * 最近用到的一行：结果词 + 任务标题（回得去）+ 项目 · 角色 + 时间。
 * 第二行照原型是「项目 · 角色 · 每次备注」；每次备注内核没有事实，空着（D124），不拿别的字段顶。
 */
function RecentUseRow({ used, skillId }: { used: SkillUseView; skillId: string }) {
  const result = USE_RESULT[used.result ?? ''] ?? { text: '', tone: 'text-ink-3' };
  const meta = [used.projectName, used.roleName].filter(Boolean).join(' · ');
  const task = used.taskId
    ? 'taskchat:' + used.taskId + '?from=' + encodeURIComponent('ability:' + skillId)
    : null;
  return (
    <li data-kind="skill-use" data-use-result={used.result ?? ''}>
      <div className="flex w-full items-center gap-3 px-3.5 py-2 text-left">
        <span className={cn('w-12 shrink-0 text-2', result.tone)}>{result.text}</span>
        <span className="min-w-0 flex-1">
          {task && used.taskTitle ? (
            <button
              type="button"
              data-kind="skill-use-task"
              onClick={() => go(task)}
              className="block max-w-full truncate text-left text-2 text-ink hover:underline"
            >
              {used.taskTitle}
            </button>
          ) : (
            <span className="block truncate text-2 text-ink">{used.taskTitle ?? ''}</span>
          )}
          <span
            className="block truncate text-1 leading-5 text-ink-3"
            data-kind="skill-use-meta"
          >
            {meta}
          </span>
        </span>
        <span className="shrink-0 text-1 text-ink-3" data-kind="skill-use-when">
          {recentUseTimeOf(Math.floor(used.at / 1000))}
        </span>
      </div>
    </li>
  );
}

function SkillOverview({
  skill,
  onRefresh,
}: {
  skill: SkillReadView;
  onRefresh: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [giveOpen, setGiveOpen] = useState(false);
  const holders = holderNamesOf(skill);

  async function decide(place: string, choice: string) {
    const upstream = skill.upstream;
    if (!upstream || busy) return;
    setBusy(true);
    try {
      const response = await skillUpstreamDecide(upstream.id, place, choice);
      setNotice(
        response.outcome === 'waiting'
          ? '记下了；其它地方都选完才会动'
          : response.outcome === 'needs_merge'
            ? '这处要合并，等 Kind 给合并稿'
            : response.outcome === 'needs_pin'
              ? '几处选择不一致：等 Kind 把要留旧版的那处钉住，原件才换'
              : response.outcome === 'skipped'
                ? '这次不更新；原件没动'
                : '已按新版更新',
      );
      onRefresh();
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="space-y-4" data-kind="skill-overview">
      <p className="text-3 leading-5 text-ink-2">{skill.when || '还没写什么时候用。'}</p>
      {skill.entryFile && skill.entryFile !== 'SKILL.md' ? (
        <div className="text-2 text-ink-3" data-kind="skill-entry">
          没有 SKILL.md，正文是 {skill.entryFile}
        </div>
      ) : null}
      <div className="grid gap-2 sm:grid-cols-3">
        <div className="rounded-card border border-line bg-pane/30 p-3">
          <div className="text-1 text-ink-3">用了几次</div>
          <div className="mt-1 text-4 text-ink">{skill.stats.uses}</div>
        </div>
        <div className="rounded-card border border-line bg-pane/30 p-3">
          <div className="text-1 text-ink-3">打回几次</div>
          <div className="mt-1 text-4 text-ink">{skill.stats.returned}</div>
        </div>
        <div className="rounded-card border border-line bg-pane/30 p-3">
          <div className="text-1 text-ink-3">复制版</div>
          <div className="mt-1 text-4 text-ink">{skill.stats.copies}</div>
        </div>
      </div>
      <div className="rounded-card border border-line bg-pane/30 p-3" data-kind="skill-used-by">
        <div className="flex items-center gap-2">
          <div className="text-1 text-ink-3">谁在用</div>
          <button
            type="button"
            data-action="skill-give-role"
            onClick={() => setGiveOpen(true)}
            className="ml-auto text-2 text-run hover:underline"
          >
            给角色配上…
          </button>
        </div>
        {holders.length || skill.usedBy.steps.length ? (
          <div className="mt-1.5 flex flex-col gap-1.5">
            {holders.length ? (
              <div className="flex flex-wrap gap-1">
                {skill.heldBy ? (
                  <span
                    data-kind="skill-used-held"
                    className="rounded-badge border border-line px-1.5 text-2 leading-5 text-ink-2"
                  >
                    {skill.heldBy}
                  </span>
                ) : null}
                {skill.usedBy.roles.map((role) => (
                  <button
                    key={role.roleId}
                    type="button"
                    data-kind="skill-used-role"
                    onClick={() => go('role:' + role.roleId)}
                    className="rounded-badge border border-line px-1.5 text-2 leading-5 text-ink-2 hover:bg-hover hover:text-ink"
                  >
                    {role.roleName}
                    {role.status === 'disabled' ? (
                      <span className="ml-1 text-1 text-ink-3">停用了</span>
                    ) : null}
                  </button>
                ))}
              </div>
            ) : null}
            {skill.usedBy.steps.map((step) => (
              <button
                key={step.flowId + step.stepId}
                type="button"
                data-kind="skill-used-step"
                onClick={() => go('flow:' + step.flowId)}
                className="self-start text-left text-2 leading-5 text-ink-2 hover:text-ink hover:underline"
              >
                {stepDetailText(step)}
              </button>
            ))}
          </div>
        ) : (
          <p className="mt-1 text-2 text-ink-3">
            还没配给谁。任务里 Kind 自己判断用不用。
          </p>
        )}
      </div>
      {giveOpen ? (
        <GiveRoleDialog
          skill={skill}
          onClose={() => setGiveOpen(false)}
          onSaved={() => {
            setGiveOpen(false);
            onRefresh();
          }}
        />
      ) : null}
      {skill.note ? (
        <div className="rounded-card border border-line bg-pane/30 p-3" data-kind="skill-note">
          <div className="text-1 text-ink-3">说明</div>
          <div className="mt-1 whitespace-pre-wrap text-2 leading-5 text-ink-2">{skill.note.text}</div>
        </div>
      ) : null}
      <div className="rounded-card border border-line bg-pane/30 p-3" data-kind="skill-opens">
        <div className="text-1 text-ink-3">加载后会开出的工具</div>
        <div className="mt-1 text-2 text-ink-2">
          {skill.opens.length > 0 ? skill.opens.join('、') : '没有只由这个技能开出的工具'}
        </div>
      </div>
      <div data-kind="skill-recent">
        <div className="text-1 text-ink-3">最近用到</div>
        {skill.recentUses.length === 0 ? (
          <div className="mt-1 text-2 text-ink-3">
            {skill.stats.uses > 0
              ? '一共用了 ' + skill.stats.uses + ' 次；最近几次还在跑，先不列。'
              : '还没用过。'}
          </div>
        ) : (
          <ul className="mt-1 divide-y divide-line rounded-card border border-line bg-pane/30">
            {skill.recentUses.map((used) => (
              <RecentUseRow key={used.attemptId} used={used} skillId={skill.id} />
            ))}
          </ul>
        )}
      </div>
      {skill.upstream ? (
        <div className="rounded-card border border-wait/60 bg-pane/30 p-3" data-kind="skill-upstream">
          <div className="text-2 text-ink">
            有新版：{skill.upstream.release || skill.upstream.tag || skill.upstream.title}
          </div>
          <div className="mt-1 text-1 text-ink-3">
            {skill.upstream.files.length} 个文件变了 · {skill.upstream.risky} 个要留意 ·{' '}
            {skill.upstream.touches.length} 处复制版也改过
          </div>
          {skill.upstreamDecision ? (
            <div className="mt-3 space-y-2 border-t border-line pt-2" data-kind="skill-upstream-decisions">
              {skill.upstreamDecision.places.map((place) => (
                <div key={place.place} data-skill-place={place.place}>
                  <div className="text-2 text-ink-2">
                    {place.label}
                    {place.choice ? ' · 已选 ' + choiceLabel(place.choice) : ''}
                  </div>
                  <div className="mt-1 flex flex-wrap gap-1">
                    {UPSTREAM_CHOICES.map(([choice, label]) => (
                      <button
                        key={choice}
                        type="button"
                        data-skill-choice={choice}
                        disabled={busy || (place.place === 'origin' && choice === 'update_keep')}
                        onClick={() => void decide(place.place, choice)}
                        className={cn(
                          'rounded-btn border px-2 py-[2px] text-1 transition-colors disabled:cursor-not-allowed disabled:opacity-40',
                          place.choice === choice
                            ? 'border-ink text-ink'
                            : 'border-line text-ink-2 hover:bg-hover',
                        )}
                      >
                        {label}
                      </button>
                    ))}
                  </div>
                </div>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
      {notice ? (
        <div className="text-1 text-ink-3" data-kind="skill-decision-notice">
          {notice}
        </div>
      ) : null}
      <div className="rounded-card border border-line bg-pane/30 p-3" data-kind="skill-acts">
        <div className="text-1 text-ink-3">
          它会让 Kind 做什么
          {skill.rejectedActs > 0 ? '（另有 ' + skill.rejectedActs + ' 条没列出来）' : ''}
        </div>
        {skill.acts.length === 0 ? (
          <div className="mt-1 text-2 text-ink-3">还没补。</div>
        ) : (
          <ul className="mt-1 space-y-2">
            {skill.acts.map((act, index) => (
              <li key={index} className="text-2 leading-5 text-ink-2">
                <span className="text-ink">{act.what}</span>
                {act.whenText ? <span className="text-ink-3"> · {act.whenText}</span> : null}
                {act.stale ? <span className="ml-1 text-wait">（要重核）</span> : null}
                <div className="text-1 text-ink-3">{act.file}：{act.quote}</div>
              </li>
            ))}
          </ul>
        )}
      </div>
    </div>
  );
}

function SkillFiles({
  skill,
  selected,
  onSelect,
}: {
  skill: SkillReadView;
  selected: string | null;
  onSelect: (path: string) => void;
}) {
  const [file, setFile] = useState<SkillFileReadView | null>(null);
  const [error, setError] = useState<string | null>(null);
  const ordered = [...skill.files].sort((left, right) => {
    if (left.path === 'SKILL.md') return -1;
    if (right.path === 'SKILL.md') return 1;
    return left.path.localeCompare(right.path);
  });

  const totalSize = ordered.reduce((sum, entry) => sum + entry.size, 0);

  useEffect(() => {
    if (selected !== null) return;
    const first = ordered.find((entry) => entry.path === 'SKILL.md') ?? ordered[0];
    if (first) onSelect(first.path);
  }, [ordered, selected, onSelect]);

  useEffect(() => {
    if (selected === null) return;
    let alive = true;
    setError(null);
    void (async () => {
      try {
        const response = await skillFileRead(skill.id, selected, skill.place, skill.version);
        if (alive) setFile(response.file);
      } catch (cause) {
        if (alive) setError(cause instanceof Error ? cause.message : String(cause));
      }
    })();
    return () => {
      alive = false;
    };
  }, [selected, skill.id, skill.place, skill.version]);

  return (
    <div className="grid gap-4 md:grid-cols-[260px_minmax(0,1fr)]" data-kind="skill-files">
      <div className="overflow-hidden rounded-card border border-line bg-pane/30">
        {ordered.map((entry) => (
          <button
            key={entry.path}
            type="button"
            data-skill-file={entry.path}
            data-selected={selected === entry.path}
            onClick={() => onSelect(entry.path)}
            className={cn(
              'flex w-full items-center justify-between gap-2 border-b border-line px-3 py-2 text-left text-2 last:border-b-0 hover:bg-hover',
              selected === entry.path ? 'bg-hover text-ink' : 'text-ink-2',
            )}
          >
            <span className="truncate">{entry.path}</span>
            <span className="shrink-0 text-1 text-ink-3">{Bytes(entry.size)}</span>
          </button>
        ))}
        {ordered.length === 0 ? <div className="px-3 py-2 text-2 text-ink-3">文件夹是空的。</div> : null}
      </div>
      <div className="min-w-0">
        <div className="mb-2 text-1 text-ink-3" data-kind="skill-file-count">
          {ordered.length} 个文件 · 共 {Bytes(totalSize)}
        </div>
        {skill.missing.length > 0 ? (
          <div className="mb-2 rounded-card border border-line bg-pane/30 p-3 text-2 text-ink-2" data-kind="skill-missing">
            没有：{skill.missing.join('、')}
          </div>
        ) : null}
        {skill.outside.length > 0 ? (
          <div className="mb-2 rounded-card border border-line bg-pane/30 p-3 text-2 text-ink-2" data-kind="skill-outside">
            文件夹外面：{skill.outside.join('、')}
          </div>
        ) : null}
        {error ? <div className="text-2 text-red-600">{error}</div> : null}
        {file ? (
          file.text !== undefined && file.text !== null ? (
            <pre
              data-kind="skill-file-text"
              className="max-h-[65vh] overflow-auto whitespace-pre-wrap rounded-card border border-line bg-pane/30 p-3 text-2 leading-5 text-ink-2"
            >
              {file.text}
            </pre>
          ) : (
            <div className="rounded-card border border-line bg-pane/30 p-3 text-2 text-ink-2" data-kind="skill-file-meta">
              不能预览（{file.binary ? '二进制' : '超过 256KiB'}）；{Bytes(file.size)}
            </div>
          )
        ) : null}
      </div>
    </div>
  );
}


function SkillCopyEditor({
  skill,
  copy,
  onDone,
}: {
  skill: SkillReadView;
  copy: SkillCopyView;
  onDone: () => void;
}) {
  const paths = skill.files.filter((entry) => !entry.binary && entry.previewable).map((entry) => entry.path);
  const [path, setPath] = useState(paths[0] ?? 'SKILL.md');
  const [text, setText] = useState('');
  const [what, setWhat] = useState('');
  const [why, setWhy] = useState('');
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const response = await skillFileRead(skill.id, path, copy.place, copy.version);
        if (alive) {
          setText(response.file.text ?? '');
          setNotice(response.file.previewable ? null : '这个文件不能预览，也不能在页面里改。');
        }
      } catch (cause) {
        if (alive) setNotice(cause instanceof Error ? cause.message : String(cause));
      }
    })();
    return () => {
      alive = false;
    };
  }, [skill.id, copy.place, copy.version, path]);

  async function save() {
    setBusy(true);
    setNotice(null);
    try {
      const response = await skillCopyChange(copy.id, path, text, what, why);
      setNotice('已记成 v' + response.version + '。');
      setWhat('');
      setWhy('');
      onDone();
    } catch (cause) {
      setNotice(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className="mt-2 space-y-2 rounded-btn border border-line bg-pane/20 p-2" data-copy-editor="true">
      <div className="flex flex-wrap items-center gap-2">
        <select
          data-copy-edit-path="true"
          value={path}
          onChange={(event) => setPath(event.target.value)}
          className="rounded-btn border border-line bg-pane px-2 py-1 text-1 text-ink-2"
        >
          {paths.map((entry) => (
            <option key={entry} value={entry}>
              {entry}
            </option>
          ))}
        </select>
        <span className="text-1 text-ink-3">改复制版的这一份；原件不动。</span>
      </div>
      <textarea
        data-copy-edit-text="true"
        value={text}
        onChange={(event) => setText(event.target.value)}
        rows={8}
        className="w-full rounded-btn border border-line bg-pane px-2 py-1 font-mono text-1 text-ink-2"
      />
      <div className="flex flex-wrap items-center gap-2">
        <input
          data-copy-edit-what="true"
          value={what}
          placeholder="改了什么"
          onChange={(event) => setWhat(event.target.value)}
          className="rounded-btn border border-line bg-transparent px-2 py-1 text-1 text-ink"
        />
        <input
          data-copy-edit-why="true"
          value={why}
          placeholder="为什么改"
          onChange={(event) => setWhy(event.target.value)}
          className="rounded-btn border border-line bg-transparent px-2 py-1 text-1 text-ink"
        />
        <button
          type="button"
          data-copy-edit-save="true"
          disabled={busy || what.trim() === '' || why.trim() === ''}
          onClick={() => void save()}
          className="rounded-btn border border-ink px-2 py-1 text-1 text-ink disabled:opacity-40"
        >
          记成新一版
        </button>
      </div>
      {notice ? (
        <div className="text-1 text-ink-2" data-copy-edit-notice="true">
          {notice}
        </div>
      ) : null}
    </div>
  );
}

function SkillVersions({ skill, onRefresh }: { skill: SkillReadView; onRefresh: () => void }) {
  const [editing, setEditing] = useState<string | null>(null);
  const [undoBusy, setUndoBusy] = useState<string | null>(null);
  const [undoNotice, setUndoNotice] = useState<string | null>(null);

  async function undo(copy: SkillCopyView) {
    setUndoBusy(copy.id);
    setUndoNotice(null);
    try {
      const response = await skillCopyUndo(copy.id);
      setUndoNotice(
        response.copyRemoved
          ? '撤到没有改动，复制版删掉了，回去用原件。'
          : '撤销了；回到 v' + response.toVersion + '。',
      );
      onRefresh();
    } catch (cause) {
      setUndoNotice(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setUndoBusy(null);
    }
  }

  return (
    <div className="space-y-4" data-kind="skill-versions">
      <div className="rounded-card border border-line bg-pane/30 p-3">
        <div className="text-1 text-ink-3">原件</div>
        <div className="mt-1 text-2 text-ink-2">
          {sourceLabel(skill.sourceKind)} · {skill.wholeHash.slice(0, 12)} · {skill.versionLabel}
        </div>
        <div className="mt-2 space-y-1">
          {skill.originVersions.map((version) => (
            <div key={version.version} className="flex items-center justify-between gap-2 text-2 text-ink-2">
              <span>
                v{version.version} · {version.versionLabel} · {version.wholeHash.slice(0, 8)}
              </span>
              <span className="text-1 text-ink-3">用 {version.uses} · 打回 {version.returned}</span>
            </div>
          ))}
        </div>
      </div>
      {skill.copies.length === 0 ? (
        <div className="rounded-card border border-line bg-pane/30 p-3 text-2 text-ink-3">还没有复制版。</div>
      ) : (
        skill.copies.map((copy) => (
          <div key={copy.id} className="rounded-card border border-line bg-pane/30 p-3" data-kind="skill-copy">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="text-2 text-ink">
                {copy.place} · v{copy.version} · base v{copy.baseOriginVersion}
              </div>
              <div className="flex flex-wrap items-center gap-2">
                <button
                  type="button"
                  data-copy-edit={copy.id}
                  onClick={() => setEditing(editing === copy.id ? null : copy.id)}
                  className="rounded-btn border border-line px-2 py-[2px] text-1 text-ink-2 hover:bg-hover"
                >
                  改一个文件
                </button>
                <button
                  type="button"
                  data-copy-undo={copy.id}
                  disabled={copy.changes.length === 0 || undoBusy === copy.id}
                  onClick={() => void undo(copy)}
                  className="rounded-btn border border-line px-2 py-[2px] text-1 text-ink-2 hover:bg-hover disabled:opacity-40"
                >
                  撤销最近一次改动
                </button>
                <span className="text-1 text-ink-3">{copy.wholeHash.slice(0, 12)}</span>
              </div>
            </div>
            {copy.changes.length === 0 ? (
              <div className="mt-1 text-1 text-ink-3">还没有改动。</div>
            ) : (
              <div className="mt-2 space-y-1">
                {copy.changes.map((change) => (
                  <div key={change.version} className="text-2 text-ink-2">
                    v{change.previousVersion} → v{change.version}：{change.what}
                    <div className="text-1 text-ink-3">
                      {change.why} · {change.files.join('、')}
                    </div>
                  </div>
                ))}
              </div>
            )}
            <div className="mt-2 space-y-1">
              {copy.versions.map((version) => (
                <div key={version.version} className="flex items-center justify-between gap-2 text-1 text-ink-3">
                  <span>v{version.version} · {version.wholeHash.slice(0, 8)}</span>
                  <span>用 {version.uses} · 打回 {version.returned}</span>
                </div>
              ))}
            </div>
            {editing === copy.id ? (
              <SkillCopyEditor skill={skill} copy={copy} onDone={onRefresh} />
            ) : null}
          </div>
        ))
      )}
      {undoNotice ? (
        <div className="rounded-card border border-line bg-pane/30 p-3 text-2 text-ink-2" data-copy-undo-notice="true">
          {undoNotice}
        </div>
      ) : null}
      {skill.upstream ? (
        <div className="rounded-card border border-wait/60 bg-pane/30 p-3" data-kind="skill-upstream-versions">
          <div className="text-2 text-ink">
            新版：{skill.upstream.release || skill.upstream.tag || skill.upstream.title}
          </div>
          <div className="mt-1 text-1 text-ink-3">{skill.upstream.notes || '没有发布说明。'}</div>
          <div className="mt-2 space-y-1">
            {skill.upstream.files.map((file) => (
              <div key={file.path} className="text-2 text-ink-2">
                {file.path} · {file.action}
                {file.risky ? <span className="ml-1 text-wait">要留意</span> : null}
              </div>
            ))}
          </div>
          {skill.upstream.touches.length > 0 ? (
            <div className="mt-2 text-1 text-ink-3">
              复制版也改过：{skill.upstream.touches.map((touch) => touch.place + ' ' + touch.path).join('、')}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

function SkillDetail({ skillId }: { skillId: string }) {
  const [skill, setSkill] = useState<SkillReadView | null>(null);
  const [tab, setTab] = useState<SkillTab>('overview');
  const [selectedFile, setSelectedFile] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [reloadKey, setReloadKey] = useState(0);

  useEffect(() => {
    return subscribeRootFrames((frame) => {
      if (frame.type !== 'event') return;
      // 团队/流程一改，「谁在用」跟着变；能力自己的改动（名字/内容/上游新版）也重读。
      // 技能变化只发 abilities/changed，不再另听 skill/changed。
      if (
        frame.event.type === 'abilities/changed' ||
        frame.event.type === 'team/changed' ||
        frame.event.type === 'flows/changed'
      ) {
        setReloadKey((value) => value + 1);
      }
    });
  }, [skillId]);

  useEffect(() => {
    let alive = true;
    void (async () => {
      try {
        const response = await skillRead(skillId);
        if (alive) {
          setSkill(response.skill);
          setError(null);
        }
      } catch (cause) {
        if (alive) setError(cause instanceof Error ? cause.message : String(cause));
      }
    })();
    return () => {
      alive = false;
    };
  }, [skillId, reloadKey]);

  return (
    <div className="h-full overflow-y-auto" data-kind="skill-detail">
      <div className="mx-auto w-full max-w-[1100px] px-10 py-8">
        <button
          type="button"
          data-action="skill-back"
          onClick={() => go('ability')}
          className="flex items-center gap-1 text-2 text-ink-3 hover:text-ink-2"
        >
          <ChevronLeft className="size-3.5" />
          能力
        </button>
        {error ? <div className="mt-4 text-2 text-red-600">{error}</div> : null}
        {skill ? (
          <>
            <div className="mt-3 flex flex-wrap items-center gap-2">
              <h1 className="text-6 font-medium leading-8 text-ink">{skill.name}</h1>
              <span className="rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">
                {sourceLabel(skill.sourceKind)}
              </span>
              <span className="rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">
                {skill.place}
              </span>
            </div>
            <div className="mt-4 flex gap-1 border-b border-line">
              {(['overview', 'files', 'versions'] as const).map((value) => (
                <button
                  key={value}
                  type="button"
                  data-skill-tab={value}
                  onClick={() => setTab(value)}
                  className={cn(
                    'px-3 py-2 text-2 transition-colors',
                    tab === value ? 'border-b-2 border-ink text-ink' : 'text-ink-3 hover:text-ink-2',
                  )}
                >
                  {TAB_LABEL[value]}
                </button>
              ))}
            </div>
            <div className="mt-4">
              {tab === 'overview' ? (
                <SkillOverview skill={skill} onRefresh={() => setReloadKey((value) => value + 1)} />
              ) : null}
              {tab === 'files' ? (
                <SkillFiles
                  skill={skill}
                  selected={selectedFile}
                  onSelect={setSelectedFile}
                />
              ) : null}
              {tab === 'versions' ? (
                  <SkillVersions skill={skill} onRefresh={() => setReloadKey((value) => value + 1)} />
                ) : null}
            </div>
          </>
        ) : null}
      </div>
    </div>
  );
}

export function AbilityScene() {
  const route = useRouteStore((state) => state.route);
  useEffect(() => mountShareLive(), []);
  if (route.kind === 'ability' && route.id) return <SkillDetail skillId={route.id} />;
  return <AbilityLibrary />;
}
