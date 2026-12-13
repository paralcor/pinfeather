// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { AutomaticCleaningSettingsPanel } from "./AutomaticCleaningSettings";
import type { AutomaticCleaningControl, AutomaticCleaningSettings } from "./lib/automatic-cleaning";

afterEach(cleanup);
const initial: AutomaticCleaningSettings = { schema_version: 1, enabled: false, rules: [] };

function fixture() {
  return {
    available: true,
    snapshot: vi.fn<AutomaticCleaningControl["snapshot"]>(async () => ({ revision: 0, settings: initial, error: null })),
    save: vi.fn(async (revision: number, settings: AutomaticCleaningSettings) =>
      ({ revision: revision + 1, settings, error: null })),
    preview: vi.fn<AutomaticCleaningControl["preview"]>(async () => ({ text: "预览结果", matched: [0] })),
  } satisfies AutomaticCleaningControl;
}

it("edits and reorders rules, previews the draft, and persists only on save", async () => {
  const control = fixture();
  render(<AutomaticCleaningSettingsPanel control={control} closing={false} />);
  const toggle = screen.getByRole<HTMLInputElement>("checkbox", { name: "复用历史纯文本时应用规则" });
  await waitFor(() => expect(toggle.disabled).toBe(false));
  expect(toggle.checked).toBe(false);
  fireEvent.click(toggle);
  const add = screen.getByRole("button", { name: "添加规则" });
  fireEvent.click(add);
  fireEvent.click(add);
  const second = within(screen.getByRole("group", { name: "规则 2" }));
  fireEvent.change(second.getByLabelText("来源进程名"), { target: { value: "Browser.exe" } });
  fireEvent.change(second.getByLabelText("原文包含"), { target: { value: "tracking" } });
  fireEvent.change(second.getByLabelText("内容类型"), { target: { value: "link" } });
  fireEvent.change(second.getByLabelText("清洗操作"), { target: { value: "strip_tracking" } });
  fireEvent.click(second.getByRole("button", { name: "上移规则 2" }));
  const first = within(screen.getByRole("group", { name: "规则 1" }));
  expect((first.getByLabelText("来源进程名") as HTMLInputElement).value).toBe("Browser.exe");
  const newSecond = within(screen.getByRole("group", { name: "规则 2" }));
  fireEvent.click(newSecond.getByRole("checkbox", { name: "启用本条" }));
  expect(control.save).not.toHaveBeenCalled();

  fireEvent.click(screen.getByText("试算清洗结果"));
  fireEvent.change(screen.getByLabelText("试算纯文本"), { target: { value: "https://e.test/?tracking=1" } });
  fireEvent.change(screen.getByLabelText("试算来源进程名"), { target: { value: "Browser.exe" } });
  fireEvent.click(screen.getByRole("button", { name: "试算当前规则" }));
  await screen.findByText("预览结果");
  const expected = {
    schema_version: 1, enabled: true, rules: [
      { enabled: true, source: "Browser.exe", kind: "link", contains: "tracking", action: "strip_tracking" },
      { enabled: false, source: "", kind: "any", contains: "", action: "trim" },
    ],
  };
  expect(control.preview).toHaveBeenCalledExactlyOnceWith(expected, {
    source: "Browser.exe", text: "https://e.test/?tracking=1", html: null,
  });
  expect(control.save).not.toHaveBeenCalled();

  fireEvent.click(screen.getByRole("button", { name: "保存清洗规则" }));
  await screen.findByText("自动清洗设置已保存。");
  expect(control.save).toHaveBeenCalledExactlyOnceWith(0, expected);
  fireEvent.click(newSecond.getByRole("button", { name: "删除规则 2" }));
  expect(screen.queryByRole("group", { name: "规则 2" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "保存清洗规则" }));
  await screen.findByText("自动清洗设置已保存。");
  expect(control.save).toHaveBeenLastCalledWith(1, { ...expected, rules: expected.rules.slice(0, 1) });
});

it("shows the storage error and prevents edits when the rule file is unreadable", async () => {
  const control = fixture();
  control.snapshot.mockResolvedValue({ revision: 0, settings: initial, error: "bad configuration" });
  render(<AutomaticCleaningSettingsPanel control={control} closing={false} />);
  await screen.findByText("bad configuration");
  expect(screen.getByRole<HTMLInputElement>("checkbox", { name: "复用历史纯文本时应用规则" }).disabled).toBe(true);
  expect(screen.queryByRole("button", { name: "保存清洗规则" })).toBeNull();
  expect(control.save).not.toHaveBeenCalled();
});
