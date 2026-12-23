// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import type { ClipSummary, StatusResult } from "./lib/ipc";
import type { CollectionReceipt } from "./lib/lan";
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
const plainPreview = { ...result, share_generation: "18446744073709551614" };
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

it("lets only the main library nominate or clear a destination for panel collection", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(null);
  click("面板快捷收集");
  await screen.findByText("未指定快捷集合。");
  invoke.mockResolvedValueOnce(null);
  click("指定此集合");
  await screen.findByText("快捷集合为「读书摘录」。");
  expect(invoke).toHaveBeenLastCalledWith("choose_collection_v1", {
    request: { op: "set", revision: "4", collection_id: collection.id },
  });
  invoke.mockResolvedValueOnce(null);
  click("取消指定");
  await screen.findByText("未指定快捷集合。");
  expect(invoke).toHaveBeenLastCalledWith("choose_collection_v1", { request: { op: "clear", revision: "4" } });
});

it("ends a deferred search if the background history check fails", async () => {
  let state: StatusResult = {...status, state:"paused", services:{...status.services, storage:"starting"},
    capture:{...status.capture, user_enabled:false,admission_open:false}};
  let notify = () => {};
  render(<App bridge={{...bridge, status:async()=>state, subscribe:async(name,handler)=>{
    if(name==="status_changed") notify=handler;
    return ()=>{};
  }}}/>);
  await screen.findByText(/正在检查历史记录/);
  fill("搜索历史正文","第一篇");
  await act(async()=>{await new Promise(resolve=>setTimeout(resolve,75));});
  state={...state, state:"failed", revision:"8",services:{...state.services, storage:"failed"}};
  await act(async()=>notify());
  await screen.findByText(/历史检查失败/);
  expect(button("刷新").disabled).toBe(false);
  expect(screen.queryByText("正在读取历史…")).toBeNull();
});

it("keeps controls closed during history checks and retries a stale first page even for an empty library", async () => {
  const paused: StatusResult = {
    ...status, state: "paused", capture: {...status.capture, user_enabled:false, admission_open:false},
    history: {...status.history, items:0, payload_bytes:0, favorites:0},
  };
  let current: StatusResult = {...paused, services:{...paused.services,storage:"starting"}};
  let notify = () => {};
  const list = vi.fn<DesktopBridge["list"]>().mockRejectedValueOnce({code:"timeout"})
    .mockImplementation(async request_id=>({request_id, summaries:[], normalized_query:"", next_cursor:null}));
  const api: DesktopBridge = {...bridge, list, status:async()=>current, subscribe:async(name, handler)=>{
    if(name==="status_changed") notify=handler;
    return ()=>{};
  }};
  render(<App bridge={api}/>);
  await screen.findByText(/正在检查历史记录/);
  expect(button("开始收录").disabled).toBe(true);
  expect(button("集合与模板").disabled).toBe(true);
  expect(button("展开规则").disabled).toBe(true);
  current = {...paused,revision:"5"};
  await act(async () => { notify(); });
  await screen.findByText(/暂无历史/);
  expect(button("开始收录").disabled).toBe(false);
  expect(button("集合与模板").disabled).toBe(false);
  expect(screen.queryByText(/正在检查历史记录/)).toBeNull();
  expect(list).toHaveBeenCalledTimes(2);
});

it("requires an explicit, preview-bound confirmation before granting access and never persists the credential", async () => {
  await openLibrary();
  expect(screen.queryByRole("button", { name: "确认授权" })).toBeNull();
  invoke.mockResolvedValueOnce(plainPreview);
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
    share_generation: plainPreview.share_generation,
  } });
  expect(localStorage.length + sessionStorage.length).toBe(0);
  click("隐藏令牌");
  expect(screen.queryByDisplayValue(token)).toBeNull();
  invoke.mockResolvedValueOnce(null);
  click("撤销授权");
  await screen.findByText("已撤销授权。");
  expect(invoke).toHaveBeenLastCalledWith("revoke_share_v1");
  expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  expect(button("预览结果").disabled).toBe(false);
});

it("invalidates a preview on selection changes and refuses template sharing", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce(plainPreview);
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

it("mixed materials preserve order, request thumbnails individually and restrict tool access", async () => {
  await mount();
  const image = { id: crypto.randomUUID(), text: "", png: { id: crypto.randomUUID(), bytes: 88, crc32: 42 } };
  const saved = { ...library, revision: "5", collections: [{ ...collection, items: [
    ...collection.items, image, { id: crypto.randomUUID(), text: "完整2" },
  ] }] };
  fireEvent.click(screen.getByLabelText("选入集合 · 历史 3"));
  fireEvent.click(screen.getByLabelText("选入集合 · 历史 2"));
  click("加入集合（2 条）");
  await screen.findByLabelText("当前集合");
  invoke.mockResolvedValueOnce(saved);
  click("加入当前集合");
  await screen.findByText("完整2");
  expect(invoke).toHaveBeenLastCalledWith("library_v1", { request: {
    op: "append_mixed", collection_id: collection.id, revision: "4", clip_ids: ["3", "2"], png_ids: ["3"],
  } });
  const mixed = { ...result, text: "甲\n\n[图片 1]\n\n完整2", images: [{ item_id: image.id, offset: 3 }] };
  invoke.mockResolvedValueOnce(mixed);
  click("预览结果");
  const preview = await screen.findByLabelText("图文预览");
  expect(screen.queryByText("授权只读访问")).toBeNull();
  expect(invoke).toHaveBeenCalledTimes(4);
  invoke.mockResolvedValueOnce({ source_width: 1, source_height: 1, width: 1, height: 1, rgba_base64: "AQIDBA==" });
  fireEvent.click(within(preview).getByRole("button", { name: "查看图片 1" }));
  await screen.findByRole("img", { name: "PNG 缩略图" });
  expect(invoke).toHaveBeenLastCalledWith("material_thumbnail_v1", { request: { revision: "5", item_id: image.id } });
  invoke.mockResolvedValueOnce({ ...mixed, path: "D:\\exports\\example.html" });
  click("导出 HTML");
  await screen.findByText(/example\.html/);
  invoke.mockResolvedValueOnce(mixed);
  click("复制图文");
  await screen.findByText(/已复制图文/);
});

it("offers an explicit PNG choice for a history row with both formats", async () => {
  const dual = { ...rows[0], format_names: ["CF_UNICODETEXT", "PNG"] };
  render(<App bridge={{ ...bridge, list: async id => ({
    request_id: id, summaries: [dual], normalized_query: "", next_cursor: null,
  }) }} />);
  fireEvent.click(await screen.findByLabelText("选入集合 · 历史 1"));
  click("加入集合（1 条）");
  const format = await screen.findByLabelText("历史 1 的材料格式") as HTMLSelectElement;
  expect(format.value).toBe("text");
  invoke.mockRejectedValueOnce({ code: "invalid_input" });
  click("加入当前集合");
  await waitFor(() => expect(invoke).toHaveBeenLastCalledWith("library_v1", { request: {
    op: "append_mixed", collection_id: collection.id, revision: "4", clip_ids: ["1"], png_ids: [],
  } }));
  await waitFor(() => expect(button("加入当前集合").disabled).toBe(false));
  fill("历史 1 的材料格式", "png");
  invoke.mockRejectedValueOnce({ code: "capacity_exceeded" });
  click("加入当前集合");
  await screen.findByText(/图片每张 8 MiB/);
  expect(invoke).toHaveBeenLastCalledWith("library_v1", { request: {
    op: "append_mixed", collection_id: collection.id, revision: "4", clip_ids: ["1"], png_ids: ["1"],
  } });
});

it("appends full text by ordered IDs only, without sending snippets or PNG", async () => {
  await mount();
  const boxes = screen.getAllByRole("checkbox", { name: /选入集合/ });
  expect(boxes).toHaveLength(3);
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
    op: "append_mixed", collection_id: collection.id, revision: "4", clip_ids: ["2", "1"], png_ids: [],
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
  invoke.mockResolvedValueOnce(plainPreview);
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
  invoke.mockResolvedValueOnce(plainPreview);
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
  invoke.mockResolvedValueOnce(plainPreview);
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
  expect(invoke.mock.calls.filter(([, args]) => args?.request?.op === "append_mixed")).toHaveLength(1);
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

it("prunes stale picks across searches and an open dialog without dropping surviving picks", async () => {
  let prune: ((ids: Set<string>) => void) | undefined;
  const onPruned = async (listener: (ids: Set<string>) => void) => { prune = listener; return () => {}; };
  const api = { ...bridge, onPruned, list: async (id: string, _cursor: unknown, query = "") => ({
    request_id: id, summaries: query ? [rows[1]] : rows, normalized_query: query, next_cursor: null,
  }) };
  render(<App bridge={api} />);
  fireEvent.click(await screen.findByLabelText("选入集合 · 历史 1"));
  fill("搜索历史正文", "2");
  fireEvent.click(await screen.findByLabelText("选入集合 · 历史 2"));
  click("加入集合（2 条）");
  await screen.findByLabelText("当前集合");
  expect(screen.getByText("摘要1")).toBeTruthy();
  act(() => prune?.(new Set(["1", "500"])));
  expect(screen.queryByText("摘要1")).toBeNull();
  click("加入当前集合");
  expect(invoke.mock.lastCall![1].request.clip_ids).toEqual(["2"]);
  await screen.findByRole("alert");
});

it("keeps an active tag draft when a new capture arrives and drops it if the edited clip is pruned", async () => {
  const listeners: Record<string, () => void> = {};
  let prune: ((ids: Set<string>) => void) | undefined;
  const api = { ...bridge,
    subscribe: async (name: string, callback: () => void) => { listeners[name] = callback; return () => {}; },
    onPruned: async (callback: (ids: Set<string>) => void) => { prune = callback; return () => {}; },
  };
  invoke.mockImplementation(async (_name, {request}) => request.op === "clip_tags"
    ? {op:"clip_tags", value:{clip_id:"1", tags:[]}} : {op:"tags", value:[]});
  render(<App bridge={api} />);
  fireEvent.click((await screen.findAllByRole("button", { name: "查看正文" }))[0]);
  await screen.findByText("完整1");
  click("编辑标签");
  await screen.findByLabelText("新标签");
  fill("新标签", "草稿");
  await act(async () => listeners.history_changed());
  expect((screen.getByLabelText("新标签") as HTMLInputElement).value).toBe("草稿");
  act(() => prune?.(new Set(["1"])));
  expect(screen.queryByLabelText("新标签")).toBeNull();
  expect(screen.queryByText("完整1")).toBeNull();
});

it("undoes the exact Double Copy id outside the current search without toggling the selected row", async () => {
  let star!: (id: string) => void;
  const setFavorite = vi.fn<NonNullable<DesktopBridge["setFavorite"]>>(async (request_id, clip_id, favorited) =>
    ({request_id,clip_id,favorited,revision:"2",changed:true}));
  render(<App bridge={{ ...bridge, setFavorite, onAutoFavorite:async listener => { star=listener; return () => {}; } }} />);
  fireEvent.click((await screen.findAllByRole("button", {name:"查看正文"}))[0]);
  await screen.findByText("完整1");
  act(() => star("999"));
  click("撤销自动收藏");
  await waitFor(() => expect(setFavorite).toHaveBeenCalledWith(expect.any(String), "999", false));
  expect(screen.getByText("完整1")).toBeTruthy();
  expect(screen.queryByRole("button", {name:"撤销自动收藏"})).toBeNull();
});

it.each(["confirmed","timeout","read_failed"])("holds the tag draft if history_changed arrives before the rename reply (%s)", async mode => {
  let changed!: () => void;
  let finish!: () => void;
  let name = "旧名";
  const tags = () => ({op:"tags",value:[{name,count:1}]});
  const api: DesktopBridge = { ...bridge,
    subscribe: async (event, listener) => { if(event==="history_changed") changed=listener; return ()=>{}; },
    search: async (request_id,_cursor,normalized_query,_favorites,filters)=>({
      request_id,normalized_query,next_cursor:null,summaries:filters.tag===name?[rows[0]]:[],
    }),
  };
  invoke.mockImplementation(async (_cmd,{request})=>{
    if (request.op==="tags") {
      if (name==="新名" && mode==="read_failed") throw new Error("cannot verify tags");
      return tags();
    }
    if (request.op==="clip_tags") return {op:"clip_tags",value:{clip_id:"1",tags:[name]}};
    if (request.op==="rename_tag") return new Promise((resolve,reject)=>{
      name=request.replacement;
      finish=()=>mode==="confirmed" ? resolve(tags()) : reject({code:"timeout"});
    });
    throw new Error("unexpected invocation "+request.op);
  });
  render(<App bridge={api}/>);
  await screen.findByText("摘要1");
  click("高级搜索");
  click("选择标签");
  fireEvent.click(await screen.findByRole("button",{name:"筛选 旧名，1 条"}));
  click("应用筛选");
  fireEvent.click(await screen.findByRole("button",{name:"查看正文"}));
  await screen.findByText("完整1");
  click("编辑标签");
  await screen.findByLabelText("新标签");
  fill("新标签","尚未添加");
  click("高级搜索");
  click("选择标签");
  fireEvent.click(await screen.findByRole("button",{name:"管理此标签"}));
  fill("新的标签名","新名");
  click("重命名");
  click("确认重命名");
  await act(async()=>changed());
  await act(async()=>finish());
  expect((screen.getByLabelText("新标签") as HTMLInputElement).value).toBe("尚未添加");
  if(mode==="read_failed")expect(screen.queryByText("#旧名")).toBeNull();
  else expect(screen.getByText("#新名")).toBeTruthy();
  if(mode!=="confirmed") expect(screen.getByText(/保存结果未确认/)).toBeTruthy();
  expect(invoke.mock.calls.filter(([,payload])=>payload.request.op==="rename_tag")).toHaveLength(1);
});

it("retires the automatic undo if a user changes the same favorite again", async () => {
  let star!: (id: string) => void;
  let rev=0;
  const setFavorite=vi.fn<NonNullable<DesktopBridge["setFavorite"]>>(async (request_id,clip_id,favorited)=>
    ({request_id,clip_id,favorited,revision:String(++rev),changed:true}));
  const api: DesktopBridge = { ...bridge,setFavorite,onAutoFavorite:async cb=>{star=cb;return ()=>{};},
    list:async id=>({request_id:id,normalized_query:"",next_cursor:null,summaries:[{...rows[0],favorited:true}]}) };
  render(<App bridge={api}/>);
  fireEvent.click(await screen.findByRole("button",{name:"查看正文"}));
  await screen.findByText("完整1");
  act(()=>star("1"));
  expect(button("撤销自动收藏")).toBeTruthy();
  click("取消收藏");
  await screen.findByRole("button",{name:"收藏"});
  click("收藏");
  await screen.findByRole("button",{name:"取消收藏"});
  expect(screen.queryByRole("button",{name:"撤销自动收藏"})).toBeNull();
  expect(setFavorite).toHaveBeenCalledTimes(2);
});

it("keeps surviving picks when a confirmed retention change prunes only the oldest row", async () => {
  const paused: StatusResult={...status,state:"paused",queue:{items:0,bytes:0},
    capture:{...status.capture,user_enabled:false,admission_open:false}};
  let prune!: (ids:Set<string>)=>void;
  const api={...bridge,status:async()=>paused,
    onPruned:async (cb:(ids:Set<string>)=>void)=>{prune=cb;return ()=>{};}};
  const policy={enabled:true,max_days:0,max_items:2,max_payload_bytes:268435456};
  invoke.mockImplementation(async (_name,{request})=>{
    if(request.op==="load")return {op:"settings",value:{policy,double_copy:false}};
    if(request.op==="preview")return {op:"preview",value:{token:"8f19fb24-c951-4df6-8d9e-2f970115e270",policy,
      remove_items:1,remove_bytes:8,can_apply:true,usage:{items:3,payload_bytes:24,favorites:0}}};
    if(request.op==="apply"){prune(new Set(["1"]));return {op:"applied",value:{items:2,payload_bytes:16,favorites:0}};}
    throw new Error("unexpected request");
  });
  render(<App bridge={api}/>);
  fireEvent.click(await screen.findByLabelText("选入集合 · 历史 1"));
  fireEvent.click(screen.getByLabelText("选入集合 · 历史 2"));
  click("展开规则");
  fireEvent.click(await screen.findByRole("button",{name:"预览保留规则"}));
  fireEvent.click(await screen.findByRole("button",{name:"确认应用并永久删除"}));
  await screen.findByText(/已保存规则，本次清理 1 条/);
  expect(button("加入集合（1 条）")).toBeTruthy();
  expect((screen.getByLabelText("选入集合 · 历史 2") as HTMLInputElement).checked).toBe(true);
});

it("retains ordered library picks when enabling Double Copy", async () => {
  const paused: StatusResult = { ...status, state:"paused", queue:{items:0,bytes:0},
    capture:{...status.capture,user_enabled:false,admission_open:false} };
  const policy = {enabled:false,max_days:0,max_items:10000,max_payload_bytes:268435456};
  invoke.mockImplementation(async (_name,{request}) => ({op:"settings",value:{policy,double_copy:!!request.enabled}}));
  render(<App bridge={{ ...bridge, status: async () => paused }} />);
  fireEvent.click(await screen.findByLabelText("选入集合 · 历史 2"));
  click("展开规则");
  fireEvent.click(await screen.findByLabelText("连续复制收藏"));
  await screen.findByText("已开启连续复制收藏。");
  expect(button("加入集合（1 条）")).toBeTruthy();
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
  invoke.mockResolvedValueOnce(plainPreview);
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

it.each([result, { ...result, share_generation: "01" }, { ...result, share_generation: "18446744073709551616" }])(
  "requires an exact host generation on a plain preview before offering access", async invalid => {
    await openLibrary();
    invoke.mockResolvedValueOnce(invalid);
    click("预览结果");
    await screen.findByRole("alert");
    expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  }
);

it("does not authorize on an invalid preview response", async () => {
  await openLibrary();
  invoke.mockResolvedValueOnce({ ...plainPreview, token });
  click("预览结果");
  await waitFor(() => expect(screen.getByRole("alert")).toBeTruthy());
  expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  expect(screen.queryByDisplayValue(token)).toBeNull();
});

const invalidations = [
  ["confirmed collection", { collection_id: second.id, revision: "5" }],
  ["unconfirmed import", null],
] as const;

async function mountReceivingLibrary() {
  let receive!: (receipt: CollectionReceipt | null) => void;
  render(<App bridge={{ ...bridge, onLibraryReceived: async cb => { receive = cb; return () => {}; } }} />);
  await screen.findByText("摘要1");
  return (receipt: CollectionReceipt | null) => act(() => receive(receipt));
}

function holdNextReply<T>() {
  let resolve!: (value: T) => void;
  invoke.mockImplementationOnce(() => new Promise<T>(finish => { resolve = finish; }));
  return (value: T) => act(async () => resolve(value));
}

async function openDynamicOutput() {
  const dynamic = { ...template, body: "{{@clipboard}}\n{{材料}}\n{{主题}}" };
  invoke.mockResolvedValueOnce({ ...library, templates: [dynamic] });
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  fill("输出模板", dynamic.id);
  fill("主题", "保留的参数");
}

it.each(invalidations)("clears rendered dynamic text and its actions on %s", async (_, event) => {
  const invalidate = await mountReceivingLibrary();
  await openDynamicOutput();
  const dynamic = { ticket: crypto.randomUUID(), text: "先前动态预览的敏感正文" };
  invoke.mockResolvedValueOnce(dynamic);
  click("读取当前剪贴板并预览");
  await screen.findByText(dynamic.text);
  expect(button("复制结果")).toBeTruthy();
  expect(button("导出 Markdown")).toBeTruthy();

  invoke.mockResolvedValueOnce({ path: null });
  invalidate(event);
  expect(screen.getByText(/已清除交付预览/)).toBeTruthy();
  expect(screen.queryByText(dynamic.text)).toBeNull();
  expect(screen.queryByRole("button", { name: "复制结果" })).toBeNull();
  expect(screen.queryByRole("button", { name: "导出 Markdown" })).toBeNull();
  expect(screen.getByDisplayValue("保留的参数")).toBeTruthy();
  expect(invoke).toHaveBeenLastCalledWith("dynamic_template_v1", { request: { op: "discard", ticket: dynamic.ticket } });
});

it.each(invalidations)("discards a dynamic receipt returned after %s", async (_, event) => {
  const invalidate = await mountReceivingLibrary();
  await openDynamicOutput();
  const dynamic = { ticket: crypto.randomUUID(), text: "迟到的动态敏感正文" };
  const finish = holdNextReply<typeof dynamic>();
  click("读取当前剪贴板并预览");
  expect(screen.getByText("正在生成本地预览…")).toBeTruthy();

  invalidate(event);
  const clearedPending = screen.queryByText("正在生成本地预览…") === null;
  invoke.mockResolvedValueOnce({ path: null });
  await finish(dynamic);
  expect(screen.queryByText(dynamic.text)).toBeNull();
  expect(clearedPending).toBe(true);
  expect(button("读取当前剪贴板并预览").disabled).toBe(false);
  expect(screen.queryByRole("button", { name: "复制结果" })).toBeNull();
  expect(invoke).toHaveBeenLastCalledWith("dynamic_template_v1", { request: { op: "discard", ticket: dynamic.ticket } });
});

it.each(invalidations)("ignores an ordinary delivery preview returned after %s", async (_, event) => {
  const invalidate = await mountReceivingLibrary();
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  const finish = holdNextReply<typeof plainPreview>();
  click("预览结果");
  expect(screen.getByText("正在处理…")).toBeTruthy();
  invalidate(event);
  await finish({ ...plainPreview, text: "迟到的普通预览" });
  expect(screen.queryByText("迟到的普通预览")).toBeNull();
  expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  expect(screen.queryByRole("button", { name: "复制结果" })).toBeNull();
  expect(button("预览结果").disabled).toBe(false);
});

async function pendingGrant() {
  const invalidate = await mountReceivingLibrary();
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  invoke.mockResolvedValueOnce(plainPreview);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  const finish = holdNextReply<{ text: string; path: null; token: string }>();
  click("确认授权");
  return { invalidate, finish };
}

it.each(invalidations)("ignores a share receipt and token returned after %s", async (_, event) => {
  const { invalidate, finish } = await pendingGrant();
  expect(invoke).toHaveBeenLastCalledWith("deliver_v1", { request: {
    op: "share", revision: "4", collection_id: collection.id, template_id: null, params: {},
    share_generation: plainPreview.share_generation,
  } });
  invalidate(event);
  invoke.mockResolvedValueOnce(null);
  await finish({ ...result, token });
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  expect(invoke.mock.calls.some(c => c[0] === "revoke_share_v1")).toBe(false);
  expect(screen.queryByLabelText("PINFEATHER_TOKEN")).toBeNull();
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
});

it("does not revoke a fresh grant when a delayed timeout notice overtakes the confirmation", async () => {
  const { invalidate, finish } = await pendingGrant();
  invalidate(null);
  invoke.mockResolvedValueOnce(collection.name);
  await finish({ ...result, token });
  expect(invoke.mock.calls.some(c => c[0] === "revoke_share_v1")).toBe(false);
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  expect(screen.getByText(/只读授权中/)).toBeTruthy();
  expect(screen.queryByLabelText("PINFEATHER_TOKEN")).toBeNull();
  expect(button("撤销授权").disabled).toBe(false);
});

it("keeps a manual revoke action if a delayed grant cannot be checked after a transfer timeout", async () => {
  const { invalidate, finish } = await pendingGrant();
  invalidate(null);
  invoke.mockRejectedValueOnce({ code: "busy" });
  await finish({ ...result, token });
  expect(screen.queryByLabelText("PINFEATHER_TOKEN")).toBeNull();
  expect(screen.getByText(/授权状态未知/)).toBeTruthy();
  expect(button("撤销授权").disabled).toBe(false);
  invoke.mockResolvedValueOnce(null);
  click("撤销授权");
  await screen.findByText("已撤销授权。");
  expect(invoke.mock.calls.filter(c => c[0] === "revoke_share_v1")).toHaveLength(1);
});

async function grantFromPreview() {
  invoke.mockResolvedValueOnce(plainPreview);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  click("授权只读访问");
  fireEvent.click(screen.getByRole("checkbox", { name: /可能发送给模型/ }));
  invoke.mockResolvedValueOnce({ ...result, token });
  click("确认授权");
  await screen.findByLabelText("PINFEATHER_TOKEN");
}

async function mountWithGrant() {
  const invalidate = await mountReceivingLibrary();
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  await grantFromPreview();
  return invalidate;
}

it("rechecks a grant acknowledged before the delayed transfer timeout notice", async () => {
  const invalidate = await mountWithGrant();
  // The host timed out, released its gate, and accepted this grant before
  // the timeout notice reached the webview. Its revision did not change.
  invoke.mockResolvedValueOnce(collection.name);
  invalidate(null);
  expect(screen.queryByDisplayValue(token)).toBeNull();
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  await screen.findByText(/只读授权中/);
  expect(button("撤销授权").disabled).toBe(false);
  invoke.mockResolvedValueOnce(null);
  click("撤销授权");
  await screen.findByText("已撤销授权。");
});

it("keeps the manual revoke action if a delayed transfer status check fails", async () => {
  const invalidate = await mountWithGrant();
  invoke.mockRejectedValueOnce({ code: "busy" });
  invalidate(null);
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  await screen.findByText(/授权状态未知/);
  expect(screen.queryByDisplayValue(token)).toBeNull();
  expect(button("撤销授权").disabled).toBe(false);
});

it("ignores a delayed transfer status check overtaken by a new grant", async () => {
  const invalidate = await mountWithGrant();
  const finish = holdNextReply<null>();
  invalidate(null);
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  await grantFromPreview();
  await finish(null);
  expect(screen.getByLabelText("PINFEATHER_TOKEN")).toBeTruthy();
  expect(screen.getByText(/只读授权中/)).toBeTruthy();
  expect(button("撤销授权").disabled).toBe(false);
  expect(invoke.mock.calls.some(c => c[0] === "revoke_share_v1")).toBe(false);
});

it("never shows an old grant from a transfer status check after a manual revocation", async () => {
  const invalidate = await mountWithGrant();
  const finish = holdNextReply<string>();
  invalidate(null);
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  invoke.mockResolvedValueOnce(null);
  click("撤销授权");
  await screen.findByText("已撤销授权。");
  await finish(collection.name);
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
});

it("ignores late initial grant status while still displaying the library", async () => {
  const invalidate = await mountReceivingLibrary();
  invoke.mockResolvedValueOnce(library);
  const finish = holdNextReply<string>();
  click("集合与模板");
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  invalidate(null);
  await finish(collection.name);
  expect(screen.getByLabelText("当前集合")).toBeTruthy();
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
});

it("ignores a late grant refresh after a rejected save and keeps the draft", async () => {
  const invalidate = await mountReceivingLibrary();
  invoke.mockResolvedValueOnce(library).mockResolvedValueOnce(collection.name);
  click("集合与模板");
  await screen.findByText(/只读授权中/);
  click("添加材料");
  fill("材料正文", "编辑中的材料");
  invoke.mockRejectedValueOnce({ code: "capacity_exceeded" });
  const finish = holdNextReply<string>();
  click("保存材料");
  await waitFor(() => expect(invoke).toHaveBeenLastCalledWith("share_status_v1"));
  invalidate({ collection_id: second.id, revision: "5" });
  await finish(collection.name);
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
  expect(screen.getByDisplayValue("编辑中的材料")).toBeTruthy();
  expect(button("保存材料").disabled).toBe(false);
});

it("exposes pairing only on the main host, labels received rows and reloads an open library by choice", async () => {
  let arrival!: (receipt: { collection_id: string; revision: string } | null) => void;
  const host: DesktopBridge = {
    ...bridge,
    onLibraryReceived: async cb => { arrival = cb; return () => {}; },
    list: async id => ({ request_id: id, normalized_query: "", next_cursor: null,
      summaries: [{ ...rows[0], source_confidence: "remote", source_process: null }] }),
  };
  render(<App bridge={host} />);
  await screen.findByText("摘要1");
  expect(screen.getAllByText("来自配对设备").length).toBeGreaterThan(0);
  expect(screen.getByText("局域网同步")).toBeTruthy();
  click("集合与模板");
  await screen.findByText("局域网发送集合");
  const received = { ...second, id: crypto.randomUUID(), name: "收到 · 样例" };
  act(() => arrival({ collection_id: received.id, revision: "5" }));
  expect(screen.queryByText(received.name)).toBeNull();
  // A local append after the event must not redirect "view received" to the last entry.
  const local = { ...second, id: crypto.randomUUID(), name: "稍后新建" };
  invoke.mockResolvedValueOnce({ ...library, revision: "6", collections: [...library.collections, received, local] });
  click("载入收到的集合");
  await screen.findByText(received.name);
  expect((screen.getByLabelText("当前集合") as HTMLSelectElement).value).toBe(received.id);
  expect(invoke.mock.calls.every(([command]) => !command.startsWith("lan_"))).toBe(true);
});

it("opens the identified collection after a later edit and ignores stale arrivals", async () => {
  let arrival!: (receipt: { collection_id: string; revision: string } | null) => void;
  render(<App bridge={{ ...bridge, onLibraryReceived: async cb => { arrival = cb; return () => {}; } }} />);
  await screen.findByText("摘要1");
  const incoming = { ...second, id: crypto.randomUUID(), name: "收到 · 图文" };
  act(() => arrival(null));
  expect(screen.queryByText("查看收到的集合")).toBeNull();
  act(() => arrival({ collection_id: incoming.id, revision: "8" }));
  act(() => arrival({ collection_id: second.id, revision: "7" }));
  invoke.mockResolvedValueOnce({ ...library, revision: "9", collections: [collection, incoming, second] });
  click("查看收到的集合");
  expect((await screen.findByLabelText("当前集合") as HTMLSelectElement).value).toBe(incoming.id);
  click("关闭集合与模板");
  expect(screen.queryByText("查看收到的集合")).toBeNull();
});

it("keeps an open draft while loading a newly appended device collection", async () => {
  let arrival!: (receipt: { collection_id: string; revision: string } | null) => void;
  const host: DesktopBridge = {
    ...bridge, onLibraryReceived: async cb => { arrival = cb; return () => {}; },
  };
  render(<App bridge={host} />);
  await screen.findByText("摘要1");
  click("集合与模板");
  await screen.findByLabelText("当前集合");
  click("添加材料");
  fill("材料正文", "未保存草稿");
  act(() => arrival(null));
  expect(screen.queryByText("载入收到的集合")).toBeNull();
  expect(screen.getByDisplayValue("未保存草稿")).toBeTruthy();
  const incoming = { ...second, id: crypto.randomUUID(), name: "收到 · 样例" };
  act(() => arrival({ collection_id: incoming.id, revision: "5" }));
  const loaded = { ...library, revision: "5", collections: [...library.collections, incoming] };
  invoke.mockResolvedValueOnce(loaded);
  click("载入收到的集合");
  await waitFor(() => expect(screen.queryByText("载入收到的集合")).toBeNull());
  expect(screen.getByDisplayValue("未保存草稿")).toBeTruthy();
  invoke.mockImplementationOnce(async (_, args) => ({ ...args.request.library, revision: "6" }));
  click("保存材料");
  await screen.findByText("已保存。");
  const saved = invoke.mock.lastCall![1].request.library;
  expect(saved.revision).toBe("5");
  expect(saved.collections[0].items[1].text).toBe("未保存草稿");
  expect(saved.collections[2]).toEqual(incoming);
});
