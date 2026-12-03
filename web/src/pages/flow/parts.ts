/**
 * 流程的零件 = 任务类型（流程篇；调研见 aios-work/research/flow-parts.md）。
 *
 * 一份事实、四个看法：台账里是任务（状态、谁等谁、到点开的规则）；看板按状态看、任务图按谁等谁看、日历按时间看；
 * 流程是上游的模板，用到一个项目上时生成任务、依赖和日历规则（D91 要你确认）。所以每种零件都写清楚「在台账里是什么」，
 * 流程编辑器、工作页任务图、看板、团队页都从这一份取名字和说法，不各写一套。
 *
 * 零件分两类：单步（站、等你确认）和含几步的组合（逐条展开、门）。程序做的（起点、汇合、池、终点）不调模型，卡是直角、等宽字。
 */

import type { LucideIcon } from 'lucide-react';
import { CalendarClock, CircleDot, CircleStop, Hand, Inbox, Layers, Merge, ShieldCheck } from 'lucide-react';
import type { Flow, FlowInstanceState, FlowJoinMode, FlowNode, FlowNodeKind, FlowSchedule } from './flowTypes';
import { isFixedWho, useTeamStore } from '@/pages/team/teamStore';

export type PartKind = FlowNodeKind;

export interface PartInfo {
  name: string;
  /** 一句话：这个零件干什么。 */
  one: string;
  /** 在台账里是什么（用流程时生成的东西）。 */
  becomes: string;
  /** 程序做，不调模型。 */
  program: boolean;
  icon: LucideIcon;
}

export const PARTS: Record<PartKind, PartInfo> = {
  start: {
    name: '起点',
    one: '什么时候开一轮：到点，或者你说开始',
    becomes: '一条日历规则，到点在台账里开一轮；上一轮没做完，这次跳过',
    program: true,
    icon: CalendarClock,
  },
  station: {
    name: '站',
    one: '一步活，一个角色来做',
    becomes: '一个任务',
    program: false,
    icon: CircleDot,
  },
  ask: {
    name: '等你确认',
    one: '停下给你看，你点哪个按钮就走哪条线',
    becomes: '一个等你的任务，进「等你」；按钮各接一条线，超时没接线就停下',
    program: false,
    icon: Hand,
  },
  stack: {
    name: '逐条展开',
    one: '上游给几条，就开几份同样的活',
    becomes: '跑到这里时按条目开几个同样的任务，一条一个；最多几份、同时几份在用流程时定好，超了停下来问你',
    program: false,
    icon: Layers,
  },
  gate: {
    name: '门',
    one: '几个角色各审一遍，按规则算过不过',
    becomes: '每个审的人一个只读任务，加一个程序按规则算结果；没过退回上一站',
    program: false,
    icon: ShieldCheck,
  },
  join: {
    name: '汇合',
    one: '几支到齐了再往下',
    becomes: '程序按规则判，不调模型',
    program: true,
    icon: Merge,
  },
  pool: {
    name: '池',
    one: '上游一直往里放，下游按自己的节奏来取',
    becomes: '一个一直开着的程序任务，写着攒了几条；下游到点时池里有新的才开，一次拿走攒下的',
    program: true,
    icon: Inbox,
  },
  end: {
    name: '终点',
    one: '这一轮到这里结束',
    becomes: '这一轮的总任务关闭，不单独成任务',
    program: true,
    icon: CircleStop,
  },
};

/** 汇合只给三种（照 Airflow 触发规则；两家都没有「到 N 个」）。 */
export const JOIN_RULES: { value: FlowJoinMode; label: string; hint: string }[] = [
  { value: 'all', label: '全部成功', hint: '每一支都成功了才往下（默认）' },
  { value: 'done', label: '全部做完', hint: '每一支都有结果就往下，不管成败' },
  { value: 'any', label: '任一成功', hint: '有一支成功就往下，其余的照跑' },
];

/** 卡上要画的东西。编辑器从流程节点来，任务图从任务记录来，画法一样。 */
export interface PartFace {
  kind: PartKind;
  name: string;
  /** 顶行零件名后面那一小段：谁做、几人审、什么规则、什么节奏。 */
  detail?: string;
  /** 头像：站和逐条展开是做的角色，门是审的角色。 */
  people?: string[];
  /** 每次等你点头（里程碑的旗）。 */
  user?: boolean;
  /** 发出去收不回。 */
  ext?: boolean;
  /** 底行：模板里写交出什么；任务图里写状态。 */
  foot?: string;
  /** 状态（任务图、流程的某一次）；模板里没有。 */
  status?: 'queue' | 'doing' | 'wait' | 'done';
  /** 底行右边的份数：逐条展开「3/5」、门「2/3 审完」、池「37 条」、起点「第 12 次」。 */
  count?: string;
}

export const STATUS_DOT: Record<NonNullable<PartFace['status']>, string> = {
  queue: 'var(--ink-3)',
  doing: 'var(--run)',
  wait: 'var(--wait)',
  done: 'var(--done)',
};

const INSTANCE_TO_STATUS: Record<FlowInstanceState, PartFace['status']> = {
  todo: 'queue',
  run: 'doing',
  wait: 'wait',
  done: 'done',
};

export const JOIN_TEXT: Record<FlowJoinMode, string> = Object.fromEntries(JOIN_RULES.map((rule) => [rule.value, rule.label])) as Record<FlowJoinMode, string>;

/** 步骤记的是 id，卡面照团队现在的名字。 */
const namesOf = (ids: string[] | undefined) =>
  (ids ?? []).map((id) => {
    if (isFixedWho(id)) return id;
    return useTeamStore.getState().people?.find((person) => person.id === id)?.name ?? id;
  });

/** 流程节点 → 卡面（编辑器用）。 */
export function faceOfNode(node: FlowNode, state?: FlowInstanceState | null): PartFace {
  const face: PartFace = { kind: node.kind, name: node.name, user: node.user, ext: node.ext };
  if (state) face.status = INSTANCE_TO_STATUS[state];
  switch (node.kind) {
    case 'start':
      // 起点卡上写这件事做成什么，和头部「能做成的事」对得上
      face.name = node.goal || node.name;
      face.detail = node.start === 'cron' ? (node.schedule ? scheduleText(node.schedule) : node.rhythm || '到点') : '你说开始';
      face.foot = node.start === 'cron' ? '到点开一轮，上一轮没完就跳过' : '你说开始才开一轮';
      break;
    case 'station':
      face.people = namesOf(node.who);
      face.detail = node.who?.length ? namesOf(node.who).join('、') : '还没定谁';
      face.foot = node.user ? '每次等你点头' : outsText(node) || node.give || '交出什么？';
      break;
    case 'ask':
      face.user = true;
      face.detail = '你';
      face.foot = (node.outcomes ?? []).map((item) => item.label).join(' / ') || '按钮还没定';
      break;
    case 'stack':
      face.people = namesOf(node.who);
      face.detail = node.who?.length ? namesOf(node.who).join('、') : '还没定谁';
      face.foot = (node.over ? '每条「' + node.over.out + '」一份' : node.fan || '每条一份') + (node.limit ? ' · 最多 ' + node.limit.max + ' 份' : '');
      break;
    case 'gate':
      face.people = namesOf(node.members);
      face.detail = (node.members?.length ?? 0) + ' 人审';
      face.foot = node.rule || '怎么算过？';
      break;
    case 'join':
      face.detail = node.join ? JOIN_TEXT[node.join] : '规则没定';
      face.foot = node.give || '几支到齐再往下';
      break;
    case 'pool':
      face.detail = '程序';
      face.foot = node.rhythm || '下游按自己的节奏来取';
      break;
    case 'end':
      face.foot = '这一轮结束';
      break;
  }
  return face;
}

function outsText(node: FlowNode): string {
  return (node.outs ?? []).map((out) => out.name).join('、');
}

const WEEKDAY = ['日', '一', '二', '三', '四', '五', '六'];

/** 起点到点的说法：「每 2 小时」「每天 10:00」「每周一、四 9:00」。 */
export function scheduleText(schedule: FlowSchedule): string {
  const every = schedule.every && schedule.every > 1 ? schedule.every + ' ' : '';
  switch (schedule.freq) {
    case 'hour':
      return '每 ' + (schedule.every ?? 1) + ' 小时';
    case 'day':
      return '每' + (every ? ' ' + every + '天 ' : '天 ') + schedule.time;
    case 'week':
      return '每周' + (schedule.days?.length ? schedule.days.map((day) => WEEKDAY[day]).join('、') : '一') + ' ' + schedule.time;
    case 'month':
      return '每月 ' + (schedule.days?.length ? schedule.days.join('、') : '1') + ' 号 ' + schedule.time;
    case 'cron':
      return 'cron ' + (schedule.cron || '没写');
  }
}

/** 接下来几次什么时候开（照 Dify 定时触发的「接下来 5 次」）。从 now 往后算，cron 不在原型里解析。 */
export function nextRuns(schedule: FlowSchedule, now: Date, count = 5): Date[] {
  if (schedule.freq === 'cron') return [];
  const [hh, mm] = (schedule.time || '00:00').split(':').map((part) => Number(part) || 0);
  const out: Date[] = [];
  const at = new Date(now);
  at.setSeconds(0, 0);
  if (schedule.freq === 'hour') {
    const step = Math.max(1, schedule.every ?? 1);
    at.setMinutes(mm);
    at.setHours(Math.floor(at.getHours() / step) * step);
    while (out.length < count) {
      if (at > now) out.push(new Date(at));
      at.setHours(at.getHours() + step);
    }
    return out;
  }
  at.setHours(hh, mm);
  for (let i = 0; out.length < count && i < 800; i++) {
    const ok =
      schedule.freq === 'day'
        ? true
        : schedule.freq === 'week'
          ? (schedule.days?.length ? schedule.days : [1]).includes(at.getDay())
          : (schedule.days?.length ? schedule.days : [1]).includes(at.getDate());
    if (ok && at > now) out.push(new Date(at));
    at.setDate(at.getDate() + 1);
  }
  return out;
}

/** 流程里写到的角色 id（站和逐条展开的「谁做」、门的「谁审」），按出现先后；你、程序、Kind 不算。 */
export function rolesOf(flow: Flow): string[] {
  const out: string[] = [];
  for (const node of flow.nodes) for (const id of [...(node.who ?? []), ...(node.members ?? [])]) if (!isFixedWho(id) && !out.includes(id)) out.push(id);
  return out;
}
