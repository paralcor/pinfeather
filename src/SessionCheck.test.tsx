// @vitest-environment jsdom
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import ManualPanel from "./ManualPanel";
import { createSessionCheckAdapters, type CheckRequest } from "./lib/session-check";
const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke, isTauri: () => true }));
vi.mock("@tauri-apps/api/event", () => ({ listen: native.listen }));
afterEach(() => { cleanup(); vi.clearAllMocks(); });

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
