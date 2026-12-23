import { invoke } from "@tauri-apps/api/core";
import { parseU64String } from "./ipc";

const DEFAULT_PORT = 45873;
export const LAN_POLL_INTERVAL_MS = 2000;
const phases = ["unpaired", "connecting", "listening", "verifying", "binding", "connected",
  "reconnecting", "paused", "stopping", "stopped", "error"] as const;
const actions = ["listen", "connect", "confirm", "pause", "resume", "revoke", "cancel", "relocate"] as const;
const codePattern = /^[0-9A-F]{4}(?:-[0-9A-F]{4}){7}$/;
const collectionIdPattern = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;

export type LanPhase = typeof phases[number];
type LanActionName = typeof actions[number];
export type LanAddressAction = "listen" | "connect" | "relocate";
export type LanAction =
  | { type: LanAddressAction; address: string }
  | { type: "confirm"; code: string }
  | { type: "pause" | "resume" | "revoke" | "cancel" };

type LanConnection = {
  ticket: string;
  phase: LanPhase;
  role: "listen" | "connect" | null;
  address: string | null;
  code: string | null;
  paired: boolean;
  localConfirmed: boolean;
  peerConfirmed: boolean;
  remainingSeconds: number | null;
  actions: LanActionName[];
  error: string | null;
};

type LanQueue = { clips: number; collections: number; skipped: number; sent: number; received: number };
export type CollectionReceipt = { collection_id: string; revision: string };
export type LanSnapshot = { connection: LanConnection; localAddresses: string[]; queue: LanQueue | null };

export function normalizeLanAddress(input: string): string | null {
  const match = /^((?:0|[1-9][0-9]{0,2})(?:\.(?:0|[1-9][0-9]{0,2})){3})(?::([0-9]{1,5}))?$/.exec(input.trim());
  if (!match) return null;
  const [first, second, third, fourth] = match[1].split(".").map(Number);
  const port = match[2] === undefined ? DEFAULT_PORT : Number(match[2]);
  const privateAddress = first === 10 || (first === 172 && second >= 16 && second <= 31) ||
    (first === 192 && second === 168);
  if (!privateAddress || second > 255 || third > 255 || fourth > 255 || port < 1 || port > 65535) return null;
  return match[1] + ":" + port;
}

function fields(value: unknown, names: string): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value) &&
    Object.keys(value).sort().join(",") === names;
}

function oneOf<T extends string>(values: readonly T[], value: unknown): value is T {
  return typeof value === "string" && values.includes(value as T);
}

function validAddress(value: unknown): value is string {
  return typeof value === "string" && value.trim() === value && normalizeLanAddress(value) !== null;
}

function validCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function validConnection(value: unknown): value is LanConnection {
  if (!fields(value, "actions,address,code,error,localConfirmed,paired,peerConfirmed,phase,remainingSeconds,role,ticket") ||
      typeof value.ticket !== "string" || !/^[a-f0-9]{32}$/.test(value.ticket) ||
      !oneOf(phases, value.phase) || !(value.role === null || value.role === "listen" || value.role === "connect") ||
      !(value.address === null || validAddress(value.address)) || (value.role === null) !== (value.address === null) ||
      typeof value.paired !== "boolean" || typeof value.localConfirmed !== "boolean" ||
      typeof value.peerConfirmed !== "boolean" || !Array.isArray(value.actions) ||
      !value.actions.every(name => oneOf(actions, name)) || new Set(value.actions).size !== value.actions.length ||
      !(value.error === null || (typeof value.error === "string" && /^[a-z_]{1,32}$/.test(value.error)))) return false;
  if (value.phase === "verifying") {
    return !value.paired && value.role !== null && typeof value.code === "string" && codePattern.test(value.code) &&
      validCount(value.remainingSeconds) && value.remainingSeconds <= 120;
  }
  return value.code === null && value.remainingSeconds === null && !value.actions.includes("confirm");
}

function validQueue(value: unknown): value is LanQueue {
  return fields(value, "clips,collections,received,sent,skipped") && Object.values(value).every(validCount);
}

export function parseLanSnapshot(value: unknown): LanSnapshot | null {
  if (!fields(value, "connection,localAddresses,queue") || !validConnection(value.connection) ||
      !Array.isArray(value.localAddresses) || !value.localAddresses.every(validAddress) ||
      !(value.queue === null || validQueue(value.queue))) return null;
  return { connection: value.connection, localAddresses: value.localAddresses, queue: value.queue };
}

function checkedSnapshot(raw: unknown): LanSnapshot {
  const reply = parseLanSnapshot(raw);
  if (!reply) throw new Error("invalid LAN status");
  return reply;
}

export async function getLanStatus(): Promise<LanSnapshot> {
  return checkedSnapshot(await invoke("lan_status_v1"));
}

export async function applyLanAction(request: LanAction, ticket: string): Promise<LanSnapshot> {
  return checkedSnapshot(await invoke("lan_control_v1", { ticket, request }));
}

function validSelection(revision: unknown, id: unknown) {
  return parseU64String(revision).ok && typeof id === "string" && collectionIdPattern.test(id) &&
    id !== "00000000-0000-0000-0000-000000000000";
}

// Null invalidates stale access without advertising an arrival. Ignore malformed events.
export function parseCollectionReceipt(value: unknown): CollectionReceipt | null | undefined {
  if (value === null) return null;
  if (!fields(value, "collection_id,revision") || typeof value.collection_id !== "string" ||
      typeof value.revision !== "string" || value.revision === "0" || !validSelection(value.revision, value.collection_id)) return;
  return { collection_id: value.collection_id, revision: value.revision };
}

export async function sendLanCollection(revision: string, collectionId: string, ticket: string): Promise<void> {
  if (!/^[a-f0-9]{32}$/.test(ticket) || !validSelection(revision, collectionId)) throw { code: "invalid_input" };
  const reply = await invoke("lan_send_collection_v1", { ticket, request: { revision, collection_id: collectionId } });
  if (reply !== null) throw new Error("invalid LAN queue acknowledgement");
}

export type BlockedCollection = { seq: string; fingerprint: string; reason: "invalid" | "too_large" | "peer_limit" };

function validIssue(value: unknown): value is BlockedCollection {
  return fields(value, "fingerprint,reason,seq") && typeof value.seq === "string"
    && parseU64String(value.seq).ok && value.seq !== "0" && BigInt(value.seq) <= 9223372036854775807n
    && typeof value.fingerprint === "string" && /^[0-9a-f]{64}$/.test(value.fingerprint)
    && (value.reason === "invalid" || value.reason === "too_large" || value.reason === "peer_limit");
}

export async function inspectLanQueue(ticket: string): Promise<BlockedCollection | null> {
  if (!/^[a-f0-9]{32}$/.test(ticket)) throw { code: "invalid_input" };
  const result = await invoke("lan_inspect_queue_v1", { ticket });
  if (result === null || validIssue(result)) return result;
  throw new Error("invalid LAN queue report");
}

export async function discardBlockedCopy(ticket: string, issue: BlockedCollection): Promise<void> {
  if (!/^[a-f0-9]{32}$/.test(ticket) || !validIssue(issue)) throw { code: "invalid_input" };
  const request = { seq: issue.seq, fingerprint: issue.fingerprint };
  const result = await invoke("lan_discard_blocked_v1", { ticket, request });
  if (result !== null) throw new Error("invalid LAN discard acknowledgement");
}

function codeFrom(error: unknown): unknown {
  return typeof error === "object" && error !== null && "code" in error ? error.code : null;
}

export function lanActionError(error: unknown): string {
  switch (codeFrom(error)) {
    case "invalid_input": return "当前状态无法执行此操作，或地址格式无效。请核对状态和地址后重试。";
    case "permission_unknown": return "未能确认对方设备。请在两台设备上重新核对安全码。";
    case "target_changed": return "连接或配对状态已变化。请核对本机和对方的状态。";
    case "storage_unavailable": return "局域网设置或待发队列暂不可用。请核对状态后重试。";
    case "busy": return "局域网同步正在处理另一项操作，请稍后重试。";
    case "timeout": return "未能及时确认操作结果。请核对新的连接状态后再试。";
    default: return "无法确认操作结果。请核对新的连接状态后再试。";
  }
}

export function lanCollectionError(error: unknown): string {
  switch (codeFrom(error)) {
    case "invalid_input": return "集合为空或不可发送，请检查集合内容。";
    case "target_changed": return "集合已更改或设备状态已变化，请重新选择并确认发送。";
    case "permission_unknown": return "请先配对并启用同步。含有受限材料、或含有来源无法确认的旧材料时，集合无法发送。";
    case "capacity_exceeded": return "集合超出发送大小限制，或待发队列已满。请减少材料或等已有任务发送后重试。";
    case "busy": return "发送队列当前繁忙，请稍后重新确认发送。";
    case "storage_unavailable": return "待发队列暂不可用。请核对局域网同步状态后重试。";
    default: return "无法确认集合是否加入队列。请核对待发统计，再决定是否重新发送。";
  }
}
