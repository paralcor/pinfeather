// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { LibraryDialog } from "./LibraryDialog";
import { parameters, type Library } from "./lib/library";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
const collection = { id: crypto.randomUUID(), name: "集合甲", items: [{ id: crypto.randomUUID(), text: "正文" }] };
const current = { id: crypto.randomUUID(), name: "本次内容", body: "{{@clipboard}}{{ @date }} {{@time}} {{主题}} {{材料}}" };
const clock = { id: crypto.randomUUID(), name: "日期", body: "{{@date}} {{@time}} {{材料}}" };
const prior = { id: crypto.randomUUID(), name: "普通参数", body: "{{date}}{{clipboard}}{{材料}}" };
const library: Library = {
  revision: "12", collections: [collection, { ...collection, id: crypto.randomUUID(), name: "集合乙", items: [] }],
  templates: [current, clock, prior],
};
const receipt = { text: "合成敏感结果 <script>\n2026-12-12", ticket: crypto.randomUUID() };
const command = "dynamic_template_v1";
const read = "读取当前剪贴板并预览";
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const input = (name: string, value: string) => fireEvent.change(screen.getByLabelText(name), { target: { value } });
const requests = () => invoke.mock.calls.filter(([name]) => name === command).map(([, args]) => args.request);

beforeEach(() => {
  Object.assign(HTMLDialogElement.prototype, {
    showModal(this: HTMLDialogElement) { this.open = true; },
    close(this: HTMLDialogElement) { this.open = false; },
  });
  invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === "share_status_v1") return null;
    if (name === "library_v1" && args.request.op === "load") return library;
    if (name === command) {
      if (args.request.op === "preview") return receipt;
      return { path: args.request.op === "export" ? "D:\\synthetic.md" : null };
    }
    throw new Error("unexpected invocation");
  });
});
afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
});

async function mount(template = current) {
  const view = render(<LibraryDialog picks={[]} onAdded={vi.fn()} closing={false} copyBusy={false}
    onClose={() => view.unmount()} />);
  await screen.findByLabelText("当前集合");
  input("输出模板", template.id);
  if (template === current) input("主题", "本地");
  return view;
}
it("reserves exactly three dynamic names while preserving all 64 ordinary names", () => {
  const names = ["date", "time", "clipboard", ...Array.from({ length: 61 }, (_, i) => "slot" + i)];
  const body = "{{材料}}{{@date}}{{ @time }}{{@clipboard}}{{@date}}" + names.map(name => "{{" + name + "}}").join("");
  expect(parameters(body)).toEqual(names);
  expect(parameters(body + "{{extra}}")).toBeNull();
  expect(parameters("{{@date}}")).toBeNull();
  for (const name of ["@unknown", "@Date", "@", "date@", "@ clipboard", "@time.bad"]) {
    expect(parameters("{{材料}}{{" + name + "}}")).toBeNull();
  }
});

it("validates UTF-16 image positions and consumes an HTML export ticket once", async () => {
  const item = { id: crypto.randomUUID(), text: "", png: { id: crypto.randomUUID(), bytes: 99, crc32: 7 } };
  invoke.mockResolvedValueOnce({ ...library, collections: [{ ...collection, items: [item] }] });
  await mount(clock);
  const mixed = { ...receipt, text: "😀[图片 1]", images: [{ item_id: item.id, offset: 2 }] };
  invoke.mockResolvedValueOnce({ ...mixed, images: [{ item_id: item.id, offset: 1 }] });
  click("预览结果");
  await screen.findByRole("alert");
  expect(requests().at(-1)).toEqual({ op: "discard", ticket: mixed.ticket });
  expect(screen.queryByText("复制图文")).toBeNull();
  invoke.mockResolvedValueOnce(mixed);
  click("预览结果");
  await screen.findByLabelText("图文预览");
  expect(button("查看图片 1")).toBeTruthy();
  invoke.mockResolvedValueOnce({ path: "D:\\synthetic.html" });
  click("导出 HTML");
  await screen.findByText(/synthetic\.html/);
  expect(requests().at(-1)).toEqual({ op: "export", ticket: mixed.ticket });
  expect(screen.queryByLabelText("图文预览")).toBeNull();
});

it("inserts a literal dynamic placeholder at the cursor without reading the clipboard", async () => {
  await mount();
  click("新建模板");
  input("模板名称", "记录");
  input("模板正文", "前后{{材料}}");
  const body = screen.getByLabelText("模板正文") as HTMLTextAreaElement;
  body.setSelectionRange(1, 1);
  click("插入剪贴板");
  click("插入日期");
  click("插入时间");
  expect(document.activeElement).toBe(body);
  expect(body.value).toBe("前{{@clipboard}}{{@date}}{{@time}}后{{材料}}");
  expect(button("保存模板").disabled).toBe(false);
  expect(requests()).toEqual([]);
});

it("sends old date and clipboard names only as explicit parameters to the original renderer", async () => {
  await mount(prior);
  input("date", "旧日期");
  input("clipboard", "{{@clipboard}}");
  invoke.mockResolvedValueOnce({ text: "旧模板", token: null, path: null });
  click("预览结果");
  await screen.findByText("旧模板");
  expect(invoke).toHaveBeenLastCalledWith("deliver_v1", { request: {
    op: "preview", revision: "12", collection_id: collection.id, template_id: prior.id,
    params: { date: "旧日期", clipboard: "{{@clipboard}}" },
  } });
  expect(requests()).toEqual([]);
});

it.each(["copy", "export"])("needs an explicit read and consumes exactly one frozen ticket for %s", async op => {
  await mount();
  expect(requests()).toEqual([]);
  const trigger = button(read);
  fireEvent.click(trigger);
  fireEvent.click(trigger);
  expect((await screen.findByLabelText("Markdown 预览")).textContent).toBe(receipt.text);
  expect(document.querySelector("script")).toBeNull();
  expect(screen.queryByRole("button", { name: "授权只读访问" })).toBeNull();
  expect(document.body.textContent).not.toContain(receipt.ticket);
  const action = button(op === "copy" ? "复制结果" : "导出 Markdown");
  fireEvent.click(action);
  fireEvent.click(action);
  await screen.findByText(op === "copy" ? "已复制结果。" : /已导出至 .*synthetic.md/);
  expect(requests()).toEqual([{ op: "preview", revision: "12", collection_id: collection.id, template_id: current.id,
    params: { 主题: "本地" }, read_clipboard: true }, { op, ticket: receipt.ticket }]);
  expect(screen.queryByLabelText("Markdown 预览")).toBeNull();
  expect(localStorage.length + sessionStorage.length).toBe(0);
});

it("never opts the clock-only preview into clipboard access", async () => {
  await mount(clock);
  click("预览结果");
  await screen.findByLabelText("Markdown 预览");
  expect(requests()).toEqual([{ op: "preview", revision: "12", collection_id: collection.id,
    template_id: clock.id, params: {}, read_clipboard: false }]);
});

it.each(["discard", "parameter", "template", "collection", "edit", "board", "close", "hidden", "expired"])(
  "erases the snapshot and discards once on %s", async reason => {
    await mount();
    vi.useFakeTimers();
    await act(async () => click(read));
    expect(screen.getByLabelText("Markdown 预览")).toBeTruthy();
    switch (reason) {
      case "discard": click("放弃预览"); break;
      case "parameter": input("主题", "修改"); break;
      case "template": input("输出模板", clock.id); break;
      case "collection": input("当前集合", library.collections[1].id); break;
      case "edit": click("编辑模板"); break;
      case "board": click("集合看板"); break;
      case "close": click("关闭集合与模板"); break;
      case "hidden":
        vi.spyOn(document, "hidden", "get").mockReturnValue(true);
        fireEvent(document, new Event("visibilitychange"));
        break;
      case "expired":
        act(() => vi.advanceTimersByTime(119999));
        expect(screen.getByLabelText("Markdown 预览")).toBeTruthy();
        act(() => vi.advanceTimersByTime(1));
    }
    expect(document.body.textContent).not.toContain("合成敏感结果");
    expect(screen.queryByRole("button", { name: "复制结果" })).toBeNull();
    cleanup();
    expect(requests().slice(1)).toEqual([{ op: "discard", ticket: receipt.ticket }]);
  },
);

it("drops a late read after hide/restore without touching a newer snapshot", async () => {
  await mount();
  let finish!: (value: unknown) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click(read);
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  fireEvent(document, new Event("visibilitychange"));
  hidden.mockReturnValue(false);
  fireEvent(document, new Event("visibilitychange"));
  const next = { text: "新预览", ticket: crypto.randomUUID() };
  invoke.mockResolvedValueOnce(next);
  click(read);
  await screen.findByText("新预览");
  await act(async () => finish(receipt));
  expect(screen.getByLabelText("Markdown 预览").textContent).toBe(next.text);
  expect(requests().at(-1)).toEqual({ op: "discard", ticket: receipt.ticket });
  click("复制结果");
  await screen.findByText("已复制结果。");
  expect(requests().at(-1)).toEqual({ op: "copy", ticket: next.ticket });
});

it("refuses malformed snapshots, does not echo transport errors, and never retries a failed ticket", async () => {
  await mount();
  invoke.mockResolvedValueOnce({ ...receipt, ticket: "bogus" });
  click(read);
  await screen.findByRole("alert");
  expect(document.body.textContent).not.toContain("合成敏感结果");
  click(read);
  await screen.findByLabelText("Markdown 预览");
  invoke.mockRejectedValueOnce({ code: "target_changed", message: receipt.text });
  click("复制结果");
  expect((await screen.findByRole("alert")).textContent).toContain("版本已变化");
  expect(screen.queryByRole("button", { name: "复制结果" })).toBeNull();
  expect(document.body.textContent).not.toContain("合成敏感结果");
  expect(requests().filter(request => request.op === "copy")).toHaveLength(1);
});

it.each(["unmount", "deadline", "parameters"])("discards late replies after %s", async reason => {
  const view = await mount();
  vi.useFakeTimers();
  let finish!: (value: unknown) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click(read);
  if (reason === "unmount") view.unmount();
  if (reason === "deadline") act(() => vi.advanceTimersByTime(120_000));
  if (reason === "parameters") input("主题", "已变化");
  await act(async () => finish(receipt));
  expect(document.body.textContent).not.toContain("合成敏感结果");
  expect(requests().slice(1)).toEqual([{ op: "discard", ticket: receipt.ticket }]);
});

it("checks the deadline before output even while the expiry timer is delayed", async () => {
  await mount();
  vi.useFakeTimers();
  await act(async () => click(read));
  vi.setSystemTime(Date.now() + 120_001);
  click("导出 Markdown");
  expect(requests().slice(1)).toEqual([{ op: "discard", ticket: receipt.ticket }]);
  expect(screen.queryByLabelText("Markdown 预览")).toBeNull();
});
