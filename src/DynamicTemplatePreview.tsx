import { useLayoutEffect, useRef, useState } from "react";
import { discardDynamic, libraryError, previewDynamic, type Item, type Preview, type Output } from "./lib/library";

import { MaterialPreview } from "./MaterialPreview";

interface Props {
  items: Item[];
  output: Output & { template_id: string };
  clipboard: boolean;
  disabled: boolean;
  canPreview: boolean;
  copyBusy: boolean;
  clearFeedback(): void;
  finish(op: "copy" | "export", ticket: string): void;
}

type Attempt = { timer: number; deadline: number; ticket?: string };
type Display = { pending: true } | Preview | { error: string } | null;
const expired = "预览已过期，请重新预览。";

export function DynamicTemplatePreview({ output, items, clipboard, disabled, canPreview, copyBusy, clearFeedback, finish }: Props) {
  const mixed = items.some(i => i.png);
  const active = useRef<Attempt | null>(null);
  const [display, setDisplay] = useState<Display>(null);

  function retire(discard = true) {
    const attempt = active.current;
    active.current = null;
    if (!attempt) return;
    window.clearTimeout(attempt.timer);
    if (discard && attempt.ticket) discardDynamic(attempt.ticket);
  }
  function clear(error?: string) {
    retire();
    setDisplay(error ? { error } : null);
  }

  useLayoutEffect(() => {
    setDisplay(null);
    const hide = () => { if (document.hidden) clear(); };
    const leave = () => clear();
    document.addEventListener("visibilitychange", hide);
    window.addEventListener("pagehide", leave);
    return () => {
      document.removeEventListener("visibilitychange", hide);
      window.removeEventListener("pagehide", leave);
      retire();
    };
  }, [output.collection_id, output.template_id, output.revision, output.params, disabled]);

  async function preview() {
    if (disabled || !canPreview || active.current || document.hidden) return;
    clearFeedback();
    setDisplay({ pending: true });
    // Start the local deadline before sending. A late reply cannot renew the host's lease.
    const attempt: Attempt = {
      deadline: Date.now() + 120_000,
      timer: window.setTimeout(() => { if (active.current === attempt) clear(expired); }, 120_000),
    };
    active.current = attempt;
    try {
      const result = await previewDynamic(output, clipboard, items);
      if (active.current !== attempt) {
        discardDynamic(result.ticket);
        return;
      }
      attempt.ticket = result.ticket;
      if (document.hidden) clear();
      else if (Date.now() >= attempt.deadline) clear(expired);
      else setDisplay({ text: result.text, images: result.images });
    } catch (error) {
      if (active.current === attempt) clear(libraryError(error));
    }
  }

  function consume(op: "copy" | "export") {
    const attempt = active.current;
    if (disabled || !attempt?.ticket || (op === "copy" && copyBusy)) return;
    if (document.hidden || Date.now() >= attempt.deadline) {
      clear(expired);
      return;
    }
    // Release the text and remove the single-use capability before dispatch.
    retire(false);
    setDisplay(null);
    finish(op, attempt.ticket);
  }

  const hasAttempt = display && !("error" in display);
  return <>
    <p className={clipboard ? "library-warning" : "library-hint"}>
      {clipboard && "点击后仅读取一次允许访问的当前剪贴板文字。请先确认其中没有敏感内容。"}
      动态值按本次预览固定，120 秒内可复制或导出一次。切换视图或隐藏窗口会清除预览。
    </p>
    <div className="library-actions">
      <h3 className="library-grow">{mixed ? "图文" : "Markdown"}</h3>
      <button className="library-primary" disabled={!canPreview || !!hasAttempt} onClick={preview}>
        {clipboard ? "读取当前剪贴板并预览" : "预览结果"}
      </button>
      {hasAttempt && <button onClick={() => clear()}>放弃预览</button>}
    </div>
    {display && "pending" in display && <p role="status">正在生成本地预览…</p>}
    {display && "error" in display && <p className="error" role="alert">{display.error}</p>}
    {display && "text" in display && <>
      <MaterialPreview revision={output.revision} preview={display} />
      <div className="library-actions">
        <button className="library-primary" disabled={copyBusy} onClick={() => consume("copy")}>{mixed ? "复制图文" : "复制结果"}</button>
        <button onClick={() => consume("export")}>{mixed ? "导出 HTML" : "导出 Markdown"}</button>
      </div>
    </>}
  </>;
}
