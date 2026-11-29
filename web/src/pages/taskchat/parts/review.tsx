//! 评审：门判定与候选轮次。

import { clockOf } from '@/lib/numbers';
import type { TaskReadGate } from '@/data/generated/TaskReadGate';
import type { TaskReadGateChecksView } from '@/data/generated/TaskReadGateChecksView';
import { gateChecksDiff } from '@/data/taskResult';

/** T120：里程碑检查的每一版、两版差异和改的理由（数据来自 task-read 的 gate.checks）。 */
function ChecksSection({ checks }: { checks: TaskReadGateChecksView }) {
  const versions = checks.versions;
  return (
    <div className="mt-3 border-t border-line pt-3" data-kind="review-checks">
      <div className="text-2 font-medium text-ink">检查</div>
      <div className="mt-0.5 text-1 leading-4 text-ink-3" data-kind="review-checks-head">
        第 {checks.version} 版检查 · 绑第 {checks.requirementVersion} 版要求；每份候选都用冻结版核，
        旧版留着可看。
      </div>
      <div className="mt-2 space-y-2" data-kind="review-check-versions">
        {versions.map((version, index) => {
          const previous = index > 0 ? versions[index - 1] : undefined;
          const previousItems = previous
            ? previous.items.map((item, itemIndex) => ({
                index: itemIndex,
                kind: item.kind as 'executable' | 'criteria',
                text: item.text,
                command: item.command ?? null,
              }))
            : [];
          const currentItems = version.items.map((item, itemIndex) => ({
            index: itemIndex,
            kind: item.kind as 'executable' | 'criteria',
            text: item.text,
            command: item.command ?? null,
          }));
          const diff = previous ? gateChecksDiff(previousItems, currentItems) : undefined;
          return (
            <div
              key={version.version}
              className="border-l border-line pl-2.5"
              data-kind="review-check-version"
              data-version={version.version}
            >
              <div className="flex flex-wrap items-baseline gap-x-2 text-2 leading-5">
                <span className="text-ink">第 {version.version} 版检查</span>
                <span className="text-1 text-ink-3">要求第 {version.requirementVersion} 版</span>
                <span className="text-1 text-ink-3">{clockOf(version.at / 1000)}</span>
              </div>
              {version.reason ? (
                <div className="text-1 text-ink-2" data-kind="review-check-version-reason">
                  理由：{version.reason}
                </div>
              ) : null}
              {diff && (diff.added.length > 0 || diff.removed.length > 0) ? (
                <div className="text-1 text-ink-3" data-kind="review-check-version-diff">
                  和上一版比：
                  {diff.added.length > 0 ? '新增 ' + diff.added.join('、') : '没有新增'}
                  {diff.removed.length > 0 ? '；删掉 ' + diff.removed.join('、') : ''}
                </div>
              ) : null}
              <ol className="mt-0.5 space-y-0.5" data-kind="review-check-items">
                {version.items.map((item, itemIndex) => (
                  <li key={itemIndex} className="flex min-w-0 gap-1.5 text-1 leading-4 text-ink-2">
                    <span className="brand-type w-3 shrink-0 text-right text-ink-3">
                      {itemIndex + 1}
                    </span>
                    <span className="shrink-0 rounded-badge bg-hover px-1 text-ink-3">
                      {item.kind === 'executable' ? '命令' : '判据'}
                    </span>
                    <span className="min-w-0 break-words">{item.text}</span>
                  </li>
                ))}
              </ol>
            </div>
          );
        })}
      </div>
    </div>
  );
}

/** 头部「任务」菜单（D81）：立即停、收尾停；任务没在跑时两项都灰。 */
/** F4 A：里程碑门任务页显示每次判定与历次核查 Attempt。 */
export function ReviewSection({ gate }: { gate: TaskReadGate }) {
  const verdicts = gate.verdicts ?? [];
  const attempts = gate.attempts ?? [];
  const wordOf = (conclusion: string) =>
    conclusion === 'pass' ? '通过' : conclusion === 'needs_fix' ? '需修正' : '未确定';
 // 协议里的时刻是毫秒；显示统一走 clockOf（秒）。
  const timeOf = (at: number) => clockOf(at / 1000);
  return (
    <div className="mt-3 border-t border-line pt-3" data-kind="review-section">
      <div className="text-2 font-medium text-ink">核查判定</div>
      {verdicts.length === 0 ? (
        <div className="mt-1 text-2 text-ink-3" data-kind="review-empty">
          还没判
        </div>
      ) : (
        <div className="mt-1 space-y-1.5" data-kind="review-verdicts">
          {verdicts.map((verdict, index) => (
            <div
              key={String(verdict.at) + ':' + String(verdict.candidateOrdinal ?? 0) + ':' + String(index)}
              className="border-l-2 border-line-2 pl-2.5 text-2 leading-5"
              data-kind="review-verdict"
            >
              <div className="flex flex-wrap items-center gap-x-2 text-ink-2">
                <span className="text-ink">
                  {verdict.candidateOrdinal ? '候选第 ' + verdict.candidateOrdinal + ' 次' : '候选'}
                </span>
                <span className={verdict.conclusion === 'pass' ? 'text-done' : 'text-wait'}>
                  {wordOf(verdict.conclusion)}
                </span>
                <span className="text-1 text-ink-3">{timeOf(verdict.at)}</span>
                <span className="text-1 text-ink-3">
                  {verdict.judgedBy === 'user' ? '你判的' : '程序判的'}
                </span>
              </div>
              {verdict.note ? (
                <div className="mt-1 whitespace-pre-wrap break-words text-ink-2" data-kind="review-note">
                  <span className="text-1 text-ink-3">用户原话 </span>
                  {verdict.note}
                </div>
              ) : null}
            </div>
          ))}
        </div>
      )}
      {gate.checks ? <ChecksSection checks={gate.checks} /> : null}
      <div className="mt-2 text-1 text-ink-3">历次核查 Attempt</div>
      {attempts.length === 0 ? (
        <div className="mt-0.5 text-2 text-ink-3" data-kind="review-attempts-empty">
          还没有核查记录
        </div>
      ) : (
        <ul className="mt-0.5 space-y-1" data-kind="review-attempts">
          {attempts.map((attempt, index) => (
            <li
              key={String(attempt.attempt) + ':' + String(attempt.at) + ':' + String(index)}
              className="text-2 leading-5"
              data-kind="review-attempt"
            >
              <span className="text-ink-2">第 {attempt.attempt} 次</span>
              <span className="ml-2 text-1 text-ink-3">{timeOf(attempt.at)}</span>
              <div className="line-clamp-2 text-ink-2">{attempt.summary}</div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );
}
