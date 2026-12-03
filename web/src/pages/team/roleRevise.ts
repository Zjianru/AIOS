/**
 * 改档的共用小件：档案页的保存卡和能力页「给角色配上…」用同一个 details 形状。
 *
 * 配技能只有一条写路径：拼一份完整档案 → team_revise 确认卡 → team-action update。
 * 这里只拼请求，不写库，也不另存一份角色技能。
 */

import type { TeamModelView } from '@/data/generated/TeamModelView';
import type { TeamRoleView } from '@/data/generated/TeamRoleView';
import type { TeamVersionView } from '@/data/generated/TeamVersionView';

export interface ProfileDraft {
  name: string;
  color: string;
  summary: string;
  responsible: string;
  how: string;
  selfCheck: string;
  notDo: string;
  skills: string[];
  model: TeamModelView | null;
  writeFiles: boolean;
  runCommands: boolean;
  knowledge: TeamVersionView['knowledge'];
  projectId: string | null;
}

export function currentVersion(role: TeamRoleView | null): TeamVersionView | null {
  if (!role || role.versions.length === 0) return null;
  return role.versions[role.versions.length - 1];
}

export function profileOf(version: TeamVersionView, role: TeamRoleView): ProfileDraft {
  return {
    name: version.name,
    color: version.color,
    summary: version.summary,
    responsible: version.responsible,
    how: version.how,
    selfCheck: version.selfCheck,
    notDo: version.notDo,
    skills: version.skills,
    model: version.model ?? null,
    writeFiles: version.writeFiles,
    runCommands: version.runCommands,
    knowledge: version.knowledge,
    projectId: role.projectId ?? null,
  };
}

function modelLabel(model: TeamModelView | null): string {
  if (!model) return '跟着 Kind';
  return model.connection + ' · ' + model.model + (model.effort ? ' · 推理 ' + model.effort : '');
}

/** 页面上的自动差异：只说变了什么，不说为什么。 */
export function diffOf(before: TeamVersionView, after: ProfileDraft): string {
  const parts: string[] = [];
  if (after.name !== before.name) parts.push('名字改成「' + after.name + '」');
  if (after.summary !== before.summary) parts.push('改了「一句话」');
  if (after.responsible !== before.responsible) parts.push('改了「负责什么」');
  if (after.how !== before.how) parts.push('改了「怎么做」');
  if (after.selfCheck !== before.selfCheck) parts.push('改了「交付前自查」');
  if (after.notDo !== before.notDo) parts.push('改了「不做什么」');
  const addedSkills = after.skills.filter((skill) => !before.skills.includes(skill));
  const removedSkills = before.skills.filter((skill) => !after.skills.includes(skill));
  if (addedSkills.length) parts.push('加了技能' + addedSkills.map((skill) => '「' + skill + '」').join(''));
  if (removedSkills.length) parts.push('去掉了技能' + removedSkills.map((skill) => '「' + skill + '」').join(''));
  const beforeModel = modelLabel(before.model ?? null);
  const afterModel = modelLabel(after.model);
  if (beforeModel !== afterModel) parts.push('模型从「' + beforeModel + '」改成「' + afterModel + '」');
  if (before.writeFiles !== after.writeFiles) parts.push(after.writeFiles ? '打开写文件' : '关上写文件');
  if (before.runCommands !== after.runCommands) parts.push(after.runCommands ? '打开跑命令' : '关上跑命令');
  const beforeKnowledge = before.knowledge.map((item) => item.materialId + ':' + item.mode).join(',');
  const afterKnowledge = after.knowledge.map((item) => item.materialId + ':' + item.mode).join(',');
  if (beforeKnowledge !== afterKnowledge) parts.push('改了资料');
  if (parts.length === 0) parts.push('改档案');
  return parts.join('；');
}

/** team_revise 的 details：完整档案 + 期望版本 + 自动差异；为什么留给卡上填。 */
export function reviseDetails(
  role: TeamRoleView,
  current: TeamVersionView,
  next: ProfileDraft,
): Record<string, unknown> {
  return {
    requestId: crypto.randomUUID(),
    roleId: role.id,
    expectedVersion: role.currentVersion,
    name: next.name,
    color: next.color,
    summary: next.summary,
    responsible: next.responsible,
    how: next.how,
    selfCheck: next.selfCheck,
    notDo: next.notDo,
    skills: next.skills,
    model: next.model,
    writeFiles: next.writeFiles,
    runCommands: next.runCommands,
    knowledge: next.knowledge,
    projectId: next.projectId,
    changeSummary: diffOf(current, next),
    changeReason: '',
    decidedBy: 'user',
    originalWords: '',
  };
}
