// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import type { ClipSummary, ListClipsResult, ListCursor, StatusResult } from "./lib/ipc";

const originalScrollIntoView = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "scrollIntoView");
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.removeItem("pinfeather.appearance.v1");
  if (originalScrollIntoView) Object.defineProperty(HTMLElement.prototype, "scrollIntoView", originalScrollIntoView);
  else Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
});

function summary(id: string): ClipSummary {
  return { id, captured_at_ms: 1, kind: "text", preview: `布局合成条目${id}`, format_names: ["CF_UNICODETEXT"], omitted_format_count: 0, payload_bytes: 8, source_process: null, source_confidence: "unknown", favorited: false };
}
function fixture() {
  const calls: Array<{ id: string; cursor: ListCursor | null; query: string; resolve(value: ListClipsResult): void }> = [];
  const status: StatusResult = {
    revision: "1", state: "paused", services: { listener: "ready", worker: "not_started", storage: "ready", hotkey: "ready", target_observer: "not_started" },
    capture: { user_enabled: false, admission_open: false, policy_epoch: 1 },
    counters: { observed: "3", captured: "3", persisted: "3", ignored: "0", superseded: "0", failed: "0", overloaded: "0", cancelled: "0" },
    queue: { items: 0, bytes: 0 }, history: { items: 3, payload_bytes: 24, favorites: 0, revision: "0" }, data_dir: "D:\\Synthetic", versions: { app: "0.1.0", schema: 2, worker_protocol: 1 }, last_paste: null,
  };
  const bridge: DesktopBridge = {
    available: true,
    status: vi.fn(async () => status),
    list: vi.fn((id, cursor, query = "") => new Promise<ListClipsResult>(resolve => calls.push({ id, cursor, query, resolve }))),
    getText: vi.fn(async (requestId, clipId) => ({ request_id: requestId, clip_id: clipId, text: `布局完整正文${clipId}`, next_offset: null })),
    copyText: vi.fn(async (requestId, clipId) => ({ request_id: requestId, clip_id: clipId, outcome: "copied" as const, reason: null })),
    setEnabled: vi.fn(), subscribe: vi.fn(async () => () => {}),
  };
  const hide = vi.fn();
  async function reply(index: number, ids: string[], more = false) {
    const call = calls[index];
    await act(async () => call.resolve({ request_id: call.id, normalized_query: call.query, summaries: ids.map(summary), next_cursor: more ? { normalized_query: call.query, upper_id: "3", last_captured_at_ms: 1, favorites_only: false, last_id: ids[ids.length - 1] } : null }));
  }
  return { bridge, calls, hide, reply };
}
async function mount(panel: boolean, more = false) {
  const f = fixture();
  render(<App bridge={f.bridge} {...(panel ? { panel: { hide: f.hide } } : {})} />);
  await waitFor(() => expect(f.calls).toHaveLength(1));
  await f.reply(0, ["1", "2"], more);
  await screen.findByText("布局合成条目1");
  const viewport = screen.getByRole("region", { name: "历史列表滚动区域" });
  const list = screen.getByRole("list", { name: "历史条目" });
  return { ...f, viewport, list };
}
function pointerClick(target: HTMLElement) {
  fireEvent.pointerDown(target, { button: 0, pointerId: 1, isPrimary: true });
  act(() => target.focus());
  fireEvent.pointerUp(target, { button: 0, pointerId: 1, isPrimary: true });
  fireEvent.click(target, { detail: 1 });
}
function press(key: string) {
  const code = key === " " ? "Space" : key;
  fireEvent.keyDown(document.activeElement!, { key, code });
  fireEvent.keyUp(document.activeElement!, { key, code });
}

it("saves only appearance choices and shares them with the panel without changing search or selection", async () => {
  const main = await mount(false);
  fireEvent.click(screen.getAllByRole("button", { name: "查看正文" })[1]);
  await screen.findByText("布局完整正文2");
  fireEvent.click(screen.getByRole("button", { name: "卡片" }));
  for (const [name, value] of [["界面主题", "dark"], ["强调色", "neutral"], ["密度", "standard"], ["面板布局", "split"]]) {
    fireEvent.change(screen.getByLabelText(name), { target: { value } });
  }
  expect(document.documentElement.dataset).toMatchObject({ theme: "dark", accent: "neutral", density: "standard" });
  expect(main.list.dataset.layout).toBe("cards");
  expect(screen.getByText("布局完整正文2")).toBeTruthy();
  expect(main.bridge.list).toHaveBeenCalledTimes(1);
  expect(main.bridge.getText).toHaveBeenCalledTimes(1);
  expect(JSON.parse(localStorage.getItem("pinfeather.appearance.v1")!)).toEqual({
    theme: "dark", accent: "neutral", density: "standard", panel: "split", history: "cards",
  });
  cleanup();
  const panel = await mount(true);
  expect(panel.list.dataset.layout).toBe("rows");
  expect(screen.getByRole("main").dataset.panel).toBe("split");
  expect(document.activeElement).toBe(screen.getByLabelText("搜索历史正文"));
  localStorage.removeItem("pinfeather.appearance.v1");
  fireEvent(window, new StorageEvent("storage", { key: "pinfeather.appearance.v1" }));
  expect(screen.getByRole("main").dataset.panel).toBe("single");
  expect(document.activeElement).toBe(screen.getByLabelText("搜索历史正文"));
  expect(panel.bridge.copyText).not.toHaveBeenCalled();
  expect(panel.hide).not.toHaveBeenCalled();
});

it("ignores malformed preferences and keeps the layout usable when saving is denied", async () => {
  localStorage.setItem("pinfeather.appearance.v1", '{"history":"bogus","density":0}');
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("denied"); });
  const main = await mount(false);
  expect(main.list.dataset.layout).toBe("rows");
  expect(document.documentElement.dataset.density).toBe("compact");
  fireEvent.click(screen.getByRole("button", { name: "卡片" }));
  expect(main.list.dataset.layout).toBe("cards");
  expect(screen.getByText("外观更改仅在当前窗口生效。")).toBeTruthy();
});

it("restores browsing focus across a virtual panel page boundary without copying", async () => {
  const f = fixture();
  render(<App bridge={f.bridge} panel={{ hide: f.hide }} />);
  await waitFor(() => expect(f.calls).toHaveLength(1));
  await f.reply(0, Array.from({ length: 50 }, (_, i) => String(i + 1)), true);
  const viewport = screen.getByRole("region", { name: "历史列表滚动区域" });
  const list = screen.getByRole("list", { name: "历史条目" });
  expect(list.children.length).toBeLessThan(25);
  Object.defineProperty(viewport, "clientHeight", { value: 180 });
  vi.spyOn(viewport, "getBoundingClientRect").mockReturnValue(rect(0, 180));
  vi.spyOn(HTMLLIElement.prototype, "getBoundingClientRect").mockImplementation(function(this: HTMLLIElement) {
    const top = parseFloat(this.style.top) - viewport.scrollTop;
    return rect(top, top + parseFloat(this.style.height));
  });
  viewport.scrollTop = parseFloat(list.style.height) - viewport.clientHeight;
  fireEvent.scroll(viewport);
  pointerClick(list.querySelector<HTMLElement>('[data-history-id="50"] button')!);
  await screen.findByText("布局完整正文50");
  pointerClick(screen.getByRole("button", { name: "加载更多" }));
  await waitFor(() => expect(f.calls).toHaveLength(2));
  await f.reply(1, ["51", "52"]);
  viewport.scrollTop = 0;
  fireEvent.scroll(viewport);
  expect(document.activeElement).toBe(list);
  press("ArrowDown");
  await screen.findByText("布局完整正文51");
  expect(document.activeElement).toBe(list);
  expect(viewport.scrollTop).toBeGreaterThan(0);
  expect(list.querySelector('[data-history-id="51"] button')?.getAttribute("aria-pressed")).toBe("true");
  expect(f.bridge.copyText).not.toHaveBeenCalled();
  expect(f.hide).not.toHaveBeenCalled();
});

it.each(["continue", "search"])("keyboard pagination honors the current focus owner: %s", async destination => {
  const f = await mount(true, true);
  pointerClick(screen.getAllByRole("button", { name: "查看正文" })[1]);
  await screen.findByText("布局完整正文2");
  const more = screen.getByRole("button", { name: "加载更多" });
  act(() => more.focus());
  fireEvent.keyDown(more, { key: "Enter", code: "Enter" });
  fireEvent.click(more, { detail: 0 });
  fireEvent.keyUp(document.activeElement!, { key: "Enter", code: "Enter" });
  await waitFor(() => expect(f.calls).toHaveLength(2));
  const search = screen.getByLabelText("搜索历史正文");
  if (destination === "search") act(() => search.focus());
  await f.reply(1, ["3"], true);
  expect(document.activeElement).toBe(destination === "search" ? search : f.list);
  if (destination === "continue") {
    press("ArrowDown");
    await screen.findByText("布局完整正文3");
  }
  expect(f.bridge.copyText).not.toHaveBeenCalled();
  expect(f.hide).not.toHaveBeenCalled();
});

it("returns a browsing panel to the first selection, then merges and copies only the next selected ID", async () => {
  const f = fixture();
  render(<App bridge={f.bridge} panel={{ hide: f.hide }} />);
  await waitFor(() => expect(f.calls).toHaveLength(1));
  await f.reply(0, Array.from({ length: 50 }, (_, i) => String(i + 1)));
  const viewport = screen.getByRole("region", { name: "历史列表滚动区域" });
  const list = screen.getByRole("list", { name: "历史条目" });
  viewport.scrollTop = parseFloat(list.style.height) * .78;
  fireEvent.scroll(viewport);
  pointerClick(list.querySelector<HTMLElement>('[data-history-id="40"] button')!);
  await screen.findByText("布局完整正文40");
  pointerClick(screen.getByRole("button", { name: "回到首条" }));
  expect(document.activeElement).toBe(list);
  expect(viewport.scrollTop).toBe(0);
  await screen.findByText("布局完整正文1");
  expect(list.querySelector('[aria-current="true"]')?.getAttribute("data-history-id")).toBe("1");
  press("ArrowDown");
  await screen.findByText("布局完整正文2");
  press(" ");
  expect(list.querySelector('[data-merge-action][aria-pressed="true"]')?.getAttribute("data-clip-id")).toBe("2");
  expect(f.bridge.copyText).not.toHaveBeenCalled();
  press("Enter");
  await waitFor(() => expect(f.bridge.copyText).toHaveBeenCalledExactlyOnceWith(expect.any(String), "2"));
});

it("anchors arrow movement on the keyboard user's focused row, even when selection differs", async () => {
  const f = fixture();
  render(<App bridge={f.bridge} panel={{ hide: f.hide }} />);
  await waitFor(() => expect(f.calls).toHaveLength(1));
  await f.reply(0, ["1", "2", "3", "4", "5"]);
  pointerClick(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("布局完整正文1");
  const list = screen.getByRole("list", { name: "历史条目" });
  act(() => list.querySelector<HTMLElement>('[data-history-id="4"] [data-merge-action]')!.focus());
  press("ArrowDown");
  expect(list.querySelector('[aria-current="true"]')?.getAttribute("data-history-id")).toBe("5");
  expect(document.activeElement).toBe(list);
  press(" ");
  expect(list.querySelector('[data-merge-action][aria-pressed="true"]')?.getAttribute("data-clip-id")).toBe("5");
});

it("returns arrow navigation from a row control to the list before accepting Space", async () => {
  const f = await mount(true);
  pointerClick(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("布局完整正文1");
  act(() => f.list.querySelector<HTMLElement>('[data-merge-action]')!.focus());
  press("ArrowDown");
  await screen.findByText("布局完整正文2");
  expect(document.activeElement).toBe(f.list);
  press(" ");
  expect(f.list.querySelector('[data-merge-action][aria-pressed="true"]')?.getAttribute("data-clip-id")).toBe("2");
});

it("shows the source in split preview for a favorite with a two-digit merge index at standard density", async () => {
  localStorage.setItem("pinfeather.appearance.v1", '{"panel":"split","density":"standard"}');
  const f = fixture();
  const summaries = Array.from({ length: 10 }, (_, i) => ({
    ...summary(String(i + 1)), favorited: true, source_confidence: "owner" as const, source_process: "writer.exe",
  }));
  render(<App bridge={f.bridge} panel={{ hide: f.hide }} />);
  await waitFor(() => expect(f.calls).toHaveLength(1));
  const call = f.calls[0];
  await act(async () => call.resolve({ request_id: call.id, normalized_query: "", summaries, next_cursor: null }));
  pointerClick(screen.getByRole("button", { name: "浏览结果" }));
  for (let i = 0; i < 10; ++i) {
    if (i) press("ArrowDown");
    press(" ");
  }
  await screen.findByText("布局完整正文10");
  expect(screen.getByRole("button", { name: "已选 #10 · 取消" })).toBeTruthy();
  expect(document.querySelector(".preview-details")?.textContent).toContain("writer.exe");
});

it("windows long pages, retains keyboard focus offscreen and returns to the first item independently", async () => {
  let resize = () => {};
  vi.stubGlobal("ResizeObserver", class {
    constructor(callback: () => void) { resize = callback; }
    observe() {}
    disconnect() {}
  });
  const f = fixture();
  render(<App bridge={f.bridge} />);
  const viewport = screen.getByRole("region", { name: "历史列表滚动区域" });
  const list = screen.getByRole("list", { name: "历史条目" });
  Object.defineProperties(viewport, { clientHeight: { value: 240 }, clientWidth: { value: 520 } });
  act(resize);
  await waitFor(() => expect(f.calls).toHaveLength(1));
  const page = (start: number) => Array.from({ length: 50 }, (_, i) => String(start + i));
  await f.reply(0, page(1), true);
  expect(list.children.length).toBeLessThan(25);
  const first = list.querySelector("button")!;
  act(() => first.focus());
  viewport.scrollTop = 2300;
  fireEvent.scroll(viewport);
  expect(document.activeElement).toBe(first);
  expect(list.querySelector('[aria-posinset="2"]')).toBeTruthy();
  expect(list.querySelector('[data-history-id="15"]')).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "加载更多" }));
  await waitFor(() => expect(f.calls).toHaveLength(2));
  await f.reply(1, page(51));
  expect(viewport.scrollTop).toBe(2300);
  viewport.scrollTop = parseFloat(list.style.height) - viewport.clientHeight;
  fireEvent.scroll(viewport);
  const last = list.querySelector('[data-history-id="100"]')!;
  expect(last.getAttribute("aria-posinset")).toBe("100");
  expect(last.getAttribute("aria-setsize")).toBe("100");
  fireEvent.click(last.querySelector("button")!);
  await screen.findByText("布局完整正文100");
  fireEvent.click(screen.getByRole("button", { name: "卡片" }));
  expect(list.querySelector('[data-history-id="100"]')).toBeTruthy();
  expect(list.children.length).toBeLessThan(25);
  fireEvent.click(screen.getByRole("button", { name: "回到首条" }));
  expect(viewport.scrollTop).toBe(0);
  expect(document.activeElement).toBe(list.querySelector("button"));
  expect(screen.getByText("布局完整正文100")).toBeTruthy();
  expect(f.bridge.copyText).not.toHaveBeenCalled();
});
const rect = (top: number, bottom: number): DOMRect => ({ x: 0, y: top, top, bottom, left: 0, right: 320, width: 320, height: bottom - top, toJSON: () => ({}) });

it.each([false, true])("history layout: %s panel has a named list viewport with search and pagination outside it", async panel => {
  const f = await mount(panel, true);
  expect(f.viewport.contains(f.list)).toBe(true);
  expect(f.viewport.contains(screen.getByLabelText("搜索历史正文"))).toBe(false);
  expect(f.viewport.contains(screen.getByRole("button", { name: "加载更多" }))).toBe(false);
  expect(f.list.querySelector('[data-history-id="1"]')?.textContent).toContain("布局合成条目1");
});

it("quick panel keeps its existing diagnostic disclosure and search focus", async () => {
  await mount(true);
  expect(screen.queryByText("收录诊断")).toBeNull();
  expect(screen.getByText("未保存队列").closest("details")).toBeNull();
  expect(screen.getByText("数据目录").tagName).toBe("SUMMARY");
  expect(document.activeElement).toBe(screen.getByLabelText("搜索历史正文"));
});

it.each([false, true])("history layout: %s panel appends a page without resetting the list scroll", async panel => {
  const f = await mount(panel, true);
  f.viewport.scrollTop = 140;
  fireEvent.click(screen.getByRole("button", { name: "加载更多" }));
  await waitFor(() => expect(f.calls).toHaveLength(2));
  expect(f.calls[1].cursor).not.toBeNull();
  expect(f.viewport.scrollTop).toBe(140);
  await f.reply(1, ["3"]);
  await screen.findByText("布局合成条目3");
  expect(screen.getAllByRole("button", { name: "查看正文" })).toHaveLength(3);
  expect(f.viewport.scrollTop).toBe(140);
  expect(f.bridge.copyText).not.toHaveBeenCalled();
});

it.each([false, true])("history layout: %s panel resets on a new query and again when its first page replaces results", async panel => {
  const f = await mount(panel);
  f.viewport.scrollTop = 140;
  fireEvent.change(screen.getByLabelText("搜索历史正文"), { target: { value: "新查询" } });
  expect(f.viewport.scrollTop).toBe(0);
  await waitFor(() => expect(f.calls).toHaveLength(2));
  expect(f.calls[1].query).toBe("新查询");
  expect(f.calls[1].cursor).toBeNull();
  f.viewport.scrollTop = 70;
  await f.reply(1, ["3"]);
  await screen.findByText("布局合成条目3");
  expect(f.viewport.scrollTop).toBe(0);
  expect(f.bridge.copyText).not.toHaveBeenCalled();
});

it.each([false, true])("history layout: %s panel same-query refresh resets only after first-page success", async panel => {
  const f = await mount(panel);
  f.viewport.scrollTop = 140;
  fireEvent.click(screen.getByRole("button", { name: "刷新" }));
  await waitFor(() => expect(f.calls).toHaveLength(2));
  expect(f.calls[1].query).toBe("");
  expect(f.calls[1].cursor).toBeNull();
  expect(f.viewport.scrollTop).toBe(140);
  await f.reply(1, ["1", "2"]);
  await waitFor(() => expect(f.viewport.scrollTop).toBe(0));
  expect(f.bridge.copyText).not.toHaveBeenCalled();
});

it("history layout: panel arrows reveal selection only within the viewport and retain list focus without copying", async () => {
  const f = await mount(true);
  Object.defineProperty(f.viewport, "clientHeight", { configurable: true, value: 100 });
  Object.defineProperty(f.viewport, "scrollHeight", { configurable: true, value: 400 });
  vi.spyOn(f.viewport, "getBoundingClientRect").mockImplementation(() => rect(100, 200));
  const first = f.list.querySelector<HTMLElement>('[data-history-id="1"]')!;
  const second = f.list.querySelector<HTMLElement>('[data-history-id="2"]')!;
  vi.spyOn(first, "getBoundingClientRect").mockImplementation(() => rect(100 - f.viewport.scrollTop, 150 - f.viewport.scrollTop));
  vi.spyOn(second, "getBoundingClientRect").mockImplementation(() => rect(225 - f.viewport.scrollTop, 275 - f.viewport.scrollTop));
  const scrollIntoView = vi.fn();
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: scrollIntoView });
  const windowScroll = vi.spyOn(window, "scrollTo").mockImplementation(() => {});
  const windowScrollBy = vi.spyOn(window, "scrollBy").mockImplementation(() => {});
  const focus = vi.spyOn(HTMLElement.prototype, "focus");
  document.documentElement.scrollTop = 330;
  document.body.scrollTop = 120;
  pointerClick(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("布局完整正文1");
  expect(document.activeElement).toBe(f.list);
  const listFocusCalls = focus.mock.calls.filter((_call, i) => focus.mock.contexts[i] === f.list);
  expect(listFocusCalls).toContainEqual([{ preventScroll: true }]);
  fireEvent.keyDown(f.list, { key: "ArrowDown", code: "ArrowDown" });
  fireEvent.keyUp(f.list, { key: "ArrowDown", code: "ArrowDown" });
  await screen.findByText("布局完整正文2");
  expect(f.viewport.scrollTop).toBe(75);
  expect(second.getBoundingClientRect().bottom).toBeLessThanOrEqual(f.viewport.getBoundingClientRect().bottom);
  expect(second.querySelector("button")?.getAttribute("aria-pressed")).toBe("true");
  expect(document.activeElement).toBe(f.list);
  fireEvent.keyDown(f.list, { key: "ArrowUp", code: "ArrowUp" });
  fireEvent.keyUp(f.list, { key: "ArrowUp", code: "ArrowUp" });
  await screen.findByText("布局完整正文1");
  expect(f.viewport.scrollTop).toBe(0);
  expect(document.activeElement).toBe(f.list);
  expect(document.documentElement.scrollTop).toBe(330);
  expect(document.body.scrollTop).toBe(120);
  expect(windowScroll).not.toHaveBeenCalled();
  expect(windowScrollBy).not.toHaveBeenCalled();
  expect(scrollIntoView).not.toHaveBeenCalled();
  expect(f.bridge.copyText).not.toHaveBeenCalled();
  expect(f.hide).not.toHaveBeenCalled();
});

it("history layout: an ArrowDown at the last selected row reveals it again after manual scrolling", async () => {
  const f = await mount(true);
  Object.defineProperty(f.viewport, "clientHeight", { configurable: true, value: 100 });
  Object.defineProperty(f.viewport, "scrollHeight", { configurable: true, value: 400 });
  vi.spyOn(f.viewport, "getBoundingClientRect").mockImplementation(() => rect(100, 200));
  const first = f.list.querySelector<HTMLElement>('[data-history-id="1"]')!;
  const last = f.list.querySelector<HTMLElement>('[data-history-id="2"]')!;
  vi.spyOn(first, "getBoundingClientRect").mockImplementation(() => rect(100 - f.viewport.scrollTop, 150 - f.viewport.scrollTop));
  vi.spyOn(last, "getBoundingClientRect").mockImplementation(() => rect(225 - f.viewport.scrollTop, 275 - f.viewport.scrollTop));
  const scrollIntoView = vi.fn();
  Object.defineProperty(HTMLElement.prototype, "scrollIntoView", { configurable: true, value: scrollIntoView });
  const windowScroll = vi.spyOn(window, "scrollTo").mockImplementation(() => {});
  const windowScrollBy = vi.spyOn(window, "scrollBy").mockImplementation(() => {});
  document.documentElement.scrollTop = 330;
  document.body.scrollTop = 120;
  pointerClick(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText("布局完整正文1");
  fireEvent.keyDown(f.list, { key: "ArrowDown", code: "ArrowDown" });
  fireEvent.keyUp(f.list, { key: "ArrowDown", code: "ArrowDown" });
  await screen.findByText("布局完整正文2");
  expect(f.viewport.scrollTop).toBe(75);
  expect(last.querySelector("button")?.getAttribute("aria-pressed")).toBe("true");
  f.viewport.scrollTop = 0;
  fireEvent.scroll(f.viewport);
  expect(last.getBoundingClientRect().bottom).toBeGreaterThan(f.viewport.getBoundingClientRect().bottom);
  fireEvent.keyDown(f.list, { key: "ArrowDown", code: "ArrowDown" });
  fireEvent.keyUp(f.list, { key: "ArrowDown", code: "ArrowDown" });
  expect(f.viewport.scrollTop).toBe(75);
  expect(last.querySelector("button")?.getAttribute("aria-pressed")).toBe("true");
  expect(document.activeElement).toBe(f.list);
  expect(document.documentElement.scrollTop).toBe(330);
  expect(document.body.scrollTop).toBe(120);
  expect(windowScroll).not.toHaveBeenCalled();
  expect(windowScrollBy).not.toHaveBeenCalled();
  expect(scrollIntoView).not.toHaveBeenCalled();
  expect(f.bridge.copyText).not.toHaveBeenCalled();
  expect(f.hide).not.toHaveBeenCalled();
});
