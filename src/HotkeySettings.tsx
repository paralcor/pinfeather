import { useCallback, useEffect, useRef, useState } from "react";
import {
  formatHotkey, hotkeyLetters, hotkeyModifiers, parseHotkeyBinding, sameHotkey, usesQuickCollectionShortcut,
  type HotkeyBinding, type HotkeySettingsControl, type HotkeySettingsSnapshot,
} from "./lib/hotkey-settings";

const readFailure = "无法读取快捷键状态。";
const subscribeFailure = "无法订阅快捷键状态，可重新读取。";

export function HotkeySettings({ control, closing }: { control: HotkeySettingsControl; closing: boolean }) {
  const [snapshot, setSnapshot] = useState<HotkeySettingsSnapshot | null>(null);
  const [draft, setDraft] = useState<HotkeyBinding | null>(null);
  const [pending, setPending] = useState(false);
  const [saved, setSaved] = useState<HotkeyBinding | null>(null);
  const [error, setError] = useState<string | null>(null);
  const connection = useRef(0);
  const writing = useRef(false);
  const latest = useRef<HotkeySettingsSnapshot | null>(null);

  const accept = useCallback((next: HotkeySettingsSnapshot, token: number) => {
    if (connection.current !== token || latest.current && BigInt(latest.current.revision) >= BigInt(next.revision)) return;
    latest.current = next;
    setSnapshot(next);
  }, []);

  const read = useCallback(async (token: number) => {
    try {
      accept(await control.snapshot(), token);
      if (connection.current === token) setError(current => current === readFailure ? null : current);
    } catch {
      if (connection.current === token) setError(current => current ?? readFailure);
    }
  }, [control, accept]);

  useEffect(() => {
    const token = ++connection.current;
    let off: (() => void) | undefined;
    latest.current = null;
    writing.current = false;
    setSnapshot(null);
    setDraft(null);
    setPending(false);
    setError(null);
    setSaved(null);
    void (async () => {
      try {
        off = await control.subscribe(revision => {
          if (connection.current === token && (!latest.current || BigInt(revision) > BigInt(latest.current.revision))) void read(token);
        });
        if (connection.current !== token) { off(); return; }
      } catch {
        if (connection.current === token) setError(subscribeFailure);
      }
      if (connection.current === token) await read(token);
    })();
    return () => { connection.current++; off?.(); };
  }, [control, read]);

  const selection = draft ?? snapshot?.configured;
  const disabled = closing || pending || !snapshot?.configured || snapshot.blocked || snapshot.saving;
  function select(binding: unknown) {
    const value = parseHotkeyBinding(binding);
    if (!value) return;
    setDraft(value);
    setSaved(null);
    setError(null);
  }

  async function apply() {
    if (disabled || !selection || writing.current) return;
    const token = connection.current;
    writing.current = true;
    setPending(true);
    setSaved(null);
    setError(null);
    try {
      accept(await control.apply(selection), token);
      if (connection.current !== token) return;
      if (latest.current && !latest.current.blocked && sameHotkey(latest.current.active, selection)) {
        setDraft(null);
        setSaved(selection);
      } else {
        setError("快捷键状态已变化，请核对当前组合键。");
      }
    } catch (reason) {
      if (connection.current !== token) return;
      const error = reason as { message?: unknown } | null;
      setError(typeof error?.message === "string" ? error.message : "无法确认快捷键已保存，请核对当前状态。");
      await read(token);
    } finally {
      if (connection.current === token) {
        writing.current = false;
        setPending(false);
      }
    }
  }

  return <section className="status-card" aria-labelledby="quick-panel-hotkey-heading" aria-busy={pending || snapshot?.saving}>
    <h2 id="quick-panel-hotkey-heading">快捷面板热键</h2>
    <p role="status">
      {snapshot ? (snapshot.active ? `当前生效：${formatHotkey(snapshot.active)}` : "当前没有生效的热键，可从主窗口打开快捷面板。") : "正在读取快捷键状态…"}
    </p>
    {snapshot?.configured && !sameHotkey(snapshot.active, snapshot.configured) && <p className="notice">
      已配置：{formatHotkey(snapshot.configured)}
    </p>}
    {(usesQuickCollectionShortcut(snapshot?.configured) || usesQuickCollectionShortcut(snapshot?.active)) &&
      <p className="notice">Ctrl+Shift+S 与全局快捷面板热键冲突。要收集历史条目，请在面板点击「加入快捷集合」。</p>}
    <div className="toolbar hotkey-controls">
      <label>修饰键 <select value={selection?.modifiers ?? ""} disabled={disabled}
        onChange={event => select({ ...selection, modifiers: event.target.value })}>
        {!selection && <option value="">—</option>}
        {Object.entries(hotkeyModifiers).map(([key, label]) => <option key={key} value={key}>{label}</option>)}
      </select></label>
      <label>字母键 <select value={selection?.key ?? ""} disabled={disabled}
        onChange={event => select({ ...selection, key: event.target.value })}>
        {!selection && <option value="">—</option>}
        {hotkeyLetters.map(key => <option key={key}>{key}</option>)}
      </select></label>
      <button type="button" disabled={disabled || !selection || sameHotkey(selection, snapshot?.active ?? null)} onClick={() => void apply()}>
        {pending ? "正在保存快捷键…" : "应用快捷键"}
      </button>
    </div>
    {saved && !snapshot?.blocked && sameHotkey(saved, snapshot?.active ?? null) && <p role="status">快捷键已保存。</p>}
    {snapshot?.error && <p className="error" role="alert">{snapshot.error}</p>}
    {error && <p className="error" role="alert">{error}</p>}
    {error && (!snapshot || error === subscribeFailure) && <button type="button" disabled={closing} onClick={() => void read(connection.current)}>重试读取快捷键</button>}
  </section>;
}
