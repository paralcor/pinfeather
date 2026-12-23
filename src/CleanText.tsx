import { useLayoutEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import "./styles/clean-text.css";

type Props = { id: string; disabled: boolean; revision: string };
type Attempt = { op: "preview" | "ready" | "copy"; deadline: number; timer?: number };
type Phase = "idle" | "preview" | "copy" | "failed" | "copied" | "uncertain" | "expired" | "previewTimeout" | "copyTimeout";
const previewLifetime = 120_000;
const choices = [
  ["html_to_text", "HTML 源码转文字"],
  ["trim", "去除首尾空白"],
  ["collapse_blank_lines", "合并连续空行"],
  ["tabs_to_spaces", "制表符转 4 个空格"],
  ["strip_tracking", "移除链接跟踪参数"],
] as const;

export function CleanText({ id, disabled, revision }: Props) {
  // A different selection, revision or availability gets a fresh dialog.
  return <Entry key={JSON.stringify([id, revision, disabled])} id={id} disabled={disabled} />;
}

function Entry({ id, disabled }: Pick<Props, "id" | "disabled">) {
  const [open, setOpen] = useState(false);
  return <>
    <button type="button" disabled={disabled} aria-haspopup="dialog" onClick={() => setOpen(true)}>清洗文本</button>
    {open && <CleanDialog id={id} close={() => setOpen(false)} />}
  </>;
}

function CleanDialog({ id, close }: { id: string; close(): void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  const active = useRef<Attempt | null>(null);
  const [selected, setSelected] = useState<string[]>([]);
  const [result, setResult] = useState("");
  const [phase, setPhase] = useState<Phase>("idle");
  const rules = selected.length ? choices.map(([name]) => name).filter(name => selected.includes(name)) : ["plain_text"];
  const uncertain = phase === "uncertain" || phase === "copyTimeout";
  const locked = phase === "preview" || phase === "copy" || uncertain;
  const canCopy = !!result && phase === "idle";

  useLayoutEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => { retire(); element.close(); };
  }, []);

  function retire() {
    if (active.current) window.clearTimeout(active.current.timer);
    active.current = null;
  }

  function expire() {
    const pending = active.current?.op === "preview";
    retire();
    setResult("");
    setPhase(pending ? "previewTimeout" : "expired");
  }

  function toggle(rule: string) {
    if (locked) return;
    retire();
    setSelected(selected.includes(rule) ? selected.filter(name => name !== rule) : [...selected, rule]);
    setResult("");
    setPhase("idle");
  }

  async function run(op: "preview" | "copy") {
    const current = active.current;
    if (locked || (current && current.op !== "ready")) return;
    if (op === "copy") {
      if (!canCopy || !current) return;
      // Timers can be throttled while the main window is hidden.
      if (Date.now() >= current.deadline) return expire();
    }
    // Consume the preview before sending a copy. A later expiry cannot prove
    // that an in-flight write failed, and the host consumes its key only once.
    retire();
    const attempt: Attempt = { op, deadline: Date.now() + previewLifetime };
    active.current = attempt;
    setPhase(op);
    if (op === "preview") {
      setResult("");
      attempt.timer = window.setTimeout(() => {
        if (active.current === attempt) expire();
      }, previewLifetime);
    }
    try {
      const text = await invoke<unknown>("clean_text_v1", { request: { op, clip_id: id, rules } });
      if (active.current !== attempt) return;
      if (op === "preview" && Date.now() >= attempt.deadline) return expire();
      // UTF-16 units, plus the clipboard NUL. Render only a well-formed string.
      if (typeof text !== "string" || text.length >= 1024 * 1024 || /[\0\uD800-\uDFFF]/u.test(text)
        || !/\P{White_Space}/u.test(text) || (op === "copy" && text !== result)) {
        throw new Error("invalid cleaning response");
      }
      if (op === "preview") {
        attempt.op = "ready";
        setResult(text);
        setPhase("idle");
      } else {
        retire();
        setResult("");
        setPhase("copied");
      }
    } catch (error) {
      if (active.current !== attempt) return;
      retire();
      setResult("");
      const code = typeof error === "object" && error && "code" in error ? error.code : null;
      if (op === "preview") setPhase(code === "timeout" ? "previewTimeout" : "failed");
      else if (code === "target_changed") setPhase("expired");
      else setPhase(code === "timeout" ? "copyTimeout" : "uncertain");
    }
  }

  function dismiss() {
    if (active.current?.op !== "copy") close();
  }

  return <dialog ref={dialog} className="clean-text" aria-label="清洗文本"
    onCancel={event => { event.preventDefault(); dismiss(); }}>
    <div className="clean-body">
      <h2>清洗文本</h2>
      <p>按下列顺序处理整条正文，历史原文保持不变。</p>
      <fieldset disabled={locked}>
        <legend>清洗规则</legend>
        <div className="clean-options">
          {choices.map(([name, label]) => <label key={name}>
            <input type="checkbox" checked={selected.includes(name)} onChange={() => toggle(name)} />
            {label}
          </label>)}
        </div>
      </fieldset>
      {!selected.length && <p>未选规则，按原样复制纯文本。</p>}
      {selected.includes("html_to_text") && <p>仅处理正文中的 HTML 源码，排版和隐藏内容可能与网页不同。</p>}
      {selected.includes("strip_tracking") && <p className="clean-warning">
        移除 HTTP 和 HTTPS 链接中的 utm_*、spm、from。会跳过可识别的签名链接，其他链接仍可能失效，请核对结果。
      </p>}
      {result && <pre aria-label="清洗结果" tabIndex={0} className="preview-body">{result}</pre>}
      {phase === "failed" && <p role="alert" className="error">无法生成预览。请确认条目仍在，清洗后正文非空且未超限。</p>}
      {phase === "expired" && <p role="alert" className="error">预览已过期或内容已变化，请重新预览。</p>}
      {phase === "previewTimeout" && <p role="alert" className="error">预览超时，请重新预览。</p>}
      {uncertain && <p role="alert" className="error">
        {phase === "copyTimeout" ? "复制超时，" : ""}无法确认是否复制成功，请先检查剪贴板。
      </p>}
      <div role="status">
        {phase === "preview" ? "正在生成预览…" : phase === "copy" ? "正在复制…" : phase === "copied"
          ? "已复制清洗结果。" : canCopy ? "预览两分钟内有效，核对后可复制一次。" : ""}
      </div>
    </div>
    <div className="clean-actions">
      <button type="button" disabled={phase === "copy"} onClick={dismiss}>
        {phase === "copied" || uncertain ? "关闭" : "取消"}
      </button>
      <button type="button" disabled={locked} onClick={() => void run("preview")}>预览结果</button>
      <button type="button" className="clean-copy" disabled={!canCopy} onClick={() => void run("copy")}>复制结果</button>
    </div>
  </dialog>;
}
