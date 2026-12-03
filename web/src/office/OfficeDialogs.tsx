/**
 * Office 预览对话框：所有入口（输入框附件、结果卡、交付记录、交付清单）共用同一个
 * 七态组件（OfficePreview），也共用同一份打开状态（全局 store）。
 *
 * 状态不放在文件卡里：Kind 回复流式追加时卡片会重挂，局部 state 会把开着的浮层关掉。
 * 用自绘遮罩而不是 Radix Dialog：Radix 的模态内容在浏览器 top layer 里，选中文字后
 * 引用按钮（SelectionQuote 的 portal）会被压在下面点不到；自绘遮罩的 z 层级可控。
 * 不监听 Esc：缺字体面板自己用 Esc 关，外层浮层只走关闭按钮/点遮罩。
 */

import { createPortal } from 'react-dom';
import { create } from 'zustand';
import { OfficePreview } from './OfficePreview';
import { officeKindOf } from './format';
import type { OfficeFileRef } from './types';

export type { OfficeFileRef } from './types';

interface OfficePreviewState {
  file: OfficeFileRef | null;
  open: (file: OfficeFileRef) => void;
  close: () => void;
}

export const useOfficePreviewStore = create<OfficePreviewState>()((set) => ({
  file: null,
  open: (file) => set({ file }),
  close: () => set({ file: null }),
}));

/** 任何入口都用这一句打开同一个浮层。 */
export function openOfficePreview(file: OfficeFileRef): void {
  useOfficePreviewStore.getState().open(file);
}

export function OfficePreviewDialog(props: {
  open: boolean;
  file: OfficeFileRef;
  onClose: () => void;
  tall?: boolean;
}) {
  if (!props.open) return null;
  const format = officeKindOf(props.file.name, props.file.mime);
  return createPortal(
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 p-6"
      onClick={props.onClose}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={props.file.name}
        data-kind="office-preview"
        className="max-h-[92vh] w-[min(960px,94vw)] overflow-y-auto rounded-card border border-line bg-pane p-4 shadow-xl"
        onClick={(event) => event.stopPropagation()}
      >
        <div className="sr-only">{format ? 'Office 文件预览（只读）' : '文件预览（只读）'}</div>
        <OfficePreview file={props.file} tall={props.tall} onClose={props.onClose} />
      </div>
    </div>,
    document.body,
  );
}

/** 挂在 App 根：打开状态跟文件卡/交付清单的挂载无关。 */
export function OfficePreviewHost() {
  const file = useOfficePreviewStore((state) => state.file);
  const close = useOfficePreviewStore((state) => state.close);
  if (!file) return null;
  return <OfficePreviewDialog open file={file} onClose={close} />;
}
