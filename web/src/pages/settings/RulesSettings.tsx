import { useCallback, useEffect, useState } from 'react';
import type { Rule } from '@/data/generated/Rule';
import type { RulesReadResponse } from '@/data/generated/RulesReadResponse';
import { projectList, ruleDelete, ruleSave, rulesRead } from '@/data/service';
import { useSettingsChanged } from '@/data/settingsEvents';
import type { ProjectView } from '@/data/generated/ProjectView';
import { toast } from 'sonner';
import { go } from '@/app/navigate';
import { useRouteStore } from '@/app/routeStore';

/** 规则页的路由（原型 rulesRoute）：全局是 settings:rules，项目是 settings:rules?s=<scope>。 */
export function rulesRoute(scope: string): string {
  return 'settings:rules' + (scope === 'global' ? '' : '?s=' + encodeURIComponent(scope));
}

const EMPTY: Rule = {
  id: '',
  rev: 0,
  scope: 'global',
  category: '动作',
  target: '',
  strictness: 'ask',
  text: '',
  source: '用户',
};

export function RulesSettings() {
  const [view, setView] = useState<RulesReadResponse | null>(null);
  const [draft, setDraft] = useState<Rule>(EMPTY);
  const [busy, setBusy] = useState(false);
  const [projects, setProjects] = useState<ProjectView[]>([]);
  const route = useRouteStore((state) => state.route);
  const [activeScope, setActiveScope] = useState(
    route.query.get('s')?.startsWith('project:') ? route.query.get('s')! : 'global',
  );

  // 从项目页的「规则」一行进来时带着 ?s=project:<id>：直接落在这个项目的规则上。
  useEffect(() => {
    const requested = route.query.get('s');
    setActiveScope(requested?.startsWith('project:') ? requested : 'global');
  }, [route]);

  const pickScope = (scope: string) => {
    setActiveScope(scope);
    go(rulesRoute(scope));
  };

  const load = useCallback(async () => {
    try {
      setView(await rulesRead());
      const list = await projectList();
      setProjects(list.projects);
    } catch (error) {
      toast.error((error as Error).message);
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);
  useSettingsChanged(['rules'], load);

  const save = async () => {
    if (!draft.id.trim() || !draft.text.trim()) {
      toast.error('规则 id 和内容都要填');
      return;
    }
    setBusy(true);
    try {
      setView(await ruleSave(draft));
      setDraft(EMPTY);
      toast.success('规则保存了；下一轮生效');
    } catch (error) {
      toast.error((error as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const remove = async (id: string) => {
    setBusy(true);
    try {
      setView(await ruleDelete(id));
      toast.success('规则删了');
    } catch (error) {
      toast.error((error as Error).message);
    } finally {
      setBusy(false);
    }
  };

  return (
    <section className="mt-6" data-settings="rules">
      <h2 className="text-3 font-medium text-ink">规则</h2>
      <p className="mt-1 text-2 leading-5 text-ink-2">
        全局和项目两层；越近的范围只能更严或相同。规则只进上下文，不做程序侧拦截。
      </p>

      {view && view.conflicts.length > 0 ? (
        <div data-rules-conflicts className="mt-3 rounded-card border border-wait/40 bg-wait-soft p-3 text-2 text-wait">
          {view.conflicts.map((conflict) => (
            <div key={conflict.ruleId + conflict.overriddenBy}>
              {conflict.ruleId} 被 {conflict.overriddenBy} 压住：{conflict.reason}
            </div>
          ))}
        </div>
      ) : null}

      <div className="mt-3 flex flex-wrap gap-2" data-rules-scope-tabs>
        {['global', ...projects.map((project) => 'project:' + project.id)].map((scope) => (
          <button
            key={scope}
            type="button"
            data-rules-scope-tab={scope}
            aria-pressed={activeScope === scope}
            onClick={() => pickScope(scope)}
            className={
              'rounded-btn border px-2 py-1 text-2 ' +
              (activeScope === scope ? 'border-ink/30 bg-active text-ink' : 'border-line text-ink-2 hover:bg-hover')
            }
          >
            {scope === 'global' ? '全局' : projects.find((project) => 'project:' + project.id === scope)?.name ?? scope}
          </button>
        ))}
      </div>

      <div className="mt-3 space-y-2" data-rules-list>
        {(view?.rules ?? []).filter((rule) => rule.scope === activeScope).map((rule) => (
          <div key={rule.id} data-rule-id={rule.id} className="rounded-card border border-line p-3">
            <div className="flex flex-wrap items-center gap-2 text-2">
              <span className="font-medium text-ink">{rule.id}</span>
              <span className="text-ink-3">{rule.scope}</span>
              <span className="text-ink-3">{rule.category}</span>
              <span className="text-ink-3">{rule.strictness}</span>
              <span className="ml-auto text-1 text-ink-3">v{rule.rev} · {rule.source}</span>
              <button type="button" data-rule-edit={rule.id} disabled={busy} onClick={() => setDraft({ ...rule })} className="text-1 text-ink-3 hover:underline">编辑</button>
              <button type="button" data-rule-delete={rule.id} disabled={busy} onClick={() => void remove(rule.id)} className="text-1 text-fail hover:underline">删除</button>
            </div>
            <p className="mt-1 text-2 leading-5 text-ink-2">{rule.text}</p>
          </div>
        ))}
        {view && view.rules.length === 0 ? <p className="text-2 text-ink-3">还没有规则。</p> : null}
      </div>

      <div className="mt-4 rounded-card border border-line p-3" data-rules-editor>
        <div className="text-2 text-ink">新建 / 修改</div>
        <div className="mt-2 flex flex-wrap gap-2">
          <input data-rule-id-input value={draft.id} onChange={(event) => setDraft({ ...draft, id: event.target.value })} placeholder="规则 id" className="w-40 rounded-btn border border-line bg-pane px-2 py-1 text-2 text-ink outline-none" />
          <select data-rule-scope value={draft.scope} onChange={(event) => setDraft({ ...draft, scope: event.target.value })} className="rounded-btn border border-line bg-pane px-2 py-1 text-2 text-ink">
            <option value="global">全局</option>
            {projects.map((project) => (
              <option key={project.id} value={"project:" + project.id}>{project.name}</option>
            ))}
          </select>
          <select data-rule-strictness value={draft.strictness} onChange={(event) => setDraft({ ...draft, strictness: event.target.value })} className="rounded-btn border border-line bg-pane px-2 py-1 text-2 text-ink">
            <option value="deny">禁用</option>
            <option value="ask">需确认</option>
            <option value="allow">允许</option>
          </select>
          <input data-rule-category-input value={draft.category} onChange={(event) => setDraft({ ...draft, category: event.target.value })} placeholder="类别" className="w-24 rounded-btn border border-line bg-pane px-2 py-1 text-2 text-ink outline-none" />
        </div>
        <textarea data-rule-text value={draft.text} onChange={(event) => setDraft({ ...draft, text: event.target.value })} placeholder="规则内容" rows={2} className="mt-2 w-full rounded-btn border border-line bg-pane px-2 py-1 text-2 text-ink outline-none" />
        <button type="button" data-rule-save disabled={busy} onClick={() => void save()} className="mt-2 rounded-btn bg-active px-3 py-1.5 text-2 text-ink">保存规则</button>
      </div>

      <p className="mt-2 text-1 text-ink-3">当前版本 v{view?.version ?? 0}；规则改动下一轮生效。</p>
    </section>
  );
}
