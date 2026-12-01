// @vitest-environment jsdom
import { afterEach, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { HotkeySettings } from "./HotkeySettings";
import { parseHotkeyBinding, parseHotkeySettingsSnapshot, type HotkeyBinding, type HotkeySettingsSnapshot } from "./lib/hotkey-settings";
import fixture from "../tests/fixtures/contracts/hotkey_settings.json";

afterEach(cleanup);

const original = parseHotkeyBinding(fixture.valid[0])!;
const custom = parseHotkeyBinding(fixture.valid[1])!;
const conflict = parseHotkeySettingsSnapshot(fixture.startup_conflict)!;

function states(initial: HotkeySettingsSnapshot) {
  let update: (revision: string) => void;
  let snapshot = initial;
  const unsubscribe = vi.fn();
  const control = {
    available: true,
    snapshot: vi.fn(async () => snapshot),
    subscribe: vi.fn(async (listener: typeof update) => { update = listener; return unsubscribe; }),
    apply: vi.fn(async (binding: HotkeyBinding): Promise<HotkeySettingsSnapshot> => ({
      ...initial, revision: "8", configured: binding, active: binding, error: null,
    })),
  };
  return {
    control, unsubscribe,
    emit(next: HotkeySettingsSnapshot) {
      snapshot = next;
      update(next.revision);
    },
  };
}

it("validates the shared finite binding wire contract and strict snapshot", () => {
  for (const binding of fixture.valid) expect(parseHotkeyBinding(binding)).toEqual(binding);
  for (const binding of fixture.invalid) expect(parseHotkeyBinding(binding)).toBeNull();
  expect(conflict).toEqual(fixture.startup_conflict);
  expect(parseHotkeySettingsSnapshot({ ...conflict, active: custom })).toBeNull();
  expect(parseHotkeySettingsSnapshot({ ...conflict, revision: "18446744073709551616" })).toBeNull();
  expect(parseHotkeySettingsSnapshot({ ...conflict, blocked: true, error: null })).toBeNull();
});

it("keeps the old active key visible across a rejected save and can retry the selected key", async () => {
  const result = states({ ...conflict, active: original, error: null });
  result.control.apply.mockRejectedValueOnce({ code: "busy", message: "Ctrl+Shift+Q 与系统或其他软件的全局快捷键冲突，请换一个组合键。" });
  const view = render(<HotkeySettings control={result.control} closing={false} />);
  await screen.findByText("当前生效：Ctrl+Alt+V");
  fireEvent.change(screen.getByLabelText("修饰键"), { target: { value: "ctrl_shift" } });
  fireEvent.change(screen.getByLabelText("字母键"), { target: { value: "Q" } });
  fireEvent.click(screen.getByRole("button", { name: "应用快捷键" }));
  await screen.findByRole("alert", { name: "" });
  expect(screen.getByRole("alert").textContent).toBe("Ctrl+Shift+Q 与系统或其他软件的全局快捷键冲突，请换一个组合键。");
  expect(screen.getByText("当前生效：Ctrl+Alt+V")).toBeTruthy();
  expect(screen.queryByText("快捷键已保存。")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "应用快捷键" }));
  await screen.findByText("当前生效：Ctrl+Shift+Q");
  expect(result.control.apply).toHaveBeenNthCalledWith(2, custom);
  view.unmount();
  expect(result.unsubscribe).toHaveBeenCalledTimes(1);
});

it("allows retry of an occupied startup key and ignores stale replies and events", async () => {
  const result = states(conflict);
  let finish!: (snapshot: HotkeySettingsSnapshot) => void;
  result.control.apply.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  render(<HotkeySettings control={result.control} closing={false} />);
  await screen.findByText("已配置：Ctrl+Alt+V");
  expect(screen.getByRole("alert").textContent).toBe(conflict.error);
  expect(screen.getByText(/当前没有生效的热键/)).toBeTruthy();
  fireEvent.click(screen.getByRole("button", { name: "应用快捷键" }));
  expect(result.control.apply).toHaveBeenCalledWith(original);
  await act(async () => result.emit({ ...conflict, revision: "10", configured: custom, active: custom, error: null }));
  await act(async () => {
    result.emit(conflict);
    finish({ ...conflict, revision: "8", active: original, error: null });
  });
  expect(screen.getByText("当前生效：Ctrl+Shift+Q")).toBeTruthy();
  expect(screen.getByText(/状态已变化/)).toBeTruthy();
  expect(screen.queryByText("快捷键已保存。")).toBeNull();
});
