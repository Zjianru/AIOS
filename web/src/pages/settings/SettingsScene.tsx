/** 设置场景（#settings、#settings:<分组>）：七组，顺序模型→执行→插件→规则→通知→外观→关于。 */

import { useEffect } from 'react';
import { go } from '@/app/navigate';
import { SETTINGS_GROUPS } from '@/app/route';
import { useSettingsEvents } from '@/data/settingsEvents';
import { useRouteStore } from '@/app/routeStore';
import { cn } from '@/lib/utils';
import { ModelSettings } from './ModelSettings';
import { ExecSettings } from './ExecSettings';
import { PluginsPane } from './PluginsPane';
import { AppearanceSettings } from './AppearanceSettings';
import { RulesSettings } from './RulesSettings';
import { AboutSettings } from './AboutSettings';
import { NotificationsSettings } from './NotificationsSettings';
import { PageKind } from '@/components/kind/PageKind';

const GROUPS = SETTINGS_GROUPS;

export function SettingsScene() {
  useSettingsEvents();
  const route = useRouteStore((state) => state.route);
  const groups = GROUPS;
  const current = groups.find((group) => group.id === route.id);

  useEffect(() => {
    if (!current) go('now');
  }, [current]);

  if (!current) return null;

  return (
    <div className="flex h-full min-h-0" data-scene-page="settings">
      <nav className="w-[184px] shrink-0 border-r border-line px-2 py-4" aria-label="设置分组">
        <div className="px-2 pb-2 text-1 text-ink-3">设置</div>
        {groups.map((group) => (
          <button
            key={group.id}
            type="button"
            onClick={() => go('settings:' + group.id)}
            aria-current={group.id === current.id ? 'page' : undefined}
            className={cn(
              'flex w-full items-center rounded-btn px-2 py-1.5 text-left text-3 transition-colors',
              group.id === current.id ? 'bg-hover text-ink' : 'text-ink-2 hover:bg-hover hover:text-ink',
            )}
          >
            {group.name}
          </button>
        ))}
      </nav>

      <div className="min-w-0 flex-1 overflow-y-auto">
        <div className="mx-auto w-full max-w-[720px] px-8 py-8">
          <h1 className="text-5 font-medium text-ink">{current.name}</h1>
          {current.id === 'model' ? (
            <ModelSettings />
          ) : current.id === 'exec' ? (
            <ExecSettings />
          ) : current.id === 'look' ? (
            <AppearanceSettings />
          ) : current.id === 'rules' ? (
            <RulesSettings />
          ) : current.id === 'notify' ? (
            <NotificationsSettings />
          ) : current.id === 'about' ? (
            <AboutSettings />
          ) : (
            <PluginsPane />
          )}
        </div>
      </div>
      <PageKind page={{ path: 'settings:' + current.id, where: '设置 · ' + current.name }} />
    </div>
  );
}
