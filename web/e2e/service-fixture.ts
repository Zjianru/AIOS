import { spawn, spawnSync } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { copyFile, cp, lstat, mkdir, mkdtemp, readFile, readdir, realpath, rename, rm, symlink, writeFile } from 'node:fs/promises';
import { createServer, request as httpRequest, type Server } from 'node:http';
import net from 'node:net';
import { tmpdir } from 'node:os';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

import {
  awaitHandshake,
  registerCleanup,
  type FifoExit,
  type FifoWriter,
  writeFifo,
} from './support/fifo-gate';
import type { FixtureOptions } from './support/options';
import { startReplay } from './support/replay';
import { seedT064Calendar } from './fixtures/t064-seed.mjs';
import { seedT111ProjectCarries } from './fixtures/t111-seed.mjs';
import { seedT1106, seedT1106Flow } from './fixtures/t1106-seed.mjs';
import { seedT135Dream } from './fixtures/t135-dream-seed.mjs';

// FIFO 放行：测试先建隔离 FIFO，可取消写端成功写入且退出 0 才算握手。
export {
  createFifo, isolatedFifo, releaseFifo, settleWriters, writeFifo,
} from './support/fifo-gate';

const FIXTURE_DIR = path.join(path.dirname(fileURLToPath(import.meta.url)), 'fixtures');

function replayToolCall(
  seq: number,
  turn: number,
  step: number,
  id: string,
  name: string,
  args: string,
  time: number,
): Record<string, unknown> {
  const content = { type: 'tool-call', id, name, arguments: args };
  return {
    type: 'assistant/message',
    seq,
    time,
    data: {
      turn,
      step,
      usage: { inputTokens: 10, outputTokens: 2 },
      message: {
        id: 'msg-' + id,
        role: 'assistant',
        source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
        content: [content],
      },
      stream: [
        { type: 'chunk', time, chunk: { type: 'block-start', index: 0, blockType: 'tool-call' } },
        { type: 'tool-call-chunks', time0: time, index: 0, dt: [], id, name, args: [args] },
        {
          type: 'chunk',
          time,
          chunk: { type: 'block-end', index: 0, block: content },
        },
        { type: 'chunk', time, chunk: { type: 'usage', usage: { inputTokens: 10, outputTokens: 2 } } },
        { type: 'chunk', time, chunk: { type: 'finish', reason: { kind: 'tool-calls' } } },
      ],
    },
  };
}

function replayText(
  seq: number,
  turn: number,
  step: number,
  text: string,
  time: number,
): Record<string, unknown> {
  return {
    type: 'assistant/message',
    seq,
    time,
    data: {
      turn,
      step,
      usage: { inputTokens: 10, outputTokens: 3 },
      message: {
        id: 'msg-text-' + String(seq),
        role: 'assistant',
        source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
        content: [{ type: 'text', text }],
      },
      stream: [
        { type: 'chunk', time, chunk: { type: 'block-start', index: 0, blockType: 'text' } },
        { type: 'text-chunks', time0: time, index: 0, dt: [], texts: [text] },
        {
          type: 'chunk',
          time,
          chunk: { type: 'block-end', index: 0, block: { type: 'text', text } },
        },
        { type: 'chunk', time, chunk: { type: 'usage', usage: { inputTokens: 10, outputTokens: 3 } } },
        { type: 'chunk', time, chunk: { type: 'finish', reason: { kind: 'stop' } } },
      ],
    },
  };
}

/** 压缩摘要的回放：文字 + 这次摘要的字面用量（大文本用例里金额要能在卡上看见）。 */
function replaySummary(
  seq: number,
  text: string,
  usage: { inputTokens: number; outputTokens: number },
  time: number,
): Record<string, unknown> {
  return {
    type: 'assistant/message',
    seq,
    time,
    data: {
      turn: 1,
      step: 1,
      usage,
      message: {
        id: 'msg-summary-' + String(seq),
        role: 'assistant',
        source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
        content: [{ type: 'text', text }],
      },
      stream: [
        { type: 'chunk', time, chunk: { type: 'block-start', index: 0, blockType: 'text' } },
        { type: 'text-chunks', time0: time, index: 0, dt: [], texts: [text] },
        {
          type: 'chunk',
          time,
          chunk: { type: 'block-end', index: 0, block: { type: 'text', text } },
        },
        { type: 'chunk', time, chunk: { type: 'usage', usage } },
        { type: 'chunk', time, chunk: { type: 'finish', reason: { kind: 'stop' } } },
      ],
    },
  };
}

/** 一大段文字 + 一次工具调用：上下文靠助手消息长大（工具结果会被剪枝，助手消息不会）。 */
function replayLongToolCall(
  seq: number,
  step: number,
  id: string,
  name: string,
  args: string,
  text: string,
  time: number,
): Record<string, unknown> {
  const toolCall = { type: 'tool-call', id, name, arguments: args };
  return {
    type: 'assistant/message',
    seq,
    time,
    data: {
      turn: 1,
      step,
      usage: { inputTokens: 10, outputTokens: 2 },
      message: {
        id: 'msg-' + id,
        role: 'assistant',
        source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
        content: [{ type: 'text', text }, toolCall],
      },
      stream: [
        { type: 'chunk', time, chunk: { type: 'block-start', index: 0, blockType: 'text' } },
        { type: 'text-chunks', time0: time, index: 0, dt: [], texts: [text] },
        {
          type: 'chunk',
          time,
          chunk: { type: 'block-end', index: 0, block: { type: 'text', text } },
        },
        { type: 'chunk', time, chunk: { type: 'block-start', index: 1, blockType: 'tool-call' } },
        { type: 'tool-call-chunks', time0: time, index: 1, dt: [], id, name, args: [args] },
        { type: 'chunk', time, chunk: { type: 'block-end', index: 1, block: toolCall } },
        {
          type: 'chunk',
          time,
          chunk: { type: 'usage', usage: { inputTokens: 10, outputTokens: 2 } },
        },
        { type: 'chunk', time, chunk: { type: 'finish', reason: { kind: 'tool-calls' } } },
      ],
    },
  };
}

/**
 * T135.14ah 运行中任务卡：
 * - Kind 派一件真任务；
 * - 任务先等在命名管道上（第一条 bash），放开后连发四段 4 万字助手文本攒大上下文；
 * - 窗口压小后自动压缩一次（摘要回放带字面用量），再读文件、停在第二条管道；
 * - 停住时任务还在跑、还没交报告：监控页卡上应已含摘要金额。
 */
function t13514ahTaskCardScripts(): {
  kind: string;
  thin: string;
  compaction: string;
  routes: string;
} {
  const t0 = 1795200000000;
  const rows = (items: Record<string, unknown>[]) =>
    items.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) +
    String.fromCharCode(10);
  const kind = rows([
    replayToolCall(
      1,
      1,
      1,
      'call-14ah-accept',
      'task_accept',
      JSON.stringify({
        quote: 'hello.txt',
        title: 'T135AH 任务卡金额',
        requirement:
          '先跑一条命令等测试信号；收到后输出几段大文本、读一下 hello.txt，然后交报告。标记 T135AH-TASK。',
        dod: '任务卡上的金额随压缩变化；任务交报告 ready。',
        write_scope: 'hello.txt',
        estimate_cost_usd: 0.05,
        estimate_minutes: 30,
      }),
      t0,
    ),
    replayText(2, 1, 2, '收到，已经派下去了。', t0 + 10),
  ]);
  const big = (seq: number, id: string, fill: string) =>
    replayLongToolCall(
      seq,
      seq,
      id,
      'bash',
      JSON.stringify({
        description: '继续',
        command: 'printf ok',
        timeoutMs: 30_000,
      }),
      fill.repeat(40_000),
      t0 + 100 + seq,
    );
  const thin = rows([
    replayToolCall(
      1,
      1,
      1,
      'call-14ah-gate',
      'bash',
      JSON.stringify({
        description: '等测试发信号',
        command:
          "mkfifo .aios-gate-fifo 2>/dev/null || true; read -r line < .aios-gate-fifo; printf 'gate released\n' > gate-output.txt",
        timeoutMs: 30_000,
      }),
      t0 + 200,
    ),
    big(2, 'call-14ah-big1', 'x'),
    big(3, 'call-14ah-big2', 'y'),
    big(4, 'call-14ah-big3', 'z'),
    big(5, 'call-14ah-big4', 'w'),
    replayToolCall(
      6,
      1,
      6,
      'call-14ah-read',
      'read',
      JSON.stringify({ file_path: 'hello.txt' }),
      t0 + 300,
    ),
    replayToolCall(
      7,
      1,
      7,
      'call-14ah-hold',
      'bash',
      JSON.stringify({
        description: '压缩后停住等第二次信号',
        command:
          "mkfifo .aios-hold-fifo 2>/dev/null || true; read -r line < .aios-hold-fifo",
        timeoutMs: 30_000,
      }),
      t0 + 400,
    ),
    replayToolCall(
      8,
      1,
      8,
      'call-14ah-report',
      'task_report',
      JSON.stringify({ state: 'ready', summary: '大上下文压缩后交了报告。' }),
      t0 + 500,
    ),
    replayText(9, 1, 9, '任务做完了。', t0 + 600),
  ]);
  // 摘要用量取 5000/100：和助手消息的 10/2 分开，卡上金额变化一眼能认出来。
  const compaction = rows([
    replaySummary(1, '压缩摘要：保留任务事实。', { inputTokens: 5000, outputTokens: 100 }, t0 + 700),
  ]);
  const routes = JSON.stringify({
    routes: [
      { contains: 'compaction engine', file: 'ah-compaction.jsonl', paceMs: 50 },
      { contains: 'task_accept', file: 'ah-kind.jsonl', paceMs: 10 },
      { contains: 'T135AH-TASK', file: 'ah-thin.jsonl', paceMs: 10 },
    ],
  });
  return { kind, thin, compaction, routes };
}

/** T110.9：Kind 分享 / 还没连上 / 提炼的回放脚本。 */
function t1109Script(scenario: NonNullable<FixtureOptions['t1109']>): string {
  const rows: Record<string, unknown>[] = [];
  const base = 1795200000000;
  let seq = 1;
  const call = (turn: number, step: number, id: string, name: string, args: unknown) => {
    rows.push(replayToolCall(seq, turn, step, id, name, JSON.stringify(args), base + seq * 10));
    seq += 1;
  };
  const text = (turn: number, step: number, value: string) => {
    rows.push(replayText(seq, turn, step, value, base + seq * 10));
    seq += 1;
  };
  if (scenario === 'export') {
    call(1, 1, 'call-t1109-export-skill', 'skill', { name: 'aios-flows' });
    call(1, 2, 'call-t1109-export-card', 'propose_action', {
      title: '把内容运营导出给同事',
      brief: '导出成一个 .aios，存到 ~/Downloads；key、权限、知识不带。点了才写。',
      options: [
        {
          id: 'export',
          action: 'share_export',
          label: '导出',
          details: {
            requestId: 'req-t1109-export',
            items: [{ kind: 'flow', id: 'flow-t1106-demo' }],
          },
        },
      ],
    });
    text(1, 3, '导出卡在下面：写什么、带什么、不带什么都由程序填；点了才存文件。');
  } else if (scenario === 'import') {
    call(1, 1, 'call-t1109-import-skill', 'skill', { name: 'aios-flows' });
    call(1, 2, 'call-t1109-import-card', 'propose_action', {
      title: '导入你放进来的 .aios',
      brief: '先看预览：带了什么、同名怎么办、缺什么；点了才写。',
      options: [
        {
          id: 'import',
          action: 'share_import',
          label: '导入（同名另存一份）',
          details: { requestId: 'req-t1109-import', mode: 'copy' },
        },
      ],
    });
    text(1, 3, '预览卡在下面；和页面选文件后的预览是同一份。');
  } else if (scenario === 'missing') {
    call(1, 1, 'call-t1109-missing-skill', 'skill', { name: 'aios-guide' });
    text(
      1,
      2,
      '缺角色：入职或换人；缺技能：技能导入；连接或 key：去 设置 › 模型与连接 自己填，我不碰 key。',
    );
  } else {
    call(1, 1, 'call-t1109-distil-skill', 'skill', { name: 'aios-flows' });
    call(1, 2, 'call-t1109-distil-question', 'ask_user_question', {
      questions: [
        {
          id: 'pick',
          header: '挑一件',
          question: '台账里做过不止一次的有这两件，要提炼哪一件？',
          options: [
            { label: '收集竞品定价', description: '做过 3 次' },
            { label: '发布内容', description: '做过 2 次' },
          ],
        },
      ],
    });
    call(1, 3, 'call-t1109-distil-card', 'propose_action', {
      title: '从「收集竞品定价」起草新流程',
      brief: '按每次一样的部分起草；拿不准的标出来问你。点了才新建草稿。',
      options: [
        {
          id: 'create',
          action: 'flow_create',
          label: '新建草稿',
          details: { requestId: 'req-t1109-distil', name: '从做过的事提炼的流程' },
        },
      ],
    });
    text(1, 4, '挑好了：按这件做过的步骤起草，卡上是新建草稿。');
  }
  return rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10);
}

/** 用 /connect 换到的 cookie 调 /api（e2e 不再带 query token）。 */
export async function apiPost(
  request: any,
  fixture: KernelFixture,
  data: unknown,
) {
  return apiPostTo(request, fixture.baseUrl, fixture.token, data);
}

/** 绕过页面与服务的代理直连服务；断线期服务端仍要收到写入时用。 */
export async function apiPostTo(
  request: any,
  baseUrl: string,
  token: string,
  data: unknown,
) {
  const connect = await request.get(
    baseUrl + '/connect?token=' + encodeURIComponent(token),
    { maxRedirects: 0 },
  );
  const setCookie = connect.headers()['set-cookie'];
  if (!setCookie) throw new Error('connect 没有返回 set-cookie');
  const cookie = setCookie.split(';', 1)[0];
  return request.post(baseUrl + '/api', {
    data,
    headers: { Cookie: cookie },
  });
}

/** 真实内核夹具登记的 FIFO 写端：close 与信号取消都等它退出再删 dataDir。 */
export interface FixtureFifoControl {
  releaseFifo(fifoPath: string, text?: string, timeoutMs?: number): Promise<FifoExit>;
  /** close 的逐步事实（顺序证据）；AIOS_FIXTURE_TRACE=1 时才同时打到 stderr。 */
  closeJournal: readonly string[];
}

export interface KernelFixture {
  baseUrl: string;
  /** 不经页面与服务之间代理的服务地址；代理断开时写服务端用。 */
  directBaseUrl: string;
  token: string;
  dataDir: string;
  /** D78：隔离的 HOME；真 key 写文件用例在它下面看结果。 */
  homeDir?: string;
  /** T008.4：假 DeepSeek 的 endpoint（页面连接会被 e2e 改写到它）。 */
  fakeEndpoint: string;
  /** T008.4：假 DeepSeek 最近一次请求体里的 model（下一轮生效断言用）。 */
  lastModel: () => Promise<string | null>;
  /** T012.9：假 DeepSeek 最近一次请求的完整请求体（断言思考档用）。 */
  lastRequest: () => Promise<Record<string, unknown> | null>;
  /** 路径显示用例：会话规范化后的工作目录，和它之外的一个临时目录。 */
  paths?: { cwd: string; outside: string };
  /** 真 key fixture：serve 进程的 stderr。 */
  stderr?: () => string;
  /** 设置页「联网搜索」用例：本地假 Exa 的根地址和收到的授权头。 */
  exa?: { baseUrl: string; requests: () => string[] };
  /** 读网页用例：本地假网页代理收到的目标 URL（本机地址不该出现在这里）。 */
  fetch?: { requests: () => string[] };
  dropProxy?: () => Promise<void>;
  restoreProxy?: () => Promise<void>;
  /// T007 #1：页面开着时重启同一个端口的服务（新进程=新 cookie 钥匙，旧页面会话失效）。
  restart?: () => Promise<void>;
  /// T029.3：再起一个假模型回放（新端口、新路由文件），返回新地址；老进程留着继续服务在跑的任务。
  /// 测试把连接的 endpoint 换到新地址后再重启 serve——重启汇报的卡就能带真实任务 id。
  switchReplay?: (routesFile: string) => Promise<string>;
  close(): Promise<void>;
}

/**
 * 正式协议版本的单一来源：serve 启动时 CLI 写进 monitor 的 process-start 记录。
 * 不读受测 ready 帧，也不在 specs 里另写常量；isolated dataDir 里每个进程一条。
 */
export async function processStartProtocolVersion(fixture: { dataDir: string }): Promise<number> {
  const dir = path.join(fixture.dataDir, 'monitor');
  const files = (await readdir(dir)).filter((file) => file.endsWith('.jsonl')).sort();
  for (const file of files) {
    const text = await readFile(path.join(dir, file), 'utf8');
    for (const line of text.split('\n')) {
      if (!line.trim()) continue;
      const record = JSON.parse(line) as { attributes?: Record<string, unknown> };
      const attributes = record.attributes;
      if (
        attributes?.['telemetry.op'] === 'process-start' &&
        typeof attributes.protocolVersion === 'number'
      ) {
        return attributes.protocolVersion;
      }
    }
  }
  throw new Error('monitor 里没有 process-start.protocolVersion：' + fixture.dataDir);
}

/** 接缝 5：假 DeepSeek 脚本回放 + 真 aios-dev serve（页面也由它同源托管）。 */
export async function startKernelFixture(
  options: FixtureOptions = {},
): Promise<KernelFixture & FixtureFifoControl> {
  const dataDir = await mkdtemp(path.join(tmpdir(), 'aios-t007-'));
  if (options.t1104) {
    await copyFile(
      path.join(FIXTURE_DIR, 't1104-flows.sqlite'),
      path.join(dataDir, 'flows.sqlite'),
    );
  }
  if (options.t064Calendar) {
    await seedT064Calendar(dataDir);
  }
  if (options.t111Carries) {
    await seedT111ProjectCarries(dataDir);
  }
  if (options.t1106) {
    await seedT1106(dataDir);
  }
  if (options.w493) {
    await seedT1106Flow(dataDir);
    await writeFile(path.join(dataDir, 'notes.md'), '# 项目笔记\n');
  }
  if (options.t135DreamSeed) {
    seedT135Dream(dataDir, { latestFailed: options.t135DreamSeed === 'latest-failed' });
  }
  if (options.realCatalog) {
    // 真实目录截取直接当缓存用：mtime 是现在，服务按 cache 读，不再拉网络。
    const capture = path.join(
      FIXTURE_DIR,
      '../../..',
      'crates/model/tests/test_data/models.dev-20261204.json',
    );
    await mkdir(path.join(dataDir, 'catalog'), { recursive: true });
    await copyFile(capture, path.join(dataDir, 'catalog', 'models-dev.json'));
  }
  if (options.skillStore) {
    // 能力页：data-dir/skills 下一个真技能；服务第一次读时登记（不预置 sqlite）。
    const skill = path.join(dataDir, 'skills', 'demo');
    await mkdir(skill, { recursive: true });
    await writeFile(
      path.join(skill, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示技能：看文件和版本。\n---\n\n# Demo\n\n读 `notes.md`，缺的写 `missing.md`，夹外写 `../outside.md`。\n',
    );
    await writeFile(path.join(skill, 'notes.md'), 'notes\n');
    await writeFile(path.join(skill, 'run.sh'), '#!/bin/sh\necho demo\n');
    await writeFile(path.join(skill, 'big.md'), 'x'.repeat(300 * 1024));
    await writeFile(path.join(skill, 'bin.dat'), Buffer.from([0, 1, 2, 3]));
  }
  if (options.t1103) {
    // 员工档案：第二个已装技能，用来走装备浮层的加技能。
    const skill = path.join(dataDir, 'skills', 'demo-two');
    await mkdir(skill, { recursive: true });
    await writeFile(
      path.join(skill, 'SKILL.md'),
      '---\nname: demo-two\ndescription: 演示技能二：给档案加技能用。\n---\n\n# Demo two\n',
    );
  }
  if (options.t073Cards) {
    await copyFile(
      path.join(FIXTURE_DIR, 't073-memory.sqlite'),
      path.join(dataDir, 'memory.sqlite'),
    );
  }
  if (options.t062TaskGraphs) {
    // 任务库直接预置：三张已确认图 + 一个单派任务；工作页只读快照。
    await copyFile(path.join(FIXTURE_DIR, 't062-task-graphs.sqlite'), path.join(dataDir, 'tasks.sqlite'));
    await writeFile(path.join(dataDir, 'hello.txt'), 'hello from fixture\n');
  }
  if (options.t105TwoLayer) {
    // 两层图夹具（真任务库，work/task-read 由真内核现算，不 page.route）。
    const name = options.t105TwoLayer === 5 ? 't105-two-layer-5.sqlite' : 't105-two-layer-4.sqlite';
    await copyFile(path.join(FIXTURE_DIR, name), path.join(dataDir, 'tasks.sqlite'));
  }
  if (options.t118TaskNote) {
    // 对象说明夹具：任务库里两个任务，一个有 Kind 写的说明、一个没有。
    await copyFile(path.join(FIXTURE_DIR, 'object-note-task.sqlite'), path.join(dataDir, 'tasks.sqlite'));
  }
  if (options.t118WaitOrder) {
    // 等你顺序夹具：红线已过的接受项 + 没线的接受项。
    await copyFile(path.join(FIXTURE_DIR, 'wait-order-red-line.sqlite'), path.join(dataDir, 'tasks.sqlite'));
  }
  if (options.t123WaitLinePush) {
    // 等你排序夹具：两个没线的接受项，test 里再给它们设线。
    await copyFile(path.join(FIXTURE_DIR, 'wait-order-line-push.sqlite'), path.join(dataDir, 'tasks.sqlite'));
  }
  // 路径夹具里的绝对路径要在起回放之前换成真实目录：工作目录内的那一份用规范化路径，
  // 和会话 header 的 cwd（serve 会 canonicalize）一致；之外的一份单独建一个临时目录。
  let paths: KernelFixture['paths'];
  let replayFile: string | undefined;
  let routesFile: string | undefined;
  if (options.pathsTurn) {
    const outside = await mkdtemp(path.join(tmpdir(), 'aios-t014-outside-'));
    const cwd = await realpath(dataDir);
    const template = await readFile(path.join(FIXTURE_DIR, 'tool-paths.jsonl'), 'utf8');
    replayFile = path.join(dataDir, 'replay-tool-paths.jsonl');
    await writeFile(
      replayFile,
      template.split('__CWD__').join(cwd).split('__OUTSIDE__').join(outside),
    );
    paths = { cwd, outside };
  }
  // 缺项和坏 JSON 的根会话日志直接写好（不发模型请求），serve 打开就能看卡/文本。
  if (options.taskResult === 'missing' || options.taskResult === 'bad-json') {
    const name = options.taskResult === 'missing' ? 't024-missing.jsonl' : 't024-bad-json.jsonl';
    const template = await readFile(path.join(FIXTURE_DIR, name), 'utf8');
    const cwd = await realpath(dataDir);
    const rows = template.split('__DATA_DIR__').join(cwd);
    const header = JSON.parse(rows.split(String.fromCharCode(10), 1)[0]) as { id: string };
    const sessions = path.join(dataDir, 'sessions');
    await mkdir(sessions, { recursive: true });
    await writeFile(path.join(sessions, header.id + '.jsonl'), rows);
    await writeFile(
      path.join(dataDir, 'kind-root.json'),
      JSON.stringify({ version: 1, sessionId: header.id }),
    );
  }

  if (options.skillImport) {
    // 技能导入：一个本地技能包 + 一条回放，让 Kind 真调用取包/草稿工具。
    const pkg = path.join(dataDir, 'import-src');
    const alpha = path.join(pkg, 'alpha');
    const beta = path.join(pkg, 'beta');
    const gamma = path.join(pkg, 'gamma');
    await mkdir(path.join(alpha, 'scripts'), { recursive: true });
    await mkdir(beta, { recursive: true });
    await mkdir(gamma, { recursive: true });
    await writeFile(
      path.join(alpha, 'SKILL.md'),
      '---\nname: alpha\ndescription: 演示导入\n---\n\n# Alpha\n\n用 \u{60}scripts/run.sh\u{60} 跑。\n',
    );
    await writeFile(path.join(alpha, 'scripts/run.sh'), '#!/bin/sh\necho alpha\n');
    await writeFile(path.join(alpha, 'big.md'), 'x'.repeat(300 * 1024));
    await writeFile(path.join(alpha, 'bin.dat'), Buffer.from([0, 1, 2, 3]));
    await writeFile(
      path.join(beta, 'SKILL.md'),
      '---\nname: beta\ndescription: 同名演示\n---\n\n# Beta\n',
    );
    await writeFile(
      path.join(gamma, 'SKILL.md'),
      '---\nname: gamma\ndescription: 没补草稿\n---\n\n# Gamma\n',
    );
    // 同名判断用：已有 demo。
    const demo = path.join(dataDir, 'skills', 'demo');
    await mkdir(demo, { recursive: true });
    await writeFile(
      path.join(demo, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示技能\n---\n\n# Demo\n',
    );
    const startedAt = Date.now();
    const rows: Record<string, unknown>[] = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd: await realpath(dataDir) },
      replayToolCall(1, 1, 1, 'call-import-fetch', 'skill_import_fetch', JSON.stringify({ path: pkg }), startedAt + 1),
      replayToolCall(2, 1, 2, 'call-import-draft-a', 'skill_import_draft', JSON.stringify({
        importId: 1,
        skillId: 1,
        name: 'alpha-import',
        when: '演示导入',
        acts: [
          {
            kind: 'run',
            what: '跑脚本',
            file: 'SKILL.md',
            quote: '用 \u{60}scripts/run.sh\u{60} 跑。',
            runs: ['bash scripts/run.sh'],
          },
          {
            kind: 'read',
            what: '读一段不存在的原文',
            file: 'SKILL.md',
            quote: '这段原文在文件里根本找不到',
          },
        ],
      }), startedAt + 2),
      replayToolCall(3, 1, 3, 'call-import-draft-b', 'skill_import_draft', JSON.stringify({
        importId: 1,
        skillId: 2,
        name: 'demo',
        when: '同名演示',
      }), startedAt + 3),
      replayText(4, 1, 4, '取好了，去能力页确认。', startedAt + 4),
    ];
    replayFile = path.join(dataDir, 'replay-skill-import.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }

  if (options.skillSamples) {
    // 技能页：12 个样例包逐个走 Kind 的取包/草稿工具；页面只负责确认安装和看详情。
    const samples = [
      'binary',
      'cursor-mdc',
      'missing-ref',
      'multi-skill',
      'no-frontmatter',
      'oversized-or-nonutf8',
      'prompt-md',
      'readme-only',
      'script-heavy',
      'single-file',
      'status-report',
      'wechat-layout',
    ];
    const samplesRoot = path.resolve(
      path.dirname(fileURLToPath(import.meta.url)),
      '../../crates/skillstore/tests/fixtures/skill-samples',
    );
    const packageRoot = path.join(dataDir, 'import-samples');
    await mkdir(packageRoot, { recursive: true });
    const startedAt = Date.now();
    const rows: Record<string, unknown>[] = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd: await realpath(dataDir) },
    ];
    let seq = 1;
    let at = startedAt;
    const next = () => {
      seq += 1;
      at += 1;
      return { seq, at };
    };
    const importIds = new Map<string, number>();
    let importIndex = 0;
    for (const name of samples) {
      await cp(path.join(samplesRoot, name), path.join(packageRoot, name), { recursive: true });
      importIndex += 1;
      importIds.set(name, importIndex);
      const stamp = next();
      rows.push(
        replayToolCall(
          stamp.seq,
          1,
          seq,
          'call-sample-fetch-' + name,
          'skill_import_fetch',
          JSON.stringify({ path: path.join(packageRoot, name) }),
          stamp.at,
        ),
      );
    }
    // skill_import_entry.id 是全局自增：按取包顺序累加，不按每条导入从 1 开始。
    const drafts: { importName: string; skillId: number; name: string }[] = [];
    let entryId = 0;
    for (const name of samples) {
      if (name === 'multi-skill') {
        entryId += 1;
        drafts.push({ importName: name, skillId: entryId, name: 'brainstorming' });
        entryId += 1;
        drafts.push({ importName: name, skillId: entryId, name: 'systematic-debugging' });
      } else {
        entryId += 1;
        drafts.push({ importName: name, skillId: entryId, name });
      }
    }
    for (const draft of drafts) {
      const stamp = next();
      rows.push(
        replayToolCall(
          stamp.seq,
          1,
          seq,
          'call-sample-draft-' + draft.name,
          'skill_import_draft',
          JSON.stringify({
            importId: importIds.get(draft.importName),
            skillId: draft.skillId,
            name: draft.name,
            when: '样例：' + draft.name,
          }),
          stamp.at,
        ),
      );
    }
    const end = next();
    rows.push(replayText(end.seq, 1, seq, '12 个样例都取好了，去能力页逐个确认安装。', end.at));
    replayFile = path.join(dataDir, 'replay-skill-samples.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }

  if (options.skillCopyCard) {
    const demo = path.join(dataDir, 'skills', 'demo');
    await mkdir(demo, { recursive: true });
    await writeFile(
      path.join(demo, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示改复制版\n---\n\n# Demo\n\n原文。\n',
    );
    const startedAt = Date.now();
    const rows = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd: await realpath(dataDir) },
      replayToolCall(
        1,
        1,
        1,
        'call-load-skills',
        'skill',
        JSON.stringify({ name: 'aios-skills' }),
        startedAt + 1,
      ),
      replayToolCall(
        2,
        1,
        2,
        'call-copy-change',
        'propose_action',
        JSON.stringify({
          title: '把 demo 的正文改掉',
          brief: '确认后先给个人份建复制版，再把 SKILL.md 记成新一版。',
          options: [
            {
              id: 'change',
              action: 'skill_copy_change',
              label: '记成新一版',
              description: '只改个人份的 SKILL.md',
              details: {
                skillId: 'demo',
                place: 'personal',
                path: 'SKILL.md',
                text: '---\nname: demo\ndescription: 演示改复制版\n---\n\n# Demo\n\n改过的正文。\n',
                what: '把正文改成「改过的正文」',
                why: '用户要求',
              },
            },
          ],
        }),
        startedAt + 2,
      ),
      replayText(3, 1, 3, '确认卡在下面；点了才会写。', startedAt + 3),
    ];
    replayFile = path.join(dataDir, 'replay-skill-copy-card.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }

  if (options.skillUpstream) {
    const demo = path.join(dataDir, 'skills', 'demo');
    await mkdir(demo, { recursive: true });
    await writeFile(
      path.join(demo, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示上游\n---\n\n# Demo\n\n原文。\n',
    );
    const pkg = path.join(dataDir, 'demo-v2');
    await mkdir(pkg, { recursive: true });
    await writeFile(
      path.join(pkg, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示上游 v2\n---\n\n# Demo\n\n新版正文。\n',
    );
    const startedAt = Date.now();
    const rows = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd: await realpath(dataDir) },
      replayToolCall(1, 1, 1, 'call-load-skills', 'skill', JSON.stringify({ name: 'aios-skills' }), startedAt + 1),
      replayToolCall(2, 1, 2, 'call-copy-notes', 'propose_action', JSON.stringify({
        title: '给 demo 加一条笔记',
        brief: '确认后给个人份建复制版，加 notes.md。',
        options: [{
          id: 'change',
          action: 'skill_copy_change',
          label: '加这条笔记',
          details: {
            skillId: 'demo',
            place: 'personal',
            path: 'notes.md',
            text: '用户要求加的一条笔记。\n',
            what: '加一条笔记',
            why: '用户要求',
          },
        }],
      }), startedAt + 2),
      replayText(3, 1, 3, '卡在下面。', startedAt + 3),
      replayToolCall(4, 2, 1, 'call-fetch-v2', 'skill_import_fetch', JSON.stringify({ path: pkg }), startedAt + 4),
      replayToolCall(5, 2, 2, 'call-draft-v2', 'skill_import_draft', JSON.stringify({
        importId: 1,
        skillId: 1,
        name: 'demo',
        when: '演示上游',
      }), startedAt + 5),
      replayText(6, 2, 3, '取好了同名新版。', startedAt + 6),
    ];
    replayFile = path.join(dataDir, 'replay-skill-upstream.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }

  if (options.skillPinCard) {
    const demo = path.join(dataDir, 'skills', 'demo');
    await mkdir(demo, { recursive: true });
    await writeFile(
      path.join(demo, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示钉旧版\n---\n\n# Demo\n\n原文。\n',
    );
    const startedAt = Date.now();
    const rows = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd: await realpath(dataDir) },
      replayToolCall(1, 1, 1, 'call-load-skills', 'skill', JSON.stringify({ name: 'aios-skills' }), startedAt + 1),
      replayToolCall(2, 1, 2, 'call-pin', 'propose_action', JSON.stringify({
        title: '把 demo 的个人份钉在 v1',
        brief: '确认后这一处留在旧版；原件以后再换新版。',
        options: [{
          id: 'pin',
          action: 'skill_copy_pin',
          label: '钉在 v1',
          details: {
            skillId: 'demo',
            place: 'personal',
            version: 1,
            reason: '这版先用着，先不跟新版',
          },
        }],
      }), startedAt + 2),
      replayText(3, 1, 3, '卡在下面。', startedAt + 3),
    ];
    replayFile = path.join(dataDir, 'replay-skill-pin.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }

  if (options.skillUpstreamMixed) {
    const demo = path.join(dataDir, 'skills', 'demo');
    await mkdir(demo, { recursive: true });
    await writeFile(
      path.join(demo, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示混合选择\n---\n\n# Demo\n\n原文。\n',
    );
    const pkg = path.join(dataDir, 'demo-v2');
    await mkdir(pkg, { recursive: true });
    await writeFile(
      path.join(pkg, 'SKILL.md'),
      '---\nname: demo\ndescription: 演示混合选择 v2\n---\n\n# Demo\n\n新版正文。\n',
    );
    const startedAt = Date.now();
    const copyCard = (seq: number, turn: number, id: string, place: string, text: string) =>
      replayToolCall(seq, turn, 2, id, 'propose_action', JSON.stringify({
        title: '给 demo 的 ' + place + ' 加一条笔记',
        brief: '确认后给这一处建复制版。',
        options: [{
          id: 'change',
          action: 'skill_copy_change',
          label: '加这条笔记',
          details: {
            skillId: 'demo',
            place,
            path: 'notes.md',
            text,
            what: '加一条笔记',
            why: '用户要求',
          },
        }],
      }), startedAt + seq);
    const rows = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd: await realpath(dataDir) },
      replayToolCall(1, 1, 1, 'call-load-1', 'skill', JSON.stringify({ name: 'aios-skills' }), startedAt + 1),
      copyCard(2, 1, 'call-copy-personal', 'personal', '个人份的笔记。\n'),
      replayText(3, 1, 3, '卡在下面。', startedAt + 3),
      replayToolCall(4, 2, 1, 'call-load-2', 'skill', JSON.stringify({ name: 'aios-skills' }), startedAt + 4),
      copyCard(5, 2, 'call-copy-project', 'project:p1', '项目份的笔记。\n'),
      replayText(6, 2, 3, '卡在下面。', startedAt + 6),
      replayToolCall(7, 3, 1, 'call-mixed-fetch', 'skill_import_fetch', JSON.stringify({ path: pkg }), startedAt + 7),
      replayToolCall(8, 3, 2, 'call-mixed-draft', 'skill_import_draft', JSON.stringify({
        importId: 1,
        skillId: 1,
        name: 'demo',
        when: '演示混合选择',
      }), startedAt + 8),
      replayText(9, 3, 3, '取好了同名新版。', startedAt + 9),
      replayToolCall(10, 4, 1, 'call-load-3', 'skill', JSON.stringify({ name: 'aios-skills' }), startedAt + 10),
      replayToolCall(11, 4, 2, 'call-pin-mixed', 'propose_action', JSON.stringify({
        title: '把 demo 的项目份钉在 v1',
        brief: '确认后这一处留在旧版；原件换新版。',
        options: [{
          id: 'pin',
          action: 'skill_copy_pin',
          label: '钉在 v1',
          details: {
            skillId: 'demo',
            place: 'project:p1',
            version: 1,
            reason: '项目这份先不跟新版',
            upstreamId: 1,
          },
        }],
      }), startedAt + 11),
      replayText(12, 4, 3, '卡在下面。', startedAt + 12),
    ];
    replayFile = path.join(dataDir, 'replay-skill-mixed.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }
  if (options.t112Compress) {
    // T112.S4：压缩卡/圈按钮。长回答把被替换那段撑到约 7k 估算 token；
    // summary 的 usage 写 20000，压缩前的圈是 67%（窗口 30000）；24000 是自动压缩点，
    // 不能停在那里做手动压缩（S5 起触发跟随服务商用量）。压缩后由内核按
    // 「实际用量 − 被替换估算 + checkpoint + tail」算出更小的数。
    const startedAt = Date.now();
    const cwd = await realpath(dataDir);
    const longText = '这一段是压缩前刻意写长的回答，让压缩前后的占用看得出变化。'.repeat(950);
    const rows: Record<string, unknown>[] = [
      { type: 'session', version: 18, id: randomUUID(), createdAt: startedAt, cwd },
    ];
    let seq = 0;
    const nextSeq = () => {
      seq += 1;
      return seq;
    };
    const textRow = (turn: number, step: number, text: string, inputTokens: number) => {
      const s = nextSeq();
      const time = startedAt + s * 10;
      rows.push({
        type: 'assistant/message',
        seq: s,
        time,
        data: {
          turn,
          step,
          usage: { inputTokens, outputTokens: 10 },
          message: {
            id: 'msg-t112-' + String(s),
            role: 'assistant',
            source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
            content: [{ type: 'text', text }],
          },
          stream: [
            { type: 'chunk', time, chunk: { type: 'block-start', index: 0, blockType: 'text' } },
            { type: 'text-chunks', time0: time, index: 0, dt: [], texts: [text] },
            { type: 'chunk', time, chunk: { type: 'block-end', index: 0, block: { type: 'text', text } } },
            { type: 'chunk', time, chunk: { type: 'usage', usage: { inputTokens, outputTokens: 10 } } },
            { type: 'chunk', time, chunk: { type: 'finish', reason: { kind: 'stop' } } },
          ],
        },
      });
    };
    const summaryRow = () => {
      const s = nextSeq();
      const time = startedAt + s * 10;
      rows.push({
        type: 'compaction/summary',
        seq: s,
        time,
        data: {
          compactionId: 'replay-t112-compact-' + String(s),
          llmStreamCall: true,
          maxTokens: 65536,
          model: 'deepseek-flash',
          provider: 'deepseek',
          rawOutput: [{ type: 'text', text: '（回放摘要）' }],
          summary: [{ type: 'text', text: '（回放摘要）' }],
          shadowedRange: { start: 1, end: 1 },
          shadowedSeqs: [1],
          shadowedTokenCount: 1,
          usage: { inputTokens: 20000, outputTokens: 5 },
        },
      });
    };
    textRow(1, 1, longText, 20000);
    if (options.t112Compress === 'card') {
      const s = nextSeq();
      rows.push(
        replayToolCall(
          s,
          2,
          1,
          'call-t112-compact',
          'compact_thread',
          '{}',
          startedAt + s * 10,
        ),
      );
      textRow(2, 2, '卡在下面；点了才会压。', 20000);
    } else {
      textRow(2, 1, '再来一句，准备压缩。', 20000);
    }
    summaryRow();
    // 压缩后的下一次回答：给「换回服务商报的数」用。
    textRow(3, 1, '压缩后的下一次回答。', 17000);
    replayFile = path.join(dataDir, 'replay-t112-compress.jsonl');
    await writeFile(
      replayFile,
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
  }
  if (options.t1109) {
    replayFile = path.join(dataDir, 'replay-t1109-' + options.t1109 + '.jsonl');
    await writeFile(replayFile, t1109Script(options.t1109));
  }
  if (options.t13514ahTaskCard) {
    const scripts = t13514ahTaskCardScripts();
    await writeFile(path.join(dataDir, 'ah-kind.jsonl'), scripts.kind);
    await writeFile(path.join(dataDir, 'ah-thin.jsonl'), scripts.thin);
    await writeFile(path.join(dataDir, 'ah-compaction.jsonl'), scripts.compaction);
    routesFile = path.join(dataDir, 'ah-routes.json');
    await writeFile(routesFile, scripts.routes);
  }
  const replay = startReplay(options, replayFile, routesFile);
  const replayUrl = await replay.url;
  // T029.3：换路由时再起一个回放进程；老进程继续服务在跑的任务，收尾时一起杀。
  const extraReplayChildren: ReturnType<typeof spawn>[] = [];
  if (options.rootFault === 'corrupt') {
    await writeFile(path.join(dataDir, 'kind-root.json'), '{"version":1, ');
  } else if (options.rootFault === 'lost') {
    await writeFile(
      path.join(dataDir, 'kind-root.json'),
      JSON.stringify({ version: 1, sessionId: randomUUID() }),
    );
  }
  if (
    options.toolTurn ||
    options.t013ProcessTask ||
    options.pretextTurn ||
    options.pretextSlowTurn ||
    options.taskResult === 'chat' ||
    options.taskResult === 'live' ||
    options.taskResult === 'say' ||
    options.taskResult === 'resume' ||
    options.taskResult === 'handback' ||
    options.taskResult === 'seats' ||
    options.taskResult === 'two' ||
    options.taskResult === 'usageWait' ||
    options.taskResult === 'pretext' ||
    options.t029Restart !== undefined ||
    options.t135TaskHeader ||
    options.t030 !== undefined ||
    options.t135TaskTurn !== undefined ||
    options.t13514ahTaskCard ||
    options.officeGen !== undefined ||
    options.t054 === 'oldCard' ||
    options.t054 === 'update' ||
    options.t054 === 'updateWindow' ||
    options.t054 === 'updateWindow2' ||
    options.t055 === 'history'
  ) {
    await writeFile(path.join(dataDir, 'hello.txt'), 'hello from fixture\n');
    // 页头写入范围用例：任务目录里的另一个文件。
    if (options.t030 === 'scope') {
      await writeFile(path.join(dataDir, 'notes.md'), '# 项目笔记\n\n第一行：原样\n');
    }
    // T013.7：带空格的路径（@ 菜单插入要给引号用）。
    await writeFile(path.join(dataDir, 'with space.txt'), 'spaced file\n');
  }
  if (options.t030 === 'worktree') {
    // T030：工作树用例要一个真的 git 仓库；数据目录同时是任务 cwd（serve --cwd）。
    const gitEnv = {
      ...process.env,
      HOME: dataDir,
      GIT_CONFIG_NOSYSTEM: '1',
      GIT_AUTHOR_NAME: 'AIOS e2e',
      GIT_AUTHOR_EMAIL: 'aios-e2e@local',
      GIT_COMMITTER_NAME: 'AIOS e2e',
      GIT_COMMITTER_EMAIL: 'aios-e2e@local',
    };
    for (const args of [['init', '-q'], ['add', 'hello.txt'], ['commit', '-qm', 'fixture']]) {
      const done = spawnSync('git', args, { cwd: dataDir, env: gitEnv, encoding: 'utf8' });
      if (done.status !== 0) {
        throw new Error('git ' + args.join(' ') + ' 失败：' + String(done.stderr));
      }
    }
  }
  if (options.toolCards) {
    // T017.3：让真实 glob 搜到两个文件（工具由内核执行，回放只重放模型流）。
    await writeFile(path.join(dataDir, 'a.ts'), 'export const a = 1;\n');
    await writeFile(path.join(dataDir, 'b.ts'), 'export const b = 2;\n');
  }
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
  const bin = process.env.AIOS_BIN ?? path.join(repoRoot, 'target/debug/aios-dev');
  const identityPath = path.join(dataDir, 'identity.txt');
  if (!options.emptyKeyring) {
    const seed = spawnSync(
      bin,
      ['keyring', '--data-dir', dataDir, '--identity', identityPath, 'set', '--id', 'deepseek', '--name', 'DeepSeek', '--preset', 'deepseek', '--model', options.routeModel ?? 'deepseek-flash', '--endpoint', replayUrl],
      { input: 'test-key' + String.fromCharCode(10), encoding: 'utf8' },
    );
    if (seed.status !== 0) throw new Error('seed keyring failed: ' + String(seed.stderr));
  }
  // T013.5 修复：写任务要有 bash 才能产生「运行命令」步骤；任务创建时冻结这份设置。
  if (options.t013ProcessTask || options.t135TaskTurn || options.t13514ahTaskCard) {
    await writeFile(
      path.join(dataDir, 'settings.json'),
      JSON.stringify({ exec: { bash: true } }),
    );
  }
  // T016.5：坏文件要在 serve 起来之前就在；不预置 Keyring 时也照写（坏文件与连接无关）。
  if (options.settingsFault === 'corrupt') {
    await writeFile(path.join(dataDir, 'settings.json'), '{"lastSelection": ');
  }
  if (options.kindHistory === 'cc-pages') {
    // T028.5：抄送跨两页——spliced 在第 1 轮后面（上一页末尾），领取后的 user/message
    // 在第 2 轮开头（下一页第一项）；两处 request id 相同，页面只能画一行。
    const sessionId = '00000000-0000-4000-8000-000000000285';
    const sessions = path.join(dataDir, 'sessions');
    await mkdir(sessions, { recursive: true });
    const startedAt = Date.now();
    const cwd = await realpath(dataDir);
    const ccMessage = {
      id: 'msg-cc-pages',
      role: 'user',
      source: { kind: 'user', rpcId: 'task-cc:input-pages' },
      content: [
        {
          type: 'text',
          text: JSON.stringify({
            kind: 'task_cc',
            task: {
              id: 'task-cc-pages',
              title: '查一下新闻归档里重复链接的判重规则和影响范围',
            },
            text: '这条抄送跨两页',
          }),
        },
      ],
    };
    let seq = 0;
    let at = 0;
    const rows: Record<string, unknown>[] = [];
    const next = (type: string, data: Record<string, unknown>) => {
      seq += 1;
      at += 1;
      rows.push({ type, seq, time: startedAt + at, data });
    };
    const assistant = (turn: number, text: string) => {
      next('assistant/message', {
        turn,
        step: 1,
        message: {
          id: 'msg-syn-' + String(turn),
          role: 'assistant',
          source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
          content: [{ type: 'text', text }],
        },
        stream: [],
        usage: { inputTokens: 10, outputTokens: 3 },
      });
    };
    next('turn/start', { turn: 1 });
    next('user/message', {
      turn: 1,
      step: 1,
      message: {
        id: 'msg-first',
        role: 'user',
        source: { kind: 'user' },
        content: [{ type: 'text', text: '先问一句' }],
      },
    });
    assistant(1, '第一轮好了。');
    next('turn/end', { turn: 1, reason: { kind: 'completed' } });
    next('agent/inbox/spliced', { target: 'next-turn', start: 0, inserted: [ccMessage] });
    next('turn/start', { turn: 2 });
    next('user/message', { turn: 2, step: 1, message: ccMessage });
    assistant(2, '第 2 步完成。');
    next('turn/end', { turn: 2, reason: { kind: 'completed' } });
    for (let turn = 3; turn <= 12; turn += 1) {
      next('turn/start', { turn });
      assistant(turn, '第 ' + String(turn) + ' 步完成。');
      next('turn/end', { turn, reason: { kind: 'completed' } });
    }
    const header = { type: 'session', version: 17, id: sessionId, createdAt: startedAt, cwd };
    await writeFile(
      path.join(sessions, sessionId + '.jsonl'),
      [header, ...rows].map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) +
        String.fromCharCode(10),
    );
    await writeFile(
      path.join(dataDir, 'kind-root.json'),
      JSON.stringify({ version: 1, sessionId }),
    );
  }
  // T014.2：旧格式（v16）的根会话日志——读取器要照读，不拒绝、不迁移。
  // 程序记忆卡（许可/整理完/没跑成）的渲染夹具。触发它们的接线在下一票，
  // 这里只预写会话日志，验卡片按 kind 渲染、和回复分开、刷新后从日志重建。
  if (options.memoryCards) {
    const sessionId = '00000000-0000-4000-8000-000000000603';
    const sessions = path.join(dataDir, 'sessions');
    await mkdir(sessions, { recursive: true });
    const startedAt = Date.now();
    const cwd = await realpath(dataDir);
    const rows: Record<string, unknown>[] = [];
    let seq = 0;
    let at = 0;
    const next = (type: string, data: Record<string, unknown>) => {
      seq += 1;
      at += 1;
      rows.push({ type, seq, time: startedAt + at, data });
    };
    next('turn/start', { turn: 1 });
    next('user/message', {
      turn: 1,
      step: 1,
      message: {
        id: 'msg-memory-cards',
        role: 'user',
        source: { kind: 'user' },
        content: [{ type: 'text', text: '记一下我的偏好，攒够了再整理你的笔记' }],
      },
    });
    next('assistant/message', {
      turn: 1,
      step: 1,
      message: {
        id: 'msg-memory-cards-answer',
        role: 'assistant',
        source: { kind: 'model', provider: 'deepseek', model: 'deepseek-flash' },
        content: [{ type: 'text', text: '好，我先记着；整理的事到点再说。' }],
      },
      stream: [],
      usage: { inputTokens: 10, outputTokens: 3 },
    });
    next('turn/end', { turn: 1, reason: { kind: 'completed' } });
    next('memory/card', { id: 'card-permission-1', kind: 'permission', ref: 'dream_permit' });
    next('memory/card', { id: 'card-done-1', kind: 'dream_done', ref: 'dream-run-2' });
    next('memory/card', { id: 'card-failed-1', kind: 'dream_failed', ref: 'dream-run-3' });
    const header = { type: 'session', version: 18, id: sessionId, createdAt: startedAt, cwd };
    await writeFile(
      path.join(sessions, sessionId + '.jsonl'),
      [header, ...rows].map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) +
        String.fromCharCode(10),
    );
    await writeFile(
      path.join(dataDir, 'kind-root.json'),
      JSON.stringify({ version: 1, sessionId }),
    );
  }
  if (options.legacySession) {
    const legacyId = '00000000-0000-4000-8000-000000000146';
    const sessions = path.join(dataDir, 'sessions');
    await mkdir(sessions, { recursive: true });
    const time = Date.now();
    const legacyCwd = await realpath(dataDir);
    const rows = [
      { type: 'session', version: 16, id: legacyId, createdAt: time, cwd: legacyCwd },
      {
        type: 'user/message',
        seq: 1,
        time,
        data: {
          turn: 1,
          step: 1,
          message: {
            id: 'msg-legacy-user',
            role: 'user',
            source: { kind: 'user' },
            content: [{ text: '这条对话是 16 版日志写的。', type: 'text' }],
          },
        },
      },
      {
        type: 'assistant/message',
        seq: 2,
        time,
        data: {
          turn: 1,
          step: 1,
          message: {
            id: 'msg-legacy-assistant',
            role: 'assistant',
            source: { kind: 'model', model: 'deepseek-flash', provider: 'deepseek' },
            content: [{ text: '（T014.2 旧日志）16 版写下的回答还在。', type: 'text' }],
          },
          stream: [
            { chunk: { blockType: 'text', index: 0, type: 'block-start' }, time, type: 'chunk' },
            { dt: [], index: 0, texts: ['（T014.2 旧日志）16 版写下的回答还在。'], time0: time, type: 'text-chunks' },
            { chunk: { block: { text: '（T014.2 旧日志）16 版写下的回答还在。', type: 'text' }, index: 0, type: 'block-end' }, time, type: 'chunk' },
            { chunk: { reason: { kind: 'stop' }, type: 'finish' }, time, type: 'chunk' },
          ],
          usage: { inputTokens: 10, outputTokens: 3 },
        },
      },
    ];
    await writeFile(
      path.join(sessions, legacyId + '.jsonl'),
      rows.map((row) => JSON.stringify(row)).join(String.fromCharCode(10)) + String.fromCharCode(10),
    );
    await writeFile(
      path.join(dataDir, 'kind-root.json'),
      JSON.stringify({ version: 1, sessionId: legacyId }),
    );
  }
  // T058.5：新隔离真服务测试目录。任务库路径用 symlink 指向 store/，root store 经 symlink 打开，
  // WAL/-shm 落在目标目录并持有 fd；受控期只重命名目标目录，不开生产旁门。
  if (options.taskDbSymlink) {
    const dbFile = path.join(dataDir, 'tasks.sqlite');
    const storeDir = path.join(dataDir, 'store');
    const target = path.join(storeDir, 'tasks.sqlite');
    await mkdir(storeDir, { recursive: true });
    try {
      await lstat(dbFile);
      await rename(dbFile, target);
    } catch {
      // 没有预置任务库：让 serve 在目标目录新建。
    }
    await symlink(target, dbFile);
  }
  const serveArgs = ['serve', '--data-dir', dataDir, '--identity', identityPath, '--web-dist', path.join(repoRoot, 'web/dist')];
  if (options.routeModel) {
    serveArgs.push('--connection', 'deepseek', '--model', options.routeModel);
  }
  // 只改启动/重开的初始窗口（ready/status）；每轮窗口按模型设置解析。
  // e2e 压每轮窗口走 support/model-window.ts 的 connection-update。
  if (options.contextWindow) {
    serveArgs.push('--context-window', String(options.contextWindow));
  }
  if (options.startupSelection) {
    serveArgs.push(
      '--connection',
      options.startupSelection.connection,
      '--model',
      options.startupSelection.model,
    );
    if (options.startupSelection.effort) {
      serveArgs.push('--effort', options.startupSelection.effort);
    }
  }
  const serviceEnv = { ...process.env };
  // serve 不再收 --cwd，根会话 cwd 固定 $HOME；假模型用例把 HOME 指到数据目录，
  // 保持旧 e2e 的「根会话原目录就是 dataDir」前提；显式 options.home 优先。
  serviceEnv.HOME = options.home
    ? options.home === 'dataDir'
      ? dataDir
      : options.home
    : dataDir;
  if (options.serveTmpDir) {
    // 只坏 serve 的临时目录：ops 端点目录另指到数据目录，启动本身不受影响。
    serviceEnv.TMPDIR = options.serveTmpDir;
    serviceEnv.AIOS_RUNTIME_DIR = path.join(dataDir, 'runtime');
  }
  // 旧假模型回放脚本里的 task_accept 还写相对 write_scope；只在这个 e2e 进程里兼容展开，
  // 真 key 夹具和产品路径不设这个变量。
  serviceEnv.AIOS_E2E_LEGACY_WRITE_SCOPE = '1';
  serviceEnv.AIOS_E2E_LEGACY = '1';
  // 设置页「联网搜索」：本地假 Exa（只认 /search；key 以 bad 开头就 401，照原型约定）。
  let exaServer: Server | null = null;
  let exaBaseUrl: string | null = null;
  const exaRequests: string[] = [];
  if (options.fakeExa) {
    exaServer = createServer((request, response) => {
      if (request.method !== 'POST' || request.url !== '/search') {
        response.writeHead(404);
        response.end();
        return;
      }
      let body = '';
      request.on('data', (chunk: Buffer) => {
        body += chunk.toString();
      });
      request.on('end', () => {
        const authorization = String(request.headers.authorization ?? '');
        exaRequests.push(authorization);
        if (options.fakeExaRateLimited) {
          response.writeHead(429, {
            'content-type': 'application/json',
            'retry-after': '60',
          });
          response.end(JSON.stringify({ error: 'rate limited' }));
          return;
        }
        if (authorization.includes('bad')) {
          response.writeHead(401, { 'content-type': 'application/json' });
          response.end(JSON.stringify({ error: 'invalid api key' }));
          return;
        }
        // T014.7：搜索请求（numResults 8）回一条带摘要的结果；验证请求（numResults 1）照旧空结果。
        let numResults: unknown;
        try {
          numResults = (JSON.parse(body) as { numResults?: unknown }).numResults;
        } catch {
          numResults = undefined;
        }
        const results =
          numResults === 8
            ? [
                {
                  url: 'https://example.com/aios-search',
                  title: 'AIOS 原生工具',
                  highlights: ['AIOS 的联网搜索结果样例。'],
                  publishedDate: '2026-11-09',
                },
              ]
            : [];
        response.writeHead(200, { 'content-type': 'application/json' });
        response.end(JSON.stringify({ results }));
      });
    });
    await new Promise<void>((resolve) => {
      exaServer!.listen(0, '127.0.0.1', () => resolve());
    });
    const port = (exaServer.address() as net.AddressInfo).port;
    exaBaseUrl = 'http://127.0.0.1:' + String(port);
    serveArgs.push('--exa-base-url', exaBaseUrl);
  }
  // 读网页：本地假网页代理。被测服务的 http_proxy 指过来，公网 IP 的请求由它回正文；
  // 本机地址在发请求之前就被拦下，不该到这里。
  let fetchServer: Server | null = null;
  const fetchRequests: string[] = [];
  if (options.t014Fetch) {
    fetchServer = createServer((request, response) => {
      const target = request.url ?? '';
      fetchRequests.push(target);
      let pathname = target;
      try {
        pathname = new URL(target).pathname;
      } catch {
        // 相对形式（不该出现）就按原样比。
      }
      if (request.method !== 'GET' || pathname !== '/aios-fetch') {
        response.writeHead(404);
        response.end();
        return;
      }
      response.writeHead(200, { 'content-type': 'text/html; charset=utf-8' });
      response.end(
        '<!doctype html><html><head><title>样例</title><script>window.alert("脚本不该出现")</script></head><body><h1>读网页正文</h1><p>T014.8 e2e 正文</p></body></html>',
      );
    });
    await new Promise<void>((resolve) => {
      fetchServer!.listen(0, '127.0.0.1', () => resolve());
    });
    const port = (fetchServer.address() as net.AddressInfo).port;
    const proxyUrl = 'http://127.0.0.1:' + String(port);
    serviceEnv.http_proxy = proxyUrl;
    serviceEnv.HTTP_PROXY = proxyUrl;
    for (const name of [
      'https_proxy',
      'HTTPS_PROXY',
      'all_proxy',
      'ALL_PROXY',
      'no_proxy',
      'NO_PROXY',
    ]) {
      serviceEnv[name] = '';
    }
  }
  if (options.envExaKey) {
    // 故意放一个值：产品不该读它（设置页仍是「还没有 key」）。
    serviceEnv.EXA_API_KEY = options.envExaKey;
  }
  let holder: ReturnType<typeof spawn> | null = null;
  if (options.busyRoot) {
    holder = spawn(bin, ['serve', '--data-dir', dataDir, '--identity', identityPath], {
      env: serviceEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const holderChild = holder;
    let holderOutput = '';
    await new Promise<void>((resolve, reject) => {
      const timer = setTimeout(() => reject(new Error('holder 启动超时: ' + holderOutput)), 30_000);
      holderChild.stdout?.on('data', (chunk: Buffer) => {
        holderOutput += chunk.toString();
        if (holderOutput.includes('aios-dev serve:')) {
          clearTimeout(timer);
          resolve();
        }
      });
      holderChild.on('exit', (code) => {
        clearTimeout(timer);
        reject(new Error('holder 退出: ' + String(code)));
      });
    });
  }
  const waitForUrl = (
    proc: ReturnType<typeof spawn>,
  ): Promise<{ baseUrl: string; token: string }> =>
    new Promise((resolve, reject) => {
      let output = '';
      const timer = setTimeout(() => reject(new Error(`serve 启动超时: ${output}`)), 30_000);
      proc.stdout?.on('data', (chunk: Buffer) => {
        output += chunk.toString();
        const match = output.match(/http:\/\/127\.0\.0\.1:(\d+)\/?\?token=([0-9a-f-]+)/);
        if (match) {
          clearTimeout(timer);
          resolve({ baseUrl: `http://127.0.0.1:${match[1]}`, token: match[2] });
        }
      });
      proc.on('exit', (code) => {
        clearTimeout(timer);
        reject(new Error(`serve 退出（${code}）: ${output}`));
      });
    });
  let child = spawn(bin, serveArgs, {
    env: serviceEnv,
    stdio: ['ignore', 'pipe', 'pipe'],
  });
  const parsed = await waitForUrl(child);
  let token = parsed.token;
  const restart = async (): Promise<void> => {
    child.kill('SIGTERM');
    await new Promise<void>((resolve) => child.once('exit', () => resolve()));
    await new Promise((resolve) => setTimeout(resolve, 300));
    const port = Number(new URL(parsed.baseUrl).port);
    child = spawn(bin, [...serveArgs, '--port', String(port)], {
      env: serviceEnv,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    const next = await waitForUrl(child);
    token = next.token;
  };
  /** T029.3：再起一个回放、换一份路由文件，返回新地址（老回放不杀，在跑的任务还连着它）。 */
  const switchReplay = async (routesFile: string): Promise<string> => {
    const next = startReplay(options, replayFile, routesFile);
    extraReplayChildren.push(next.child);
    return next.url;
  };
  let baseUrl = parsed.baseUrl;
  const proxyState: {
    server: Server | null;
    port: number;
    sockets: Set<net.Socket>;
  } = { server: null, port: 0, sockets: new Set() };
  const crlf = String.fromCharCode(13, 10);
  const targetPort = Number(new URL(parsed.baseUrl).port);
  const startProxy = async (port: number): Promise<number> =>
    new Promise((resolve) => {
      const server = createServer((req, res) => {
        const upstream = httpRequest(
          { host: '127.0.0.1', port: targetPort, path: req.url, method: req.method, headers: req.headers },
          (response) => {
            res.writeHead(response.statusCode ?? 502, response.headers);
            response.pipe(res);
          },
        );
        upstream.on('error', () => {
          if (!res.headersSent) res.writeHead(502);
          res.end();
        });
        req.pipe(upstream);
      });
      server.on('upgrade', (req, socket, head) => {
        const upstream = net.connect(targetPort, '127.0.0.1', () => {
          const headerLines: string[] = [];
          for (let index = 0; index < req.rawHeaders.length; index += 2) {
            headerLines.push(req.rawHeaders[index] + ': ' + req.rawHeaders[index + 1]);
          }
          upstream.write(req.method + ' ' + req.url + ' HTTP/1.1' + crlf + headerLines.join(crlf) + crlf + crlf);
          if (head.length > 0) upstream.write(head);
          socket.pipe(upstream);
          upstream.pipe(socket);
        });
        proxyState.sockets.add(socket);
        socket.on('close', () => proxyState.sockets.delete(socket));
        upstream.on('error', () => socket.destroy());
        socket.on('error', () => upstream.destroy());
      });
      server.listen(port, '127.0.0.1', () => {
        proxyState.server = server;
        proxyState.port = (server.address() as net.AddressInfo).port;
        resolve(proxyState.port);
      });
    });
  const dropProxy = async (): Promise<void> => {
    const server = proxyState.server;
    proxyState.server = null;
    if (server) {
      server.close();
    }
    for (const socket of proxyState.sockets) socket.destroy();
    proxyState.sockets.clear();
  };
  const restoreProxy = async (): Promise<void> => {
    if (!proxyState.server) await startProxy(proxyState.port);
  };
  if (options.proxy) {
    baseUrl = 'http://127.0.0.1:' + String(await startProxy(0));
  }
  // 本实例的写端由夹具登记：正常 close 与 SIGINT/SIGTERM 都先等写端退出再删 dataDir。
  // 只有真用过 FIFO 的用例才登记信号清理，其它 spec 的行为不变。
  const ownedWriters = new Set<FifoWriter>();
  const closeJournal: string[] = [];
  let disposePromise: Promise<void> | null = null;
  let unregisterSignalCleanup: (() => void) | null = null;
  const trace = (line: string): void => {
    closeJournal.push(line);
    if (process.env.AIOS_FIXTURE_TRACE === '1') console.error('[fixture] ' + line);
  };
  const settleOwnedWriters = async (): Promise<void> => {
    const pending = [...ownedWriters];
    if (pending.length === 0) return;
    trace('close.writers-pending=' + String(pending.length));
    const exits = await Promise.all(pending.map((writer) => writer.cancel()));
    ownedWriters.clear();
    trace(
      'close.writers-settled=' +
        pending
          .map(
            (writer, index) =>
              String(writer.pid) +
              ':code=' +
              String(exits[index].code) +
              ',signal=' +
              String(exits[index].signal),
          )
          .join(','),
    );
  };
  const dispose = (): Promise<void> => {
    if (!disposePromise) {
      disposePromise = (async () => {
        // 写端可能还等在 FIFO 上；先等它退出，再动 dataDir。
        await settleOwnedWriters();
        await dropProxy();
        exaServer?.close();
        fetchServer?.close();
        holder?.kill('SIGTERM');
        child.kill('SIGTERM');
        replay.child.kill('SIGTERM');
        for (const extra of extraReplayChildren) extra.kill('SIGTERM');
        // 等子进程真的退出再删目录，避免 rmdir ENOTEMPTY 把测试判红。
        const waitExit = async (proc: ReturnType<typeof spawn> | undefined) => {
          if (!proc || proc.exitCode !== null) return;
          await new Promise<void>((resolve) => {
            proc.once('exit', () => resolve());
            setTimeout(resolve, 2_000);
          });
        };
        await Promise.all([
          waitExit(holder ?? undefined),
          waitExit(child),
          waitExit(replay.child),
          ...extraReplayChildren.map(waitExit),
        ]);
        await rm(dataDir, { recursive: true, force: true });
        if (paths) await rm(paths.outside, { recursive: true, force: true });
        trace('close.dataDir-removed=true');
        unregisterSignalCleanup?.();
        unregisterSignalCleanup = null;
      })();
    }
    return disposePromise;
  };
  const ensureSignalCleanup = (): void => {
    if (unregisterSignalCleanup) return;
    unregisterSignalCleanup = registerCleanup(() => dispose());
  };
  return {
    ...parsed,
    baseUrl,
    directBaseUrl: parsed.baseUrl,
    // restart 会换新令牌：读属性要拿当前值，不能是启动时的快照。
    get token() {
      return token;
    },
    dataDir,
    paths,
    exa: exaBaseUrl ? { baseUrl: exaBaseUrl, requests: () => exaRequests } : undefined,
    fetch: fetchServer ? { requests: () => fetchRequests } : undefined,
    fakeEndpoint: replayUrl,
    lastModel: async () => {
      try {
        const response = await fetch(replayUrl + '/__replay/last-model');
        const body = (await response.json()) as { model?: string | null };
        return body.model ?? null;
      } catch {
        return null;
      }
    },
    lastRequest: async () => {
      try {
        const response = await fetch(replayUrl + '/__replay/last-request');
        const body = (await response.json()) as { request?: Record<string, unknown> | null };
        return body.request ?? null;
      } catch {
        return null;
      }
    },
    dropProxy,
    restoreProxy,
    restart,
    switchReplay,
    releaseFifo: async (fifoPath, text = 'go\n', timeoutMs = 5000) => {
      ensureSignalCleanup();
      const writer = writeFifo(fifoPath, text, timeoutMs);
      ownedWriters.add(writer);
      try {
        const exit = await awaitHandshake(fifoPath, writer);
        trace('writer-exit pid=' + String(writer.pid) + ' code=' + String(exit.code));
        return exit;
      } catch (error) {
        trace('writer-failed pid=' + String(writer.pid) + ' ' + String((error as Error).message));
        throw error;
      } finally {
        ownedWriters.delete(writer);
      }
    },
    closeJournal,
    close: () => dispose(),
  };
}


/** T007.11 真 key DoD：真 DeepSeek + /tmp/aios-t007-dod/work；无 key 时调用方 skip。 */

/** 页面 ↔ 服务之间的可断开 HTTP+WS 代理（DoD6 断线重连用）。 */
export function proxyTo(targetPort: number) {
  const state: { server: Server | null; port: number; sockets: Set<net.Socket> } = {
    server: null,
    port: 0,
    sockets: new Set(),
  };
  const crlf = String.fromCharCode(13, 10);
  const start = async (port: number): Promise<number> =>
    new Promise((resolve) => {
      const server = createServer((req, res) => {
        const upstream = httpRequest(
          { host: '127.0.0.1', port: targetPort, path: req.url, method: req.method, headers: req.headers },
          (response) => {
            res.writeHead(response.statusCode ?? 502, response.headers);
            response.pipe(res);
          },
        );
        upstream.on('error', () => {
          if (!res.headersSent) res.writeHead(502);
          res.end();
        });
        req.pipe(upstream);
      });
      server.on('upgrade', (req, socket, head) => {
        const upstream = net.connect(targetPort, '127.0.0.1', () => {
          const lines: string[] = [];
          for (let index = 0; index < req.rawHeaders.length; index += 2) {
            lines.push(req.rawHeaders[index] + ': ' + req.rawHeaders[index + 1]);
          }
          upstream.write(req.method + ' ' + req.url + ' HTTP/1.1' + crlf + lines.join(crlf) + crlf + crlf);
          if (head.length > 0) upstream.write(head);
          socket.pipe(upstream);
          upstream.pipe(socket);
        });
        state.sockets.add(socket);
        socket.on('close', () => state.sockets.delete(socket));
        upstream.on('error', () => socket.destroy());
        socket.on('error', () => upstream.destroy());
      });
      server.listen(port, '127.0.0.1', () => {
        state.server = server;
        state.port = (server.address() as net.AddressInfo).port;
        resolve(state.port);
      });
    });
  const drop = async (): Promise<void> => {
    const server = state.server;
    state.server = null;
    if (server) server.close();
    for (const socket of state.sockets) socket.destroy();
    state.sockets.clear();
  };
  const restore = async (): Promise<void> => {
    if (!state.server) await start(state.port);
  };
  return { start, drop, restore };
}

export async function startRealKernelFixture(
  options: { proxy?: boolean } = {},
): Promise<KernelFixture> {
  const apiKey = process.env.DEEPSEEK_API_KEY;
  if (!apiKey) throw new Error('缺少 DEEPSEEK_API_KEY（D34：开发期从环境变量读 key）');
  const root = process.env.AIOS_DOD_ROOT ?? '/tmp/aios-t007-dod';
  const workDir = path.join(root, 'work');
  const dataDir = path.join(root, 'data');
  await mkdir(workDir, { recursive: true });
  await mkdir(dataDir, { recursive: true });
  await writeFile(path.join(workDir, 'hello.txt'), 'DOD-4-OK' + String.fromCharCode(10));
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
  const bin = process.env.AIOS_BIN ?? path.join(repoRoot, 'target/debug/aios-dev');
  const identityPath = path.join(dataDir, 'identity.txt');
  const seed = spawnSync(
    bin,
    ['keyring', '--data-dir', dataDir, '--identity', identityPath, 'set', '--id', 'deepseek', '--name', 'DeepSeek', '--model', 'deepseek-flash', '--endpoint', 'https://api.deepseek.com/anthropic'],
    { input: apiKey + '\n', encoding: 'utf8' },
  );
  if (seed.status !== 0) throw new Error('seed keyring failed: ' + String(seed.stderr));
  const child = spawn(
    bin,
    ['serve', '--data-dir', dataDir, '--identity', identityPath, '--web-dist', path.join(repoRoot, 'web/dist')],
    { env: process.env, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  let output = '';
  const parsed = await new Promise<{ baseUrl: string; token: string }>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('真 key serve 启动超时: ' + output)), 60_000);
    child.stdout.on('data', (chunk: Buffer) => {
      output += chunk.toString();
      const match = output.match(/http:\/\/127\.0\.0\.1:(\d+)\/?\?token=([0-9a-f-]+)/);
      if (match) {
        clearTimeout(timer);
        resolve({ baseUrl: 'http://127.0.0.1:' + match[1], token: match[2] });
      }
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error('真 key serve 退出: ' + String(code) + ' ' + output));
    });
  });
  let baseUrl = parsed.baseUrl;
  const proxy = proxyTo(Number(new URL(parsed.baseUrl).port));
  if (options.proxy) {
    baseUrl = 'http://127.0.0.1:' + String(await proxy.start(0));
  }
  return {
    ...parsed,
    baseUrl,
    directBaseUrl: parsed.baseUrl,
    dataDir,
    fakeEndpoint: '',
    lastModel: async () => null,
    lastRequest: async () => null,
    stderr: () => stderr,
    dropProxy: proxy.drop,
    restoreProxy: proxy.restore,
    close: async () => {
      await proxy.drop();
      child.kill('SIGTERM');
      if (process.env.AIOS_DOD_KEEP !== '1') {
        await rm(root, { recursive: true, force: true });
      }
    },
  };
}

/** 真 key DoD：/tmp/aios-t008-dod，空 Keyring，页面自己填 key。 */
export async function startRealDodFixture(): Promise<KernelFixture> {
  const root = process.env.AIOS_DOD_ROOT ?? '/tmp/aios-t008-dod';
  const workDir = path.join(root, 'work');
  const dataDir = path.join(root, 'data');
  await rm(root, { recursive: true, force: true });
  await mkdir(workDir, { recursive: true });
  await mkdir(dataDir, { recursive: true });
  await writeFile(path.join(workDir, 'hello.txt'), 'DOD-T008-OK' + String.fromCharCode(10));
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
  const bin = process.env.AIOS_BIN ?? path.join(repoRoot, 'target/debug/aios-dev');
  const identity = path.join(dataDir, 'identity.txt');
  const serveEnv = { ...process.env };
  delete serveEnv.DEEPSEEK_API_KEY;
  delete serveEnv.DEEPSEEK_BASE_URL;
  const child = spawn(
    bin,
    ['serve', '--data-dir', dataDir, '--identity', identity, '--web-dist', path.join(repoRoot, 'web/dist')],
    { env: serveEnv, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let output = '';
  const parsed = await new Promise<{ baseUrl: string; token: string }>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('T008 serve 启动超时: ' + output)), 60_000);
    child.stdout.on('data', (chunk: Buffer) => {
      output += chunk.toString();
      const match = output.match(/http:\/\/127\.0\.0\.1:(\d+)\/?\?token=([0-9a-f-]+)/);
      if (match) {
        clearTimeout(timer);
        resolve({ baseUrl: 'http://127.0.0.1:' + match[1], token: match[2] });
      }
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error('T008 serve 退出: ' + String(code) + ' ' + output));
    });
  });
  return {
    ...parsed,
    directBaseUrl: parsed.baseUrl,
    dataDir,
    fakeEndpoint: '',
    lastModel: async () => null,
    dropProxy: async () => {},
    restoreProxy: async () => {},
    close: async () => {
      child.kill('SIGTERM');
      if (process.env.AIOS_DOD_KEEP !== '1') {
        await rm(root, { recursive: true, force: true });
      }
    },
  };
}

/** DoD2：真 key（MiniMax）的夹具——/tmp/aios-t013-dod 下的数据目录 + 小项目工作目录。 */
export async function startT013KernelFixture(): Promise<KernelFixture> {
  const apiKey = process.env.MINIMAX_API_KEY;
  if (!apiKey) throw new Error('缺少 MINIMAX_API_KEY（D35：DoD 从环境变量读 key）');
  const root = process.env.AIOS_T013_DOD_ROOT ?? '/tmp/aios-t013-dod';
  const workDir = path.join(root, 'work');
  const dataDir = path.join(root, 'data');
  await mkdir(workDir, { recursive: true });
  await mkdir(dataDir, { recursive: true });
 // 小项目：只有几个文件（自己造的测试文件）。
  await writeFile(path.join(workDir, 'notes.md'), '# 项目笔记' + String.fromCharCode(10) + String.fromCharCode(10) + '第一行：DOD13-NOTES' + String.fromCharCode(10));
  await writeFile(path.join(workDir, 'todo.txt'), 'DOD13-TODO：买牛奶、写代码' + String.fromCharCode(10));
  await writeFile(path.join(workDir, 'config.json'), '{"name":"dod13"}' + String.fromCharCode(10));
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
  const bin = process.env.AIOS_BIN ?? path.join(repoRoot, 'target/debug/aios-dev');
  const identityPath = path.join(dataDir, 'identity.txt');
  const seed = spawnSync(
    bin,
    [
      'keyring', '--data-dir', dataDir, '--identity', identityPath, 'set',
      '--id', 'minimax-cn',
      '--name', 'MiniMax（国内站）',
      '--model', 'MiniMax-M3.1-Flash',
      '--endpoint', 'https://api.minimaxi.com/anthropic',
    ],
    { input: apiKey + '\n', encoding: 'utf8' },
  );
  if (seed.status !== 0) throw new Error('seed keyring failed: ' + String(seed.stderr));
  const child = spawn(
    bin,
    ['serve', '--data-dir', dataDir, '--identity', identityPath, '--web-dist', path.join(repoRoot, 'web/dist')],
    { env: process.env, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  let output = '';
  const parsed = await new Promise<{ baseUrl: string; token: string }>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('T013 真 key serve 启动超时: ' + output)), 60_000);
    child.stdout.on('data', (chunk: Buffer) => {
      output += chunk.toString();
      const match = output.match(/http:\/\/127\.0\.0\.1:(\d+)\/?\?token=([0-9a-f-]+)/);
      if (match) {
        clearTimeout(timer);
        resolve({ baseUrl: 'http://127.0.0.1:' + match[1], token: match[2] });
      }
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error('T013 serve 提前退出（' + String(code) + '）：' + stderr));
    });
  });
  return {
    baseUrl: parsed.baseUrl,
    token: parsed.token,
    baseUrlRaw: parsed.baseUrl,
    close: async () => {
      child.kill('SIGTERM');
    },
    stderr: () => stderr,
    dataDir,
  } as unknown as KernelFixture;
}

/**
 * DoD 真 key 的通用夹具（ 模式）：空库起服务，页面里真实加连接并验证（key 从 env 读、只进页面输入）。
 * 每条用例用自己的数据目录（root/<用例名>/），跑完不清，便于按条回查日志。
 */
export async function startDodConnectFixture(root: string): Promise<KernelFixture> {
  const workDir = path.join(root, 'work');
  const dataDir = path.join(root, 'data');
  await rm(root, { recursive: true, force: true });
  await mkdir(workDir, { recursive: true });
  await mkdir(dataDir, { recursive: true });
  await writeFile(path.join(workDir, 'notes.md'), '# 项目笔记' + String.fromCharCode(10) + String.fromCharCode(10) + '第一行：DOD13-NOTES' + String.fromCharCode(10));
  await writeFile(path.join(workDir, 'todo.txt'), 'DOD13-TODO：买牛奶、写代码' + String.fromCharCode(10));
  await writeFile(path.join(workDir, 'config.json'), '{"name":"dod13"}' + String.fromCharCode(10));
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
  const bin = process.env.AIOS_BIN ?? path.join(repoRoot, 'target/debug/aios-dev');
  const identity = path.join(dataDir, 'identity.txt');
  const serveEnv = { ...process.env };
  delete serveEnv.MINIMAX_API_KEY;
  delete serveEnv.DEEPSEEK_API_KEY;
  const child = spawn(
    bin,
    ['serve', '--data-dir', dataDir, '--identity', identity, '--web-dist', path.join(repoRoot, 'web/dist')],
    { env: serveEnv, stdio: ['ignore', 'pipe', 'pipe'] },
  );
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  let output = '';
  const parsed = await new Promise<{ baseUrl: string; token: string }>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('T013 DoD serve 启动超时: ' + output)), 60_000);
    child.stdout.on('data', (chunk: Buffer) => {
      output += chunk.toString();
      const match = output.match(/http:\/\/127\.0\.0\.1:(\d+)\/?\?token=([0-9a-f-]+)/);
      if (match) {
        clearTimeout(timer);
        resolve({ baseUrl: 'http://127.0.0.1:' + match[1], token: match[2] });
      }
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error('T013 DoD serve 提前退出（' + String(code) + '）：' + stderr));
    });
  });
  return {
    baseUrl: parsed.baseUrl,
    token: parsed.token,
    close: async () => {
      child.kill('SIGTERM');
    },
    stderr: () => stderr,
    dataDir,
  } as unknown as KernelFixture;
}

/** DoD2：真 key（MiniMax）的夹具——/tmp/aios-t013-dod 下的数据目录 + 小项目工作目录。 */
export async function startT013DodFixture(caseName: string): Promise<KernelFixture> {
  return startDodConnectFixture(
    path.join(process.env.AIOS_T013_DOD_ROOT ?? '/tmp/aios-t013-dod', caseName),
  );
}

/** DoD2：真 key（MiniMax）画布四件事——/tmp/aios-t015-dod 下的数据目录 + 小项目工作目录。 */
export async function startT015DodFixture(caseName: string): Promise<KernelFixture> {
  return startDodConnectFixture(
    path.join(process.env.AIOS_T015_DOD_ROOT ?? '/tmp/aios-t015-dod', caseName),
  );
}

/** DoD2：真 key（MiniMax 国内站）获取/打断/再发/解除——/tmp/aios-t016-dod 下的数据目录。 */
export async function startT016DodFixture(caseName: string): Promise<KernelFixture> {
  return startDodConnectFixture(
    path.join(process.env.AIOS_T016_DOD_ROOT ?? '/tmp/aios-t016-dod', caseName),
  );
}

/** DoD2：真 key（MiniMax）卡片机制三步——/tmp/aios-t017-dod 下的数据目录 + 小项目工作目录。 */
export async function startT017DodFixture(): Promise<KernelFixture> {
  return startDodConnectFixture(process.env.AIOS_T017_DOD_ROOT ?? '/tmp/aios-t017-dod');
}

/**
 * D78：真 key，HOME 指到独立工作目录；从 git 仓库启动（根会话 cwd 仍是 $HOME）。
 *
 * 只用 MiniMax（用户定的 D78 环境）；不提供换厂商/换模型的临时开关。
 */
export async function startD78KernelFixture(
  options: { t1106?: boolean } = {},
): Promise<KernelFixture> {
  const apiKey = process.env.MINIMAX_API_KEY;
  if (!apiKey) throw new Error('缺少 MINIMAX_API_KEY（D78）');
  const provider = 'minimax-cn';
  const connectionName = 'MiniMax（国内站）';
  const model = 'MiniMax-M3.1-Flash';
  const endpoint = 'https://api.minimaxi.com/anthropic';
  const effort = 'max';
  const root = await mkdtemp(path.join(tmpdir(), 'aios-d78-'));
  const homeDir = path.join(root, 'home');
  const dataDir = path.join(root, 'data');
  await mkdir(path.join(homeDir, 'Desktop'), { recursive: true });
  await mkdir(dataDir, { recursive: true });
  if (options.t1106) {
    // 真 MiniMax 的「用流程」一条：先放一个项目和一张检查全过的流程。
    await seedT1106(dataDir);
  }
  await writeFile(path.join(homeDir, 'README.md'), 'D78-README-OK' + String.fromCharCode(10));
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../..');
  const bin = process.env.AIOS_BIN ?? path.join(repoRoot, 'target/debug/aios-dev');
  const identityPath = path.join(dataDir, 'identity.txt');
  const seed = spawnSync(
    bin,
    ['keyring', '--data-dir', dataDir, '--identity', identityPath, 'set', '--id', provider, '--name', connectionName, '--model', model, '--endpoint', endpoint],
    { input: apiKey + String.fromCharCode(10), encoding: 'utf8' },
  );
  if (seed.status !== 0) throw new Error('seed keyring failed: ' + String(seed.stderr));
  // 根会话只从 settings.json 的 lastSelection 恢复默认选择；只 seed keyring 会让 status
  // 停在 root/unavailable（页面等不到内核，第一轮 240s 超时）。
  await writeFile(
    path.join(dataDir, 'settings.json'),
    JSON.stringify({
      lastSelection: {
        connection: provider,
        model,
        effortWanted: effort,
      },
    }) + String.fromCharCode(10),
  );
  const child = spawn(
    bin,
    ['serve', '--data-dir', dataDir, '--identity', identityPath, '--web-dist', path.join(repoRoot, 'web/dist')],
    {
      env: { ...process.env, HOME: homeDir },
      cwd: homeDir,
      stdio: ['ignore', 'pipe', 'pipe'],
    },
  );
  let stderr = '';
  child.stderr?.on('data', (chunk: Buffer) => {
    stderr += chunk.toString();
  });
  let output = '';
  const parsed = await new Promise<{ baseUrl: string; token: string }>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('D78 serve 启动超时: ' + output)), 60_000);
    child.stdout.on('data', (chunk: Buffer) => {
      output += chunk.toString();
      const match = output.match(/http:\/\/127\.0\.0\.1:(\d+)\/?\?token=([0-9a-f-]+)/);
      if (match) {
        clearTimeout(timer);
        resolve({ baseUrl: 'http://127.0.0.1:' + match[1], token: match[2] });
      }
    });
    child.on('exit', (code) => {
      clearTimeout(timer);
      reject(new Error('D78 serve 退出: ' + String(code) + ' ' + output));
    });
  });
  return {
    ...parsed,
    directBaseUrl: parsed.baseUrl,
    dataDir,
    homeDir,
    fakeEndpoint: '',
    lastModel: async () => null,
    lastRequest: async () => null,
    stderr: () => stderr,
    dropProxy: async () => {},
    restoreProxy: async () => {},
    close: async () => {
      // 先等 serve 真退出，再删临时根；SIGTERM 后立刻 rm 会和还在写库的进程抢目录。
      await new Promise<void>((resolve) => {
        if (child.exitCode !== null || child.signalCode !== null) {
          resolve();
          return;
        }
        let settled = false;
        const finish = () => {
          if (settled) return;
          settled = true;
          clearTimeout(forceKill);
          clearTimeout(giveUp);
          resolve();
        };
        child.once('exit', finish);
        const forceKill = setTimeout(() => child.kill('SIGKILL'), 5_000);
        const giveUp = setTimeout(finish, 10_000);
        child.kill('SIGTERM');
      });
      if (process.env.AIOS_DOD_KEEP === '1') return;
      for (let attempt = 0; attempt < 10; attempt += 1) {
        try {
          await rm(root, { recursive: true, force: true });
          return;
        } catch (error) {
          if (attempt === 9) throw error;
          await new Promise((resolve) => setTimeout(resolve, 200));
        }
      }
    },
  };
}
