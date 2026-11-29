import { parseSessionCheckSnapshot, type SessionCheckSnapshot } from "./session-check";
export interface FocusEvidenceView {
  schema: 2; kind: "focus_evidence_session"; capability: "focus-evidence-v1";
  native_return: SessionCheckSnapshot;
  focus_evidence: { result: string; initial_match: boolean; equal: boolean; different: boolean; unavailable: boolean; equal_after_different: boolean; product: boolean; other: boolean; unknown_pid: boolean; quality: string; coverage: "not_proven"; pairing: "unpaired"; authorizes_paste: false };
  cleanup: { terminal: string; owned_resources_closed: boolean; subscription_cleanup: string };
}
function obj(v: unknown): v is Record<string, unknown> { return !!v && typeof v === "object" && !Array.isArray(v); }
function keys(v: Record<string, unknown>, expected: string) { return Object.keys(v).sort().join(",") === expected; }
export function parseFocusEvidenceView(raw: unknown): FocusEvidenceView {
  if (!obj(raw) || !keys(raw, "capability,cleanup,focus_evidence,kind,native_return,schema") || raw.schema !== 2 || raw.kind !== "focus_evidence_session" || raw.capability !== "focus-evidence-v1") throw new Error("focus capability unavailable");
  parseSessionCheckSnapshot(raw.native_return);
  const e = raw.focus_evidence, c = raw.cleanup;
  if (!obj(e) || !keys(e, "authorizes_paste,coverage,different,equal,equal_after_different,initial_match,other,pairing,product,quality,result,unavailable,unknown_pid") || !["not_started", "recorded", "unknown", "failed"].includes(e.result as string) || !["complete_local", "unknown"].includes(e.quality as string) || e.authorizes_paste !== false || e.coverage !== "not_proven" || e.pairing !== "unpaired" || ["initial_match", "equal", "different", "unavailable", "equal_after_different", "product", "other", "unknown_pid"].some(k => typeof e[k] !== "boolean") || (e.equal_after_different && !(e.equal && e.different)) || (e.result === "recorded" && (!e.initial_match || !(e.equal || e.different) || e.unavailable || e.quality !== "complete_local"))) throw new Error("invalid focus evidence");
  if (!obj(c) || !keys(c, "owned_resources_closed,subscription_cleanup,terminal") || typeof c.owned_resources_closed !== "boolean" || !["not_started", "closed_confirmed", "aborted_reaped", "retained_blocked"].includes(c.terminal as string) || !["not_started", "confirmed", "unconfirmed"].includes(c.subscription_cleanup as string) || (c.terminal === "closed_confirmed" && (!c.owned_resources_closed || c.subscription_cleanup !== "confirmed")) || (c.terminal === "aborted_reaped" && (!c.owned_resources_closed || c.subscription_cleanup !== "unconfirmed")) || (c.terminal === "retained_blocked" && c.owned_resources_closed)) throw new Error("invalid focus cleanup");
  return raw as unknown as FocusEvidenceView;
}
export function createFocusEvidenceBoundary() {
  let current: FocusEvidenceView | null = null, failed = false;
  return (raw: unknown): FocusEvidenceView => {
    try {
      if (failed) throw new Error("focus boundary closed");
      const next = parseFocusEvidenceView(raw);
      if (current) {
        if (next.native_return.generation !== current.native_return.generation) throw new Error("focus generation changed");
        if (BigInt(next.native_return.revision) < BigInt(current.native_return.revision)) return current;
        if (["closed", "retained_blocked"].includes(current.native_return.phase) && JSON.stringify(next) !== JSON.stringify(current)) {
          const sameFacts = JSON.stringify({ ...next, focus_evidence: { ...next.focus_evidence, result: current.focus_evidence.result, quality: current.focus_evidence.quality } }) === JSON.stringify(current);
          if (!sameFacts) throw new Error("closed focus episode changed");
          // A late healthy wrapper cannot revive evidence invalidated by the monitor.
          if (current.focus_evidence.result === "unknown" && current.focus_evidence.quality === "unknown" && next.focus_evidence.result === "recorded" && next.focus_evidence.quality === "complete_local") return current;
          if (next.focus_evidence.result !== "unknown" || next.focus_evidence.quality !== "unknown") throw new Error("closed focus episode changed");
        }
      }
      current = next; return next;
    } catch (error) { failed = true; throw error; }
  };
}
