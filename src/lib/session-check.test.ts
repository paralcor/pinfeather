import { expect, it, vi } from "vitest";
import { parseStatusResult } from "./ipc";
import { createSessionCheckAdapters, parseSessionCheckSnapshot } from "./session-check";

const state = { schema: 1, kind: "session_check", generation: "a".repeat(32), revision: "1", phase: "waiting_ready", outcome: null, panel: { revision: "1", session_id: null, phase: "hidden", hotkey: "not_started", error: null }, observation: null, resources_closed: false, authorizes_paste: false };

it("provides only a synthetic read view and cannot expose copy, capture, or paste", async () => {
  const invoke = vi.fn();
  const adapters = createSessionCheckAdapters({ invoke, listen: vi.fn() });
  expect(adapters.bridge.available).toBe(true);
  expect(adapters.bridge.autoPaste).toBeUndefined();
  expect(adapters.bridge.copyText).toBeUndefined();
  expect(adapters.settings.available).toBe(false);
  expect(adapters.residency.available).toBe(false);
  expect(parseStatusResult(await adapters.bridge.status())).toMatchObject({ ok: true });
  const page = await adapters.bridge.list("read-only", null, "");
  expect(page.summaries).toHaveLength(1);
  await expect(adapters.bridge.setEnabled(true)).rejects.toThrow();
  expect(invoke).not.toHaveBeenCalled();
});

it("rejects unsolicited fields, identifiers, unknown versions and positive authority", () => {
  expect(parseSessionCheckSnapshot(state).phase).toBe("waiting_ready");
  for (const wrong of [{ ...state, schema: true }, { ...state, schema: 2 }, { ...state, authorizes_paste: true }, { ...state, target: { pid: 7 } }, { ...state, observation: { ime: "idle", normal: true, same_desktop: true, editable_edge: true, watch_valid: true, pid: 7 } }]) expect(() => parseSessionCheckSnapshot(wrong)).toThrow();
});

it("does not retry a consumed return when confirmation is lost", async () => {
  const ready = { ...state, phase: "panel_ready", panel: { ...state.panel, phase: "ready", session_id: "b".repeat(32) } };
  const invoke = vi.fn(async request => { if (request.action === "status") return ready; throw new Error("lost confirmation"); });
  const adapters = createSessionCheckAdapters({ invoke, listen: async () => () => {} });
  await adapters.snapshot();
  await expect(adapters.returnAndCheck("b".repeat(32))).rejects.toThrow();
  await expect(adapters.returnAndCheck("b".repeat(32))).rejects.toThrow();
  expect(invoke.mock.calls.filter(([r]) => r.action === "return")).toHaveLength(1);
});

it("ignores older revisions and refuses a new instance or terminal revival", async () => {
  let raw: unknown = state;
  const invoke = vi.fn(async () => raw);
  const adapters = createSessionCheckAdapters({ invoke, listen: async () => () => {} });
  await adapters.snapshot();
  raw = { ...state, revision: "3", phase: "closed", outcome: "cancelled", resources_closed: true };
  await adapters.snapshot();
  raw = { ...state, revision: "2" };
  expect((await adapters.snapshot()).phase).toBe("closed");
  raw = { ...state, revision: "4" };
  await expect(adapters.snapshot()).rejects.toThrow();
  const calls = invoke.mock.calls.length;
  await expect(adapters.arm()).rejects.toThrow();
  expect(invoke).toHaveBeenCalledTimes(calls);
  raw = { ...state, generation: "c".repeat(32) };
  const other = createSessionCheckAdapters({ invoke, listen: async () => () => {} });
  await other.snapshot(); raw = state; await expect(other.snapshot()).rejects.toThrow();
});
