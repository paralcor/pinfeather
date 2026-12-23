// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import type { ClipSummary, GetClipTextResult, ListClipsResult, ListCursor, StatusResult } from "./lib/ipc";
import { parseListClipsResult, parseStatusResult } from "./lib/ipc";
afterEach(cleanup);

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}

function statusFor(historyItems: number): StatusResult {
  const parsed = parseStatusResult({
    revision: "1",
    state: "paused",
    services: { listener: "ready", worker: "not_started", storage: "ready", hotkey: "not_started", target_observer: "not_started" },
    capture: { user_enabled: false, admission_open: false, policy_epoch: 1 },
    counters: { observed: "1", captured: "1", persisted: "1", ignored: "0", superseded: "0", failed: "0", overloaded: "0", cancelled: "0" },
    queue: { items: 0, bytes: 0 },
    history: { items: historyItems, payload_bytes: historyItems * 8 },
    data_dir: "D:\\Synthetic",
    versions: { app: "0.1.0", schema: 1, worker_protocol: 1 },
    last_paste: null,
  });
  if (!parsed.ok) throw new Error(`status fixture rejected: ${parsed.error.message}`);
  return parsed.value;
}

function summary(id: number, preview: string): ClipSummary {
  return { id: String(id), captured_at_ms: id, kind: "text", preview, format_names: ["CF_UNICODETEXT"], omitted_format_count: 0, payload_bytes: 8, source_process: null, source_confidence: "unknown" };
}

function cursorTo(last: ClipSummary, normalizedQuery: string, upperId: string): ListCursor {
  return { normalized_query: normalizedQuery, upper_id: upperId, last_captured_at_ms: last.captured_at_ms, last_id: last.id };
}

function pageResult(call: { id: string; query: string | undefined }, rows: ClipSummary[], nextCursor: ListCursor | null): ListClipsResult {
  const parsed = parseListClipsResult({ request_id: call.id, normalized_query: call.query ?? "", summaries: rows, next_cursor: nextCursor });
  if (!parsed.ok) throw new Error(`list fixture rejected: ${parsed.error.message}`);
  return parsed.value;
}

function idsDown(from: number, to: number): number[] {
  const out: number[] = [];
  for (let n = from; n >= to; n -= 1) out.push(n);
  return out;
}

function datasetRows(from: number, to: number): ClipSummary[] {
  return idsDown(from, to).map(n => summary(n, `ROW-${n}`));
}

const expectedTokens = idsDown(121, 1).map(n => `ROW-${n}`);

function paginationBridge(historyItems: number) {
  const listCalls: Array<{ id: string; cursor: ListCursor | null; query: string | undefined; d: ReturnType<typeof deferred<ListClipsResult>> }> = [];
  const getTextCalls: Array<{ requestId: string; clipId: string; offset: number; d: ReturnType<typeof deferred<GetClipTextResult>> }> = [];
  const bridge: DesktopBridge = {
    available: true,
    status: vi.fn(async () => statusFor(historyItems)),
    list: vi.fn((id: string, cursor: ListCursor | null, query?: string) => {
      const d = deferred<ListClipsResult>();
      listCalls.push({ id, cursor, query, d });
      return d.promise;
    }),
    getText: vi.fn((requestId: string, clipId: string, offset: number) => {
      const d = deferred<GetClipTextResult>();
      getTextCalls.push({ requestId, clipId, offset, d });
      return d.promise;
    }),
    setEnabled: vi.fn(async () => statusFor(historyItems)),
    subscribe: vi.fn(async () => () => {}),
  };
  return { bridge, listCalls, getTextCalls };
}

async function mount121() {
  const h = paginationBridge(121);
  render(<App bridge={h.bridge} />);
  await waitFor(() => expect(h.listCalls.length).toBe(1));
  return h;
}

function visibleTokens(): string[] {
  return Array.from(document.querySelectorAll("ol.history-list li .preview"), el => el.textContent ?? "");
}

function loadMoreButton(): HTMLButtonElement {
  return screen.getByRole("button", { name: "加载更多" }) as HTMLButtonElement;
}

function rowButton(token: string): HTMLButtonElement {
  const li = Array.from(document.querySelectorAll("ol.history-list li")).find(el => el.querySelector(".preview")?.textContent === token);
  if (!li) throw new Error(`row not visible: ${token}`);
  return li.querySelector("button") as HTMLButtonElement;
}

function previewBody(): string | null {
  return document.querySelector(".preview-body")?.textContent ?? null;
}

it("renders 121 ordered summaries through deferred 50/50/21 pages and stops at the terminal page", async () => {
  const h = await mount121();
  const page1Rows = datasetRows(121, 72);
  const page1 = pageResult(h.listCalls[0], page1Rows, cursorTo(page1Rows[page1Rows.length - 1], "", "121"));
  expect(page1.summaries).toHaveLength(50);
  expect(page1.next_cursor).toEqual({ normalized_query: "", upper_id: "121", last_captured_at_ms: 72, last_id: "72" });
  expect(h.listCalls[0].cursor).toBeNull();
  expect(h.listCalls[0].query).toBe("");
  h.listCalls[0].d.resolve(page1);
  await waitFor(() => expect(visibleTokens()).toEqual(expectedTokens.slice(0, 50)));
  expect(visibleTokens()).toHaveLength(50);

  fireEvent.click(loadMoreButton());
  await waitFor(() => expect(h.listCalls.length).toBe(2));
  expect(h.listCalls[1].query).toBe("");
  expect(h.listCalls[1].cursor).toBe(page1.next_cursor);
  expect(h.listCalls[1].cursor).toEqual({ normalized_query: "", upper_id: "121", last_captured_at_ms: 72, last_id: "72" });
  const page2Rows = datasetRows(71, 22);
  const page2 = pageResult(h.listCalls[1], page2Rows, cursorTo(page2Rows[page2Rows.length - 1], "", "121"));
  expect(page2.summaries).toHaveLength(50);
  expect(page2.next_cursor).toEqual({ normalized_query: "", upper_id: "121", last_captured_at_ms: 22, last_id: "22" });
  h.listCalls[1].d.resolve(page2);
  await waitFor(() => expect(visibleTokens()).toEqual(expectedTokens.slice(0, 100)));
  expect(visibleTokens()).toHaveLength(100);

  fireEvent.click(loadMoreButton());
  await waitFor(() => expect(h.listCalls.length).toBe(3));
  expect(h.listCalls[2].query).toBe("");
  expect(h.listCalls[2].cursor).toBe(page2.next_cursor);
  expect(h.listCalls[2].cursor).toEqual({ normalized_query: "", upper_id: "121", last_captured_at_ms: 22, last_id: "22" });
  const page3Rows = datasetRows(21, 1);
  const page3 = pageResult(h.listCalls[2], page3Rows, null);
  expect(page3.summaries).toHaveLength(21);
  h.listCalls[2].d.resolve(page3);
  await waitFor(() => expect(visibleTokens()).toEqual(expectedTokens));
  expect(visibleTokens()).toHaveLength(121);
  expect(screen.queryByRole("button", { name: "加载更多" })).toBeNull();
  expect(h.listCalls.length).toBe(3);
});

it("keeps a selected first-page row and its preview attached to the same row across later pages", async () => {
  const h = await mount121();
  const page1Rows = datasetRows(121, 72);
  const page1 = pageResult(h.listCalls[0], page1Rows, cursorTo(page1Rows[page1Rows.length - 1], "", "121"));
  h.listCalls[0].d.resolve(page1);
  await waitFor(() => expect(visibleTokens()).toHaveLength(50));

  fireEvent.click(rowButton("ROW-100"));
  expect(h.getTextCalls.length).toBe(1);
  expect(h.getTextCalls[0].clipId).toBe("100");
  expect(h.getTextCalls[0].offset).toBe(0);
  expect(rowButton("ROW-100").getAttribute("aria-pressed")).toBe("true");
  h.getTextCalls[0].d.resolve({ request_id: h.getTextCalls[0].requestId, clip_id: "100", text: "正文-100", next_offset: null });
  await waitFor(() => expect(previewBody()).toBe("正文-100"));

  fireEvent.click(loadMoreButton());
  await waitFor(() => expect(h.listCalls.length).toBe(2));
  const page2Rows = datasetRows(71, 22);
  h.listCalls[1].d.resolve(pageResult(h.listCalls[1], page2Rows, cursorTo(page2Rows[page2Rows.length - 1], "", "121")));
  await waitFor(() => expect(visibleTokens()).toHaveLength(100));
  expect(rowButton("ROW-100").getAttribute("aria-pressed")).toBe("true");
  const pressedAfter2 = Array.from(document.querySelectorAll("ol.history-list li button")).filter(b => b.getAttribute("aria-pressed") === "true");
  expect(pressedAfter2).toHaveLength(1);
  expect(pressedAfter2[0]).toBe(rowButton("ROW-100"));
  expect(previewBody()).toBe("正文-100");
  expect(h.getTextCalls.length).toBe(1);

  const page3Rows = datasetRows(21, 1);
  fireEvent.click(loadMoreButton());
  await waitFor(() => expect(h.listCalls.length).toBe(3));
  h.listCalls[2].d.resolve(pageResult(h.listCalls[2], page3Rows, null));
  await waitFor(() => expect(visibleTokens()).toHaveLength(121));
  expect(rowButton("ROW-100").getAttribute("aria-pressed")).toBe("true");
  const pressed = Array.from(document.querySelectorAll("ol.history-list li button")).filter(b => b.getAttribute("aria-pressed") === "true");
  expect(pressed).toHaveLength(1);
  expect(pressed[0]).toBe(rowButton("ROW-100"));
  expect(previewBody()).toBe("正文-100");
  expect(h.getTextCalls.length).toBe(1);
});

it("a deferred stale page cannot append to or replace a newer query's rows and cursor", async () => {
  const h = paginationBridge(3);
  render(<App bridge={h.bridge} />);
  await waitFor(() => expect(h.listCalls.length).toBe(1));
  const initRows = [summary(121, "INIT-ROW-A"), summary(120, "INIT-ROW-B")];
  const initPage = pageResult(h.listCalls[0], initRows, cursorTo(initRows[1], "", "121"));
  expect(initPage.next_cursor).toEqual({ normalized_query: "", upper_id: "121", last_captured_at_ms: 120, last_id: "120" });
  h.listCalls[0].d.resolve(initPage);
  await waitFor(() => expect(visibleTokens()).toEqual(["INIT-ROW-A", "INIT-ROW-B"]));

  fireEvent.click(loadMoreButton());
  await waitFor(() => expect(h.listCalls.length).toBe(2));
  const staleCall = h.listCalls[1];
  expect(staleCall.cursor).toBe(initPage.next_cursor);

  fireEvent.change(screen.getByLabelText("搜索历史正文"), { target: { value: "新查询" } });
  await waitFor(() => expect(h.listCalls.length).toBe(3));
  const freshCall = h.listCalls[2];
  expect(freshCall.query).toBe("新查询");
  expect(freshCall.cursor).toBeNull();

  const freshRows = [summary(40, "FRESH-TOKEN-A"), summary(39, "FRESH-TOKEN-B"), summary(38, "FRESH-TOKEN-C")];
  const freshPage = pageResult(freshCall, freshRows, cursorTo(freshRows[2], "新查询", "40"));
  expect(freshPage.next_cursor).toEqual({ normalized_query: "新查询", upper_id: "40", last_captured_at_ms: 38, last_id: "38" });
  freshCall.d.resolve(freshPage);
  await waitFor(() => expect(visibleTokens()).toEqual(["FRESH-TOKEN-A", "FRESH-TOKEN-B", "FRESH-TOKEN-C"]));

  const staleRows = [summary(119, "STALE-TOKEN-OLD"), summary(118, "STALE-TOKEN-OLDER")];
  await act(async () => {
    staleCall.d.resolve(pageResult(staleCall, staleRows, cursorTo(staleRows[1], "", "121")));
  });
  expect(visibleTokens()).toEqual(["FRESH-TOKEN-A", "FRESH-TOKEN-B", "FRESH-TOKEN-C"]);
  expect(document.body.textContent).not.toContain("STALE-TOKEN");

  fireEvent.click(loadMoreButton());
  await waitFor(() => expect(h.listCalls.length).toBe(4));
  expect(h.listCalls[3].query).toBe("新查询");
  expect(h.listCalls[3].cursor).toBe(freshPage.next_cursor);
  expect(h.listCalls[3].cursor).toEqual({ normalized_query: "新查询", upper_id: "40", last_captured_at_ms: 38, last_id: "38" });
  expect(h.listCalls[3].cursor).not.toEqual({ normalized_query: "", upper_id: "121", last_captured_at_ms: 118, last_id: "118" });
});
