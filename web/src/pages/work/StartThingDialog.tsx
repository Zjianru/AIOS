/**
 * 「交给 Kind 一件事」：一个输入框 + 「发给 Kind」，和对话里说话同一条发送路径。
 *
 * Kind 自己判断直接派出去还是先给任务图，页面不让人选档（D15、D180）。
 * 发送失败（没连上/被拒）时把字留在框里，不丢；成功后去 Kind 对话看结果。
 */

import { useCallback, useState } from 'react';
import { toast } from 'sonner';
import { Dialog, DialogContent, DialogDescription, DialogTitle } from '@/components/ui/dialog';
import { sendMessage } from '@/data/service';
import { go } from '@/app/navigate';
import { cn } from '@/lib/utils';

export function StartThingDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  const [text, setText] = useState('');
  const [sending, setSending] = useState(false);

  const send = useCallback(async () => {
    const content = text.trim();
    if (!content || sending) return;
    setSending(true);
    try {
      await sendMessage(content, crypto.randomUUID());
    } catch {
      // 没连上/被拒：字留在框里，用户可以改完再发。
      toast('没发出去', { description: 'Kind 现在连不上；字还在这，等连上再发一次。' });
      setSending(false);
      return;
    }
    setText('');
    setSending(false);
    onOpenChange(false);
    go('kind');
  }, [onOpenChange, sending, text]);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-[560px]">
        <DialogTitle className="text-4 font-medium text-ink">交给 Kind 一件事</DialogTitle>
        <DialogDescription className="text-2 text-ink-3">
          说清楚要什么结果就行；Kind 自己判断直接派出还是先给你任务图。
        </DialogDescription>

        <textarea
          value={text}
          onChange={(event) => setText(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && (event.metaKey || event.ctrlKey)) {
              event.preventDefault();
              void send();
            }
          }}
          rows={3}
          placeholder="例如：把这周的会议纪要整理成一页"
          className="mt-3 w-full resize-none rounded-btn border border-line-2 bg-pane px-2.5 py-2 text-3 text-ink outline-none placeholder:text-ink-3 focus:border-ink-3"
        />

        <div className="mt-3 flex justify-end gap-2">
          <button
            type="button"
            onClick={() => onOpenChange(false)}
            className="rounded-btn border border-line-2 px-3 py-1.5 text-2 text-ink-2 transition-colors hover:bg-hover"
          >
            取消
          </button>
          <button
            type="button"
            disabled={!text.trim() || sending}
            onClick={() => void send()}
            className={cn(
              'rounded-btn px-3 py-1.5 text-2 transition-opacity',
              text.trim() && !sending ? 'bg-ink text-content hover:opacity-90' : 'cursor-not-allowed bg-hover text-ink-3',
            )}
          >
            发给 Kind
          </button>
        </div>
      </DialogContent>
    </Dialog>
  );
}
