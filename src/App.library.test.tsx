// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import type { ClipSummary, StatusResult } from "./lib/ipc";
import fixtures from "../tests/fixtures/contracts/response_dtos.json";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke, isTauri: () => false }));
const manage = vi.hoisted(() => vi.fn());
vi.mock("./lib/history-management", () => ({ nativeManagement: { available: true, run: manage } }));
const status = fixtures.status_cases.find(test => test.id === "st_ok")!.value as StatusResult;
const collection = { id: crypto.randomUUID(), name: "读书摘录", items: [{ id: crypto.randomUUID(), text: "甲" }] };
const second = { id: crypto.randomUUID(), name: "示例", items: [] };
const template = { id: crypto.randomUUID(), name: "提炼", body: "{{ 主题 }}\n{{材料}}\n{{主题}}" };
const library = { revision: "4", collections: [collection, second], templates: [template] };
const token = "12345678123442348123123456789012.12345678123442348123123456789013";
const result = { text: "甲", path: null, token: null };
const rows: ClipSummary[] = ["1", "2", "3"].map(id => ({
  id, captured_at_ms: 1, kind: id === "3" ? "png" : "text", preview: "摘要" + id,
  format_names: id === "3" ? ["PNG"] : ["CF_UNICODETEXT"], omitted_format_count: 0,
  payload_bytes: 8, source_process: null, source_confidence: "unknown", favorited: false,
}));
const bridge: DesktopBridge = {
  available: true, status: async () => status, subscribe: async () => () => {}, setEnabled: vi.fn(),
  list: async id => ({ request_id: id, summaries: rows, normalized_query: "", next_cursor: null }),
  getText: async (id, clip_id) => ({ request_id: id, clip_id, text: "完整" + clip_id, next_offset: null }),
  getPngPreview: async () => ({ sourceWidth: 1, sourceHeight: 1, width: 1, height: 1, rgba: new Uint8ClampedArray(4) }),
};

beforeEach(() => {
  // jsdom does not implement the native modal methods.
  Object.assign(HTMLDialogElement.prototype, {
    showModal(this: HTMLDialogElement) { this.open = true; },
    close(this: HTMLDialogElement) { this.open = false; },
  });
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === "share_status_v1") return null;
    if (name === "library_v1" && args.request.op === "load") return library;
    throw new Error("unexpected invocation");
  });
});
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
});

const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const fill = (name: string, value: string) => fireEvent.change(screen.getByLabelText(name), { target: { value } });
const mount = async () => { render(<App bridge={bridge} />); await screen.findByText("摘要1"); };
async function openLibrary() {
  await mount();
  click("集合与模板");
  await screen.findByLabelText("当前集合");
}

it("requires an explicit, preview-bound confirmation before granting access and never persists the credential", async () => {
  await openLibrary();
  expect(screen.queryByRole("button", { name: "确认授权" })).toBeNull();
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  expect(button("确认授权").disabled).toBe(true);
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  expect(invoke).toHaveBeenCalledTimes(3);
  invoke.mockResolvedValueOnce({ ...result, token });
  click("确认授权");
  expect((await screen.findByLabelText("PINFEATHER_TOKEN") as HTMLInputElement).value).toBe(token);
  expect(invoke).toHaveBeenLastCalledWith("deliver_v1", { request: {
    op: "share", revision: "4", collection_id: collection.id, template_id: null, params: {},
  } });
  expect(localStorage.length + sessionStorage.length).toBe(0);
  click("隐藏令牌");
  expect(screen.queryByDisplayValue(token)).toBeNull();
  invoke.mockResolvedValueOnce(null);
  click("撤销授权");
  await screen.findByText("已撤销授权。");
  expect(invoke).toHaveBeenLastCalledWith("revoke_share_v1");
});

it("invalidates a preview on selection changes and refuses template sharing", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  fill("当前集合", second.id);
  expect(screen.queryByLabelText("Markdown 预览")).toBeNull();
  fill("当前集合", collection.id);
  fill("输出模板", template.id);
  expect(button("预览结果").disabled).toBe(true);
  fill("主题", "{{材料}}");
  invoke.mockResolvedValueOnce({ ...result, text: "合成结果" });
  click("预览结果");
  await screen.findByText("合成结果");
  expect(invoke).toHaveBeenLastCalledWith("deliver_v1", { request: {
    op: "preview", revision: "4", collection_id: collection.id, template_id: template.id, params: { 主题: "{{材料}}" },
  } });
  expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  invoke.mockResolvedValueOnce({ ...result, text: "合成结果" });
  click("复制结果");
  await screen.findByText("已复制结果。");
  invoke.mockResolvedValueOnce({ ...result, text: "合成结果", path: "D:\\exports\\example.md" });
  click("导出 Markdown");
  await screen.findByText(/example\.md/);
  expect(invoke.mock.calls.slice(-2).map(call => call[1].request.op)).toEqual(["copy", "export"]);
  fill("主题", "其他");
  expect(screen.queryByLabelText("Markdown 预览")).toBeNull();
});

it("appends full text by ordered IDs only, without sending snippets or PNG", async () => {
  await mount();
  const boxes = screen.getAllByRole("checkbox", { name: /选入集合/ });
  expect(boxes).toHaveLength(2);
  fireEvent.click(boxes[1]);
  fireEvent.click(boxes[0]);
  click("加入集合（2 条）");
  await screen.findByLabelText("当前集合");
  invoke.mockResolvedValueOnce({ ...library, revision: "5", collections: [{ ...collection, items: [
    ...collection.items, { id: crypto.randomUUID(), text: "完整2" }, { id: crypto.randomUUID(), text: "完整1" },
  ] }, second] });
  click("加入当前集合");
  await screen.findByText("完整2");
  expect(invoke).toHaveBeenLastCalledWith("library_v1", { request: {
    op: "append", collection_id: collection.id, revision: "4", clip_ids: ["2", "1"],
  } });
  click("关闭集合与模板");
  expect((boxes[0] as HTMLInputElement).checked).toBe(false);
});

it("keeps edits local until save and never retries a rejected write or echoes raw errors", async () => {
  await openLibrary();
  click("新建集合");
  fill("集合名称", "笔记");
  expect(screen.queryByRole("button", { name: "预览结果" })).toBeNull();
  invoke.mockRejectedValueOnce({ code: "target_changed", message: token });
  click("保存集合");
  await screen.findByText(/版本已变化/);
  expect(invoke).toHaveBeenCalledTimes(3);
  expect(invoke.mock.lastCall![1].request.library.collections[2]).toEqual({ name: "笔记", id: expect.any(String), items: [] });
  expect(screen.getByDisplayValue("笔记")).toBeTruthy();
  expect(document.body.textContent).not.toContain(token);
});

it("rejects malformed templates, missing material and unmatched delimiters before saving", async () => {
  await openLibrary();
  click("新建模板");
  fill("模板名称", "提纲");
  for (const body of ["{{主题}}", "{{材料}} {{bad-name}}", "{{材料}} }}", "{{材料}} {{", "{{{材料}}", "{{材料}} {{" + "A".repeat(41) + "}}"]) {
    fill("模板正文", body);
    expect(button("保存模板").disabled).toBe(true);
  }
  fill("模板正文", "# {{标题}}\n{{材料}}");
  expect(button("保存模板").disabled).toBe(false);
  expect(invoke).toHaveBeenCalledTimes(2);
});

it("does not display a late PNG path under a different selection", async () => {
  await mount();
  click("查看图片");
  await screen.findByRole("img");
  let finish!: (path: string) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("导出 PNG");
  expect(invoke).toHaveBeenCalledExactlyOnceWith("export_png_v1", { request: { clip_id: "3" } });
  fireEvent.click(screen.getAllByRole("button", { name: "查看正文" })[0]);
  await screen.findByText("完整1");
  await act(async () => finish("D:\\exports\\sample.png"));
  expect(screen.queryByText(/sample\.png/)).toBeNull();
});

it.each([{ readOnlyView: true }, { panel: { hide: vi.fn() } }])("leaves panels and read-only views outside the library", async props => {
  render(<App bridge={bridge} {...props} />);
  await screen.findByText("摘要1");
  expect(screen.queryByRole("button", { name: "集合与模板" })).toBeNull();
  expect(screen.queryAllByRole("checkbox", { name: /选入集合/ })).toHaveLength(0);
  expect(invoke).not.toHaveBeenCalled();
});

it("drops the credential on close and still offers revocation after reopening", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  invoke.mockResolvedValueOnce({ ...result, token });
  click("确认授权");
  await screen.findByDisplayValue(token);
  click("关闭集合与模板");
  expect(screen.queryByRole("dialog")).toBeNull();
  invoke.mockResolvedValueOnce(library).mockResolvedValueOnce(collection.name);
  click("集合与模板");
  await screen.findByRole("button", { name: "撤销授权" });
  expect(screen.queryByDisplayValue(token)).toBeNull();
});

it("does not confirm a stale write, or keep authorization after a successful save", async () => {
  await mount();
  invoke.mockResolvedValueOnce(library).mockResolvedValueOnce(collection.name);
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  click("添加材料");
  fill("材料正文", "  let i = 1;  ");
  invoke.mockResolvedValueOnce(library);
  click("保存材料");
  await screen.findByRole("alert");
  expect(screen.getByDisplayValue("let i = 1;")).toBeTruthy();
  const saved = invoke.mock.calls.find(([, args]) => args?.request?.op === "save")![1].request.library;
  expect(saved.collections[0].items[1].text).toBe("  let i = 1;  ");
  invoke.mockResolvedValueOnce({ ...saved, revision: "5" });
  click("保存材料");
  await screen.findByText("已保存。");
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
  click("上移第 2 条材料");
  expect(invoke.mock.lastCall![1].request.library.collections[0].items[0].text).toBe("  let i = 1;  ");
  await screen.findByRole("alert");
});

it("requires confirmation before removing a collection, including all of its materials", async () => {
  await openLibrary();
  click("编辑集合");
  click("删除集合");
  expect(invoke).toHaveBeenCalledTimes(2);
  click("取消删除");
  expect(invoke).toHaveBeenCalledTimes(2);
  click("删除集合");
  invoke.mockResolvedValueOnce({ ...library, collections: [second], revision: "5" });
  click("确认删除集合");
  expect(invoke).toHaveBeenLastCalledWith("library_v1", { request: {
    op: "save", library: { ...library, collections: [second] },
  } });
  await screen.findByText("已保存。");
  expect(screen.queryByText(collection.name)).toBeNull();
});

it("never displays a non-v4 token and keeps revocation available on an unknown outcome", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  const badToken = token.replace("4234", "1234");
  invoke.mockResolvedValueOnce({ ...result, token: badToken });
  click("确认授权");
  await screen.findByRole("alert");
  expect(screen.queryByDisplayValue(badToken)).toBeNull();
  invoke.mockResolvedValueOnce(false);
  click("撤销授权");
  await screen.findByRole("alert");
  expect(button("撤销授权").disabled).toBe(false);
});

it("removes the credential when the document becomes hidden", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  invoke.mockResolvedValueOnce({ ...result, token });
  click("确认授权");
  await screen.findByDisplayValue(token);
  vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  fireEvent(document, new Event("visibilitychange"));
  expect(screen.queryByDisplayValue(token)).toBeNull();
  expect(button("撤销授权").disabled).toBe(false);
});

it("reports PNG failures without leaking transport details", async () => {
  await mount();
  click("查看图片");
  await screen.findByRole("img");
  invoke.mockRejectedValueOnce({ code: "invalid_input", message: token });
  click("导出 PNG");
  expect((await screen.findByRole("alert")).textContent).toContain("PNG");
  expect(document.body.textContent).not.toContain(token);
});

it("resynchronizes an active grant after a rejected append without replaying the write", async () => {
  await mount();
  fireEvent.click(screen.getAllByRole("checkbox", { name: /选入集合/ })[0]);
  invoke.mockResolvedValueOnce(library).mockResolvedValueOnce(collection.name);
  click("加入集合（1 条）");
  await screen.findByText(/只读授权中/);
  invoke.mockRejectedValueOnce({ code: "capacity_exceeded" }).mockResolvedValueOnce(null);
  click("加入当前集合");
  expect((await screen.findByRole("alert")).textContent).toContain("超出容量");
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  expect(invoke.mock.calls.filter(([, args]) => args?.request?.op === "append")).toHaveLength(1);
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
});

it("keeps revocation available if both the save and status read fail", async () => {
  await mount();
  invoke.mockResolvedValueOnce(library).mockResolvedValueOnce(collection.name);
  click("集合与模板");
  await screen.findByText(/只读授权中/);
  click("编辑集合");
  invoke.mockRejectedValueOnce({ code: "busy" }).mockRejectedValueOnce(new Error("offline"));
  click("保存集合");
  await screen.findByRole("alert");
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.getByText(/授权状态未知/)).toBeTruthy();
  expect(button("撤销授权").disabled).toBe(false);
});

it.each(["delete", "clear"])("removes deleted selections after a successful %s", async action => {
  const paused: StatusResult = { ...status, state: "paused", queue: { items: 0, bytes: 0 },
    capture: { ...status.capture, user_enabled: false, admission_open: false } };
  const api: DesktopBridge = { ...bridge, status: async () => paused };
  render(<App bridge={api} />);
  const boxes = await screen.findAllByRole("checkbox", { name: /选入集合/ });
  fireEvent.click(boxes[0]);
  fireEvent.click(boxes[1]);
  fireEvent.click(screen.getAllByRole("button", { name: "查看正文" })[0]);
  await screen.findByText("完整1");
  click(action === "delete" ? "删除选中条目" : "清空未收藏历史");
  let finish!: (value: unknown) => void;
  manage.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("确认删除");
  expect(button("加入集合（2 条）")).toBeTruthy();
  await act(async () => finish({ deleted: action === "delete" ? 1 : 2, favorites: 0, items: 0, backup_path: null }));
  expect(screen.queryByRole("button", { name: "加入集合（2 条）" })).toBeNull();
  if (action === "delete") {
    click("加入集合（1 条）");
    await screen.findByLabelText("当前集合");
    invoke.mockRejectedValueOnce({ code: "not_found" });
    click("加入当前集合");
    expect(invoke.mock.lastCall![1].request.clip_ids).toEqual(["2"]);
    await screen.findByRole("alert");
  } else expect(screen.queryByRole("button", { name: /加入集合/ })).toBeNull();
});

it.each(["delete", "clear"])("discards cached picks after a committed %s times out and history refreshes", async action => {
  const paused: StatusResult = { ...status, state: "paused", queue: { items: 0, bytes: 0 },
    capture: { ...status.capture, user_enabled: false, admission_open: false } };
  let current = rows;
  const api: DesktopBridge = { ...bridge, status: async () => paused,
    list: async id => ({ request_id: id, summaries: current, normalized_query: "", next_cursor: null }) };
  render(<App bridge={api} />);
  const boxes = await screen.findAllByRole("checkbox", { name: /选入集合/ });
  fireEvent.click(boxes[0]);
  fireEvent.click(boxes[1]);
  fireEvent.click(screen.getAllByRole("button", { name: "查看正文" })[0]);
  await screen.findByText("完整1");
  click(action === "delete" ? "删除选中条目" : "清空未收藏历史");
  manage.mockImplementationOnce(async () => {
    current = action === "delete" ? rows.slice(1) : [];
    throw { code: "timeout" };
  });
  click("确认删除");
  expect((await screen.findByRole("alert")).textContent).toContain("操作未确认完成");
  click("刷新");
  await waitFor(() => expect(screen.queryByText("摘要1")).toBeNull());
  expect(screen.queryByRole("button", { name: "加入集合（2 条）" })).toBeNull();
  if (action === "delete") click("加入集合（1 条）");
  else {
    expect(screen.queryByRole("button", { name: /加入集合/ })).toBeNull();
    click("集合与模板");
  }
  await screen.findByLabelText("当前集合");
  expect(screen.queryByText("摘要1")).toBeNull();
});

async function uncertainRemoval(action: "delete" | "clear") {
  const paused: StatusResult = { ...status, state: "paused", queue: { items: 0, bytes: 0 },
    capture: { ...status.capture, user_enabled: false, admission_open: false } };
  const pending: Array<{ finish(items: ClipSummary[]): void; fail(): void }> = [];
  const list = vi.fn<DesktopBridge["list"]>(async request_id => new Promise((resolve, reject) => {
    pending.push({
      finish: summaries => resolve({ request_id, summaries, normalized_query: "", next_cursor: null }),
      fail: () => reject({ code: "timeout" }),
    });
  }));
  list.mockImplementationOnce(bridge.list);
  render(<App bridge={{ ...bridge, status: async () => paused, list }} />);
  const boxes = await screen.findAllByRole("checkbox", { name: /选入集合/ });
  fireEvent.click(boxes[0]);
  fireEvent.click(boxes[1]);
  fireEvent.click(screen.getAllByRole("button", { name: "查看正文" })[0]);
  await screen.findByText("完整1");
  click(action === "delete" ? "删除选中条目" : "清空未收藏历史");
  let timeout!: () => void;
  manage.mockImplementationOnce(() => new Promise((_, reject) => { timeout = () => reject({ code: "timeout" }); }));
  click("确认删除");
  return { pending, timeout: () => act(async () => timeout()) };
}

it.each(["delete", "clear"] as const)("blocks stale picks across a %s timeout, failed auto-refresh and retry", async action => {
  const h = await uncertainRemoval(action);
  await h.timeout();
  expect(screen.getByText(/操作未确认完成/)).toBeTruthy();
  const stale = () => screen.queryByRole<HTMLInputElement>("checkbox", { name: "选入集合 · 历史 1" });
  if (stale()) fireEvent.click(stale()!);
  expect(screen.queryByRole("button", { name: "加入集合（2 条）" })).toBeNull();
  expect(stale()?.disabled ?? true).toBe(true);
  expect(h.pending).toHaveLength(1);
  await act(async () => h.pending[0].fail());
  expect(stale()?.disabled ?? true).toBe(true);
  expect(button("刷新").disabled).toBe(false);
  click("刷新");
  expect(stale()?.disabled ?? true).toBe(true);
  await act(async () => h.pending[1].finish(action === "delete" ? rows.slice(1) : []));
  expect(stale()).toBeNull();
  if (action === "delete") {
    expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "选入集合 · 历史 2" }).checked).toBe(true);
    click("加入集合（1 条）");
  } else {
    expect(screen.queryByRole("button", { name: /加入集合/ })).toBeNull();
    click("集合与模板");
  }
  await screen.findByLabelText("当前集合");
  expect(screen.queryByText("摘要1")).toBeNull();
});

it("restores a surviving favorite after clear confirmation using only its fresh summary", async () => {
  const h = await uncertainRemoval("clear");
  await h.timeout();
  expect(screen.queryByRole("button", { name: /加入集合/ })).toBeNull();
  await act(async () => h.pending[0].finish([{ ...rows[1], favorited: true, preview: "核对后的收藏" }]));
  expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "选入集合 · 历史 2" }).checked).toBe(true);
  click("加入集合（1 条）");
  await screen.findByLabelText("当前集合");
  expect(screen.queryByText("摘要1")).toBeNull();
  expect(screen.queryByText("摘要2")).toBeNull();
  expect(screen.getAllByText("核对后的收藏")).toHaveLength(2);
});

it("cannot revive a deleted pick through a pre-timeout response even after a failed replacement", async () => {
  const h = await uncertainRemoval("delete");
  click("刷新");
  expect(h.pending).toHaveLength(1);
  await h.timeout();
  expect(h.pending).toHaveLength(2);
  await act(async () => h.pending[1].fail());
  await act(async () => h.pending[0].finish(rows));
  expect(screen.queryByText("摘要1")).toBeNull();
  expect(button("刷新").disabled).toBe(false);
  click("刷新");
  await act(async () => h.pending[2].finish(rows));
  const box = screen.getByRole<HTMLInputElement>("checkbox", { name: "选入集合 · 历史 1" });
  expect(box.checked).toBe(false);
  expect(box.disabled).toBe(false);
  fireEvent.click(box);
  expect(button("加入集合（2 条）")).toBeTruthy();
});

it("omits all material actions in measurement mode including PNG export", async () => {
  const api: DesktopBridge = { ...bridge, measurement: {
    start: async () => ({ schema: 1, run_id: "test", attempt: "1", window: "1", session: null, model: "1" }),
    stop: async () => {}, invalidate: async () => {}, ack: async () => {},
    list: async (_, _generation, _sequence, id) => ({ result: await bridge.list(id, null), receipt: null }),
  } };
  render(<App bridge={api} />);
  await screen.findByText("摘要1");
  click("查看图片");
  await screen.findByRole("img");
  expect(screen.queryByRole("button", { name: "集合与模板" })).toBeNull();
  expect(screen.queryByRole("button", { name: "导出 PNG" })).toBeNull();
  expect(screen.queryAllByRole("checkbox", { name: /选入集合/ })).toHaveLength(0);
  expect(invoke).not.toHaveBeenCalled();
});

it("suppresses pending credentials across a hide and restore cycle", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  let finish!: (value: unknown) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("确认授权");
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  fireEvent(document, new Event("visibilitychange"));
  hidden.mockReturnValue(false);
  fireEvent(document, new Event("visibilitychange"));
  await act(async () => finish({ ...result, token }));
  expect(screen.queryByDisplayValue(token)).toBeNull();
  expect(button("撤销授权").disabled).toBe(false);
});

it("treats names from Object.prototype as required literal parameter keys", async () => {
  await mount();
  const special = { ...template, body: "{{材料}}{{__proto__}}{{constructor}}{{toString}}" };
  invoke.mockResolvedValueOnce({ ...library, templates: [special] });
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  fill("输出模板", special.id);
  const entries = [["__proto__", "甲"], ["constructor", "乙"], ["toString", "丙"]];
  for (const [name, value] of entries) {
    expect(button("预览结果").disabled).toBe(true);
    expect((screen.getByLabelText(name) as HTMLInputElement).value).toBe("");
    fill(name, value);
  }
  invoke.mockResolvedValueOnce(result);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  const params = invoke.mock.lastCall![1].request.params;
  expect(Object.entries(JSON.parse(JSON.stringify(params)))).toEqual(entries);
});

it("does not authorize on an invalid preview response", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce({ ...result, token });
  click("预览结果");
  await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
  expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  expect(screen.queryByDisplayValue(token)).toBeNull();
});
