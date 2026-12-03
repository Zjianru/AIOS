/**
 * 步骤的「用到的技能」候选：能力库装了的、不含 heldBy（Kind / 默认角色自己用的）。
 * 只读一份 skill-list；角色和流程都从同一份能力库取，不写死。
 */

import { useEffect, useState } from 'react';
import { skillList } from '@/data/service';

let cached: Promise<{ value: string; label: string }[]> | null = null;

function load(): Promise<{ value: string; label: string }[]> {
  if (!cached) {
    cached = skillList()
      .then((response) =>
        response.skills
          .filter((skill) => !skill.heldBy)
          .map((skill) => ({ value: skill.id, label: skill.name })),
      )
      .catch((error) => {
        cached = null;
        throw error;
      });
  }
  return cached;
}

export function useSkillOptions(): { value: string; label: string }[] {
  const [options, setOptions] = useState<{ value: string; label: string }[]>([]);
  useEffect(() => {
    let alive = true;
    void load()
      .then((list) => {
        if (alive) setOptions(list);
      })
      .catch(() => {
        if (alive) setOptions([]);
      });
    return () => {
      alive = false;
    };
  }, []);
  return options;
}
