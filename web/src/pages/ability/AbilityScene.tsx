import { useEffect, useState } from 'react';
import { ChevronLeft, ChevronRight } from 'lucide-react';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';
import { listBuiltinFlows, listFlowIndex } from '@/data/api';
import { subscribeRootFrames } from '@/data/liveRoot';
import { setPendingDraft } from '@/lib/pendingDraft';
import { skillFileRead, skillList, skillRead, skillUpstreamDecide } from '@/data/service';
import type { SkillFileReadView } from '@/data/generated/SkillFileReadView';
import type { SkillReadView } from '@/data/generated/SkillReadView';
import type { SkillRowView } from '@/data/generated/SkillRowView';
import type { BuiltinFlow, FlowIndexEntry } from '@/data/fixtures/abilities';
import { FlowEditor } from './FlowEditor';
import { cn } from '@/lib/utils';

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

function SkillRow({ skill }: { skill: SkillRowView }) {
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
      <div className="flex shrink-0 items-center gap-3 text-2 text-ink-3">
        <span>用 {skill.uses}</span>
        <span>打回 {skill.returned}</span>
        <ChevronRight className="size-3.5" />
      </div>
    </button>
  );
}

function FlowRow({ flow }: { flow: FlowIndexEntry }) {
  return (
    <button
      type="button"
      onClick={() => go('flow:' + flow.id)}
      className="flex w-full items-center gap-3 border-b border-line px-4 py-2.5 text-left transition-colors last:border-b-0 hover:bg-hover"
    >
      <div className="min-w-0 flex-1">
        <div className="flex items-center gap-2">
          <span className="truncate text-3 text-ink">{flow.name}</span>
          <span className="shrink-0 rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">{flow.version}</span>
          <span className="shrink-0 rounded-badge border border-line px-1 py-[1px] text-1 text-ink-3">{flow.source}</span>
        </div>
        <div className="mt-0.5 truncate text-1 text-ink-3">
          用过 {flow.usedTimes} 次
          {flow.projectName ? ' · 最近用在 ' + flow.projectName : ''}
        </div>
      </div>
      <span className="flex shrink-0 items-center gap-1 text-2 text-ink-3">
        打开
        <ChevronRight className="size-3.5" />
      </span>
    </button>
  );
}

function BuiltinFlowCard({ flow }: { flow: BuiltinFlow }) {
  return (
    <div className="rounded-card border border-line bg-pane/40 p-3">
      <div className="flex items-center gap-2">
        <span className="rounded-full bg-hover px-2 py-[1px] text-1 text-ink-2">{flow.tier}</span>
        <span className="truncate text-3 text-ink">{flow.name}</span>
      </div>
      <p className="mt-1 text-1 leading-4 text-ink-3">{flow.description}</p>
      <div className="mt-1.5 flex flex-wrap items-center gap-1 text-1 text-ink-2">
        {flow.steps.map((step, index) => (
          <span key={step} className="flex items-center gap-1">
            <span>{step}</span>
            {index < flow.steps.length - 1 ? <span className="text-ink-3">→</span> : null}
          </span>
        ))}
      </div>
      <div className="mt-2 flex items-center gap-2">
        <span className="rounded-btn border border-line px-2 py-[2px] text-1 text-ink-3" title="内置流程只读">
          只读
        </span>
      </div>
    </div>
  );
}

function AbilityLibrary() {
  const [skills, setSkills] = useState<SkillRowView[] | null>(null);
  const [flows, setFlows] = useState<FlowIndexEntry[] | null>(null);
  const [builtin, setBuiltin] = useState<BuiltinFlow[] | null>(null);
  const [reloadKey, setReloadKey] = useState(0);

  useEffect(() => {
    return subscribeRootFrames((frame) => {
      if (frame.type === 'event' && frame.event.type === 'skill/changed') {
        setReloadKey((value) => value + 1);
      }
    });
  }, []);

  useEffect(() => {
    let alive = true;
    void (async () => {
      const [skillRows, flowList, builtinList] = await Promise.all([
        skillList(),
        listFlowIndex(),
        listBuiltinFlows(),
      ]);
      if (!alive) return;
      setSkills(skillRows.skills);
      setFlows(flowList);
      setBuiltin(builtinList);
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

        <section className="mt-6" data-builtin-flows="true">
          <h2 className="flex items-center gap-2 text-3 font-medium text-ink">
            <ChevronRight className="size-3.5 rotate-90 text-ink-3" />
            内置流程
            <span className="brand-type text-2 font-normal text-ink-3">{builtin ? builtin.length : 0}</span>
            <span className="ml-1 text-1 font-normal text-ink-3">
              样例流程：直接做完 / 普通 / 有人验 · 只读
            </span>
          </h2>
          <div className="mt-2 grid gap-2 sm:grid-cols-3">
            {(builtin ?? []).map((flow) => (
              <BuiltinFlowCard key={flow.id} flow={flow} />
            ))}
          </div>
        </section>

        <section className="mt-4" data-flow-group="true">
          <h2 className="flex items-center gap-2 text-3 font-medium text-ink">
            <ChevronRight className="size-3.5 rotate-90 text-ink-3" />
            流程
            <span className="brand-type text-2 font-normal text-ink-3">{flows ? flows.length : 0}</span>
            <span className="ml-1 text-1 font-normal text-ink-3">一类事固定怎么做；点一条打开编辑器</span>
          </h2>
          <div className="mt-2 overflow-hidden rounded-card border border-line bg-pane/40">
            {(flows ?? []).map((flow) => (
              <FlowRow key={flow.id} flow={flow} />
            ))}
            {flows && flows.length === 0 ? <div className="px-4 py-3 text-2 text-ink-3">还没有流程。</div> : null}
          </div>
        </section>
      </div>
    </div>
  );
}

function Bytes(size: number): string {
  if (size < 1024) return size + ' B';
  if (size < 1024 * 1024) return (size / 1024).toFixed(1) + ' KiB';
  return (size / 1024 / 1024).toFixed(1) + ' MiB';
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
      <div className="rounded-card border border-line bg-pane/30 p-3">
        <div className="text-1 text-ink-3">谁在用</div>
        <div className="mt-1 text-2 text-ink-2">还没配给谁</div>
      </div>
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
      <div className="rounded-card border border-line bg-pane/30 p-3" data-kind="skill-recent">
        <div className="text-1 text-ink-3">最近用到</div>
        {skill.recentUses.length === 0 ? (
          <div className="mt-1 text-2 text-ink-3">还没用过。</div>
        ) : (
          <div className="mt-1 space-y-1">
            {skill.recentUses.map((used, index) => (
              <div key={index} className="text-2 text-ink-2">
                {used.event === 'returned' ? '打回' : '加载'} {used.targetKind} v{used.version}
                <span className="ml-2 text-1 text-ink-3">
                  {used.taskId ? 'task ' + used.taskId : used.attemptId}
                </span>
              </div>
            ))}
          </div>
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
              {notice ? (
                <div className="text-1 text-ink-3" data-kind="skill-decision-notice">
                  {notice}
                </div>
              ) : null}
            </div>
          ) : null}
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

function SkillVersions({ skill }: { skill: SkillReadView }) {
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
              <div className="text-1 text-ink-3">{copy.wholeHash.slice(0, 12)}</div>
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
          </div>
        ))
      )}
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
      if (frame.type !== 'event' || frame.event.type !== 'skill/changed') return;
      const changed = (frame.event.data as { skillId?: string } | undefined)?.skillId;
      if (changed === undefined || changed === skillId) {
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
              {tab === 'versions' ? <SkillVersions skill={skill} /> : null}
            </div>
          </>
        ) : null}
      </div>
    </div>
  );
}

export function AbilityScene() {
  const route = useRouteStore((state) => state.route);
  if (route.kind === 'flow') return <FlowEditor key={route.id} flowId={route.id} />;
  if (route.kind === 'ability' && route.id) return <SkillDetail skillId={route.id} />;
  return <AbilityLibrary />;
}
