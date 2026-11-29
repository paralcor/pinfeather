// @vitest-environment jsdom
import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import SessionCheck from "./SessionCheck";
import { createFocusEvidenceBoundary, parseFocusEvidenceView } from "./lib/focus-evidence";
const native = vi.hoisted(() => ({ invoke: vi.fn(), listen: vi.fn(async (_name: string, _callback: (event: { payload: unknown }) => void) => () => {}) }));
vi.mock("@tauri-apps/api/core", () => ({ invoke: native.invoke, isTauri: () => true }));
vi.mock("@tauri-apps/api/event", () => ({ listen: native.listen }));
afterEach(() => { cleanup(); vi.clearAllMocks(); });
function view() { return { schema: 2, kind: "focus_evidence_session", capability: "focus-evidence-v1", native_return: { schema: 1, kind: "session_check", generation: "a".repeat(32), revision: "10", phase: "closed", outcome: "refused", panel: { revision: "1", session_id: null, phase: "hidden", hotkey: "not_started", error: null }, observation: null, resources_closed: true, authorizes_paste: false }, focus_evidence: { result: "recorded", initial_match: true, equal: true, different: true, unavailable: false, equal_after_different: true, product: true, other: false, unknown_pid: false, quality: "complete_local", coverage: "not_proven", pairing: "unpaired", authorizes_paste: false }, cleanup: { terminal: "closed_confirmed", owned_resources_closed: true, subscription_cleanup: "confirmed" } }; }
it("keeps native refusal separate from A B A cache evidence in the real view", async () => {
  native.invoke.mockResolvedValue(view());render(<SessionCheck focus panel={false} />);
  await screen.findByText(/原生返回：refused；证据采集：recorded/);
  expect(screen.getByText(/不证明连续性或同一逻辑控件/)).toBeTruthy();
  expect(native.invoke.mock.calls.every(([command]) => command === "focus_evidence_v1")).toBe(true);
});
it("rejects legacy capability, identity leaks, authority promotion and broken cleanup", () => {
  const good = view();expect(parseFocusEvidenceView(good).native_return.outcome).toBe("refused");
  for (const mutate of [(v: any) => v.schema = 1, (v: any) => v.focus_evidence.runtime = [1], (v: any) => v.focus_evidence.authorizes_paste = true, (v: any) => v.focus_evidence.coverage = "proven", (v: any) => v.cleanup.owned_resources_closed = false, (v: any) => v.focus_evidence.equal = false]) { const bad = structuredClone(good);mutate(bad);expect(() => parseFocusEvidenceView(bad)).toThrow(); }
});
it("ignores stale wrappers and permanently seals changed terminal generations", () => {
  const accept = createFocusEvidenceBoundary(), current = accept(view());const old = view();old.native_return.revision = "9";old.focus_evidence.result = "unknown";expect(accept(old)).toBe(current);
  const changed = view();changed.native_return.generation = "b".repeat(32);expect(() => accept(changed)).toThrow();expect(() => accept(view())).toThrow();
});
function unknown(v = view()) { return { ...v, focus_evidence: { ...v.focus_evidence, result: "unknown", quality: "unknown" } }; }
function freeze<T extends object>(v: T): T { Object.values(v).forEach(value => { if (value && typeof value === "object") freeze(value); }); return Object.freeze(v); }
for (const phase of ["closed", "retained_blocked"]) {
  for (const result of ["recorded", "not_started", "failed"]) {
    it(`accepts only evidence invalidation after ${phase}/${result} without mutating native or cleanup facts`, () => {
      const before = view(); before.native_return.phase = phase; before.native_return.resources_closed = phase === "closed";
      if (phase === "retained_blocked") before.cleanup = { terminal: "retained_blocked", owned_resources_closed: false, subscription_cleanup: "unconfirmed" };
      before.focus_evidence.result = result;
      if (result !== "recorded") before.focus_evidence.quality = "unknown";
      const accept = createFocusEvidenceBoundary(), original = freeze(before), downgraded = freeze(unknown(structuredClone(before)));
      expect(accept(original)).toBe(original);
      expect(accept(downgraded)).toBe(downgraded);
      expect(downgraded.native_return).toEqual(original.native_return);
      expect(downgraded.cleanup).toEqual(original.cleanup);
      expect(original.focus_evidence.result).toBe(result);
      expect(accept(structuredClone(downgraded)).focus_evidence.result).toBe("unknown");
    });
  }
  it(`retains terminal Unknown when an otherwise identical recorded ${phase} wrapper arrives late`, () => {
    const before = view(); before.native_return.phase = phase; before.native_return.resources_closed = phase === "closed";
    if (phase === "retained_blocked") before.cleanup = { terminal: "retained_blocked", owned_resources_closed: false, subscription_cleanup: "unconfirmed" };
    const accept = createFocusEvidenceBoundary(), invalidated = freeze(unknown(before));
    accept(before); expect(accept(invalidated)).toBe(invalidated);
    expect(accept(freeze(structuredClone(before)))).toBe(invalidated);
    expect(accept(structuredClone(invalidated))).toEqual(invalidated);
  });
}
it("rejects every changed terminal fact piggybacking on invalidation and seals malformed boundaries", () => {
  const changes = [
    (v: any) => v.native_return.generation = "b".repeat(32),
    (v: any) => v.native_return.phase = "closing",
    (v: any) => v.native_return.revision = "11",
    (v: any) => v.native_return.outcome = "cancelled",
    (v: any) => v.native_return.resources_closed = false,
    (v: any) => v.native_return.panel.revision = "2",
    (v: any) => v.native_return.observation = { normal: true, same_desktop: true, editable_edge: true, ime: "idle", watch_valid: true },
    (v: any) => v.native_return.authorizes_paste = true,
    (v: any) => v.cleanup = { terminal: "aborted_reaped", owned_resources_closed: true, subscription_cleanup: "unconfirmed" },
    (v: any) => v.cleanup.owned_resources_closed = false,
    (v: any) => v.cleanup.subscription_cleanup = "unconfirmed",
    ...["initial_match", "equal", "different", "unavailable", "equal_after_different", "product", "other", "unknown_pid"].map(key => (v: any) => { v.focus_evidence[key] = !v.focus_evidence[key]; if (key === "equal" || key === "different") v.focus_evidence.equal_after_different = false; }),
    (v: any) => v.focus_evidence.authorizes_paste = true,
    (v: any) => v.focus_evidence.coverage = "proven",
    (v: any) => v.focus_evidence.pairing = "paired",
    (v: any) => v.capability = "other",
    (v: any) => v.focus_evidence.extra = false,
    (v: any) => delete v.cleanup,
  ];
  for (const mutate of changes) {
    const accept = createFocusEvidenceBoundary(); accept(view());
    const bad = unknown(); mutate(bad);
    expect(() => accept(bad)).toThrow();
    expect(() => accept(unknown())).toThrow("focus boundary closed");
  }
  const accept = createFocusEvidenceBoundary(); accept(unknown());
  const revival = view(); revival.cleanup = { terminal: "aborted_reaped", owned_resources_closed: true, subscription_cleanup: "unconfirmed" };
  expect(() => accept(revival)).toThrow("closed focus episode changed");
});
it("renders final-status Unknown and confirmed cleanup through the real event/status flow without revival", async () => {
  let event: ((event: { payload: unknown }) => void) | undefined;
  native.listen.mockImplementation(async (_name, callback) => { event = callback; return () => {}; });
  let completeStatus: ((v: unknown) => void) | undefined;
  native.invoke.mockImplementation(() => new Promise(resolve => { completeStatus = resolve; }));
  render(<SessionCheck focus panel={false} />);
  await vi.waitFor(() => expect(completeStatus).toBeTypeOf("function"));
  expect(native.listen.mock.calls[0][0]).toBe("focus_evidence_changed");
  await act(async () => { event!({ payload: view() }); });
  await screen.findByText(/证据采集：recorded/);
  await act(async () => { completeStatus!(unknown()); });
  await screen.findByText(/证据采集：unknown/);
  expect(screen.getByText(/本地回收：closed_confirmed；订阅注销：confirmed/)).toBeTruthy();
  expect(screen.getByText(/本轮状态：closed；结果：refused；资源：已回收/)).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
  await act(async () => { event!({ payload: view() }); });
  expect(screen.getByText(/证据采集：unknown/)).toBeTruthy();
  expect(screen.queryByRole("alert")).toBeNull();
  expect(native.invoke.mock.calls).toEqual([["focus_evidence_v1", { request: { schema: 1, action: "status" } }]]);
});
