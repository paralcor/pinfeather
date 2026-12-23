// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { ClipTagsEditor, HistoryPreferences, TagPicker } from "./HistoryTools";

const invoke = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
afterEach(() => { cleanup(); invoke.mockReset(); });

const props = { revision: "5", disabled: false };
const policy = { enabled: true, max_days: 30, max_items: 2, max_payload_bytes: 67108864 };
const settings = { op: "settings", value: { policy, double_copy: false } };
const usage = { items: 4, favorites: 1, payload_bytes: 800 };
const preview = {
  op: "preview",
  value: {
    token: "8f19fb24-c951-4df6-8d9e-2f970115e270", policy, usage,
    can_apply: true, remove_items: 2, remove_bytes: 450,
  },
};
const tags = { op: "tags", value: [{ name: "项目", count: 2 }, { name: "材料", count: 1 }] };
const current = { op: "clip_tags", value: { clip_id: "12", tags: ["项目"] } };
const button = (name: string) => screen.getByRole<HTMLButtonElement>("button", { name });
const click = (name: string) => fireEvent.click(button(name));
const loaded = (name: string) => screen.findByRole<HTMLButtonElement>("button", { name });
const change = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

it("does not read until expanded and allows reading but no maintenance while capturing", async () => {
  invoke.mockResolvedValueOnce(settings);
  const view = render(<>
    <HistoryPreferences {...props} ready={false} onApplied={vi.fn()} />
    <ClipTagsEditor {...props} id="12" onChanged={vi.fn()} />
    <TagPicker {...props} value="" onChange={vi.fn()} />
  </>);
  expect(invoke).not.toHaveBeenCalled();
  click("展开规则");
  expect((await loaded("预览保留规则")).disabled).toBe(true);
  expect((screen.getByLabelText("连续复制收藏") as HTMLInputElement).disabled).toBe(true);
  expect(screen.getByText(/180.*1500/)).toBeTruthy();
  view.rerender(<HistoryPreferences {...props} ready={false} onApplied={vi.fn()} />);
  expect(invoke).toHaveBeenCalledExactlyOnceWith("history_tools_v1", { request: { op: "load" } });
});

it("previews exact permanent effects, then applies only the issued token once", async () => {
  const onApplied = vi.fn();
  invoke.mockResolvedValueOnce(settings).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce({ op: "applied", value: { items: 2, favorites: 1, payload_bytes: 350 } });
  render(<HistoryPreferences {...props} ready onApplied={onApplied} />);
  click("展开规则");
  fireEvent.click(await loaded("预览保留规则"));
  const confirm = await loaded("确认应用并永久删除");
  expect(screen.getByText(/永久删除 2 条.*450 字节.*保留 1 条收藏/)).toBeTruthy();
  expect(invoke).toHaveBeenLastCalledWith("history_tools_v1", { request: { op: "preview", policy } });
  fireEvent.click(confirm);
  fireEvent.click(confirm);
  await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
  expect(invoke).toHaveBeenCalledTimes(3);
  expect(invoke).toHaveBeenLastCalledWith("history_tools_v1", { request: { op: "apply", token: preview.value.token } });
  expect(onApplied).toHaveBeenCalledExactlyOnceWith(true);
});

it("invalidates confirmation after revision or field changes and rejects an impossible plan", async () => {
  const view = render(<HistoryPreferences {...props} ready onApplied={vi.fn()} />);
  invoke.mockResolvedValueOnce(settings).mockResolvedValueOnce(preview).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce({ op: "preview", value: {
      ...preview.value, policy: { ...policy, max_items: 1 }, can_apply: false, remove_items: 0, remove_bytes: 0,
      usage: { ...usage, favorites: 2 },
    } });
  click("展开规则");
  fireEvent.click(await loaded("预览保留规则"));
  await loaded("确认应用并永久删除");
  view.rerender(<HistoryPreferences {...props} revision="6" ready onApplied={vi.fn()} />);
  expect(screen.queryByText("确认应用并永久删除")).toBeNull();
  click("预览保留规则");
  await loaded("确认应用并永久删除");
  change("条数上限", "1");
  expect(screen.queryByText("确认应用并永久删除")).toBeNull();
  click("预览保留规则");
  expect((await screen.findByRole("alert")).textContent).toMatch(/收藏.*无法应用/);
  expect(screen.queryByText("确认应用并永久删除")).toBeNull();
  expect(invoke).toHaveBeenCalledTimes(4);
});

it("turning cleanup off cannot authorize a deletion, even with malformed host output", async () => {
  const off = { ...policy, enabled: false };
  invoke.mockResolvedValueOnce(settings)
    .mockResolvedValueOnce({ op: "preview", value: { ...preview.value, policy: off } })
    .mockResolvedValueOnce({ op: "preview", value: { ...preview.value, policy: off, remove_items: 0, remove_bytes: 0 } })
    .mockResolvedValueOnce({ op: "applied", value: usage });
  const onApplied = vi.fn();
  render(<HistoryPreferences {...props} ready onApplied={onApplied} />);
  click("展开规则");
  fireEvent.click(await screen.findByLabelText("自动清理未收藏历史"));
  click("预览保留规则");
  await screen.findByRole("alert");
  expect(screen.queryByText("确认关闭自动清理")).toBeNull();
  click("预览保留规则");
  fireEvent.click(await loaded("确认关闭自动清理"));
  await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
  expect(onApplied).toHaveBeenCalledExactlyOnceWith(false);
});

it.each([true, false])("reports whether an unconfirmed retention write could delete history: %s", async remove => {
  const onApplied = vi.fn();
  const result = remove ? preview : { ...preview, value: {
    ...preview.value, usage: { ...usage, items: 2 }, remove_items: 0, remove_bytes: 0,
  } };
  invoke.mockResolvedValueOnce(settings).mockResolvedValueOnce(result)
    .mockRejectedValueOnce({ code: "timeout" }).mockResolvedValueOnce(settings);
  render(<HistoryPreferences {...props} ready onApplied={onApplied} />);
  click("展开规则");
  fireEvent.click(await loaded("预览保留规则"));
  fireEvent.click(await loaded(remove ? "确认应用并永久删除" : "确认启用保留规则"));
  await screen.findByRole("alert");
  expect(onApplied).toHaveBeenCalledExactlyOnceWith(remove ? "unknown" : false);
});

it("preserves pending picks after Double Copy and a retention policy that removes nothing", async () => {
  const onApplied = vi.fn();
  const same = { ...usage, items: 2 };
  invoke.mockResolvedValueOnce(settings).mockResolvedValueOnce({ ...settings, value: { policy, double_copy: true } })
    .mockResolvedValueOnce({ ...preview, value: { ...preview.value, usage: same, remove_items: 0, remove_bytes: 0 } })
    .mockResolvedValueOnce({ op: "applied", value: same });
  render(<HistoryPreferences {...props} ready onApplied={onApplied} />);
  click("展开规则");
  fireEvent.click(await screen.findByLabelText("连续复制收藏"));
  await screen.findByText("已开启连续复制收藏。");
  click("预览保留规则");
  fireEvent.click(await loaded("确认启用保留规则"));
  await screen.findByText(/本次清理 0 条历史/);
  expect(onApplied.mock.calls).toEqual([[false], [false]]);
});

it("does not retry an uncertain Double Copy change, reloads and asks the parent to refresh", async () => {
  invoke.mockResolvedValueOnce(settings).mockRejectedValueOnce({ code: "timeout", message: "private" })
    .mockResolvedValueOnce({ ...settings, value: { policy, double_copy: true } });
  const onApplied = vi.fn();
  render(<HistoryPreferences {...props} ready onApplied={onApplied} />);
  click("展开规则");
  fireEvent.click(await screen.findByLabelText("连续复制收藏"));
  await waitFor(() => expect(onApplied).toHaveBeenCalledTimes(1));
  expect((await screen.findByRole("alert")).textContent).toMatch(/未确认/);
  await waitFor(() => expect((screen.getByLabelText("连续复制收藏") as HTMLInputElement).checked).toBe(true));
  expect(invoke.mock.calls.map(([, { request }]) => request.op)).toEqual(["load", "double_copy", "load"]);
  expect(onApplied).toHaveBeenCalledExactlyOnceWith(false);
  expect(screen.queryByText(/private/)).toBeNull();
});

it("selects existing tags, adds new names and submits the expected set for just this clip", async () => {
  const onChanged = vi.fn();
  invoke.mockImplementation(async (_, { request }) => {
    if (request.op === "tags") return tags;
    if (request.op === "clip_tags") return current;
    if (request.op === "replace_tags") return { op: "clip_tags", value: { clip_id: "12", tags: ["材料", "新建"] } };
    throw new Error();
  });
  render(<ClipTagsEditor {...props} id="12" onChanged={onChanged} />);
  click("编辑标签");
  fireEvent.click(await loaded("移除标签 项目"));
  click("添加标签 材料");
  change("新标签", "新建");
  click("添加");
  click("保存标签");
  await waitFor(() => expect(onChanged).toHaveBeenCalledTimes(1));
  expect(invoke).toHaveBeenCalledWith("history_tools_v1", { request: {
    op: "replace_tags", clip_id: "12", expected: ["项目"], tags: ["材料", "新建"],
  } });
});

it("does not expose a late read under a different selected clip", async () => {
  let deliver!: (v: unknown) => void;
  const late = new Promise(resolve => { deliver = resolve; });
  invoke.mockImplementation(async (_, { request }) => request.op === "tags"
    ? { op: "tags", value: [] } : request.clip_id === "12" ? late : { op: "clip_tags", value: { clip_id: "13", tags: [] } });
  const view = render(<ClipTagsEditor {...props} id="12" onChanged={vi.fn()} />);
  click("编辑标签");
  expect(invoke).toHaveBeenCalledWith("history_tools_v1", { request: { op: "clip_tags", clip_id: "12" } });
  view.rerender(<ClipTagsEditor {...props} id="13" onChanged={vi.fn()} />);
  await screen.findByLabelText("新标签");
  await act(async () => deliver(current));
  expect(screen.queryByText("项目")).toBeNull();
  expect(invoke.mock.calls.some(([, { request }]) => request.op === "replace_tags")).toBe(false);
});

it.each(["rename_tag", "remove_tag"])("shows counts and requires a separate revision-bound confirmation for %s", async op => {
  const onChange = vi.fn();
  const renamed = op === "rename_tag";
  invoke.mockResolvedValueOnce(tags).mockResolvedValueOnce({
    op: "tags", value: renamed ? [{ name: "资料", count: 2 }, tags.value[1]] : [tags.value[1]],
  });
  render(<TagPicker {...props} value="项目" onChange={onChange} />);
  click("选择标签");
  await loaded("筛选 项目，2 条");
  click("管理此标签");
  if (renamed) change("新的标签名", "资料");
  click(renamed ? "重命名" : "移除标签");
  expect(screen.getByText(/2 条.*不删除.*正文/)).toBeTruthy();
  expect(invoke).toHaveBeenCalledTimes(1);
  click(renamed ? "确认重命名" : "确认移除标签");
  await waitFor(() => expect(onChange).toHaveBeenCalledWith(renamed ? "资料" : ""));
  expect(invoke).toHaveBeenLastCalledWith("history_tools_v1", { request: {
    op, name: "项目", expected_count: 2, expected_revision: "5", ...(renamed ? { replacement: "资料" } : {}),
  } });
});

it("clears a missing filter without loading, and fails closed on duplicate tag names", async () => {
  invoke.mockResolvedValueOnce({ op: "tags", value: [tags.value[0], tags.value[0]] });
  const onChange = vi.fn();
  render(<TagPicker {...props} value="项目" onChange={onChange} />);
  click("清除标签筛选");
  expect(onChange).toHaveBeenCalledWith("");
  expect(invoke).not.toHaveBeenCalled();
  click("选择标签");
  await screen.findByRole("alert");
  expect(screen.queryByText("管理此标签")).toBeNull();
});

it("blocks closing the editor while saving and rereads after an unconfirmed write", async () => {
  let fail!: (reason: unknown) => void;
  const pending = new Promise((_, reject) => { fail = reject; });
  invoke.mockImplementation(async (_, { request }) => {
    if (request.op === "tags") return tags;
    if (request.op === "clip_tags") return current;
    if (request.op === "replace_tags") return pending;
    throw new Error();
  });
  const onChanged = vi.fn();
  render(<ClipTagsEditor {...props} id="12" onChanged={onChanged} />);
  click("编辑标签");
  fireEvent.click(await loaded("移除标签 项目"));
  click("保存标签");
  expect(button("收起标签").disabled).toBe(true);
  act(() => fail({ code: "timeout" }));
  await screen.findByRole("alert");
  expect(onChanged).toHaveBeenCalledTimes(1);
  await loaded("移除标签 项目");
  expect(button("保存标签").disabled).toBe(true);
});

it("discards old management confirmation even when a changed revision has identical tag counts", async () => {
  invoke.mockResolvedValue(tags);
  const view = render(<TagPicker {...props} value="项目" onChange={vi.fn()} />);
  click("选择标签");
  fireEvent.click(await loaded("管理此标签"));
  click("移除标签");
  expect(button("确认移除标签")).toBeTruthy();
  view.rerender(<TagPicker {...props} value="项目" revision="6" onChange={vi.fn()} />);
  await loaded("管理此标签");
  expect(screen.queryByRole("button", { name: "确认移除标签" })).toBeNull();
  expect(invoke.mock.calls.map(([, { request }]) => request.op)).toEqual(["tags", "tags"]);
});

it("keeps a typed rename across capture revisions but requires renewed confirmation", async () => {
  invoke.mockResolvedValue(tags);
  const view = render(<TagPicker {...props} value="项目" onChange={vi.fn()} />);
  click("选择标签");
  fireEvent.click(await loaded("管理此标签"));
  change("新的标签名", "资料");
  click("重命名");
  view.rerender(<TagPicker {...props} revision="6" value="项目" onChange={vi.fn()} />);
  await loaded("筛选 项目，2 条");
  expect(screen.queryByRole("button", { name: "确认重命名" })).toBeNull();
  expect((screen.getByLabelText("新的标签名") as HTMLInputElement).value).toBe("资料");
  expect(invoke).toHaveBeenCalledTimes(2);
});

it.each(["clip", "rename"])("keeps focus in a %s draft during a background tag refresh while blocking writes", async mode => {
  let finish!: (value: unknown) => void;
  let refresh = false;
  invoke.mockImplementation(async (_, { request }) => {
    if (request.op === "tags" && refresh) return new Promise(resolve => { finish = resolve; });
    return request.op === "tags" ? tags : current;
  });
  const editor = (revision: string) => mode === "clip"
    ? <ClipTagsEditor {...props} revision={revision} id="12" onChanged={vi.fn()} />
    : <TagPicker {...props} revision={revision} value="项目" onChange={vi.fn()} />;
  const view = render(editor("5"));
  click(mode === "clip" ? "编辑标签" : "选择标签");
  if (mode === "rename") fireEvent.click(await loaded("管理此标签"));
  const label = mode === "clip" ? "新标签" : "新的标签名";
  const input = await screen.findByLabelText(label);
  input.focus();
  change(label, "编辑中");
  refresh = true;
  view.rerender(editor("6"));
  expect(document.activeElement).toBe(input);
  expect(button(mode === "clip" ? "添加" : "重命名").disabled).toBe(true);
  fireEvent.keyDown(input, { key: "Enter" });
  await act(async () => finish(tags));
  expect(document.activeElement).toBe(input);
  expect((input as HTMLInputElement).value).toBe("编辑中");
  expect(button(mode === "clip" ? "添加" : "重命名").disabled).toBe(false);
});

it("does not report a draft conflict if the save notification precedes its own IPC response", async () => {
  let finish!: (value: unknown) => void;
  let saved = false;
  const after = { ...current, value: { ...current.value, tags: ["项目", "材料"] } };
  invoke.mockImplementation(async (_, { request }) => {
    if (request.op === "tags") return tags;
    if (request.op === "clip_tags") return saved ? after : current;
    return new Promise(resolve => { finish = resolve; });
  });
  const onChanged = vi.fn();
  const view = render(<ClipTagsEditor {...props} id="12" onChanged={onChanged} />);
  click("编辑标签");
  fireEvent.click(await loaded("添加标签 材料"));
  click("保存标签");
  saved = true;
  view.rerender(<ClipTagsEditor {...props} revision="6" id="12" onChanged={onChanged} />);
  await loaded("移除标签 材料");
  expect(screen.queryByRole("alert")).toBeNull();
  await act(async () => finish(after));
  expect(screen.getByText("已保存此条历史的标签。")).toBeTruthy();
  expect(onChanged).toHaveBeenCalledTimes(1);
});

it("retains a clip draft after a concurrent write, requiring explicit discard before overriding newer tags", async () => {
  let external = false;
  invoke.mockImplementation(async (_, { request }) => {
    if (request.op === "tags") return tags;
    if (request.op === "clip_tags") return external ? { ...current, value: { ...current.value, tags: ["材料"] } } : current;
    if (request.op === "replace_tags") {
      external = true;
      throw { code: "target_changed" };
    }
  });
  const view = render(<ClipTagsEditor {...props} id="12" onChanged={vi.fn()} />);
  click("编辑标签");
  await loaded("移除标签 项目");
  change("新标签", "草稿");
  click("添加");
  change("新标签", "未添加");
  view.rerender(<ClipTagsEditor {...props} id="12" revision="6" onChanged={vi.fn()} />);
  await loaded("移除标签 草稿");
  expect((screen.getByLabelText("新标签") as HTMLInputElement).value).toBe("未添加");
  change("新标签", "");
  click("保存标签");
  await screen.findByText(/历史或标签已变化/);
  await loaded("添加标签 材料");
  expect(button("移除标签 草稿")).toBeTruthy();
  expect(button("保存标签").disabled).toBe(true);
  click("放弃更改");
  expect(button("移除标签 材料")).toBeTruthy();
  expect(invoke.mock.calls.filter(([, { request }]) => request.op === "replace_tags")).toHaveLength(1);
});

it("does not confirm stale previews or accept extra fields, mismatched ids, or out-of-range limits", async () => {
  let deliver!: (v: unknown) => void;
  invoke.mockResolvedValueOnce(settings)
    .mockResolvedValueOnce({ op: "preview", value: { ...preview.value, unknown: true } })
    .mockReturnValueOnce(new Promise(resolve => { deliver = resolve; }));
  const view = render(<HistoryPreferences {...props} ready onApplied={vi.fn()} />);
  click("展开规则");
  await loaded("预览保留规则");
  change("条数上限", "10001");
  expect(button("预览保留规则").disabled).toBe(true);
  change("条数上限", "2");
  click("预览保留规则");
  await screen.findByRole("alert");
  expect(screen.queryByText("确认应用并永久删除")).toBeNull();
  click("预览保留规则");
  view.rerender(<HistoryPreferences {...props} ready={false} onApplied={vi.fn()} />);
  await act(async () => deliver(preview));
  view.rerender(<HistoryPreferences {...props} ready onApplied={vi.fn()} />);
  expect(screen.queryByText("确认应用并永久删除")).toBeNull();
  invoke.mockResolvedValueOnce(current).mockResolvedValueOnce(tags);
  view.rerender(<ClipTagsEditor {...props} id="99" onChanged={vi.fn()} />);
  click("编辑标签");
  await screen.findByRole("alert");
  expect(screen.queryByText("保存标签")).toBeNull();
});
