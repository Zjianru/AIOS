//! 任务说话的真投递回执：等任务会话日志里出现 agent/inbox/spliced，且同一行带
//! task-say:<inputId> 和原话。句子里面的用户输入先落 inbox，再从 inbox 领到
//! user/message；测试要放行下一步时，等的是“目标真的收到”，不是固定窗口。

import { readdir, readFile } from 'node:fs/promises';
import path from 'node:path';

import type { KernelFixture } from '../service-fixture';

/** 等任务会话把这句收进 inbox；超时抛错，不靠 sleep 碰运气。 */
export async function waitForTaskSay(fixture: KernelFixture, text: string): Promise<void> {
  const dir = path.join(fixture.dataDir, 'sessions');
  const deadline = Date.now() + 60_000;
  while (Date.now() < deadline) {
    let names: string[] = [];
    try {
      names = await readdir(dir);
    } catch {
      names = [];
    }
    for (const name of names) {
      if (!name.endsWith('.jsonl')) continue;
      const body = await readFile(path.join(dir, name), 'utf8').catch(() => '');
      for (const line of body.split('\n')) {
        if (!line.includes('agent/inbox/spliced')) continue;
        if (!line.includes('task-say:')) continue;
        if (!line.includes(text)) continue;
        return;
      }
    }
    await new Promise((resolve) => setTimeout(resolve, 25));
  }
  throw new Error('等不到任务会话收到这句：' + text);
}
