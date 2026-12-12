import { invoke } from "@tauri-apps/api/core";
import { MAX_HISTORY_ITEMS, MAX_HISTORY_PAYLOAD_BYTES, parsePositiveId, parseU64String } from "./ipc";

export interface Policy {
  enabled: boolean;
  max_days: number;
  max_items: number;
  max_payload_bytes: number;
}
export interface Settings { policy: Policy; double_copy: boolean }
interface Usage { items: number; favorites: number; payload_bytes: number }
export interface Preview {
  token: string;
  policy: Policy;
  remove_items: number;
  remove_bytes: number;
  usage: Usage;
  can_apply: boolean;
}
export interface TagCount { name: string; count: number }

function exact(value: unknown, ...keys: string[]): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    && Object.keys(value).length === keys.length && keys.every(key => Object.hasOwn(value, key));
}

function integer(value: unknown, max: number, min = 0): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= min && value <= max;
}

function invalid(): never {
  throw new Error("Invalid history tools response");
}

async function request(payload: Record<string, unknown>, op: string): Promise<unknown> {
  const data = await invoke("history_tools_v1", { request: payload });
  return exact(data, "op", "value") && data.op === op ? data.value : invalid();
}

export function validPolicy(value: unknown): value is Policy {
  return exact(value, "enabled", "max_days", "max_items", "max_payload_bytes")
    && typeof value.enabled === "boolean" && integer(value.max_days, 36500)
    && integer(value.max_items, MAX_HISTORY_ITEMS, 1)
    && integer(value.max_payload_bytes, MAX_HISTORY_PAYLOAD_BYTES, 1);
}

function validUsage(value: unknown): value is Usage {
  return exact(value, "items", "favorites", "payload_bytes") && integer(value.items, MAX_HISTORY_ITEMS)
    && integer(value.favorites, value.items) && integer(value.payload_bytes, MAX_HISTORY_PAYLOAD_BYTES)
    && (value.items > 0 || value.payload_bytes === 0);
}

function settings(value: unknown): Settings {
  if (!exact(value, "policy", "double_copy") || !validPolicy(value.policy) || typeof value.double_copy !== "boolean") invalid();
  return { policy: value.policy, double_copy: value.double_copy };
}

export async function loadSettings() {
  return settings(await request({ op: "load" }, "settings"));
}

export async function doubleCopy(enabled: boolean) {
  const updated = settings(await request({ op: "double_copy", enabled }, "settings"));
  return updated.double_copy === enabled ? updated : invalid();
}

export async function previewPolicy(policy: Policy): Promise<Preview> {
  if (!validPolicy(policy)) invalid();
  const result = await request({ op: "preview", policy }, "preview");
  if (!exact(result, "token", "policy", "remove_items", "remove_bytes", "usage", "can_apply")) invalid();
  const { token, policy: echoed, usage, remove_items, remove_bytes, can_apply } = result;
  if (typeof token !== "string" || !/^[a-f0-9]{8}-[a-f0-9]{4}-4[a-f0-9]{3}-[89ab][a-f0-9]{3}-[a-f0-9]{12}$/.test(token)
    || !validPolicy(echoed) || echoed.enabled !== policy.enabled || echoed.max_days !== policy.max_days
    || echoed.max_items !== policy.max_items || echoed.max_payload_bytes !== policy.max_payload_bytes
    || !validUsage(usage) || !integer(remove_items, usage.items - usage.favorites)
    || !integer(remove_bytes, usage.payload_bytes) || typeof can_apply !== "boolean") invalid();
  if ((!policy.enabled && !can_apply) || ((!policy.enabled || !can_apply) && remove_items > 0)
    || (!remove_items && remove_bytes > 0) || (remove_items === usage.items && remove_bytes !== usage.payload_bytes)
    || (policy.enabled && can_apply && (usage.items - remove_items > policy.max_items
      || usage.payload_bytes - remove_bytes > policy.max_payload_bytes))) invalid();
  return { token, policy, usage, remove_items, remove_bytes, can_apply };
}

export async function applyPolicy(preview: Preview) {
  if (!preview.can_apply) invalid();
  const result = await request({ op: "apply", token: preview.token }, "applied");
  if (!validUsage(result) || result.items !== preview.usage.items - preview.remove_items
    || result.favorites !== preview.usage.favorites
    || result.payload_bytes !== preview.usage.payload_bytes - preview.remove_bytes) invalid();
}

export function validTag(value: unknown): value is string {
  return typeof value === "string" && value.length > 0 && value.length <= 64
    && Array.from(value).length <= 32 && !/^\p{White_Space}|\p{White_Space}$|[\p{Cc}\p{Cs}]/u.test(value);
}

function tagCounts(value: unknown): TagCount[] {
  if (!Array.isArray(value) || value.length > 256) invalid();
  const seen = new Set<string>();
  return value.map(entry => {
    if (!exact(entry, "name", "count") || !validTag(entry.name) || seen.has(entry.name)
      || !integer(entry.count, MAX_HISTORY_ITEMS, 1)) invalid();
    seen.add(entry.name);
    return { name: entry.name, count: entry.count };
  });
}

export async function loadTags() {
  return tagCounts(await request({ op: "tags" }, "tags"));
}

function validNames(names: unknown): names is string[] {
  return Array.isArray(names) && names.length <= 16 && names.every(validTag) && new Set(names).size === names.length;
}

export function sameNames(a: string[], b: string[]) {
  return a.length === b.length && a.every(name => b.includes(name));
}

function clipTags(value: unknown, id: string) {
  if (!exact(value, "clip_id", "tags") || value.clip_id !== id || !validNames(value.tags)) invalid();
  return value.tags;
}

export async function loadClipTags(id: string) {
  if (!parsePositiveId(id).ok) invalid();
  const [value, choices] = await Promise.all([
    request({ op: "clip_tags", clip_id: id }, "clip_tags"),
    loadTags(),
  ]);
  return { tags: clipTags(value, id), choices };
}

export async function replaceTags(id: string, expected: string[], tags: string[]) {
  if (!parsePositiveId(id).ok || !validNames(expected) || !validNames(tags)) invalid();
  const value = await request({ op: "replace_tags", clip_id: id, expected, tags }, "clip_tags");
  const saved = clipTags(value, id);
  return sameNames(saved, tags) ? saved : invalid();
}

export async function updateTag(tag: TagCount, revision: string, replacement: string | null) {
  if (!parseU64String(revision).ok || !validTag(tag.name) || !integer(tag.count, MAX_HISTORY_ITEMS, 1)
    || (replacement !== null && (!validTag(replacement) || replacement === tag.name))) invalid();
  const expected = { name: tag.name, expected_count: tag.count, expected_revision: revision };
  const payload = replacement === null ? { op: "remove_tag", ...expected } : { op: "rename_tag", ...expected, replacement };
  const items = tagCounts(await request(payload, "tags"));
  if (items.some(item => item.name === tag.name)
    || (replacement !== null && !items.some(item => item.name === replacement && item.count === tag.count))) invalid();
  return items;
}
