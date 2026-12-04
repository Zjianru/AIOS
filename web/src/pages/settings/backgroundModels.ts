/**
 * 后台用的模型的页面派生：把读面给的连接、模型、档位表整理成下拉可用的选项。
 *
 * 这里只做分组和「哪个不能选、为什么」；模型名、档位、来源全部来自
 * ModelSettingsResponse.resolvedModels，不在页面另算一层解析（D181）。
 */

import type { ModelSettingsView } from '@/data/keyring';

export interface BackgroundModelOption {
  /** 写面用的 connection/model。 */
  value: string;
  connection: string;
  model: string;
  /** 下拉里显示的「模型名 · 连接名」，不能用时带上原因。 */
  label: string;
  /** 这个模型档位表里的档名；空表 = 不思考/没有档。 */
  efforts: string[];
  /** 不能选的原因；undefined 表示能选。 */
  reason?: string;
}

/** 读面的连接/模型整理成下拉项；没 key、被屏蔽的也列出来，但带原因。 */
export function backgroundModelOptions(view: ModelSettingsView): BackgroundModelOption[] {
  const blocked = new Map<string, string>();
  view.disabledModels.forEach((rule, index) => {
    for (const hit of view.disabledHits[index] ?? []) {
      if (!blocked.has(hit)) blocked.set(hit, rule);
    }
  });
  return (view.resolvedModels ?? []).map((row) => {
    const connection = view.connections.find((item) => item.id === row.connection);
    const connectionName = connection?.name ?? row.connection;
    const value = row.connection + '/' + row.model;
    const rule = blocked.get(value);
    const reason = !connection?.key.saved
      ? '没有密钥'
      : rule !== undefined
        ? '被屏蔽（规则「' + rule + '」）'
        : undefined;
    return {
      value,
      connection: row.connection,
      model: row.model,
      label: row.resolution.name.value + ' · ' + connectionName + (reason ? '（' + reason + '）' : ''),
      efforts: row.resolution.effortTable.variants.map((variant) => variant.name),
      reason,
    };
  });
}

/** 指定一个模型时先选的档：能沿用当前的档就沿用，否则中档、再否则第一档。 */
export function backgroundDefaultEffort(
  option: BackgroundModelOption | undefined,
  current?: string | null,
): string | undefined {
  if (!option || option.efforts.length === 0) return undefined;
  if (current && option.efforts.includes(current)) return current;
  if (option.efforts.includes('medium')) return 'medium';
  return option.efforts[0];
}

/** 读面给的指定模型现在在不在可选项里（连接/模型被删后不在）。 */
export function backgroundPickedOption(
  options: BackgroundModelOption[],
  connection?: string | null,
  model?: string | null,
): BackgroundModelOption | undefined {
  if (!connection || !model) return undefined;
  return options.find((option) => option.connection === connection && option.model === model);
}
