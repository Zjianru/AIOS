/**
 * 设置 › 执行：席位、全局暂停、默认角色的 bash 开关。
 *
 * 值来自 settings.json（settings-update 全空请求只读），保存走同一个入口；暂停/席位
 * 在服务端同时更新任务运行时的准入闸门，页面显示的就是生效值。席位只收 1–16（D66），
 * 0/17 和非法输入当场拒绝，不写文件；写盘失败保留旧值并说原因。
 * bash 是单独的一项（D85）：默认关，只影响以后派的任务；开了以后命令也只写得到
 * 任务的世界（自己的目录或项目工作树，加写集），读不受限，想改世界外的写进交付的 outside。
 */

import { useEffect, useState } from 'react';
import { toast } from 'sonner';
import { Switch } from '@/components/ui/switch';
import {
  execLinesUpdate,
  loadExecSettings,
  saveExecSettings,
  ServiceHttpError,
} from '@/data/service';
import { useSettingsEvents } from '@/data/settingsEvents';

const MIN_SEATS = 1;
const MAX_SEATS = 16;

function reasonOf(error: unknown): string {
  if (error instanceof ServiceHttpError && error.detail) return error.detail;
  if (error instanceof Error && error.message) return error.message;
  return '连不上内核';
}

function Row({ title, hint, children }: { title: string; hint: string; children: React.ReactNode }) {
  return (
    <div className="flex items-start gap-6 border-b border-line py-4">
      <div className="min-w-0 flex-1">
        <div className="text-3 text-ink">{title}</div>
        <div className="mt-0.5 text-2 leading-5 text-ink-3">{hint}</div>
      </div>
      <div className="shrink-0 pt-0.5">{children}</div>
    </div>
  );
}

export function ExecSettings() {
  const [seats, setSeats] = useState(3);
  const [draft, setDraft] = useState('3');
  const [paused, setPaused] = useState(false);
  const [savingPause, setSavingPause] = useState(false);
  const [bash, setBash] = useState(false);
  const [savingBash, setSavingBash] = useState(false);
  // 新任务默认的两条线阈值和效果开关（D155/D156/D175）。
  const [yellowDb, setYellowDb] = useState('33');
  const [redDb, setRedDb] = useState('67');
  const [savedYellow, setSavedYellow] = useState(33);
  const [savedRed, setSavedRed] = useState(67);
  const [lineColor, setLineColor] = useState(true);
  const [lineNotify, setLineNotify] = useState(false);
  const [savingLines, setSavingLines] = useState(false);
  useSettingsEvents();

  useEffect(() => {
    let live = true;
    void loadExecSettings()
      .then((view) => {
        if (!live) return;
        setSeats(view.seats);
        setDraft(String(view.seats));
        setPaused(view.paused);
        setBash(view.bash);
        setYellowDb(String(view.yellowPct));
        setRedDb(String(view.redPct));
        setSavedYellow(view.yellowPct);
        setSavedRed(view.redPct);
        setLineColor(view.color);
        setLineNotify(view.notify);
      })
      .catch((error: unknown) => {
        if (live) toast('执行设置没读出来', { description: reasonOf(error) });
      });
    return () => {
      live = false;
    };
  }, []);

  async function commitSeats() {
    const value = Number(draft);
    if (!Number.isInteger(value) || value < MIN_SEATS || value > MAX_SEATS) {
      toast('席位要在 1–16 之间', {
        description: '填 1 到 16 之间的整数；0 和 17 存不进去',
      });
      setDraft(String(seats));
      return;
    }
    if (value === seats) return;
    try {
      const saved = await saveExecSettings({ seats: value });
      setSeats(saved.seats);
      setDraft(String(saved.seats));
    } catch (error) {
      toast('席位没保存', { description: reasonOf(error) });
      setDraft(String(seats));
    }
  }

  async function togglePause(next: boolean) {
    setSavingPause(true);
    try {
      const saved = await saveExecSettings({ paused: next });
      setPaused(saved.paused);
    } catch (error) {
      toast(next ? '暂停没打开' : '暂停没关掉', { description: reasonOf(error) });
    } finally {
      setSavingPause(false);
    }
  }

  async function toggleBash(next: boolean) {
    setSavingBash(true);
    try {
      const saved = await saveExecSettings({ bash: next });
      setBash(saved.bash);
    } catch (error) {
      toast(next ? 'bash 开关没打开' : 'bash 开关没关掉', { description: reasonOf(error) });
    } finally {
      setSavingBash(false);
    }
  }

  async function saveLines(patch: {
    yellowPct?: number;
    redPct?: number;
    color?: boolean;
    notify?: boolean;
  }) {
    setSavingLines(true);
    try {
      const saved = await execLinesUpdate(patch);
      setYellowDb(String(saved.yellowPct));
      setRedDb(String(saved.redPct));
      setSavedYellow(saved.yellowPct);
      setSavedRed(saved.redPct);
      setLineColor(saved.color);
      setLineNotify(saved.notify);
    } catch (error) {
      toast('新任务默认的两条线没保存', { description: reasonOf(error) });
    } finally {
      setSavingLines(false);
    }
  }

  function commitThreshold(which: 'yellow' | 'red') {
    const raw = which === 'yellow' ? yellowDb : redDb;
    const value = Number(raw);
    if (!Number.isInteger(value) || value < 1 || value > 99) {
      toast('变色点要在 1–99 之间', { description: '填 1 到 99 之间的整数；黄点要早于红点' });
      setYellowDb(String(savedYellow));
      setRedDb(String(savedRed));
      return;
    }
    if (
      (which === 'yellow' && value >= savedRed) ||
      (which === 'red' && value <= savedYellow)
    ) {
      toast('变黄要早于变红', { description: '把黄点改小或红点改大再试' });
      setYellowDb(String(savedYellow));
      setRedDb(String(savedRed));
      return;
    }
    void saveLines(which === 'yellow' ? { yellowPct: value } : { redPct: value });
  }

  return (
    <div className="mt-4" data-kind="exec-settings">
      <Row
        title="同时跑几个任务（席位）"
        hint="默认 3 个，最多 16 个。多出来的排队；改小不掐断已经在跑的，只影响之后开跑的。"
      >
        <input
          type="number"
          min={MIN_SEATS}
          max={MAX_SEATS}
          inputMode="numeric"
          value={draft}
          disabled={savingPause}
          onChange={(event) => setDraft(event.target.value)}
          onBlur={() => void commitSeats()}
          onKeyDown={(event) => {
            if (event.key === 'Enter') {
              event.preventDefault();
              void commitSeats();
            }
          }}
          className="w-16 rounded-btn border border-line-2 bg-raised px-2 py-1 text-right text-3 text-ink outline-none focus:border-ink-3/50"
          data-kind="seats"
        />
      </Row>
      <Row
        title="全局暂停"
        hint="关上闸门：新派的任务排队，在跑的那一轮跑完；关掉就是开闸。要马上全停，到各个任务对话里立即停。"
      >
        <Switch
          checked={paused}
          disabled={savingPause}
          onCheckedChange={(next) => void togglePause(next)}
          data-kind="global-pause"
        />
      </Row>
      <Row
        title="默认角色可以跑命令（bash）"
        hint="默认关。打开以后，写任务的 ThinAgent 能跑任意命令；命令也只写得到任务的世界（自己的目录或项目工作树，加写集），读不受限，想改世界外的写进交付的 outside。改动和后果由你自己承担。只影响以后派的任务。"
      >
        <Switch
          checked={bash}
          disabled={savingBash}
          onCheckedChange={(next) => void toggleBash(next)}
          data-kind="bash-toggle"
        />
      </Row>
      <Row
        title="新任务默认：变黄点"
        hint="一件都还没做完时，两条线用掉几成变黄。默认 33%。没单独改过的总任务（包括在跑的）当场照这个算；单独改过的照它自己的。"
      >
        <div className="flex items-center gap-1">
          <input
            type="number"
            min={1}
            max={99}
            inputMode="numeric"
            value={yellowDb}
            disabled={savingLines}
            onChange={(event) => setYellowDb(event.target.value)}
            onBlur={() => commitThreshold('yellow')}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault();
                commitThreshold('yellow');
              }
            }}
            className="w-16 rounded-btn border border-line-2 bg-raised px-2 py-1 text-right text-3 text-ink outline-none focus:border-ink-3/50"
            data-kind="yellow-pct"
          />
          <span className="text-2 text-ink-2">%</span>
        </div>
      </Row>
      <Row
        title="新任务默认：变红点"
        hint="默认 67%。变黄要早于变红。改默认只动没单独改过的总任务。"
      >
        <div className="flex items-center gap-1">
          <input
            type="number"
            min={2}
            max={100}
            inputMode="numeric"
            value={redDb}
            disabled={savingLines}
            onChange={(event) => setRedDb(event.target.value)}
            onBlur={() => commitThreshold('red')}
            onKeyDown={(event) => {
              if (event.key === 'Enter') {
                event.preventDefault();
                commitThreshold('red');
              }
            }}
            className="w-16 rounded-btn border border-line-2 bg-raised px-2 py-1 text-right text-3 text-ink outline-none focus:border-ink-3/50"
            data-kind="red-pct"
          />
          <span className="text-2 text-ink-2">%</span>
        </div>
      </Row>
      <Row
        title="越过变色点时卡变色、往前排"
        hint="默认开。只影响显示和排序，不停工、不减席位、不换模型。"
      >
        <Switch
          checked={lineColor}
          disabled={savingLines}
          onCheckedChange={(next) => void saveLines({ color: next })}
          data-kind="line-color"
        />
      </Row>
      <Row
        title="越过变色点时提醒我"
        hint="默认关。每条线、每个阈值越过时发一条「只要知道」的通知；来回抖动不再发。"
      >
        <Switch
          checked={lineNotify}
          disabled={savingLines}
          onCheckedChange={(next) => void saveLines({ notify: next })}
          data-kind="line-notify"
        />
      </Row>
    </div>
  );
}
