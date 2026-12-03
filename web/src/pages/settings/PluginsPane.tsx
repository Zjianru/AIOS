/**
 * 设置 › 插件：官方插件列表。
 *
 * 卡上写插件名、说明、开关、Skill 摘要、数据目录与「打开/关掉影响」；
 * 开关走 plugin_set，和插件页开关同一条路径（settings.plugins + 共享 PluginSwitches）。
 */

import { useCallback, useEffect, useState } from 'react';
import { toast } from 'sonner';
import { go } from '@/app/navigate';
import { Switch } from '@/components/ui/switch';
import { pluginList, pluginSet, ServiceHttpError, packageStatus, packageUninstall, type PluginView } from '@/data/service';
import type { PackageStatusView } from '@/data/generated/PackageStatusView';
import { usePackageStatusChanged, useSettingsChanged } from '@/data/settingsEvents';

function reasonOf(error: unknown): string {
  if (error instanceof ServiceHttpError && error.detail) return error.detail;
  if (error instanceof Error) return error.message;
  return '连不上内核';
}

function formatBytes(bytes: number): string {
  if (bytes <= 0) return '—';
  if (bytes < 1024) return bytes + ' B';
  const mib = bytes / 1_048_576;
  if (mib >= 1) return mib.toFixed(1) + ' MiB';
  return (bytes / 1024).toFixed(0) + ' KB';
}

const PACK_ID = 'office-preview';

/** Office 卡下面的预览插件包一行：状态、进度、来源/许可证、让 Kind 装、卸载。 */
function PackRow({ on }: { on: boolean }) {
  const [pkg, setPkg] = useState<PackageStatusView | null>(null);
  const [uninstalling, setUninstalling] = useState(false);
  const load = useCallback(async () => {
    try {
      const response = await packageStatus();
      setPkg(response.packages.find((item) => item.id === PACK_ID) ?? null);
    } catch {
      // 读不到包状态按没装显示，不阻塞设置页。
      setPkg(null);
    }
  }, []);
  const apply = useCallback((status: PackageStatusView) => {
    if (status.id === PACK_ID) setPkg(status);
  }, []);
  useEffect(() => { void load(); }, [load]);
  usePackageStatusChanged(apply);

  const phase = pkg?.state ?? 'not-installed';
  const busy = phase === 'downloading' || phase === 'verifying';
  const total = pkg?.totalBytes ?? 0;
  const done = pkg?.doneBytes ?? 0;
  const downloadText = formatBytes(total);
  const diskText = formatBytes(pkg?.unpackedBytes ?? 0);
  const status =
    phase === 'downloading'
      ? '正在下载 ' + formatBytes(done) + ' / ' + formatBytes(total)
      : phase === 'verifying'
        ? '下载完了，正在核对引擎和字体…'
        : phase === 'installed'
          ? '已装' +
            (pkg?.installedAt ? '（' + new Date(pkg.installedAt * 1000).toLocaleString('zh-CN') + '）' : '') +
            ' · 核对过 · Office 文件照原样预览，生成的表格出图自检'
          : phase === 'failed'
            ? '没装上：' + (pkg?.reason ?? '下载或核对失败') + '。这次没留半包，可以再试'
            : '没装：Office 文件没有保真预览，写任务生成的表格也不做视觉自检。下载约 ' +
              downloadText +
              '，装好占约 ' +
              diskText +
              '，点了才下载';
  const tone = phase === 'installed' ? 'var(--done)' : busy ? 'var(--run)' : phase === 'failed' ? 'var(--fail)' : 'var(--line-2)';

  return (
    <div className={on ? 'flex items-center gap-3 border-t border-line px-4 py-3' : 'flex items-center gap-3 border-t border-line px-4 py-3 opacity-60'} data-kind="office-pack" data-phase={phase}>
      <span className="block size-2 shrink-0 rounded-full" style={{ backgroundColor: tone }} />
      <div className="min-w-0">
        <div className="text-3 text-ink">
          预览插件包
          <span className="ml-2 text-2 text-ink-3">{pkg?.version ?? ''}</span>
        </div>
        <div className="mt-0.5 text-1 leading-4 text-ink-3" data-kind="office-pack-status">{status}</div>
        {phase === 'downloading' ? (
          <div className="mt-1.5 h-1 w-56 overflow-hidden rounded-full bg-hover">
            <div className="h-full rounded-full bg-[var(--run)] transition-[width]" style={{ width: Math.round((done / Math.max(1, total)) * 100) + '%' }} />
          </div>
        ) : null}
        <div className="mt-1 text-1 leading-4 text-ink-3" data-kind="office-pack-source">
          {pkg?.source ? '来源：' + pkg.source + '（' + (pkg.license ?? '') + '）' : '来源和许可证随清单内置'}
        </div>
      </div>
      <div className="ml-auto shrink-0">
        {phase === 'not-installed' || phase === 'failed' ? (
          <button
            type="button"
            disabled={!on}
            onClick={() => {
              go('kind');
              toast('到和 Kind 的对话里说「装一下 Office 预览插件包」', { description: '它会出安装卡；点了才下载。' });
            }}
            className="rounded-btn border border-line-2 px-2.5 py-1 text-2 text-ink-2 transition-colors enabled:hover:bg-hover disabled:cursor-not-allowed disabled:opacity-50"
            data-kind="office-pack-ask"
          >
            让 Kind 装
          </button>
        ) : phase === 'installed' ? (
          <button
            type="button"
            disabled={uninstalling}
            onClick={() => {
              setUninstalling(true);
              void packageUninstall({ id: PACK_ID })
                .then((response) => {
                  toast(response.removed ? '卸载了：只删了包目录' : '这个包本来就没装', {
                    description: 'Office 文件回到「没有保真预览」，Kind 照样能读文字',
                  });
                  void load();
                })
                .catch((error: Error) => toast.error(error.message))
                .finally(() => setUninstalling(false));
            }}
            className="rounded-btn px-2.5 py-1 text-2 text-[var(--fail)] transition-colors hover:bg-[var(--fail-soft)] disabled:opacity-50"
            data-kind="office-pack-uninstall"
          >
            卸载
          </button>
        ) : null}
      </div>
    </div>
  );
}

export function PluginsPane() {
  const [plugins, setPlugins] = useState<PluginView[]>([]);
  const [loaded, setLoaded] = useState(false);
  const [savingId, setSavingId] = useState<string | null>(null);

  const load = useCallback(async () => {
    try {
      const response = await pluginList();
      setPlugins(response.plugins);
      setLoaded(true);
    } catch (error) {
      setLoaded(true);
      toast('插件列表没读出来', { description: reasonOf(error) });
    }
  }, []);
  useEffect(() => { void load(); }, [load]);
  useSettingsChanged(['plugins'], load);

  async function toggle(plugin: PluginView, next: boolean) {
    setSavingId(plugin.id);
    try {
      const response = await pluginSet({ id: plugin.id, enabled: next });
      setPlugins(response.plugins);
      toast(next ? plugin.name + ' 已打开' : plugin.name + ' 已关掉', {
        description: next
          ? '下一轮起 Kind/任务能看到 Office 工具。'
          : 'Office 工具一律回「已关」；已生成的文件和数据保留。',
      });
    } catch (error) {
      toast(next ? '插件没打开' : '插件没关掉', { description: reasonOf(error) });
    } finally {
      setSavingId(null);
    }
  }

  if (!loaded) {
    return (
      <div className="mt-4 text-2 text-ink-3" data-kind="plugin-loading">
        正在读插件设置…
      </div>
    );
  }

  return (
    <div className="mt-4" data-kind="plugins-pane">
      {plugins.map((plugin) => (
        <div key={plugin.id} className="border-b border-line py-4" data-kind="plugin-card">
          <div className="flex items-start gap-4">
            <div className="min-w-0 flex-1">
              <div className="flex items-center gap-2">
                <span className="text-3 text-ink">{plugin.name}</span>
                <span className="rounded-btn bg-hover px-1.5 py-0.5 text-1 text-ink-3">
                  官方插件
                </span>
              </div>
              <p className="mt-1 text-2 leading-5 text-ink-2">{plugin.description}</p>
            </div>
            <div className="shrink-0 pt-0.5">
              <button
                type="button"
                role="switch"
                aria-checked={plugin.enabled}
                data-kind="plugin-toggle"
                disabled={savingId === plugin.id}
                onClick={() => void toggle(plugin, !plugin.enabled)}
                className="inline-flex items-center gap-2"
              >
                <span className="text-2 text-ink-2" data-kind="plugin-state">
                  {plugin.enabled ? '已开启' : '已关闭'}
                </span>
                <Switch checked={plugin.enabled} />
              </button>
            </div>
          </div>

          <p className="mt-3 text-2 leading-5 text-ink-3" data-kind="plugin-effect">
            {plugin.enabled
              ? '打开影响：Kind 和任务能读 xlsx/docx/pptx，写任务能新建 xlsx；关掉后这些工具一律回「已关」，已生成的文件和数据保留。'
              : '打开影响：增加 office_read（Kind/任务）和 office_create（写任务，只建 xlsx）；不会跑进程，也不带运行时。'}
          </p>

          <dl className="mt-3 grid gap-1 text-2 leading-5">
            <div className="flex gap-2">
              <dt className="shrink-0 text-ink-3">Skill 摘要</dt>
              <dd className="text-ink-2">{plugin.skill_summary}</dd>
            </div>
            <div className="flex gap-2">
              <dt className="shrink-0 text-ink-3">数据目录</dt>
              <dd className="break-all font-mono text-1 text-ink-3">{plugin.data_dir}</dd>
            </div>
          </dl>

          {plugin.id === 'office' ? <PackRow on={plugin.enabled} /> : null}
        </div>
      ))}

      {loaded && plugins.length === 0 ? (
        <p className="py-4 text-2 text-ink-3">还没有可用的官方插件。</p>
      ) : null}

    </div>
  );
}
