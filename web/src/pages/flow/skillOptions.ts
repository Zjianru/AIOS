/**
 * 步骤的「用到的技能」候选：能力库装了的、不含 heldBy（Kind / 默认角色自己用的）。
 * 只读一份 skill-list；能力改名/装删时重读，只存 id，显示时照现在的名字。
 */

import { useEffect, useState } from 'react';
import { skillList } from '@/data/service';
import { subscribeRootFrames } from '@/data/liveRoot';

type SkillOption = { value: string; label: string };

let cached: SkillOption[] | null = null;
let inflight: Promise<SkillOption[]> | null = null;

function load(force = false): Promise<SkillOption[]> {
  if (!force && cached) return Promise.resolve(cached);
  if (!force && inflight) return inflight;
  inflight = skillList()
    .then((response) => {
      cached = response.skills
        .filter((skill) => !skill.heldBy)
        .map((skill) => ({ value: skill.id, label: skill.name }));
      inflight = null;
      return cached;
    })
    .catch((error) => {
      inflight = null;
      throw error;
    });
  return inflight;
}

export function useSkillOptions(): SkillOption[] {
  const [options, setOptions] = useState<SkillOption[]>(cached ?? []);
  useEffect(() => {
    let alive = true;
    const refresh = (force: boolean) => {
      void load(force)
        .then((list) => {
          if (alive) setOptions(list);
        })
        .catch(() => {
          if (alive && !cached) setOptions([]);
        });
    };
    refresh(false);
    const unsubscribe = subscribeRootFrames((frame) => {
      if (
        frame.type === 'event' &&
        (frame.event.type === 'abilities/changed' || frame.event.type === 'skill/changed')
      ) {
        refresh(true);
      }
    });
    return () => {
      alive = false;
      unsubscribe();
    };
  }, []);
  return options;
}
