// 「还没连上」四种缺项的去处：连接、key、技能、角色。纯函数，页面和这里同一份。
import { importMissingMessage, missingNeedDestination } from '../src/components/share/missingNeed.ts';

const cases = [
  ['模型 · MiniMax（国内站）', '连上或换一个', '设置 › 模型与连接'],
  ['key · exa', '填 key', '设置 › 模型与连接'],
  ['技能 · demo', '技能导入', '技能导入'],
  ['角色 · 小禾', '入职或换人', '入职或换人'],
];
for (const [what, contains, expected] of cases) {
  const destination = missingNeedDestination(what);
  if (!destination.includes(contains)) {
    console.error('去处不对：' + what + ' → ' + destination + '（应含 ' + expected + '）');
    process.exit(1);
  }
}

const message = importMissingMessage('内容运营', '同事', '内容运营.aios', [
  { what: '模型 · MiniMax（国内站）', how: '要连上', have: false },
  { what: 'key · exa', how: '填 key', have: false },
  { what: '技能 · demo', how: '还没连上', have: false },
  { what: '角色 · 小禾', how: '还没连上', have: false },
]);
for (const expected of ['设置 › 模型与连接', '技能导入', '入职或换人', '内容运营.aios', '同事']) {
  if (!message.includes(expected)) {
    console.error('消息缺：' + expected + '\n' + message);
    process.exit(1);
  }
}
if (!message.includes('key 不要你碰')) {
  console.error('key 不能经手，消息里要写明：' + message);
  process.exit(1);
}
console.log('缺项去处 4/4 通过');
