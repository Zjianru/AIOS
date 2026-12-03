/**
 * 「还没连上」的缺项 → Kind 该带去填的地方。
 *
 * 页面的来源标只负责把缺的事实和去处写清楚；真正的卡由 Kind 按 aios-guide / aios-flows
 * 的「还没连上」段出。这里是纯函数，页面和脚本测试共用。
 */

export interface ShareNeedLike {
  what: string;
  how?: string;
  have: boolean;
}

/** 一个缺项该去哪里补；顺序：key、连接/模型、技能、角色。 */
export function missingNeedDestination(what: string): string {
  const lower = what.toLowerCase();
  if (lower.includes('key')) return '去 设置 › 模型与连接 自己填 key';
  if (what.includes('模型') || what.includes('连接')) {
    return '去 设置 › 模型与连接 连上或换一个';
  }
  if (what.includes('技能')) return '技能导入';
  if (what.includes('角色')) return '入职或换人';
  return '让我看怎么补';
}

/** 一行：缺什么（现在什么样）→ 去哪补。 */
export function missingNeedLine(need: ShareNeedLike): string {
  return need.what + '（' + (need.how || '还没连上') + '）→ ' + missingNeedDestination(need.what);
}

/** 点「还没连上」时发给当页 Kind 的原话：缺项事实和去处都写在这一句里。 */
export function importMissingMessage(
  name: string,
  fromName: string,
  file: string,
  needs: ShareNeedLike[],
): string {
  return (
    '「' +
    name +
    '」这项标着还没连上，来自 ' +
    (fromName || '对方') +
    ' 的「' +
    file +
    '」。缺的是：' +
    needs.map(missingNeedLine).join('；') +
    '。打开这一页的 Kind，按缺的出卡带我补；key 不要你碰。'
  );
}
