import { useEffect, useState } from 'react';
import type { DiagnosticsExportResponse } from '@/data/generated/DiagnosticsExportResponse';
import type { AboutReadResponse } from '@/data/generated/AboutReadResponse';
import { aboutRead, diagnosticsExport, diagnosticsOpen } from '@/data/service';
import { toast } from 'sonner';

export function AboutSettings() {
  const [range, setRange] = useState('24h');
  const [includeLogs, setIncludeLogs] = useState(false);
  const [includeRecords, setIncludeRecords] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [result, setResult] = useState<DiagnosticsExportResponse | null>(null);
  const [busy, setBusy] = useState(false);
  const [about, setAbout] = useState<AboutReadResponse | null>(null);

  useEffect(() => {
    void aboutRead().then(setAbout).catch(() => {});
  }, []);

  const exportZip = async () => {
    setBusy(true);
    try {
      setResult(await diagnosticsExport(range, includeLogs, includeRecords, confirmed));
      toast.success('诊断包导出到 ~/Downloads');
    } catch (error) {
      toast.error((error as Error).message);
    } finally {
      setBusy(false);
    }
  };

  const openLocation = async () => {
    if (!result) return;
    try {
      await diagnosticsOpen(result.path);
    } catch (error) {
      toast.error((error as Error).message);
    }
  };

  return (
    <section className="mt-6" data-settings="about">
      <h2 className="text-3 font-medium text-ink">关于</h2>
      <p className="mt-1 text-2 leading-5 text-ink-2">
        AIOS 本机应用。诊断包只写本机 ~/Downloads，不上传；Keyring 密钥永远不带。
      </p>
      <div className="mt-4 rounded-card border border-line p-3 text-2 leading-5 text-ink-2" data-about-info>
        <div>版本：<span data-about-version>{about?.version ?? '读取中'}</span></div>
        <div>数据目录：<span data-about-data-dir>{about?.dataDir ?? '读取中'}</span></div>
        <div>运行日志：<span data-about-logs>{about?.logsDir ?? '读取中'}</span></div>
        <div>开源许可：<span data-about-license-text>{about?.license ?? '读取中'}</span></div>
      </div>

      <div className="mt-4 rounded-card border border-line p-3" data-diagnostics>
        <div className="text-2 text-ink">诊断包</div>
        <p className="mt-1 text-1 leading-4 text-ink-3">
          应用与设备信息必带（AIOS/macOS/芯片/内存/提供商名）。运行日志默认不勾；每项会写文件数和大小。对话和任务记录只有勾选才带。
        </p>
        <div className="mt-3 flex flex-wrap items-center gap-3 text-2 text-ink-2">
          <label>
            范围
            <select data-diagnostics-range value={range} onChange={(event) => setRange(event.target.value)} className="ml-2 rounded-btn border border-line bg-pane px-2 py-1 text-2 text-ink">
              <option value="24h">24 小时</option>
              <option value="3d">3 天</option>
              <option value="7d">7 天</option>
            </select>
          </label>
          <label className="flex items-center gap-1">
            <input data-diagnostics-logs type="checkbox" checked={includeLogs} onChange={(event) => setIncludeLogs(event.target.checked)} />
            运行日志
          </label>
          <label className="flex items-center gap-1">
            <input data-diagnostics-records type="checkbox" checked={includeRecords} onChange={(event) => setIncludeRecords(event.target.checked)} />
            对话和任务记录
          </label>
        </div>
        <label className="mt-3 flex items-center gap-2 text-2 text-ink-2">
          <input data-diagnostics-confirm type="checkbox" checked={confirmed} onChange={(event) => setConfirmed(event.target.checked)} />
          分享前请确认：我知道包里有什么
        </label>
        <button type="button" data-diagnostics-export disabled={busy || !confirmed} onClick={() => void exportZip()} className="mt-3 rounded-btn bg-active px-3 py-1.5 text-2 text-ink disabled:opacity-50">
          导出诊断包
        </button>
        {result ? (
          <div data-diagnostics-result className="mt-3 text-1 leading-4 text-ink-3">
            <div>已写到 {result.path}（{result.files.length} 个文件，{result.bytes} 字节）</div>
            <button type="button" data-diagnostics-open onClick={() => void openLocation()} className="mt-1 text-ink underline">打开文件位置</button>
          </div>
        ) : null}
      </div>

      <div className="mt-4 rounded-card border border-line p-3 text-2 leading-5 text-ink-2" data-about-license>
        <div className="text-ink">开源许可</div>
        <p className="mt-1 text-1 text-ink-3">AIOS 及其使用的开源组件许可原文随应用提供；这里不提供检查更新、上传或遥测入口。</p>
      </div>
    </section>
  );
}
