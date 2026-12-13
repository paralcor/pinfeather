// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import App from "./App";
import type { AutoPasteSnapshot } from "./lib/auto-paste";
import type { DesktopBridge } from "./lib/desktop";
import type { HotkeySettingsControl } from "./lib/hotkey-settings";
import type { StatusResult } from "./lib/ipc";

afterEach(() => {
  cleanup();
  localStorage.removeItem("pinfeather.panel-actions.v1");
});

const status: StatusResult = {
  revision: "1", state: "paused",
  services: { listener: "ready", worker: "not_started", storage: "ready", hotkey: "ready", target_observer: "not_started" },
  capture: { user_enabled: false, admission_open: false, policy_epoch: 1 },
  counters: { observed: "3", captured: "3", persisted: "3", ignored: "0", superseded: "0", failed: "0", overloaded: "0", cancelled: "0" },
  queue: { items: 0, bytes: 0 }, history: { items: 3, payload_bytes: 48, favorites: 0, revision: "1" },
  data_dir: "D:\\Synthetic", versions: { app: "0.1.0", schema: 4, worker_protocol: 1 }, last_paste: null,
};
const bound: AutoPasteSnapshot = {
  revision: "1", enabled: true, eligible: true, session_id: "a".repeat(32),
  request_id: null, clip_id: null, operation_id: null, phase: "bound", clipboard: "not_written", input: "not_sent", reason: null,
};
async function fixture(eligible = true, appendToCurrent?: DesktopBridge["appendToCurrent"], hotkeyControl?: HotkeySettingsControl,
  panelFormats?: string[]) {
  const paste = vi.fn(async (request_id: string, clip_id: string): Promise<AutoPasteSnapshot> => ({
    ...bound, revision: "2", eligible: false, request_id, clip_id, operation_id: "b".repeat(32),
    phase: "terminal", clipboard: "written", input: "complete",
  }));
  const listEnter = vi.fn(paste.getMockImplementation()!);
  const copy = vi.fn(async (request_id: string, clip_id: string) => ({ request_id, clip_id, outcome: "copied" as const, reason: null }));
  const favorite = vi.fn(async (request_id: string, clip_id: string, favorited: boolean) => ({ request_id, clip_id, favorited, changed: true, revision: "2" }));
  let notify: (next: AutoPasteSnapshot) => void = () => {};
  let prune: (ids: Set<string>) => void = () => {};
  const bridge: DesktopBridge = {
    available: true, status: async () => status, setEnabled: async () => status, subscribe: async () => () => {},
    onPruned: async callback => { prune = callback; return () => {}; },
    list: async request_id => ({ request_id, normalized_query: "", next_cursor: null,
      summaries: ["7", "5", "3"].map(id => ({
        id, captured_at_ms: 1, favorited: false, kind: id === "3" ? "png" : "text", preview: "摘录" + id,
        format_names: id === "3" ? panelFormats ?? ["PNG"] : ["CF_UNICODETEXT"], omitted_format_count: 0,
        payload_bytes: 16, source_process: null, source_confidence: "unknown",
      })),
    }),
    getText: async (request_id, clip_id) => ({ request_id, clip_id, text: "正文" + clip_id, next_offset: null }),
    copyText: copy, setFavorite: favorite, appendToCurrent,
    autoPaste: { snapshot: async () => ({ ...bound, eligible }), request: paste, requestListEnter: listEnter,
      subscribe: async callback => { notify = callback; return () => {}; } },
  };
  render(<App bridge={bridge} panel={{ hide: vi.fn() }} hotkeyControl={hotkeyControl} />);
  const first = await screen.findByText("摘录7");
  const second = screen.getByText("摘录5");
  const list = screen.getByRole("list", { name: "历史条目" });
  const search = screen.getByLabelText("搜索历史正文");
  return { paste, listEnter, copy, favorite, first, second, list, search, notify, prune };
}

function enable(name: string) {
  const toggle = screen.getByLabelText(name) as HTMLInputElement;
  if (!toggle.checked) fireEvent.click(toggle);
}
const primary = { pointerId: 3, isPrimary: true, button: 0, pointerType: "mouse" };
function click(el: HTMLElement, detail = 1) {
  fireEvent.pointerDown(el, primary);
  fireEvent.pointerUp(el, primary);
  fireEvent.click(el, { detail });
}
function stroke(el: HTMLElement, key: string, code: string, modifiers: Record<string, boolean>) {
  fireEvent.keyDown(el, { key, code, ...modifiers });
  fireEvent.keyUp(el, { key, code, ...modifiers });
}
it("a row previews by default and opt-in clicks paste only the pressed item, outside its buttons", async () => {
  const f = await fixture();
  click(f.first);
  await screen.findByText("正文7");
  expect(f.paste).not.toHaveBeenCalled();
  enable("单击回贴");
  click(screen.getAllByRole("button", { name: "查看正文" })[1]);
  await screen.findByText("正文5");
  expect(f.paste).not.toHaveBeenCalled();
  click(f.first);
  click(f.first, 2);
  await screen.findByText("已发送粘贴指令，请在目标应用确认。");
  expect(f.paste.mock.calls).toEqual([[expect.any(String), "7"]]);
  expect(f.listEnter).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
});
it("ineligible targets and image rows keep a preview without changing the clipboard", async () => {
  const f = await fixture(false);
  enable("单击回贴");
  click(f.second);
  await screen.findByText("正文5");
  click(screen.getByText("摘录3"));
  expect(f.copy).not.toHaveBeenCalled();
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.listEnter).not.toHaveBeenCalled();
});
it("ignores a drag, a lost target, stale clicks, and composition confirmations", async () => {
  const f = await fixture();
  enable("单击回贴");
  fireEvent.pointerDown(f.first, primary);
  fireEvent.pointerUp(f.second, primary);
  fireEvent.click(f.second, { detail: 1 });
  fireEvent.click(f.second, { detail: 1 });
  fireEvent.pointerDown(f.first, primary);
  act(() => f.notify({ ...bound, revision: "2" }));
  fireEvent.pointerUp(f.first, primary);
  fireEvent.click(f.first, { detail: 1 });
  fireEvent.compositionStart(f.search);
  fireEvent.pointerDown(f.first, primary);
  fireEvent.compositionEnd(f.search);
  fireEvent.pointerUp(f.first, primary);
  fireEvent.click(f.first, { detail: 1 });
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.listEnter).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
});

it.each(["metadata", "button gap", "row background"])("a click on %s cannot paste", async area => {
  const f = await fixture();
  enable("单击回贴");
  const row = f.first.closest("li")!;
  const target = area === "metadata" ? row.querySelector<HTMLElement>(".item-meta")! :
    area === "button gap" ? row.querySelector<HTMLElement>(".history-row-actions")! : row;
  click(target);
  await screen.findByText("正文7");
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
});

it("rejects a distant release even if no pointermove event was delivered", async () => {
  const f = await fixture();
  enable("单击回贴");
  fireEvent.pointerDown(f.first, { ...primary, clientX: 10, clientY: 10 });
  fireEvent.pointerUp(f.first, { ...primary, clientX: 50, clientY: 30 });
  fireEvent.click(f.first, { detail: 1, clientX: 50, clientY: 30 });
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
});

it("invalidates a summary click if another row disappears after release", async () => {
  const f = await fixture();
  enable("单击回贴");
  fireEvent.pointerDown(f.first, primary);
  fireEvent.pointerUp(f.first, primary);
  await act(async () => f.prune(new Set(["5"])));
  expect(screen.queryByText("摘录5")).toBeNull();
  expect(screen.getByText("摘录7")).toBe(f.first);
  fireEvent.click(f.first, { detail: 1 });
  expect(f.paste).not.toHaveBeenCalled();
});
it("hover selects without stealing the search field or writing; a held key cannot paste a new selection", async () => {
  const f = await fixture();
  enable("悬停预览");
  f.search.focus();
  fireEvent.pointerMove(f.second, { ...primary, buttons: 0, clientX: 4, clientY: 8 });
  await screen.findByText("正文5");
  expect(document.activeElement).toBe(f.search);
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
  fireEvent.click(screen.getByRole("button", { name: "浏览结果" }));
  fireEvent.keyDown(f.list, { key: "Enter", code: "Enter" });
  fireEvent.pointerMove(f.first, { ...primary, buttons: 0, clientX: 15, clientY: 42 });
  await screen.findByText("正文7");
  fireEvent.keyUp(f.list, { key: "Enter", code: "Enter" });
  expect(f.listEnter).not.toHaveBeenCalled();
});
it("Ctrl+number addresses the current results by index and only on a fresh, unmodified release", async () => {
  const f = await fixture();
  const chord = { ctrlKey: true };
  f.search.focus();
  stroke(f.search, "2", "Digit2", { ...chord, repeat: true });
  stroke(f.search, "2", "Digit2", { ...chord, altKey: true });
  stroke(f.search, "2", "Digit2", { ...chord, isComposing: true });
  fireEvent.compositionEnd(f.search);
  stroke(f.search, "0", "Digit0", chord);
  stroke(f.search, "9", "Digit9", chord);
  expect(f.listEnter).not.toHaveBeenCalled();
  stroke(f.search, "2", "Digit2", chord);
  await screen.findByText("已发送粘贴指令，请在目标应用确认。");
  expect(f.listEnter.mock.calls).toEqual([[expect.any(String), "5"]]);
  expect(f.copy).not.toHaveBeenCalled();
});
it("only appends through a fresh Ctrl+Shift+S and reports a missing destination", async () => {
  const append = vi.fn(async () => null);
  const f = await fixture(true, append);
  fireEvent.click(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("正文7");
  stroke(f.list, "S", "KeyS", { ctrlKey: true, shiftKey: true, repeat: true });
  expect(append).not.toHaveBeenCalled();
  stroke(f.list, "S", "KeyS", { ctrlKey: true, shiftKey: true });
  await screen.findByText("请先在主窗口的集合页指定当前集合。");
  expect(append.mock.calls).toEqual([["7"]]);
  expect(f.copy).not.toHaveBeenCalled();
});

it("assigns a PNG history selection to the quick collection and identifies the image result", async () => {
  const append = vi.fn(async () => ({ name: "项目", material: "png" as const }));
  const f = await fixture(true, append);
  click(screen.getByText("摘录3"));
  stroke(f.list, "S", "KeyS", { ctrlKey: true, shiftKey: true });
  await screen.findByText("图片已加入「项目」。");
  expect(append).toHaveBeenCalledExactlyOnceWith("3");
  expect(f.copy).not.toHaveBeenCalled();
});

it("uses text for a mixed history selection and blocks an HTML-only selection before IPC", async () => {
  const append = vi.fn(async () => ({ name: "项目", material: "text" as const }));
  await fixture(false, append, undefined, ["CF_UNICODETEXT", "PNG"]);
  click(screen.getByText("摘录3"));
  click(screen.getByRole("button", { name: "加入快捷集合" }));
  await screen.findByText("已加入「项目」。");
  expect(append).toHaveBeenCalledExactlyOnceWith("3");
  cleanup();
  append.mockClear();
  const f = await fixture(false, append, undefined, ["HTML Format"]);
  click(screen.getByText("摘录3"));
  expect(screen.getByRole<HTMLButtonElement>("button", { name: "加入快捷集合" }).disabled).toBe(true);
  expect(screen.getByText("此条目没有可加入快捷集合的文字或 PNG 图片。")).toBeTruthy();
  stroke(f.list, "S", "KeyS", { ctrlKey: true, shiftKey: true });
  expect(append).not.toHaveBeenCalled();
});

it("reports a definite capacity failure without hiding it as an unknown append result", async () => {
  const append = vi.fn(async () => { throw { code: "capacity_exceeded" }; });
  const f = await fixture(true, append);
  click(f.first);
  stroke(f.list, "S", "KeyS", { ctrlKey: true, shiftKey: true });
  await screen.findByText("快捷集合已满，或此条目超出大小限制。");
  expect(append).toHaveBeenCalledTimes(1);
});

it("respects an existing global Ctrl+Shift+S and preserves a clickable collection entry", async () => {
  const append = vi.fn(async () => ({ name: "项目", material: "text" as const }));
  const binding = { modifiers: "ctrl_shift", key: "S" } as const;
  const hotkey = {
    available: true, snapshot: vi.fn(async () => ({
      revision: "1", configured: binding, active: binding, saving: false, blocked: false, error: null,
    })),
    subscribe: vi.fn(async () => () => {}), apply: vi.fn(),
  } satisfies HotkeySettingsControl;
  const f = await fixture(true, append, hotkey);
  click(f.first);
  await screen.findByText(/Ctrl\+Shift\+S.*全局/);
  stroke(f.list, "S", "KeyS", { ctrlKey: true, shiftKey: true });
  expect(append).not.toHaveBeenCalled();
  click(screen.getByRole("button", { name: "加入快捷集合" }));
  await screen.findByText("已加入「项目」。");
  expect(append).toHaveBeenCalledExactlyOnceWith("7");
  expect(hotkey.apply).not.toHaveBeenCalled();
});
it("Tab goes to the preview heading without writing in the single panel", async () => {
  const f = await fixture();
  fireEvent.click(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("正文7");
  stroke(f.list, "Tab", "Tab", {});
  expect(document.activeElement?.id).toBe("preview-heading");
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.listEnter).not.toHaveBeenCalled();
});
it("Ctrl+D and Shift+Enter activate only the browsed item", async () => {
  const f = await fixture();
  fireEvent.click(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("正文7");
  stroke(f.list, "d", "KeyD", { ctrlKey: true });
  expect(f.favorite).toHaveBeenCalledWith(expect.any(String), "7", true);
  await act(async () => {});
  stroke(f.list, "Enter", "Enter", { shiftKey: true });
  await screen.findByText("已发送粘贴指令，请在目标应用确认。");
  expect(f.listEnter.mock.calls).toEqual([[expect.any(String), "7"]]);
});

it.each([1, 5, 6])("cancels a body press after %i pixels of movement even when it returns", async distance => {
  const f = await fixture();
  enable("单击回贴");
  fireEvent.pointerDown(f.first, { ...primary, clientX: 10, clientY: 10 });
  fireEvent.pointerMove(f.first, { ...primary, buttons: 1, clientX: 10 + distance, clientY: 10 });
  fireEvent.pointerUp(f.first, { ...primary, clientX: 10, clientY: 10 });
  fireEvent.click(f.first, { detail: 1, clientX: 10, clientY: 10 });
  expect(f.paste).not.toHaveBeenCalled();
  fireEvent.pointerDown(f.first, { ...primary, clientX: 10, clientY: 10 });
  fireEvent.pointerUp(f.first, { ...primary, clientX: 10 + distance, clientY: 10 });
  fireEvent.click(f.first, { detail: 1, clientX: 10 + distance, clientY: 10 });
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
});

it("reports the actual image receipt when a mixed row has no usable text", async () => {
  const append = vi.fn(async () => ({ name: "项目", material: "png" as const }));
  await fixture(false, append, undefined, ["CF_UNICODETEXT", "PNG"]);
  click(screen.getByText("摘录3"));
  click(screen.getByRole("button", { name: "加入快捷集合" }));
  await screen.findByText("图片已加入「项目」。");
  expect(append).toHaveBeenCalledExactlyOnceWith("3");
});
