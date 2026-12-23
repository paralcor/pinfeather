// @vitest-environment jsdom
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AdvancedSearch } from "./AdvancedSearch";
import { noFilters, searchHistory, type SearchFilters } from "./lib/search";
import { invoke } from "@tauri-apps/api/core";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
afterEach(() => { cleanup(); vi.resetAllMocks(); });

const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
const change = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
const before = { ...noFilters, tag: "项目" };
const renamed = { op: "tags", value: [{ name: "资料", count: 2 }] };

async function beginChange(value = before, remove = false) {
  const apply = vi.fn();
  const view = render(<AdvancedSearch value={value} revision="4" disabled={false} apply={apply} />);
  let finish!: (response: unknown) => void;
  vi.mocked(invoke).mockResolvedValueOnce({ op: "tags", value: [{ name: "项目", count: 2 }] })
    .mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  click("高级搜索");
  change("来源应用", "尚未提交.exe");
  click("选择标签");
  fireEvent.click(await screen.findByRole("button", { name: "管理此标签" }));
  if (!remove) change("新的标签名", "资料");
  click(remove ? "移除标签" : "重命名");
  click(remove ? "确认移除标签" : "确认重命名");
  return { view, apply, finish: () => act(async () => finish(remove ? { op: "tags", value: [] } : renamed)) };
}

it.each([true, false])("synchronizes the applied tag without submitting an unrelated draft (remove=%s)", async remove => {
  const { apply, finish } = await beginChange(before, remove);
  expect(apply).not.toHaveBeenCalled();
  await finish();
  expect(apply).toHaveBeenCalledExactlyOnceWith(remove ? null : { ...before, tag: "资料" }, "retarget");
  expect((screen.getByLabelText("来源应用") as HTMLInputElement).value).toBe("尚未提交.exe");
  click("应用筛选");
  expect(apply).toHaveBeenLastCalledWith({ ...before, tag: remove ? "" : "资料", source: "尚未提交.exe" });
});

it("uses the latest applied fields after the picker closes mid-rename", async () => {
  const { view, apply, finish } = await beginChange();
  click("收起筛选");
  const latest = vi.fn();
  const next: SearchFilters = { ...before, kind: "png", source: "新来源" };
  view.rerender(<AdvancedSearch value={next} revision="5" disabled={false} apply={latest} />);
  await finish();
  expect(apply).not.toHaveBeenCalled();
  expect(latest).toHaveBeenCalledExactlyOnceWith({ ...next, tag: "资料" }, "retarget");
});

it("never restores a tag when both applied filters and draft moved on during a rename", async () => {
  const { view, apply, finish } = await beginChange();
  click("重置条件");
  const next = { ...before, tag: "其他" };
  view.rerender(<AdvancedSearch value={next} revision="4" disabled={false} apply={apply} />);
  await finish();
  expect(apply).not.toHaveBeenCalled();
  click("应用筛选");
  expect(apply).toHaveBeenCalledExactlyOnceWith(null);
});

it("follows the applied tag even if the draft was independently reset", async () => {
  const { apply, finish } = await beginChange();
  click("重置条件");
  await finish();
  expect(apply).toHaveBeenCalledExactlyOnceWith({ ...before, tag: "资料" }, "retarget");
  click("应用筛选");
  expect(apply).toHaveBeenLastCalledWith(null);
});

it("keeps literal search as the default and applies the full local end date", () => {
  const set = vi.fn();
  const { rerender } = render(<AdvancedSearch value={null} revision="2" disabled={false} apply={set} />);
  fireEvent.click(screen.getByRole("button", { name: "高级搜索" }));
  const area = within(screen.getByRole("group", { name: "高级搜索条件" }));
  expect((area.getByLabelText("匹配方式") as HTMLSelectElement).value).toBe("literal");
  fireEvent.change(area.getByLabelText("匹配方式"), { target: { value: "all" } });
  fireEvent.change(area.getByLabelText("内容类型"), { target: { value: "png" } });
  fireEvent.change(area.getByLabelText("来源应用"), { target: { value: "  notes.exe " } });
  fireEvent.change(area.getByLabelText("开始日期"), { target: { value: "2026-12-12" } });
  fireEvent.change(area.getByLabelText("结束日期"), { target: { value: "2026-12-11" } });
  fireEvent.click(area.getByRole("button", { name: "应用筛选" }));
  expect(set).not.toHaveBeenCalled();
  expect(screen.getByRole("alert").textContent).toContain("结束日期");
  fireEvent.change(area.getByLabelText("结束日期"), { target: { value: "2026-12-12" } });
  fireEvent.click(area.getByRole("button", { name: "应用筛选" }));
  const filters: SearchFilters = { mode:"all",kind:"png",source:"notes.exe",tag:"",
    since_ms:new Date(2026,11,12).getTime(),until_ms:new Date(2026,11,13).getTime() };
  expect(set).toHaveBeenCalledWith(filters);
  rerender(<AdvancedSearch value={filters} revision="2" disabled={false} apply={set} />);
  expect(screen.getByText(/notes\.exe/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "清除筛选" }));
  expect(set).toHaveBeenLastCalledWith(null);
});

it("refuses mismatched cursor filters before IPC and validates filter echoes after IPC", async () => {
  const filter = { ...noFilters, tag: "项目" };
  const cursor = { normalized_query:"",upper_id:"9",last_id:"5",last_captured_at_ms:1,
    favorites_only:false,filters:{...noFilters,tag:"另一项"} };
  await expect(searchHistory("q",cursor,"",false,filter)).rejects.toThrow();
  expect(invoke).not.toHaveBeenCalled();
  const page = { request_id:"q",normalized_query:"",summaries:[],next_cursor:null };
  vi.mocked(invoke).mockResolvedValueOnce({filters:noFilters,page}).mockResolvedValueOnce({filters:filter,page});
  await expect(searchHistory("q",null,"",false,filter)).rejects.toThrow();
  await expect(searchHistory("q",null,"",false,filter)).resolves.toEqual(page);
});
