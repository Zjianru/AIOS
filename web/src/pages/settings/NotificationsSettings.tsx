import { useCallback, useEffect, useState } from 'react';
import type { NotificationSettingsResponse } from '@/data/generated/NotificationSettingsResponse';
import { notificationPermissionCheck, notificationSettingsRead, notificationSettingsUpdate } from '@/data/service';
import { toast } from 'sonner';
import { useSettingsChanged } from '@/data/settingsEvents';

function permissionLabel(view: NotificationSettingsResponse | null): string {
  if (!view) return '读取中';
  if (!view.system) return '总开关关';
  switch (view.permission) {
    case 'granted': return '已授权';
    case 'denied': return '已拒绝';
    case 'asking': return '询问中';
    case 'unsupported': return '等打包外壳';
    default: return '未询问';
  }
}

export function NotificationsSettings() {
  const [view, setView] = useState<NotificationSettingsResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const load = useCallback(async () => {
    try { setView(await notificationSettingsRead()); } catch (error) { toast.error((error as Error).message); }
  }, []);
  useEffect(() => { void load(); }, [load]);
  useSettingsChanged(['notifications'], load);
  const update = async (patch: { system?: boolean; decide?: boolean; know?: boolean }) => {
    setBusy(true);
    try { setView(await notificationSettingsUpdate(patch)); } catch (error) { toast.error((error as Error).message); } finally { setBusy(false); }
  };
  return (
    <section className="mt-6" data-settings="notifications">
      <h2 className="text-3 font-medium text-ink">系统通知</h2>
      <p className="mt-1 text-2 leading-5 text-ink-2">总开关默认关；打开后分「要你决定」和「只要知道」。本轮不真发通知，等打包外壳。</p>
      <div className="mt-4 rounded-card border border-line p-3">
        <label className="flex items-center gap-2 text-2 text-ink">
          <input data-notify-system type="checkbox" checked={view?.system ?? false} disabled={busy} onChange={(event) => void update({ system: event.target.checked })} />
          系统通知总开关
        </label>
        <div className="mt-2 flex flex-wrap gap-4 text-2 text-ink-2">
          <label className="flex items-center gap-2">
            <input data-notify-decide type="checkbox" checked={view?.decide ?? true} disabled={busy || !view?.system} onChange={(event) => void update({ decide: event.target.checked })} />
            要你决定（中断等待/授权/问题/质量门/接受）
          </label>
          <label className="flex items-center gap-2">
            <input data-notify-know type="checkbox" checked={view?.know ?? false} disabled={busy || !view?.system} onChange={(event) => void update({ know: event.target.checked })} />
            只要知道（任务完成/问题收拾）
          </label>
        </div>
        <div className="mt-3 text-1 text-ink-3" data-notify-state>
          权限：<span data-notify-permission>{permissionLabel(view)}</span>；{view?.platform ?? '等待打包外壳（Tauri）'}
        </div>
        <button type="button" data-notify-check disabled={busy} onClick={async () => { setBusy(true); try { setView(await notificationPermissionCheck()); } finally { setBusy(false); } }} className="mt-2 rounded-btn border border-line px-3 py-1.5 text-2 text-ink-2">再查权限</button>
      </div>
    </section>
  );
}
