import { useEffect, useLayoutEffect, useState } from "react";

const storageKey = "pinfeather.appearance.v1";
export interface Appearance {
  theme: "system" | "light" | "dark";
  accent: "brand" | "neutral";
  density: "compact" | "standard";
  panel: "single" | "split";
  history: "rows" | "cards";
}
const defaults: Appearance = {
  theme: "system", accent: "brand", density: "compact", panel: "single", history: "rows",
};

// Only the five display choices belong in the shared WebView profile.
function readAppearance(): Appearance {
  try {
    const raw = JSON.parse(localStorage.getItem(storageKey) ?? "null");
    return {
      theme: raw?.theme === "light" || raw?.theme === "dark" ? raw.theme : defaults.theme,
      accent: raw?.accent === "neutral" ? "neutral" : defaults.accent,
      density: raw?.density === "standard" ? "standard" : defaults.density,
      panel: raw?.panel === "split" ? "split" : defaults.panel,
      history: raw?.history === "cards" ? "cards" : defaults.history,
    };
  } catch {
    return defaults;
  }
}

export function useAppearance(enabled: boolean) {
  const [appearance, setAppearance] = useState(() => enabled ? readAppearance() : defaults);
  const [unsaved, setUnsaved] = useState(false);
  useEffect(() => {
    if (!enabled) return;
    const sync = (event: StorageEvent) => {
      if (event.key !== storageKey && event.key !== null) return;
      setAppearance(readAppearance());
      setUnsaved(false);
    };
    window.addEventListener("storage", sync);
    return () => window.removeEventListener("storage", sync);
  }, [enabled]);
  useLayoutEffect(() => {
    const root = document.documentElement;
    const system = window.matchMedia?.("(prefers-color-scheme: dark)");
    const applyTheme = () => {
      root.dataset.theme = appearance.theme === "system" ? (system?.matches ? "dark" : "light") : appearance.theme;
    };
    applyTheme();
    root.dataset.accent = appearance.accent;
    root.dataset.density = appearance.density;
    system?.addEventListener("change", applyTheme);
    return () => {
      system?.removeEventListener("change", applyTheme);
      delete root.dataset.theme;
      delete root.dataset.accent;
      delete root.dataset.density;
    };
  }, [appearance]);
  function update(change: Partial<Appearance>) {
    const next = { ...appearance, ...change };
    setAppearance(next);
    if (!enabled) return;
    try {
      localStorage.setItem(storageKey, JSON.stringify(next));
      setUnsaved(false);
    } catch {
      setUnsaved(true);
    }
  }
  return { appearance, update, unsaved };
}

export function AppearanceSettings({ appearance, update }: ReturnType<typeof useAppearance>) {
  return <details className="appearance">
    <summary>外观</summary>
    <div className="appearance-options">
      <label>界面主题
        <select value={appearance.theme} onChange={event => update({ theme: event.target.value as Appearance["theme"] })}>
          <option value="system">跟随系统</option><option value="light">浅色</option><option value="dark">深色</option>
        </select>
      </label>
      <label>强调色
        <select value={appearance.accent} onChange={event => update({ accent: event.target.value as Appearance["accent"] })}>
          <option value="brand">晨曦粉</option><option value="neutral">中性</option>
        </select>
      </label>
      <label>密度
        <select value={appearance.density} onChange={event => update({ density: event.target.value as Appearance["density"] })}>
          <option value="compact">紧凑</option><option value="standard">标准</option>
        </select>
      </label>
      <label>面板布局
        <select value={appearance.panel} onChange={event => update({ panel: event.target.value as Appearance["panel"] })}>
          <option value="single">单列</option><option value="split">右侧预览</option>
        </select>
      </label>
    </div>
  </details>;
}
