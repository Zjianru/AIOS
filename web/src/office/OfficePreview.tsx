/**
 * Office 预览浮层（T108.3）：一个读接口七态 + pdf.js 画页码/文字层。
 *
 * - 七态：插件没开 / 格式不预览 / 打不开 / 有密码 / 没装包 / 转好了 / 没转成。
 * - 转好了：缓存 PDF 走 fileReadBytes 读字节，pdfjs-dist 4.10.38 出画布和可选中文字层；
 *   工具栏翻页、缩放、适应宽度、整页、缩略图、缺字体面板、重新加载、打开原件。
 * - 没装包：不拿近似图顶替；docx/pptx 列 office_read 读到的文字（不含版式），xlsx 不列。
 * - 插件开关/包状态变了重读（settings/changed、package/status 同一条推送）。
 * - 选中用 SelectionQuote：「引用到对话」「问依据」「要求修改」带文件/版本/第 N 页。
 */

import { useCallback, useEffect, useRef, useState } from 'react';
import type { CSSProperties } from 'react';
import {
  ChevronLeft,
  ChevronRight,
  ExternalLink,
  FileSpreadsheet,
  FileText,
  FileX,
  Images,
  Lock,
  Minus,
  Plus,
  Presentation,
  Puzzle,
  RotateCw,
  TriangleAlert,
  X,
} from 'lucide-react';
import { GlobalWorkerOptions, TextLayer, getDocument } from 'pdfjs-dist';
import type { PDFDocumentProxy, PDFPageProxy } from 'pdfjs-dist';
import workerUrl from 'pdfjs-dist/build/pdf.worker.min.mjs?url';
import { toast } from 'sonner';

import { go } from '@/app/navigate';
import { Popover, PopoverContent, PopoverTrigger } from '@/components/ui/popover';
import { ensureOfficePluginLoaded, useOfficePluginStore } from '@/office/plugin';
import { officeKindOf, officeSizeLabel, type OfficeKind } from '@/office/format';
import type { OfficeFileRef } from '@/office/types';
import { fileReadBytes, officePreview, packageStatus } from '@/data/service';
import type { OfficePreviewResponse } from '@/data/generated/OfficePreviewResponse';
import { usePackageStatusChanged } from '@/data/settingsEvents';
import { SelectionQuote, type SelectionAction } from '@/pages/kind/SelectionQuote';
import { cn } from '@/lib/utils';

GlobalWorkerOptions.workerSrc = workerUrl;

const PACK_ID = 'office-preview';
/** 页面在 100% 时的宽度（像素），和原型一致。 */
const PAGE_W = 600;
const ZOOM_STEPS = [0.25, 0.5, 0.75, 1, 1.25, 1.5, 2, 3, 4];

const OFFICE_ICON: Record<OfficeKind, typeof FileText> = {
  xlsx: FileSpreadsheet,
  docx: FileText,
  pptx: Presentation,
};
const OFFICE_COLOR: Record<OfficeKind, string> = {
  xlsx: 'var(--done)',
  docx: 'var(--line-w)',
  pptx: 'var(--wait)',
};
const OFFICE_NAME: Record<OfficeKind, string> = {
  xlsx: 'Excel 表格',
  docx: 'Word 文档',
  pptx: 'PowerPoint 演示',
};

const QUOTE_ACTIONS: SelectionAction[] = [
  { label: '引用到对话', kind: 'office-quote' },
  { label: '问依据', lead: '问依据：', kind: 'office-quote-ask' },
  { label: '要求修改', lead: '要求修改：', kind: 'office-quote-modify' },
];

function isAttachment(file: OfficeFileRef): boolean {
  return file.id.startsWith('sha256:');
}

function decodeBase64(value: string): Uint8Array {
  const binary = atob(value);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) bytes[index] = binary.charCodeAt(index);
  return bytes;
}

async function downloadOriginal(file: OfficeFileRef, onClose: () => void): Promise<void> {
  try {
    const response = await fileReadBytes(
      isAttachment(file) ? { attachmentId: file.id } : { path: file.id },
    );
    const bytes = decodeBase64(response.bytes_base64);
    const blob = new Blob([bytes as unknown as BlobPart], {
      type: response.mime || 'application/octet-stream',
    });
    const url = URL.createObjectURL(blob);
    const anchor = document.createElement('a');
    anchor.href = url;
    anchor.download = file.name;
    anchor.click();
    URL.revokeObjectURL(url);
    onClose();
  } catch (error) {
    toast('没打开原件', {
      description: error instanceof Error ? error.message : '再试一次',
    });
  }
}

/* ───────── 明说的几种状态（文案照原型 e414948） ───────── */

function Notice({
  icon: Icon,
  tone,
  title,
  kind,
  children,
}: {
  icon: typeof FileText;
  tone?: 'fail';
  title: string;
  kind: string;
  children: React.ReactNode;
}) {
  return (
    <div className="rounded-card border border-line bg-pane/60 px-6 py-8 text-center" data-kind={kind}>
      <span
        className={cn(
          'mx-auto grid size-10 place-items-center rounded-info',
          tone === 'fail' ? 'bg-fail-soft text-fail' : 'bg-hover text-ink-2',
        )}
      >
        <Icon className="size-5" />
      </span>
      <div className={cn('mt-3 text-4 font-medium', tone === 'fail' ? 'text-fail' : 'text-ink')}>{title}</div>
      <div className="mx-auto mt-1.5 max-w-[460px] text-2 leading-5 text-ink-2">{children}</div>
    </div>
  );
}

function OutlineButton({
  onClick,
  children,
  kind,
}: {
  onClick: () => void;
  children: React.ReactNode;
  kind?: string;
}) {
  return (
    <button
      type="button"
      data-kind={kind}
      onClick={onClick}
      className="rounded-btn border border-line-2 px-2.5 py-1 text-2 text-ink-2 transition-colors hover:bg-hover"
    >
      {children}
    </button>
  );
}

function OfficeOff() {
  return (
    <Notice icon={Puzzle} title="Office 插件没开" kind="office-off">
      打开后 Kind 能读 Office 文件；装上预览插件包，就能在这里照原样看。文件已经存好，开不开都在。
      <div className="mt-3">
        <OutlineButton
          kind="office-go-plugins"
          onClick={() => {
            go('settings:plugins');
          }}
        >
          去设置 › 插件打开
        </OutlineButton>
      </div>
    </Notice>
  );
}

function NoPack({
  file,
  format,
  readText,
  packBytes,
  onClose,
}: {
  file: OfficeFileRef;
  format: OfficeKind;
  readText: string | null;
  packBytes: number | null;
  onClose: () => void;
}) {
  const size = packBytes ? '（下载约 ' + officeSizeLabel(packBytes) + '）' : '';
  return (
    <div className="space-y-3" data-kind="office-no-pack">
      <Notice icon={OFFICE_ICON[format]} title="没有保真预览" kind="office-no-fidelity">
        照原样看要先装 Office 预览插件包{size}。这里不拿近似图顶替；要看样子，打开原件。
        <div className="mt-3 flex flex-wrap justify-center gap-2">
          <button
            type="button"
            data-kind="office-pack-ask"
            onClick={() => {
              onClose();
              go('kind');
              toast('到和 Kind 的对话里说「装一下 Office 预览插件包」', {
                description: '它会出安装卡；点了才下载。',
              });
            }}
            className="rounded-btn bg-ink px-2.5 py-1 text-2 text-content transition-opacity hover:opacity-90"
          >
            让 Kind 装
          </button>
          <OutlineButton onClick={() => void downloadOriginal(file, onClose)}>打开原件</OutlineButton>
        </div>
      </Notice>
      {format === 'xlsx' ? null : (
        <div className="rounded-card border border-line px-4 py-3" data-kind="office-read-text">
          <div className="flex items-baseline gap-2 text-1 text-ink-3">
            <span className="text-ink-2">读到的文字</span>
            <span className="rounded-badge bg-hover px-1.5 py-[1px]">不含版式</span>
          </div>
          {readText ? (
            <div className="mt-2 max-h-[260px] space-y-1.5 overflow-y-auto whitespace-pre-wrap text-2 leading-5 text-ink-2">
              {readText}
            </div>
          ) : (
            <div className="mt-2 text-2 text-ink-3">没读到文字。</div>
          )}
        </div>
      )}
    </div>
  );
}

function MissingFonts({ fonts }: { fonts: string[] }) {
  if (fonts.length === 0) return null;
  return (
    <Popover>
      <PopoverTrigger asChild>
        <button
          type="button"
          title={'缺失 ' + fonts.length + ' 种字体，点击查看'}
          aria-label={'缺失 ' + fonts.length + ' 种字体，点击查看'}
          className="grid size-6 place-items-center rounded-btn text-wait transition-colors hover:bg-hover"
          data-kind="office-missing-fonts"
        >
          <TriangleAlert className="size-3.5" />
        </button>
      </PopoverTrigger>
      <PopoverContent align="end" className="w-[280px] p-3" data-kind="office-missing-fonts-panel">
        <div className="text-3 font-medium text-ink">缺失的字体</div>
        <p className="mt-1 text-2 leading-5 text-ink-2">
          本次预览无法使用以下字体，预览中的文字和排版可能与原文档不同。
        </p>
        <div className="mt-2 text-1 text-ink-3">{fonts.length} 种字体</div>
        <ul className="mt-1 space-y-0.5">
          {fonts.map((font) => (
            <li key={font} className="rounded-badge bg-hover px-2 py-0.5 text-2 text-ink-2">
              {font}
            </li>
          ))}
        </ul>
      </PopoverContent>
    </Popover>
  );
}

/* ───────── pdf.js：一页画布 + 透明文字层 ───────── */

function BarButton({
  onClick,
  disabled,
  active,
  title,
  kind,
  children,
}: {
  onClick: () => void;
  disabled?: boolean;
  active?: boolean;
  title?: string;
  kind?: string;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      title={title}
      data-kind={kind}
      disabled={disabled}
      onClick={onClick}
      className={cn(
        'inline-flex h-6 items-center gap-1 rounded-btn px-1.5 text-1 text-ink-2 transition-colors enabled:hover:bg-hover enabled:hover:text-ink disabled:opacity-40',
        active && 'bg-active text-ink',
      )}
    >
      {children}
    </button>
  );
}

function PdfPage({
  page,
  number,
  zoom,
  root,
  width,
  height,
  register,
}: {
  page: PDFPageProxy;
  number: number;
  zoom: number;
  root: React.RefObject<HTMLDivElement | null>;
  width: number;
  height: number;
  register: (number: number, element: HTMLDivElement | null) => void;
}) {
  const wrapperRef = useRef<HTMLDivElement | null>(null);
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const textRef = useRef<HTMLDivElement | null>(null);
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    const element = wrapperRef.current;
    const scrollRoot = root.current;
    if (!element || !scrollRoot) return;
    const observer = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) setVisible(entry.isIntersecting);
      },
      { root: scrollRoot, rootMargin: '700px 0px' },
    );
    observer.observe(element);
    return () => observer.disconnect();
  }, [root]);

  useEffect(() => {
    if (!visible) return;
    const canvas = canvasRef.current;
    const textContainer = textRef.current;
    if (!canvas || !textContainer) return;
    let cancelled = false;
    let renderTask: { cancel: () => void; promise: Promise<void> } | null = null;
    let textLayer: TextLayer | null = null;
    const run = async () => {
      const context = canvas.getContext('2d');
      if (!context) return;
      const ratio = Math.min(window.devicePixelRatio || 1, 2);
      const viewport = page.getViewport({ scale: zoom * ratio });
      canvas.width = Math.max(1, Math.floor(viewport.width));
      canvas.height = Math.max(1, Math.floor(viewport.height));
      canvas.style.width = Math.max(1, Math.floor(width * zoom)) + 'px';
      canvas.style.height = Math.max(1, Math.floor(height * zoom)) + 'px';
      renderTask = page.render({ canvasContext: context, viewport });
      await renderTask.promise;
      if (cancelled) return;
      const base = page.getViewport({ scale: 1 });
      const textContent = await page.getTextContent();
      if (cancelled) return;
      textContainer.replaceChildren();
      textLayer = new TextLayer({ textContentSource: textContent, container: textContainer, viewport: base });
      await textLayer.render();
    };
    void run().catch((error: unknown) => {
      if (cancelled || (error as { name?: string } | null)?.name === 'RenderingCancelledException') return;
      // 单页渲染失败不该整份白屏：保留页面尺寸，控制台留原因。
      console.warn('Office 预览这一页没画出来', error);
    });
    return () => {
      cancelled = true;
      renderTask?.cancel();
      textLayer?.cancel();
    };
  }, [visible, page, zoom, width, height]);

  return (
    <div
      ref={(element) => {
        wrapperRef.current = element;
        register(number, element);
      }}
      data-office-page={number}
      data-page={number}
      className="relative shrink-0 select-text overflow-hidden bg-white shadow-[0_1px_3px_rgba(0,0,0,.18),0_8px_24px_rgba(0,0,0,.08)]"
      style={{ width: Math.floor(width * zoom), height: Math.floor(height * zoom) }}
    >
      <canvas ref={canvasRef} className="pointer-events-none absolute inset-0" />
      <div
        ref={textRef}
        className="office-text-layer"
        style={{ '--scale-factor': zoom } as CSSProperties}
      />
    </div>
  );
}

function Thumb({
  page,
  number,
  active,
  onSelect,
}: {
  page: PDFPageProxy;
  number: number;
  active: boolean;
  onSelect: (number: number) => void;
}) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  useEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    let cancelled = false;
    const run = async () => {
      const base = page.getViewport({ scale: 1 });
      const scale = 92 / base.width;
      const viewport = page.getViewport({ scale });
      const context = canvas.getContext('2d');
      if (!context) return;
      canvas.width = Math.max(1, Math.floor(viewport.width));
      canvas.height = Math.max(1, Math.floor(viewport.height));
      await page.render({ canvasContext: context, viewport }).promise;
      if (cancelled) return;
    };
    void run().catch(() => undefined);
    return () => {
      cancelled = true;
    };
  }, [page]);
  return (
    <button
      type="button"
      onClick={() => onSelect(number)}
      className="flex flex-col items-center gap-1"
      aria-label={'第 ' + number + ' 页'}
      data-kind="office-thumb"
    >
      <span
        className={cn(
          'block overflow-hidden rounded-[2px] shadow-sm outline outline-2 outline-offset-2 transition-[outline-color]',
          active ? 'outline-run' : 'outline-transparent',
        )}
      >
        <canvas ref={canvasRef} className="block max-w-[92px]" />
      </span>
      <span className={cn('text-1', active ? 'text-ink' : 'text-ink-3')}>{number}</span>
    </button>
  );
}

function PdfPages({
  file,
  pdfPath,
  missingFonts,
  contentVersion,
  reloadToken,
  onReload,
  onClose,
  onQuote,
  tall,
}: {
  file: OfficeFileRef;
  pdfPath: string;
  missingFonts: string[];
  contentVersion: string;
  reloadToken: number;
  onReload: () => void;
  onClose: () => void;
  onQuote: (text: string, source: { kind: string; id: string; title: string }) => void;
  tall?: boolean;
}) {
  const [pages, setPages] = useState<PDFPageProxy[]>([]);
  const [dims, setDims] = useState<{ width: number; height: number }[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [zoomMode, setZoomMode] = useState<'width' | 'page' | null>('width');
  const [manual, setManual] = useState(1);
  const [box, setBox] = useState({ width: PAGE_W + 32, height: 560 });
  const [page, setPage] = useState(1);
  const [thumbs, setThumbs] = useState(true);
  const stripRef = useRef<HTMLDivElement | null>(null);
  const pageRefs = useRef(new Map<number, HTMLDivElement>());

  // 读 PDF 字节 → pdf.js 文档；每次重新加载都重新读，避免拿到被缓存删掉的旧路径。
  useEffect(() => {
    let live = true;
    let loaded: PDFDocumentProxy | null = null;
    setLoading(true);
    setError(null);
    setPages([]);
    setDims([]);
    const run = async () => {
      const response = await fileReadBytes({ path: pdfPath });
      const bytes = decodeBase64(response.bytes_base64);
      const pdf = await getDocument({ data: bytes }).promise;
      if (!live) {
        void pdf.destroy();
        return;
      }
      loaded = pdf;
      const loadedPages: PDFPageProxy[] = [];
      for (let number = 1; number <= pdf.numPages; number += 1) {
        loadedPages.push(await pdf.getPage(number));
      }
      if (!live) return;
      setPages(loadedPages);
      setDims(
        loadedPages.map((item) => {
          const viewport = item.getViewport({ scale: 1 });
          return { width: viewport.width, height: viewport.height };
        }),
      );
      setPage(1);
      setLoading(false);
    };
    void run().catch((reason: unknown) => {
      if (!live) return;
      setLoading(false);
      setError(reason instanceof Error ? reason.message : '读不回 PDF');
    });
    return () => {
      live = false;
      if (loaded) void loaded.destroy();
    };
  }, [pdfPath, reloadToken]);

  // 量可视区：适应宽度/整页按它算。
  useEffect(() => {
    const element = stripRef.current;
    if (!element) return;
    const measure = () =>
      setBox({ width: element.clientWidth, height: element.clientHeight });
    measure();
    const observer = new ResizeObserver(measure);
    observer.observe(element);
    return () => observer.disconnect();
  }, [loading]);

  const first = dims[0] ?? { width: PAGE_W, height: 792 };
  const byWidth = Math.max(0.25, Math.min(2, (box.width - 48) / first.width));
  const byPage = Math.max(0.25, Math.min(byWidth, (box.height - 48) / first.height));
  const zoom = zoomMode === 'width' ? byWidth : zoomMode === 'page' ? byPage : manual;
  const total = pages.length;
  const stepTo = (direction: 1 | -1) => {
    const next =
      direction > 0
        ? ZOOM_STEPS.find((value) => value > zoom + 0.001)
        : [...ZOOM_STEPS].reverse().find((value) => value < zoom - 0.001);
    if (next === undefined) return;
    setZoomMode(null);
    setManual(next);
  };
  const turn = (number: number) => {
    const next = Math.max(1, Math.min(total, number));
    setPage(next);
    const element = pageRefs.current.get(next);
    const strip = stripRef.current;
    if (element && strip) {
      // 按视口差算，不能用 offsetTop：它的 offsetParent 可能是浮层，不是滚动区。
      const delta = element.getBoundingClientRect().top - strip.getBoundingClientRect().top;
      strip.scrollTop += delta - 8;
    }
  };
  const register = useCallback((number: number, element: HTMLDivElement | null) => {
    if (element) pageRefs.current.set(number, element);
    else pageRefs.current.delete(number);
  }, []);
  const onScroll = () => {
    const root = stripRef.current;
    if (!root) return;
    const rootRect = root.getBoundingClientRect();
    let current = 1;
    for (const [number, element] of pageRefs.current) {
      const rect = element.getBoundingClientRect();
      if (rect.top - rootRect.top <= rootRect.height * 0.45) current = Math.max(current, number);
    }
    setPage(current);
  };

  const cite = (range: Range): string | null => {
    const node = range.commonAncestorContainer;
    const element = node.nodeType === Node.ELEMENT_NODE ? (node as Element) : node.parentElement;
    const pageElement = element?.closest('[data-office-page]');
    const number = pageElement?.getAttribute('data-office-page');
    const parts: string[] = [];
    if (number) parts.push('第 ' + number + ' 页');
    parts.push('文件：' + file.name);
    if (contentVersion) parts.push('版本：' + contentVersion);
    return parts.join(' · ');
  };

  if (error) {
    return (
      <Notice icon={FileX} tone="fail" title="没转成" kind="office-not-converted">
        {error}
        <div className="mt-3 flex justify-center gap-2">
          <OutlineButton kind="office-reload" onClick={onReload}>
            重新加载
          </OutlineButton>
          <OutlineButton onClick={() => void downloadOriginal(file, onClose)}>打开原件</OutlineButton>
        </div>
      </Notice>
    );
  }

  return (
    <SelectionQuote source={{ kind: 'office', id: file.id, title: file.name }} actions={QUOTE_ACTIONS} cite={cite} onQuote={onQuote}>
      <div className="flex min-h-0 items-stretch gap-3" data-kind="office-pages" data-loading={loading ? 'true' : 'false'}>
        {thumbs && total > 1 && !loading ? (
          <div className="flex w-[108px] shrink-0 flex-col items-center gap-2 overflow-y-auto border-r border-line pr-1" data-kind="office-thumbs">
            {pages.map((item, index) => (
              <Thumb
                key={index}
                page={item}
                number={index + 1}
                active={page === index + 1}
                onSelect={turn}
              />
            ))}
          </div>
        ) : null}

        <div className="flex min-w-0 flex-1 flex-col overflow-hidden rounded-card border border-line">
          <div className="flex flex-wrap items-center gap-1 border-b border-line bg-pane px-1.5 py-1" data-kind="office-toolbar">
            <BarButton onClick={() => turn(page - 1)} disabled={loading || page <= 1} title="上一页">
              <ChevronLeft className="size-3.5" />
            </BarButton>
            <span className="text-2 text-ink-2" data-kind="office-page">
              {loading ? '–' : page} / {loading ? '–' : total}
            </span>
            <BarButton onClick={() => turn(page + 1)} disabled={loading || page >= total} title="下一页">
              <ChevronRight className="size-3.5" />
            </BarButton>
            <span className="mx-1 h-4 w-px bg-line" />
            <BarButton onClick={() => stepTo(-1)} disabled={loading || zoom <= ZOOM_STEPS[0] + 0.001} title="缩小">
              <Minus className="size-3.5" />
            </BarButton>
            <span className="w-11 text-center text-2 text-ink-2" data-kind="office-zoom">
              {Math.round(zoom * 100)}%
            </span>
            <BarButton onClick={() => stepTo(1)} disabled={loading || zoom >= ZOOM_STEPS[ZOOM_STEPS.length - 1] - 0.001} title="放大">
              <Plus className="size-3.5" />
            </BarButton>
            <BarButton onClick={() => setZoomMode('width')} active={zoomMode === 'width'} disabled={loading}>
              适应宽度
            </BarButton>
            <BarButton onClick={() => setZoomMode('page')} active={zoomMode === 'page'} disabled={loading}>
              整页
            </BarButton>
            <BarButton onClick={() => setThumbs((value) => !value)} active={thumbs} disabled={loading || total <= 1} kind="office-thumbnails" title="缩略图">
              <Images className="size-3.5" />
              缩略图
            </BarButton>
            <span className="ml-auto" />
            {loading ? null : <MissingFonts fonts={missingFonts} />}
            <BarButton onClick={onReload} disabled={loading} title="重新加载" kind="office-reload">
              <RotateCw className="size-3.5" />
            </BarButton>
            <BarButton onClick={() => void downloadOriginal(file, onClose)} title="用系统默认程序打开原件" kind="office-open-original">
              <ExternalLink className="size-3.5" />
              打开原件
            </BarButton>
          </div>

          <div
            ref={stripRef}
            onScroll={onScroll}
            className={cn(
              'flex flex-col items-center gap-4 overflow-auto bg-pane/70 px-5 py-5',
              tall ? 'h-[calc(100vh-320px)] min-h-[360px]' : 'h-[min(560px,62vh)]',
            )}
            data-kind="office-strip"
          >
            {loading ? (
              <div className="grid h-full w-full place-items-center text-2 text-ink-3" data-kind="office-loading">
                <span className="flex items-center gap-2">
                  <RotateCw className="size-3.5 animate-spin" />
                  文档渲染中...
                </span>
              </div>
            ) : (
              pages.map((item, index) => (
                <PdfPage
                  key={index}
                  page={item}
                  number={index + 1}
                  zoom={zoom}
                  root={stripRef}
                  width={dims[index]?.width ?? first.width}
                  height={dims[index]?.height ?? first.height}
                  register={register}
                />
              ))
            )}
          </div>
        </div>
      </div>
    </SelectionQuote>
  );
}

/* ───────── 七态主件 ───────── */

export function OfficePreview({
  file,
  tall,
  onClose,
}: {
  file: OfficeFileRef;
  tall?: boolean;
  onClose: () => void;
}) {
  const format = officeKindOf(file.name, file.mime);
  const Icon = format ? OFFICE_ICON[format] : FileText;
  const enabled = useOfficePluginStore((state) => state.enabled);
  const loaded = useOfficePluginStore((state) => state.loaded);
  const [status, setStatus] = useState<OfficePreviewResponse | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [reloadToken, setReloadToken] = useState(0);
  const [readText, setReadText] = useState<string | null>(null);
  const [packBytes, setPackBytes] = useState<number | null>(null);
  const lastPackState = useRef('');

  useEffect(() => {
    ensureOfficePluginLoaded();
  }, []);

  // 插件开/关、包装卸都重读：office_preview 一次把七态判完。
  useEffect(() => {
    if (!loaded) return;
    if (!enabled) {
      setStatus(null);
      setLoading(false);
      setError(null);
      return;
    }
    let live = true;
    setLoading(true);
    setError(null);
    const request = isAttachment(file)
      ? { attachmentId: file.id }
      : { path: file.id, taskId: file.taskId };
    void officePreview(request)
      .then((response) => {
        if (!live) return;
        setStatus(response);
        setLoading(false);
      })
      .catch((reason: unknown) => {
        if (!live) return;
        setLoading(false);
        setError(reason instanceof Error ? reason.message : '读不了这个文件');
      });
    return () => {
      live = false;
    };
  }, [enabled, loaded, file.id, reloadToken]);

  // 包状态推送：下载中的每一帧不重读，等 state 真的变了再重读（装好/卸载当场变）。
  const onPackStatus = useCallback((next: { id: string; state: string }) => {
    if (next.id !== PACK_ID) return;
    if (next.state === lastPackState.current) return;
    lastPackState.current = next.state;
    setReloadToken((value) => value + 1);
  }, []);
  usePackageStatusChanged(onPackStatus);

  // 没装包时列 office_read 读到的文字（docx/pptx；xlsx 不列）。
  useEffect(() => {
    if (status?.state !== 'no-package' || format === 'xlsx' || !format) {
      setReadText(null);
      return;
    }
    let live = true;
    const request = isAttachment(file) ? { attachmentId: file.id } : { path: file.id };
    void fileReadBytes(request)
      .then((response) => {
        if (live) setReadText(response.text ?? null);
      })
      .catch(() => {
        if (live) setReadText(null);
      });
    return () => {
      live = false;
    };
  }, [status?.state, file, format]);

  // 没装包时拿安装清单里的下载大小，文案照原型写「下载约 …」。
  useEffect(() => {
    if (status?.state !== 'no-package') return;
    let live = true;
    void packageStatus()
      .then((response) => {
        if (!live) return;
        const pack = response.packages.find((item) => item.id === PACK_ID);
        setPackBytes(pack?.totalBytes ?? null);
      })
      .catch(() => {
        if (live) setPackBytes(null);
      });
    return () => {
      live = false;
    };
  }, [status?.state]);

  const size = status?.size || file.bytes;
  const description = [format ? OFFICE_NAME[format] : '文件', size ? officeSizeLabel(size) : '', '只读']
    .filter((part) => part.length > 0)
    .join(' · ');

  const closeButton = (
    <button
      type="button"
      aria-label="关闭预览"
      onClick={onClose}
      className="grid size-6 shrink-0 place-items-center rounded-btn text-ink-3 hover:bg-hover hover:text-ink"
    >
      <X className="size-4" />
    </button>
  );

  const onQuote = useCallback(
    (text: string, source: { kind: string; id: string; title: string }) => {
      window.dispatchEvent(new CustomEvent('aios:quote', { detail: { text, source } }));
      toast('已放进输入框');
      onClose();
    },
    [onClose],
  );

  let body: React.ReactNode;
  if (!loaded) {
    body = <div className="px-4 py-10 text-center text-2 text-ink-3">正在读插件设置…</div>;
  } else if (!enabled) {
    body = <OfficeOff />;
  } else if (loading) {
    body = (
      <div className="grid min-h-[260px] place-items-center text-2 text-ink-3" data-kind="office-loading">
        <span className="flex items-center gap-2">
          <RotateCw className="size-3.5 animate-spin" />
          文档渲染中...
        </span>
      </div>
    );
  } else if (error) {
    body = (
      <Notice icon={FileX} tone="fail" title="读不了这个文件" kind="office-error">
        {error}
        <div className="mt-3 flex justify-center gap-2">
          <OutlineButton kind="office-reload" onClick={() => setReloadToken((value) => value + 1)}>
            重新加载
          </OutlineButton>
        </div>
      </Notice>
    );
  } else if (!status) {
    body = <div className="px-4 py-10 text-center text-2 text-ink-3">没读到预览状态。</div>;
  } else if (status.state === 'unsupported-format') {
    body = (
      <Notice icon={FileX} title="这种格式不预览" kind="office-format">
        Office 预览只认 .xlsx、.docx、.pptx。旧版 .xls、.doc、.ppt 先用原来的软件另存一份新格式。
      </Notice>
    );
  } else if (status.state === 'password') {
    body = (
      <Notice icon={Lock} tone="fail" title="文件有密码，打不开" kind="office-encrypted">
        这份文件加了密码，预览和 Kind 都读不了。用原来的软件打开、去掉密码另存一份，再拖进来。
        <div className="mt-3 flex justify-center">
          <OutlineButton onClick={() => void downloadOriginal(file, onClose)}>打开原件</OutlineButton>
        </div>
      </Notice>
    );
  } else if (status.state === 'unopenable') {
    body = (
      <Notice icon={FileX} tone="fail" title="打不开这个文件" kind="office-broken">
        不是完整的 Office 文件：可能已损坏、没下载完，或者和扩展名不符。用原来的软件打开看看，或者重新要一份。
        <div className="mt-3 flex justify-center">
          <OutlineButton onClick={() => void downloadOriginal(file, onClose)}>打开原件</OutlineButton>
        </div>
      </Notice>
    );
  } else if (status.state === 'no-package') {
    body = format ? (
      <NoPack file={file} format={format} readText={readText} packBytes={packBytes} onClose={onClose} />
    ) : (
      <Notice icon={FileX} title="这种格式不预览" kind="office-format">
        Office 预览只认 .xlsx、.docx、.pptx。
      </Notice>
    );
  } else if (status.state === 'ready' && status.pdfPath) {
    body = (
      <PdfPages
        file={file}
        pdfPath={status.pdfPath}
        missingFonts={status.missingFonts ?? []}
        contentVersion={status.contentVersion}
        reloadToken={reloadToken}
        onReload={() => setReloadToken((value) => value + 1)}
        onClose={onClose}
        onQuote={onQuote}
        tall={tall}
      />
    );
  } else {
    body = (
      <Notice icon={FileX} tone="fail" title="没转成" kind="office-not-converted">
        {status.reason ?? '转换没成功'}
        <div className="mt-3 flex justify-center gap-2">
          <OutlineButton kind="office-reload" onClick={() => setReloadToken((value) => value + 1)}>
            重新加载
          </OutlineButton>
          <OutlineButton onClick={() => void downloadOriginal(file, onClose)}>打开原件</OutlineButton>
        </div>
      </Notice>
    );
  }

  return (
    <div className="flex min-h-0 flex-col gap-3" data-kind="office-preview-body">
      <div className="flex items-center gap-2.5 pr-8">
        <span
          className="grid size-8 shrink-0 place-items-center rounded-info text-white"
          style={{ backgroundColor: format ? OFFICE_COLOR[format] : 'var(--ink-3)' }}
        >
          <Icon className="size-4" />
        </span>
        <div className="min-w-0 flex-1">
          <div className="truncate text-4 font-medium text-ink" data-kind="office-file-name">{file.name}</div>
          <div className="text-1 text-ink-3">{description}</div>
        </div>
        {closeButton}
      </div>
      <div className="min-h-0 overflow-y-auto">{body}</div>
    </div>
  );
}
