import { useState } from "react";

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

export function PanelActions({ choices, update, unsaved, eligible }: ReturnType<typeof usePanelActions> & { eligible: boolean }) {
  return <details className="panel-actions">
    <summary>面板操作{choices.click ? eligible ? " · 单击回贴" : " · 单击仅预览" : ""}</summary>
    <div className="toolbar">
      <label><input type="checkbox" checked={choices.click} onChange={e => update({ click: e.target.checked })} /> 单击回贴</label>
      <label><input type="checkbox" checked={choices.hover} onChange={e => update({ hover: e.target.checked })} /> 悬停预览</label>
    </div>
    <p>单击条目正文可回贴纯文本。目标不可用或点击「查看正文」时只预览。悬停不会写入。</p>
    <p>Ctrl+1–9 快用前九条。浏览列表时，Enter 或 Shift+Enter 复用纯文本，目标不可用时只复制。Ctrl+D 切换收藏，Ctrl+Shift+S 加入当前集合，单列按 Tab 查看预览。</p>
    {unsaved && <p role="status">设置仅在当前窗口生效。</p>}
  </details>;
}
