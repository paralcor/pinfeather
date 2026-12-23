import { useEffect, useState } from "react";
import { usesQuickCollectionShortcut, type HotkeySettingsControl } from "./lib/hotkey-settings";

const storageKey = "pinfeather.panel-actions.v1";
type Choices = { click: boolean; hover: boolean };
const defaults: Choices = { click: false, hover: false };

function readChoices(): Choices {
  try {
    const stored = JSON.parse(localStorage.getItem(storageKey) ?? "null");
    return { click: stored?.click === true, hover: stored?.hover === true };
  } catch {
    return defaults;
  }
}

// This profile never stores a target, clip, collection name or paste permission.
export function usePanelActions(enabled: boolean) {
  const [choices, setChoices] = useState(() => enabled ? readChoices() : defaults);
  const [unsaved, setUnsaved] = useState(false);
  function update(change: Partial<Choices>) {
    if (!enabled) return;
    const next = { ...choices, ...change };
    setChoices(next);
    try {
      localStorage.setItem(storageKey, JSON.stringify(next));
      setUnsaved(false);
    } catch { setUnsaved(true); }
  }
  return { choices, update, unsaved };
}

export function useQuickCollectionShortcutConflict(control: HotkeySettingsControl, enabled: boolean) {
  const [conflict, setConflict] = useState(false);
  useEffect(() => {
    setConflict(false);
    if (!enabled || !control.available) return;
    let active = true;
    let latest = 0;
    let off: (() => void) | undefined;
    async function read() {
      const sequence = ++latest;
      try {
        const result = await control.snapshot();
        if (active && sequence === latest) {
          setConflict(usesQuickCollectionShortcut(result.configured) || usesQuickCollectionShortcut(result.active));
        }
      } catch { /* Keep the last confirmed state. The explicit button remains available. */ }
    }
    void (async () => {
      try {
        off = await control.subscribe(() => { if (active) void read(); });
        if (!active) { off(); return; }
      } catch { /* Read once when subscriptions are unavailable. */ }
      if (active) await read();
    })();
    return () => { active = false; off?.(); };
  }, [control, enabled]);
  return conflict;
}

export function PanelActions({ choices, update, unsaved, eligible, appendAvailable, appendShortcutConflict }:
  ReturnType<typeof usePanelActions> & { eligible: boolean; appendAvailable: boolean; appendShortcutConflict: boolean }) {
  return <details className="panel-actions">
    <summary>面板操作{choices.click ? eligible ? " · 单击回贴" : " · 单击仅预览" : ""}</summary>
    <div className="toolbar">
      <label><input type="checkbox" checked={choices.click} onChange={e => update({ click: e.target.checked })} /> 单击回贴</label>
      <label><input type="checkbox" checked={choices.hover} onChange={e => update({ hover: e.target.checked })} /> 悬停预览</label>
    </div>
    <p>单击条目正文可回贴纯文本。目标不可用或点击「查看正文」时只预览。悬停不会写入。</p>
    <p>Ctrl+1–9 快用前九条。浏览列表时，Enter 或 Shift+Enter 复用纯文本，目标不可用时只复制。Ctrl+D 切换收藏，单列按 Tab 查看预览。</p>
    {appendAvailable && <p>选中条目后可点击「加入快捷集合」。{!appendShortcutConflict && "在列表中也可按 Ctrl+Shift+S。"}优先加入非空原文，没有可用正文时尝试加入 PNG 图片。</p>}
    {unsaved && <p role="status">设置仅在当前窗口生效。</p>}
  </details>;
}
