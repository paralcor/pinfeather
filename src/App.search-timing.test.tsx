// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import type { ListClipsResult, ListCursor, StatusResult } from "./lib/ipc";
import statuses from "../tests/fixtures/contracts/response_dtos.json";

const status = statuses.status_cases.find(s => s.id === "st_ok")!.value as StatusResult;
const label = "搜索耗时原始数据（毫秒）";
const header = "debounce_ms\tqueue_ms\tipc_ms\trender_ms\ttotal_ms";
const output = () => (screen.queryByLabelText(label) as HTMLTextAreaElement | null)?.value;
const tick = async (ms = 0) => { await act(async () => { await vi.advanceTimersByTimeAsync(ms); }); };

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockReturnValue({ width: 100, height: 20 } as DOMRect);
});
afterEach(() => { cleanup(); vi.restoreAllMocks(); vi.useRealTimers(); });

async function setup(mode: "measured" | "ordinary" | "panel" | "fallback" = "measured") {
  type Call = { id: string; query: string; resolve(value: ListClipsResult): void; reject(error: unknown): void };
  const calls: Call[] = [];
  const list = (id: string, _next: ListCursor | null, query = "") => new Promise<ListClipsResult>((resolve, reject) => {
    calls.push({ id, query, resolve, reject });
  });
  const bridge: DesktopBridge = {
    available: true, list, getText: vi.fn(), status: async () => status, subscribe: async () => () => {}, setEnabled: vi.fn(),
    measurement: mode === "ordinary" ? undefined : {
      start: async () => ({ schema: 1, run_id: "synthetic-id", attempt: "1", window: "2", model: "3", session: null }),
      invalidate: async () => { if (mode === "fallback") throw "stale"; },
      list: async (_, _generation, _sequence, id, cursor, query) => ({ result: await list(id, cursor, query), receipt: null }),
      ack: vi.fn(), stop: async () => {},
    },
  };
  const mounted = render(<App bridge={bridge} panel={mode === "panel" ? { hide: vi.fn() } : undefined} />);
  await tick();
  async function finish(index: number, options: { empty?: boolean; more?: boolean; delayCommit?: number } = {}) {
    const call = calls[index];
    // Advance during the post-commit layout check, before the interactive endpoint is sampled.
    if (options.delayCommit) vi.spyOn(screen.getByLabelText("搜索历史正文"), "getBoundingClientRect").mockImplementationOnce(() => {
      vi.advanceTimersByTime(options.delayCommit!);
      return { width: 100, height: 20 } as DOMRect;
    });
    await act(async () => {
      call.resolve({
        request_id: call.id, normalized_query: call.query,
        summaries: options.empty ? [] : [{ id: "998811", kind: "text", preview: "private snippet",
          captured_at_ms: 123, format_names: ["CF_UNICODETEXT"], omitted_format_count: 0,
          payload_bytes: 8, source_confidence: "unknown", source_process: null, favorited: false }],
        next_cursor: options.more ? { upper_id: "998811", last_id: "998811", last_captured_at_ms: 123,
          normalized_query: call.query, favorites_only: false } : null,
      });
      await vi.advanceTimersByTimeAsync(0);
    });
  }
  await finish(0);
  const editor = screen.getByLabelText("搜索历史正文");
  editor.focus();
  function input(value: string) { fireEvent.change(editor, { target: { value } }); }
  return { calls, editor, finish, input, mounted };
}

it.each(["measured", "fallback"] as const)("reports only the elapsed segments of the current search via %s", async mode => {
  const h = await setup(mode);
  expect(output()).toBeUndefined();
  h.input("sensitive");
  await tick(10);
  h.input("synthetic-id");
  await tick(49);
  expect(h.calls).toHaveLength(1);
  await tick(1);
  await tick(23);
  await h.finish(1, { delayCommit: 7 });
  expect(output()).toBe(header + "\n50\t0\t23\t7\t80");
  expect((screen.getByLabelText(label) as HTMLTextAreaElement).readOnly).toBe(true);
  expect(output()).not.toMatch(/synthetic|private|998811|page1/);
});

it("rejects older results and excludes paging, refresh, clear and invalid query events", async () => {
  const h = await setup();
  h.input("first");
  await tick(50);
  h.input("second");
  await tick(50);
  await tick(4);
  await h.finish(2, { more: true });
  await h.finish(1);
  const first = output();
  expect(first).toBe(header + "\n50\t0\t4\t0\t54");
  fireEvent.click(screen.getByRole("button", { name: "加载更多" }));
  await tick();
  await h.finish(3);
  fireEvent.click(screen.getByRole("button", { name: "刷新" }));
  await tick();
  await h.finish(4);
  h.input("cancel");
  await tick(5);
  fireEvent.click(screen.getByRole("button", { name: "清空搜索" }));
  await tick(50);
  await h.finish(5);
  h.input("q".repeat(10000));
  await tick(50);
  expect(h.calls).toHaveLength(6);
  expect(output()).toBe(first);
});

it("separates dispatch queueing from query time when both physical slots are occupied", async () => {
  const h = await setup();
  for (const query of ["first", "second", "third"]) { h.input(query); await tick(50); }
  expect(h.calls).toHaveLength(3);
  await tick(16);
  await h.finish(1);
  await tick(12);
  await h.finish(3, { empty: true });
  expect(output()).toBe(header + "\n50\t16\t12\t0\t78");
});

it("drops failures, deactivated views and delayed work canceled by losing focus", async () => {
  const h = await setup();
  h.input("error");
  await tick(50);
  h.calls[1].reject(new Error("private"));
  await tick();
  h.input("blur");
  await tick(50);
  fireEvent(window, new Event("blur"));
  await h.finish(2);
  h.input("cancel by refresh");
  fireEvent.click(screen.getByRole("button", { name: "只看收藏" }));
  await tick(50);
  await h.finish(3);
  expect(output()).toBeUndefined();
  h.input("no-match");
  await tick(50);
  await h.finish(4, { empty: true });
  expect(output()).toBe(header + "\n50\t0\t0\t0\t50");
  h.input("dispose");
  await tick(50);
  h.mounted.unmount();
  await h.finish(5);
  expect(output()).toBeUndefined();
});

it("does not time IME previews or cancellation and counts a committed query once", async () => {
  const h = await setup();
  fireEvent.compositionStart(h.editor);
  h.input("pin");
  await tick(50);
  await h.finish(1);
  expect(output()).toBeUndefined();
  h.input("拼");
  fireEvent.compositionEnd(h.editor, { data: "拼" });
  await tick(50);
  await h.finish(2);
  expect(output()).toBe(header + "\n50\t0\t0\t0\t50");
  fireEvent.compositionStart(h.editor);
  h.input("拼yin");
  fireEvent.compositionEnd(h.editor, { data: "" });
  await tick(50);
  await h.finish(3);
  expect(output()).toBe(header + "\n50\t0\t0\t0\t50");
});

it("drops a hidden or non-interactive commit, and losing focus cancels unfinished composition", async () => {
  const h = await setup();
  h.input("never visible");
  await tick(50);
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  fireEvent(document, new Event("visibilitychange"));
  hidden.mockReturnValue(false);
  fireEvent(document, new Event("visibilitychange"));
  await h.finish(1);
  h.input("no layout");
  await tick(50);
  vi.spyOn(h.editor, "getBoundingClientRect").mockReturnValueOnce({ width: 0, height: 0 } as DOMRect);
  await h.finish(2);
  fireEvent(window, new Event("focus"));
  expect(output()).toBeUndefined();
  fireEvent.compositionStart(h.editor);
  h.input("interrupted");
  fireEvent.blur(h.editor);
  fireEvent.focus(h.editor);
  h.input("fresh");
  await tick(50);
  await h.finish(3);
  expect(output()).toBe(header + "\n50\t0\t0\t0\t50");
});

it.each(["ordinary", "panel"] as const)("leaves %s search outside diagnostics", async mode => {
  const h = await setup(mode);
  h.input("private");
  await tick(50);
  await h.finish(1);
  expect(output()).toBeUndefined();
  expect(screen.queryByText(/搜索耗时/)).toBeNull();
});
