import type { DesktopBridge, ManualPanelControl } from "./desktop";
import { parseManualPanelSnapshot, type ManualPanelSnapshot, type StatusResult } from "./ipc";
import type { SettingsControl } from "./settings";
import type { ResidencyControl } from "./residency";

const phases = ["waiting_ready", "arming", "armed", "capturing", "panel_waiting", "panel_ready", "returning", "closing", "closed", "retained_blocked"] as const;
const outcomes = ["observed_no_send", "refused", "cancelled", "timeout", "capture_failed", "hotkey_failed", "gui_failed", "protocol_error", "cleanup_failed"];
export interface SessionCheckSnapshot {
  schema: 1; kind: "session_check"; generation: string; revision: string;
  phase: typeof phases[number]; outcome: string | null; panel: ManualPanelSnapshot;
  observation: { normal: boolean; same_desktop: boolean; editable_edge: boolean; ime: "idle" | "composing" | "unknown"; watch_valid: boolean } | null;
  resources_closed: boolean; authorizes_paste: false;
}
export interface CheckRequest { schema: 1; action: string; generation?: string; session_id?: string; request_id?: string }
export interface SessionCheckTransport {
  invoke(request: CheckRequest): Promise<unknown>;
  listen(callback: (value: unknown) => void): Promise<() => void>;
}
function object(value: unknown): value is Record<string, unknown> { return typeof value === "object" && value !== null && !Array.isArray(value); }
export function parseSessionCheckSnapshot(value: unknown): SessionCheckSnapshot {
  if (!object(value) || Object.keys(value).sort().join(",") !== "authorizes_paste,generation,kind,observation,outcome,panel,phase,resources_closed,revision,schema" || value.schema !== 1 || value.kind !== "session_check" || value.authorizes_paste !== false || typeof value.resources_closed !== "boolean" || typeof value.generation !== "string" || !/^[a-f0-9]{32}$/.test(value.generation) || typeof value.revision !== "string" || !/^(0|[1-9][0-9]{0,19})$/.test(value.revision) || BigInt(value.revision) > 18446744073709551615n || !phases.includes(value.phase as SessionCheckSnapshot["phase"]) || (value.outcome !== null && !outcomes.includes(value.outcome as string)) || !parseManualPanelSnapshot(value.panel)) throw new Error("invalid session check state");
  const observed = value.observation;
  if (observed !== null && (!object(observed) || Object.keys(observed).sort().join(",") !== "editable_edge,ime,normal,same_desktop,watch_valid" || ["normal", "same_desktop", "editable_edge", "watch_valid"].some(key => typeof observed[key] !== "boolean") || !["idle", "composing", "unknown"].includes(observed.ime as string))) throw new Error("invalid session check observation");
  if (value.resources_closed !== (value.phase === "closed")) throw new Error("invalid session check cleanup");
  return value as unknown as SessionCheckSnapshot;
}

const body = "PINFEATHER-READ-ONLY\n只读合成条目，不来自剪贴板或数据库。";
const syntheticStatus: StatusResult = {
  revision: "1", state: "paused", services: { listener: "not_started", worker: "not_started", storage: "ready", hotkey: "not_started", target_observer: "not_started" },
  capture: { user_enabled: false, admission_open: false, policy_epoch: 1 }, counters: { observed: "0", captured: "0", persisted: "0", ignored: "0", superseded: "0", failed: "0", overloaded: "0", cancelled: "0" },
  queue: { items: 0, bytes: 0 }, history: { items: 1, payload_bytes: body.length * 2, favorites: 0, revision: "1" }, data_dir: "D:\\Synthetic\\ReadOnlyView", versions: { app: "0.1.0", schema: 2, worker_protocol: 1 }, last_paste: null,
};
function denied(): never { throw new Error("只读验收模式不允许此操作。"); }

export function createSessionCheckAdapters(transport: SessionCheckTransport) {
  let current: SessionCheckSnapshot | null = null;
  let failed = false, returnConsumed = false, armConsumed = false;
  function accept(raw: unknown) {
    try {
      if (failed) denied();
      const next = parseSessionCheckSnapshot(raw);
      if (current && next.generation !== current.generation) throw new Error("session check instance changed");
      if (current && BigInt(next.revision) < BigInt(current.revision)) return current;
      if (current && ["closed", "retained_blocked"].includes(current.phase) && next.phase !== current.phase) throw new Error("terminal session check cannot revive");
      current = next; return current;
    } catch (error) { failed = true; throw error; }
  }
  async function snapshot() { if (failed) denied(); return accept(await transport.invoke({ schema: 1, action: "status" })); }
  async function action(action: string, extra: Partial<CheckRequest> = {}) {
    if (failed) denied();
    const state = current ?? await snapshot();
    return accept(await transport.invoke({ schema: 1, action, generation: state.generation, ...extra }));
  }
  const bridge: DesktopBridge = {
    available: true,
    async status() { return structuredClone(syntheticStatus); },
    async list(request_id, cursor, query = "", favoritesOnly = false) {
      return { request_id, normalized_query: query, summaries: cursor || favoritesOnly || !body.toLowerCase().includes(query.toLowerCase()) ? [] : [{ favorited: false, id: "1", captured_at_ms: 1, kind: "text", preview: "只读合成条目", format_names: ["CF_UNICODETEXT"], omitted_format_count: 0, payload_bytes: body.length * 2, source_process: null, source_confidence: "unknown" }], next_cursor: null };
    },
    async getText(request_id, clip_id, offset) { if (clip_id !== "1" || offset !== 0) denied(); return { request_id, clip_id, text: body, next_offset: null }; },
    async setEnabled() { return denied(); },
    async subscribe() { return () => {}; },
  };
  const settings: SettingsControl = { available: false, async snapshot() { return denied(); }, async apply() { return denied(); }, async subscribe() { return () => {}; } };
  const residency: ResidencyControl = { available: false, async snapshot() { return denied(); }, async exit() { return denied(); }, async retrySaving() { return denied(); }, async subscribe() { return () => {}; } };
  const panel: ManualPanelControl = {
    available: true,
    async snapshot() { return (await snapshot()).panel; },
    async subscribe(callback) { return transport.listen(value => { try { callback(accept(value).panel); } catch { failed = true; } }); },
    async open() { return denied(); },
    async ready(session_id) { return (await action("panel_ready", { session_id })).panel; },
    async hide() { return (await action("cancel")).panel; },
    history() { return bridge; },
  };
  return { bridge, settings, residency, panel, snapshot,
    async subscribe(callback: (state: SessionCheckSnapshot) => void, rejected: () => void = () => {}) { return transport.listen(value => { try { callback(accept(value)); } catch { rejected(); } }); },
    async arm() { if (failed || armConsumed) denied(); armConsumed = true; return action("arm"); },
    async returnAndCheck(session_id: string) { if (failed || returnConsumed) denied(); returnConsumed = true; return action("return", { session_id, request_id: crypto.randomUUID() }); },
    async cancel() { return action("cancel"); },
    async exit() { return action("exit"); },
  };
}
export type SessionCheckAdapters = ReturnType<typeof createSessionCheckAdapters>;
