/** 交付清单里的 Office 文件：可点开预览 + 视觉自检状态（有结构化 visualPages 就照它说）。 */

import { FileSpreadsheet } from 'lucide-react';
import { officeKindOf, officeLabel } from './format';
import { openOfficePreview } from './OfficeDialogs';
import { officeVisualLabel, type OfficeVisual } from './visual';

function baseName(path: string): string {
  const parts = path.split('/');
  return parts[parts.length - 1] || path;
}

export function OfficeDeliverable({
  path,
  visual,
  taskId,
}: {
  path: string;
  visual?: OfficeVisual;
  /** 交付记录/结果卡给的是相对任务路径；预览时带上任务 id。 */
  taskId?: string;
}) {
  const kind = officeKindOf(path);
  const name = baseName(path);
  const mime =
    kind === 'xlsx'
      ? 'application/vnd.openxmlformats-officedocument.spreadsheetml.sheet'
      : kind === 'docx'
        ? 'application/vnd.openxmlformats-officedocument.wordprocessingml.document'
        : kind === 'pptx'
          ? 'application/vnd.openxmlformats-officedocument.presentationml.presentation'
          : null;
  return (
    <span className="mr-2 inline-flex min-w-0 items-center gap-1" data-kind="office-deliverable">
      <button
        type="button"
        onClick={() => openOfficePreview({ id: path, name, bytes: 0, mime, taskId })}
        title={'点击预览：' + path + '（只读副本）'}
        className="inline-flex min-w-0 items-center gap-1 text-ink-2 hover:text-ink"
      >
        <FileSpreadsheet className="size-3 shrink-0 text-ink-3" />
        <span className="process-path truncate">{name}</span>
        <span className="shrink-0 text-1 text-ink-3">{kind ? officeLabel(kind) : 'Office'} · 只读副本</span>
      </button>
      <span
        data-kind={visual && visual.pages > 0 ? 'office-visual' : 'no-visual-check'}
        title={
          visual && visual.pages > 0
            ? '出图自检：' + officeVisualLabel(visual)
            : '只做了程序读回与容器/单元格核对，没有做视觉自检'
        }
        className="shrink-0 text-1 text-ink-3"
      >
        {officeVisualLabel(visual)}
      </span>
    </span>
  );
}