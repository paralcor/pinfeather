// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { LibraryDialog } from "./LibraryDialog";
import type { Collection, Library } from "./lib/library";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

const material = (text: string) => ({ id: crypto.randomUUID(), text });
const source: Collection = {
  id: crypto.randomUUID(), name: "摘录", items: [material("第一段\n  缩进 <script>"), material("第二段")],
};
const target: Collection = { id: crypto.randomUUID(), name: "草稿", items: [material("原有材料")] };
const initial: Library = {
  revision: "8", collections: [source, target],
  templates: [{ id: crypto.randomUUID(), name: "提炼", body: "# {{标题}}\n{{材料}}" }],
};
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const card = (name: string, position: number) =>
  within(screen.getByRole("region", { name })).getAllByRole<HTMLButtonElement>("button", { name: /^材料 / })[position - 1];
const choose = (id: string) => fireEvent.change(screen.getByLabelText("目标集合"), { target: { value: id } });
const saves = () => invoke.mock.calls.filter(([, args]) => args?.request?.op === "save")
  .map(([, args]) => args.request.library as Library);

beforeEach(() => {
  Object.assign(HTMLDialogElement.prototype, {
    showModal(this: HTMLDialogElement) { this.open = true; },
    close(this: HTMLDialogElement) { this.open = false; },
  });
  invoke.mockReset().mockImplementation(async (name, args) => {
    if (name === "library_v1" && args.request.op === "save") {
      const library: Library = args.request.library;
      return { ...library, revision: String(BigInt(library.revision) + 1n) };
    }
    throw new Error("unexpected invocation");
  });
});
afterEach(() => {
  cleanup();
  Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
});

async function mount(library = initial, shared: string | null = null) {
  invoke.mockResolvedValueOnce(library).mockResolvedValueOnce(shared);
  const onAdded = vi.fn();
  render(<LibraryDialog picks={[{ id: "39", preview: "历史条目" }]} onClose={vi.fn()}
    closing={false} onAdded={onAdded} copyBusy={false} />);
  await screen.findByLabelText("当前集合");
  click("集合看板");
  return { onAdded };
}

it.each(["移动", "复制"])("%s between columns commits one revision, focuses the result, and preserves unrelated entries", async action => {
  const { onAdded } = await mount(initial, source.name);
  fireEvent.click(card(source.name, 1));
  expect(screen.getByLabelText("材料预览").textContent).toBe(source.items[0].text);
  expect(document.querySelector("script")).toBeNull();
  expect(button("移动到集合").disabled).toBe(true);
  choose(target.id);
  click(action + "到集合");
  await screen.findByText("已保存。");
  expect(saves()).toHaveLength(1);
  const [request] = saves();
  expect(request.revision).toBe(initial.revision);
  expect(request.templates).toEqual(initial.templates);
  expect(request.collections[0].items).toEqual(action === "移动" ? [source.items[1]] : source.items);
  const copy = request.collections[1].items[1];
  expect(request.collections[1].items).toEqual([target.items[0], { id: copy.id, text: source.items[0].text }]);
  expect(copy.id === source.items[0].id).toBe(action === "移动");
  expect(document.activeElement).toBe(card(target.name, 2));
  expect(screen.queryByText(/只读授权中/)).toBeNull();
  expect(screen.queryByRole("button", { name: "撤销授权" })).toBeNull();
  click("单个集合");
  expect((screen.getByLabelText("当前集合") as HTMLSelectElement).value).toBe(target.id);
  expect(screen.getByText(/从历史选中 1 条/)).toBeTruthy();
  expect(onAdded).not.toHaveBeenCalled();
});

it("copies a saved PNG reference, previews only the selection and deletes the copy independently", async () => {
  const image = { id: crypto.randomUUID(), text: "", png: { id: crypto.randomUUID(), bytes: 104, crc32: 99 } };
  const first = { ...source, items: [image] };
  await mount({ ...initial, collections: [first, target] });
  expect(invoke).toHaveBeenCalledTimes(2);
  invoke.mockRejectedValueOnce({ code: "invalid_input" });
  fireEvent.click(card(source.name, 1));
  await screen.findByText("PNG 无效或已损坏。");
  choose(target.id);
  click("复制到集合");
  await screen.findByText("已保存。");
  const copy = saves()[0].collections[1].items[1];
  expect(copy.png).toEqual(image.png);
  expect(copy.id).not.toBe(image.id);
  expect(invoke).toHaveBeenLastCalledWith("material_thumbnail_v1", { request: { revision: "9", item_id: copy.id } });
  click("管理图片");
  expect(screen.queryByLabelText("材料正文")).toBeNull();
  click("删除材料");
  click("确认删除材料");
  await waitFor(() => expect(saves()).toHaveLength(2));
  expect(saves()[1].collections).toEqual([first, target]);
});

it("reorders materials and columns by identity, including keyboard and focus after editing", async () => {
  await mount();
  fireEvent.click(card(source.name, 1));
  expect(button("上移材料").disabled).toBe(true);
  expect(button("前移集合").disabled).toBe(true);
  click("下移材料");
  await waitFor(() => expect(document.activeElement).toBe(card(source.name, 2)));
  expect(saves()[0].collections[0].items).toEqual([source.items[1], source.items[0]]);
  fireEvent.keyDown(document.activeElement!, { key: "ArrowRight", altKey: true });
  await waitFor(() => expect(button("后移集合").disabled).toBe(true));
  expect(saves()[1].revision).toBe("9");
  expect(saves()[1].collections.map(c => c.id)).toEqual([target.id, source.id]);
  expect(document.activeElement).toBe(card(source.name, 2));
  fireEvent.keyDown(document.activeElement!, { key: "ArrowUp", altKey: true });
  await waitFor(() => expect(document.activeElement).toBe(card(source.name, 1)));
  expect(saves()[2]).toEqual({ ...initial, revision: "10", collections: [target, source] });
  click("编辑材料");
  fireEvent.change(screen.getByLabelText("材料正文"), { target: { value: "只改副本" } });
  click("保存材料");
  await waitFor(() => expect(document.activeElement).toBe(card(source.name, 1)));
  expect(screen.getByLabelText("材料预览").textContent).toBe("只改副本");
});

it("uses one Tab stop for the board and lets arrows select across columns without writing", async () => {
  await mount();
  const track = screen.getByRole("group", { name: "集合列表" });
  expect(within(track).getAllByRole("button").filter(entry => entry.tabIndex === 0)).toHaveLength(1);
  const press = (key: string) => fireEvent.keyDown(document.activeElement!, { key });
  press("ArrowDown");
  expect(document.activeElement).toBe(card(source.name, 1));
  press("ArrowDown");
  expect(document.activeElement).toBe(card(source.name, 2));
  press("ArrowRight");
  expect(document.activeElement).toBe(card(target.name, 1));
  press("ArrowUp");
  expect(document.activeElement).toBe(within(screen.getByRole("region", { name: target.name })).getByRole("button", { name: /草稿/ }));
  expect(saves()).toHaveLength(0);
});

it("starts each newly selected long material at the top of its preview", async () => {
  const long = { ...source, items: [material("甲\n".repeat(400)), material("乙\n".repeat(400))] };
  await mount({ ...initial, collections: [long, target] });
  fireEvent.click(card(source.name, 1));
  screen.getByLabelText("材料预览").scrollTop = 1234;
  fireEvent.click(card(source.name, 2));
  expect(screen.getByLabelText("材料预览").textContent).toBe(long.items[1].text);
  expect(screen.getByLabelText("材料预览").scrollTop).toBe(0);
});

it("guards a full target and all 64 collection slots before writing", async () => {
  const full = { ...target, items: Array.from({ length: 100 }, (_, i) => material(String(i))) };
  const others = Array.from({ length: 62 }, (_, i) => ({ id: crypto.randomUUID(), name: "其他" + i, items: [] }));
  await mount({ ...initial, collections: [source, full, ...others] });
  fireEvent.click(card(source.name, 1));
  expect(button("新建集合").disabled).toBe(true);
  const select = screen.getByLabelText("目标集合") as HTMLSelectElement;
  expect([...select.options].find(option => option.value === target.id)?.disabled).toBe(true);
  choose(target.id);
  expect(button("移动到集合").disabled).toBe(true);
  expect(button("复制到集合").disabled).toBe(true);
  expect(saves()).toHaveLength(0);
});

it.each([
  ["target_changed", "版本已变化"], ["capacity_exceeded", "已超出容量"], ["timeout", "操作结果未确认"],
])("keeps the source on %s and rechecks a possibly outstanding grant without retrying", async (code, feedback) => {
  await mount(initial, source.name);
  fireEvent.click(card(source.name, 2));
  choose(target.id);
  invoke.mockRejectedValueOnce({ code, message: "synthetic_private_detail" }).mockRejectedValueOnce(new Error("offline"));
  click("移动到集合");
  expect((await screen.findByRole("alert")).textContent).toContain(feedback);
  expect(document.body.textContent).not.toContain("synthetic_private_detail");
  expect(document.activeElement).toBe(card(source.name, 2));
  expect(screen.getByText(/授权状态未知/)).toBeTruthy();
  expect(button("撤销授权").disabled).toBe(false);
  expect(invoke).toHaveBeenLastCalledWith("share_status_v1");
  expect(saves()).toHaveLength(1);
});

it("serializes sorting, rejects a stale receipt and leaves the snapshot untouched", async () => {
  await mount();
  const item = card(source.name, 1);
  fireEvent.click(item);
  let finish!: (value: Library) => void;
  invoke.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("下移材料");
  expect(button("单个集合").disabled).toBe(true);
  fireEvent.keyDown(item, { key: "ArrowDown", altKey: true });
  expect(saves()).toHaveLength(1);
  expect(card(source.name, 1)).toBe(item);
  await act(async () => finish(initial));
  expect((await screen.findByRole("alert")).textContent).toContain("操作结果未确认");
  expect(screen.queryByText("已保存。")).toBeNull();
  expect(document.activeElement).toBe(item);
});
