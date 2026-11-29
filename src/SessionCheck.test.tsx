// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import ManualPanel from "./ManualPanel";
import SessionCheck from "./SessionCheck";
import { createSessionCheckAdapters, type CheckRequest } from "./lib/session-check";
const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke, isTauri: () => true }));
vi.mock("@tauri-apps/api/event", () => ({ listen: native.listen }));
afterEach(() => { cleanup(); vi.clearAllMocks(); });

for (const [outcome, message] of [
  ["capture_failed", "未能确认原目标，已停止本轮。请回到聊天，不要重复按快捷键。"],
  ["hotkey_failed", "快捷键注册或运行失败，本轮已停止。请回到聊天，不要重试。"],
  ["gui_failed", "快捷面板操作未完成，本轮已停止。请回到聊天，不要重试。"],
  ["timeout", "本轮等待或操作已到期，不能继续使用本轮快捷键。请回到聊天。"],
  ["refused", "原目标验证未通过，本轮已停止。请回到聊天，不要重试。"],
  ["cancelled", "本轮已取消或不再满足继续条件。请回到聊天，不要重试。"],
  ["protocol_error", "无法确认本轮准备或通信状态，已停止本轮。请回到聊天。"],
  ["cleanup_failed", "本轮资源回收未确认，请保留窗口并回到聊天。"],
  ["observed_no_send", "已返回原目标并完成只读观察，没有发送粘贴输入。"],
]) {
  it(`explains ${outcome} without changing the native result or reopening actions`, async () => {
    native.listen.mockResolvedValue(() => {});
    const phase = outcome === "cleanup_failed" ? "retained_blocked" : "closed";
    native.invoke.mockResolvedValue({ schema: 1, kind: "session_check", generation: "a".repeat(32), revision: "5", phase, outcome, panel: { revision: "1", session_id: null, phase: "hidden", hotkey: "stopped", error: null }, observation: null, resources_closed: phase === "closed", authorizes_paste: false });
    render(<SessionCheck panel={false} />);
    await screen.findByText(message);
    expect(screen.getByText(`本轮状态：${phase}；结果：${outcome}；资源：${phase === "closed" ? "已回收" : "尚未确认回收"}`)).toBeTruthy();
    expect((screen.getByRole("button", { name: "启用本轮快捷键" }) as HTMLButtonElement).disabled).toBe(true);
    expect(native.invoke.mock.calls).toEqual([["session_check_v1", { request: { schema: 1, action: "status" } }]]);
  });
}

it("uses the real panel and App with synthetic data without any default native bridge", async () => {
  const state = { schema: 1, kind: "session_check", generation: "a".repeat(32), revision: "1", phase: "panel_ready", outcome: null, panel: { revision: "1", session_id: "b".repeat(32), phase: "ready", hotkey: "ready", error: null }, observation: null, resources_closed: false, authorizes_paste: false };
  const invoke = vi.fn(async (_request: CheckRequest) => state);
  const adapters = createSessionCheckAdapters({ invoke, listen: async () => () => {} });
  const check = vi.fn(async () => {});
  render(<ManualPanel control={adapters.panel} readOnly={{ settings: adapters.settings, residency: adapters.residency }} sessionCheck={check} />);
  await screen.findByText("只读合成条目");
  expect(screen.getByText("只读合成条目；浏览和选择不会复制或回贴。")).toBeTruthy();
  expect((screen.getByRole("button", { name: "回贴原应用" }) as HTMLButtonElement).disabled).toBe(true);
  fireEvent.click(screen.getByRole("button", { name: "浏览结果" }));
  await screen.findByText(/PINFEATHER-READ-ONLY/);
  const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" });fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  fireEvent.click(screen.getByRole("button", { name: "返回原目标并验证" }));
  expect(check).not.toHaveBeenCalled();
  expect(native.invoke).not.toHaveBeenCalled();expect(native.listen).not.toHaveBeenCalled();
  expect(invoke.mock.calls.every(([request]) => ["status", "panel_ready"].includes(request.action))).toBe(true);
});
