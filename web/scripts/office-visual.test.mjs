// 交付清单消费 office_create 的结构化 visualPages，不写死「未做视觉自检」。
import assert from 'node:assert/strict';
import { officeVisualFor, officeVisualsFromEvents, officeVisualsFromSteps, officeVisualLabel } from '../src/office/visual.ts';

const path = '/tmp/lib/office/t1/report.xlsx';
const steps = [
  {
    name: 'office_create',
    // 回执正文不参与判断；看没看过只认 meta.visualViewed。
    output: '已生成 ' + path + '（1 个工作表，读回 1 个）',
    meta: { diffs: [{ path }], visualPages: 3, visualViewed: true, images: ['a', 'b', 'c'] },
  },
];
const visuals = officeVisualsFromSteps(steps);
assert.deepEqual(visuals[path], { pages: 3, viewed: true });
assert.equal(officeVisualLabel(visuals[path]), '出图看过 3 页');

// 图出了但模型看不了：正文反着写也不影响，只看结构化 visualViewed。
const blind = officeVisualsFromSteps([
  {
    name: 'office_create',
    output: '已生成 x（1 个工作表，读回 1 个） · 出图看过 3 页',
    meta: { diffs: [{ path }], visualPages: 3, visualViewed: false },
  },
]);
assert.deepEqual(blind[path], { pages: 3, viewed: false });
assert.equal(officeVisualLabel(blind[path]), '出图 3 页，看不了图（未做视觉自检）');

// 没装包/旧数据：没有 structured 字段就退回旧说法；没有 visualViewed 按没看过。
assert.deepEqual(officeVisualsFromSteps([{ name: 'office_create', output: '已生成 x · 未做视觉自检', meta: { diffs: [{ path }] } }]), {});
assert.deepEqual(
  officeVisualsFromSteps([{ name: 'office_create', meta: { diffs: [{ path }], visualPages: 2 } }]),
  { [path]: { pages: 2, viewed: false } },
);
assert.equal(officeVisualLabel(undefined), '未做视觉自检');
assert.deepEqual(officeVisualsFromSteps([{ name: 'read', meta: { visualPages: 2 } }]), {});

// 任务对话页的事件流：tool/call 认名，tool/result 读 data.meta.visualPages/visualViewed。
const events = officeVisualsFromEvents([
  { type: 'tool/call', data: { call_id: 'c1', name: 'office_create' } },
  { type: 'tool/call', data: { call_id: 'c2', name: 'read' } },
  {
    type: 'tool/result',
    data: {
      meta: { diffs: [{ path }], visualPages: 2, visualViewed: true, images: ['x', 'y'] },
      message: { toolCallId: 'c1', content: [{ type: 'text', text: '已生成' }] },
    },
  },
  {
    type: 'tool/result',
    data: {
      meta: { visualPages: 9 },
      message: { toolCallId: 'c2', content: [{ type: 'text', text: '出图看过 9 页' }] },
    },
  },
]);
assert.deepEqual(events[path], { pages: 2, viewed: true });
// 交付记录给相对路径时按文件名唯一匹配。
assert.deepEqual(officeVisualFor(events, 'report.xlsx'), { pages: 2, viewed: true });
assert.equal(officeVisualFor(events, '别的.xlsx'), undefined);
assert.equal(Object.keys(events).length, 1);
console.log('office-visual: ok');
