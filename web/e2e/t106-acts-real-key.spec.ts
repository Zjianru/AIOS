//! T106.5：MiniMax 真 key 对 script-heavy / missing-ref / wechat-layout 生成 acts，
//! 逐条 quote 对文件核（UTF-8 子串、CRLF→LF、≥8、夹内），日志进 evidence。
import { expect, test } from '@playwright/test';
import { cp, mkdir, readFile, writeFile } from 'node:fs/promises';
import path from 'node:path';
import { apiPost, startD78KernelFixture } from './service-fixture';

test.skip(!process.env.MINIMAX_API_KEY, '需要 MINIMAX_API_KEY（D78）');
test.setTimeout(300_000);

const repoRoot = path.resolve(process.cwd(), '..');
const evidenceDir =
  process.env.T106_EVIDENCE_DIR ?? path.resolve(process.cwd(), '../../aios-work/T106/evidence');
const samples = ['script-heavy', 'missing-ref', 'wechat-layout'];

function normalize(text: string): string {
  return text.replace(/\r\n/g, '\n');
}

test('T106.5 MiniMax 三个技能：acts 逐条引文核对', async ({ request }) => {
  const fixture = await startD78KernelFixture();
  try {
    const pkg = path.join(fixture.homeDir as string, 't106-acts-pkg');
    await mkdir(pkg, { recursive: true });
    for (const name of samples) {
      await cp(
        path.join(repoRoot, 'crates/skillstore/tests/fixtures/skill-samples', name),
        path.join(pkg, name),
        { recursive: true },
      );
    }

    const sent = await apiPost(request, fixture, {
      method: 'send',
      requestId: 't106-acts-' + String(Date.now()),
      content:
        '用 skill_import_fetch 取这个本地包：' +
        pkg +
        '。里面有三个技能（script-heavy、missing-ref、wechat-layout）。' +
        '请用 read 读每个技能的 SKILL.md（以及你引用到的文件），然后对每个技能调用 skill_import_draft：' +
        'name 用目录名，when 写一句什么时候用，acts 每条写 kind/what/file/quote/runs；' +
        'quote 必须从你读过的文件里逐字复制至少 8 个字符，file 写相对技能根的路径。' +
        '三个都写完后告诉我。不要安装，安装等我在能力页确认。',
      delivery: 'follow-up',
    });
    expect(sent.ok()).toBeTruthy();

    let preview: any = null;
    let lastRaw = '';
    const waitForDrafts = async (seconds: number): Promise<void> => {
      for (let index = 0; index < seconds; index += 1) {
        const response = await apiPost(request, fixture, { method: 'skill-import-read' });
        lastRaw = await response.text();
        expect(response.ok(), lastRaw).toBeTruthy();
        const body = JSON.parse(lastRaw);
        preview = body.preview;
        if (
          preview?.skills?.length === 3 &&
          preview.skills.every((skill: any) => skill.draft?.name && skill.draft?.when)
        ) {
          return;
        }
        await new Promise((resolve) => setTimeout(resolve, 1000));
      }
    };
    await waitForDrafts(180);
    const missing = (preview?.skills ?? []).filter((skill: any) => !skill.draft?.name);
    if (missing.length > 0) {
      const list = missing
        .map((skill: any) => skill.scopePath + '（skillId ' + String(skill.skillId) + '）')
        .join('、');
      await apiPost(request, fixture, {
        method: 'send',
        requestId: 't106-acts-nudge-' + String(Date.now()),
        content:
          '还有技能没补好：' +
          list +
          '。请对每个再调用一次 skill_import_draft（importId ' +
          String(preview.importId) +
          '，skillId 用上面写的），name 用目录名，when 一句，acts 每条要有 kind/what/file/quote/runs，quote 逐字复制至少 8 个字符。补完告诉我。',
        delivery: 'follow-up',
      });
      await waitForDrafts(150);
    }
    if (!preview?.skills?.every((skill: any) => skill.draft)) {
      const root = JSON.parse(
        await readFile(path.join(fixture.dataDir, 'kind-root.json'), 'utf8'),
      );
      const events = (
        await readFile(path.join(fixture.dataDir, 'sessions', root.sessionId + '.jsonl'), 'utf8')
      )
        .trim()
        .split(String.fromCharCode(10))
        .slice(1)
        .map((line) => JSON.parse(line) as { type: string; data?: any });
      console.log(
        'T106 real-key debug',
        JSON.stringify({
          skills: preview?.skills?.map((skill: any) => ({
            name: skill.draft?.name,
            acts: skill.draft?.acts?.length,
            entry: skill.entryFile,
            scope: skill.scopePath,
          })),
          calls: events.filter((event) => event.type === 'tool/call').map((event) => event.data?.name),
          errors: events
            .filter((event) => event.type === 'tool/result')
            .map((event) => JSON.stringify(event.data).slice(0, 500))
            .filter((text) => text.includes('isError\\":true')),
        }),
      );
    }
    expect(preview?.skills?.length, '三个候选都取到: ' + lastRaw.slice(0, 500)).toBe(3);
    expect(
      preview.skills.every((skill: any) => skill.draft?.name && skill.draft?.when),
      '三个候选都补完草稿',
    ).toBe(true);

    const lines: string[] = ['# T106.5 MiniMax acts 逐条核（' + new Date().toISOString() + '）'];
    const acceptedBySkill = new Map<string, number>();
    for (const skill of preview.skills) {
      const draft = skill.draft;
      expect(draft, '每个候选都有草稿').toBeTruthy();
      const name = draft.name;
      lines.push('');
      lines.push('## ' + name + '（scope=' + (skill.scopePath || '.') + '，acts=' + draft.acts.length + '）');
      let accepted = 0;
      for (const act of draft.acts) {
        const filePath = path.join(pkg, skill.scopePath ?? '', act.file);
        let pass = false;
        let line = 0;
        try {
          const text = normalize(await readFile(filePath, 'utf8'));
          const quote = normalize(act.quote);
          const at = text.indexOf(quote);
          if (at >= 0 && quote.length >= 8) {
            pass = true;
            line = text.slice(0, at).split('\n').length;
            accepted += 1;
          }
        } catch {
          pass = false;
        }
        lines.push(
          (pass ? 'PASS' : 'REJECT') +
            '\t' +
            name +
            '\t' +
            act.file +
            (line > 0 ? ':' + String(line) : '') +
            '\t' +
            JSON.stringify(act.quote),
        );
      }
      acceptedBySkill.set(name, accepted);
      lines.push('accepted=' + String(accepted) + ' / total=' + String(draft.acts.length));
    }

    // 真装一遍：装的时候内核会再核一次 quote，落 skill_act / skill_act_reject。
    const selections = preview.skills.map((skill: any) => ({
      skillId: skill.skillId,
      choice: 'new',
    }));
    const install = await apiPost(request, fixture, {
      method: 'skill-import-install',
      requestId: 't106-acts-install',
      importId: preview.importId,
      selections,
    });
    const installRaw = await install.text();
    expect(install.ok(), installRaw).toBeTruthy();
    for (const skill of preview.skills) {
      const read = await apiPost(request, fixture, {
        method: 'skill-read',
        skillId: skill.draft.name,
      });
      const readRaw = await read.text();
      expect(read.ok(), readRaw).toBeTruthy();
      const view = JSON.parse(readRaw).skill;
      lines.push(
        'STORED\t' +
          skill.draft.name +
          '\taccepted=' +
          String(view.acts.length) +
          '\trejected=' +
          String(view.rejectedActs),
      );
      expect(view.acts.length, skill.draft.name + ' 至少一条引文通过').toBeGreaterThan(0);
      expect(acceptedBySkill.get(skill.draft.name) ?? 0).toBeGreaterThan(0);
    }

    await mkdir(evidenceDir, { recursive: true });
    await writeFile(path.join(evidenceDir, 't106.5-minimax-acts.log'), lines.join('\n') + '\n');
    console.log(lines.join('\n'));
  } finally {
    await fixture.close();
  }
});
