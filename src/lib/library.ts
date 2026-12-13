import { invoke } from "@tauri-apps/api/core";
import { parseThumbnail, parseU64String } from "./ipc";

type PngRef = { id: string; bytes: number; crc32: number };
export type Item = { id: string; text: string; png?: PngRef };
export type ImageSlot = { item_id: string; offset: number };
export type Preview = { text: string; images: ImageSlot[]; shareGeneration?: string };
export const describeItem = (item: Item) => item.png ? `PNG 图片 · ${Math.ceil(item.png.bytes / 1024)} KiB` : item.text;
export type Collection = { id: string; name: string; items: Item[] };
export type Template = { id: string; name: string; body: string };
export type Library = { revision: string; collections: Collection[]; templates: Template[] };
export type LibraryWrite =
  | { op: "save"; library: Library }
  | { op: "append_mixed"; revision: string; collection_id: string; clip_ids: string[]; png_ids: string[] };
export type Output = {
  revision: string; collection_id: string; template_id: string | null; params: Record<string, string>;
};
export type Delivery = "preview" | "copy" | "export" | "share";

const bytes = new TextEncoder();
export function validText(value: unknown, kib: number): value is string {
  return typeof value === "string" && /[^\p{White_Space}]/u.test(value) && !value.includes("\0") && bytes.encode(value).length <= kib * 1024;
}

// Only classify slots here. Values come from the host on an explicit preview request.
export function templateFields(body: string) {
  if (!validText(body, 32)) return null;
  const names = new Set<string>();
  const dynamic = new Set<string>();
  const [prefix, ...slots] = body.split("{{");
  if (prefix.includes("}}")) return null;
  for (const slot of slots) {
    const parts = slot.split("}}");
    const name = parts[0].replace(/^\p{White_Space}+|\p{White_Space}+$/gu, "");
    if (parts.length !== 2) return null;
    if (name === "@date" || name === "@time" || name === "@clipboard") {
      dynamic.add(name);
      continue;
    }
    if (!/^[A-Za-z0-9_\u4e00-\u9fff]{1,40}$/.test(name)) return null;
    names.add(name);
  }
  if (!names.delete("材料") || names.size > 64) return null;
  return { inputs: [...names], dynamic: dynamic.size > 0, clipboard: dynamic.has("@clipboard") };
}

export function parameters(body: string): string[] | null {
  return templateFields(body)?.inputs ?? null;
}

function fields(value: unknown, keys: string): value is Record<string, unknown> {
  return !!value && typeof value === "object" && !Array.isArray(value) && Object.keys(value).sort().join(",") === keys;
}

function validName(value: unknown): value is string {
  return typeof value === "string" && /[^\p{White_Space}]/u.test(value) && !/\p{Cc}/u.test(value) && Array.from(value).length <= 80;
}

function validImage(value: unknown) {
  return fields(value, "id,png,text") && value.text === "" &&
    fields(value.png, "bytes,crc32,id") && typeof value.png.id === "string" && ticketFormat.test(value.png.id) &&
    typeof value.png.bytes === "number" && Number.isInteger(value.png.bytes) && value.png.bytes > 0 && value.png.bytes <= 8388608 &&
    typeof value.png.crc32 === "number" && Number.isInteger(value.png.crc32) && value.png.crc32 >= 0 && value.png.crc32 <= 0xffffffff;
}

function validLibrary(value: unknown): value is Library {
  const seen = new Set<string>();
  function unique(id: unknown) {
    if (typeof id !== "string" || !/^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/.test(id) || id === "00000000-0000-0000-0000-000000000000" || seen.has(id)) return false;
    seen.add(id);
    return true;
  }
  return fields(value, "collections,revision,templates") && parseU64String(value.revision).ok &&
    Array.isArray(value.collections) && value.collections.length <= 64 &&
    value.collections.every(c => fields(c, "id,items,name") && unique(c.id) && validName(c.name) &&
      Array.isArray(c.items) && c.items.length <= 100 && c.items.every(item =>
        ((fields(item, "id,text") && validText(item.text, 256)) || validImage(item)) && unique(item.id))) &&
    Array.isArray(value.templates) && value.templates.length <= 64 && value.templates.every(t =>
      fields(t, "body,id,name") && unique(t.id) && validName(t.name) && typeof t.body === "string" && !!parameters(t.body));
}

export async function requestLibrary(request: { op: "load" } | LibraryWrite) {
  const raw = await invoke("library_v1", { request });
  if (!validLibrary(raw)) throw new Error("invalid library");
  if (request.op !== "load") {
    const revision = request.op === "save" ? request.library.revision : request.revision;
    if (BigInt(raw.revision) !== BigInt(revision) + 1n) throw new Error("invalid revision");
  }
  return raw;
}

export async function currentCollection(library: Library) {
  const id = await invoke<unknown>("current_collection_v1");
  if (id !== null && !library.collections.some(collection => collection.id === id)) throw new Error("unknown destination");
  return id as string | null;
}

export async function chooseCollection(revision: string, id: string | null) {
  const request = id === null ? { op: "clear", revision } : { op: "set", revision, collection_id: id };
  if (await invoke("choose_collection_v1", { request }) !== null) throw new Error("invalid destination receipt");
}

const tokenFormat = /^[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}\.[0-9a-f]{12}4[0-9a-f]{3}[89ab][0-9a-f]{15}$/;

// Offsets count UTF-16 code units. Literal user text may contain the same placeholders.
function images(raw: unknown, text: string, items: Item[]): ImageSlot[] | null {
  const ids = items.filter(i => i.png).map(i => i.id);
  if (!ids.length) return raw === undefined ? [] : null;
  if (!Array.isArray(raw) || raw.length < ids.length || raw.length > 100 || raw.length % ids.length) return null;
  let end = 0;
  for (const [i, slot] of raw.entries()) {
    const label = `[图片 ${i % ids.length + 1}]`;
    if (!fields(slot, "item_id,offset") || slot.item_id !== ids[i % ids.length] ||
        typeof slot.offset !== "number" || !Number.isInteger(slot.offset) || slot.offset < end ||
        !text.startsWith(label, slot.offset)) return null;
    end = slot.offset + label.length;
  }
  return raw;
}

export async function materialThumbnail(revision: string, item_id: string) {
  const raw = await invoke("material_thumbnail_v1", { request: { revision, item_id } });
  if (!fields(raw, "height,rgba_base64,source_height,source_width,width")) throw new Error("invalid thumbnail");
  const result = parseThumbnail(raw);
  if (!result.ok) throw new Error("invalid thumbnail");
  return result.value;
}

export async function deliver(op: Delivery, output: Output, items: Item[], shareGeneration?: string) {
  const mixed = items.some(item => item.png);
  const plain = !mixed && output.template_id === null && Object.keys(output.params).length === 0;
  if (op === "share" && (!plain || !parseU64String(shareGeneration).ok)) throw new Error("invalid share");
  const request = op === "share" ? { op, ...output, share_generation: shareGeneration } : { op, ...output };
  const raw = await invoke("deliver_v1", { request });
  const offer = plain && op === "preview";
  const keys = mixed ? "images,path,text,token" : offer ? "path,share_generation,text,token" : "path,text,token";
  if (!fields(raw, keys) || !validText(raw.text, 1024) || (offer && !parseU64String(raw.share_generation).ok) ||
      (op === "export" ? typeof raw.path !== "string" || !raw.path.endsWith(mixed ? ".html" : ".md") : raw.path !== null) ||
      (op === "share" ? typeof raw.token !== "string" || !tokenFormat.test(raw.token) : raw.token !== null)) {
    throw new Error("invalid delivery");
  }
  const slots = images(raw.images, raw.text, items);
  if (!slots) throw new Error("invalid material images");
  return { text: raw.text, images: slots, token: raw.token as string | null, path: raw.path as string | null,
    shareGeneration: offer ? raw.share_generation as string : undefined };
}

const ticketFormat = /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/;

export async function previewDynamic(output: Output & { template_id: string }, readClipboard: boolean, items: Item[]) {
  const raw = await invoke("dynamic_template_v1", {
    request: { op: "preview", ...output, read_clipboard: readClipboard },
  });
  if (!raw || typeof raw !== "object" || !("ticket" in raw) || typeof raw.ticket !== "string"
      || !ticketFormat.test(raw.ticket)) throw new Error("invalid preview ticket");
  const ticket = raw.ticket;
  const payload: unknown = raw;
  if (!fields(payload, items.some(i => i.png) ? "images,text,ticket" : "text,ticket") || !validText(payload.text, 1024)) {
    discardDynamic(ticket);
    throw new Error("invalid dynamic preview");
  }
  const slots = images(payload.images, payload.text, items);
  if (!slots) {
    discardDynamic(ticket);
    throw new Error("invalid dynamic preview");
  }
  return { text: payload.text, images: slots, ticket };
}

export async function finishDynamic(op: "copy" | "export" | "discard", ticket: string, mixed = false) {
  const raw = await invoke("dynamic_template_v1", { request: { op, ticket } });
  if (!fields(raw, "path") || (op === "export"
    ? typeof raw.path !== "string" || !raw.path.endsWith(mixed ? ".html" : ".md")
    : raw.path !== null)) throw new Error("invalid dynamic receipt");
  return raw.path as string | null;
}

export function discardDynamic(ticket: string) {
  // Disposal is best effort: the host also enforces one use and an independent expiry.
  void finishDynamic("discard", ticket).catch(() => {});
}

export async function shareStatus() {
  const name = await invoke("share_status_v1");
  if (name !== null && !validName(name)) throw new Error("invalid status");
  return name;
}

export async function revoke() {
  const result = await invoke("revoke_share_v1");
  if (result !== null && result !== undefined) throw new Error("invalid revocation");
}

export async function exportPng(id: string) {
  const path = await invoke("export_png_v1", { request: { clip_id: id } });
  if (typeof path !== "string" || !path.endsWith(".png")) throw new Error("invalid path");
  return path;
}

export function libraryError(error: unknown, png = false) {
  const code = typeof error === "object" && error && "code" in error ? error.code : null;
  switch (code) {
    case "target_changed": return "版本已变化。请保留需要的草稿，关闭后重新打开集合。";
    case "capacity_exceeded": return png ? "PNG 超出导出大小限制。" : "已超出容量。文字每条 256 KiB，库 4 MiB，输出 1 MiB。图片每张 8 MiB，每集合 16 MiB，库 64 MiB。图文输出最多 100 张、24 MiB。单次最多约 3355 万像素、256 帧，整库约 1.34 亿像素、1024 帧。";
    case "invalid_input": return png ? "PNG 无效或已损坏。" : "请检查名称、正文、PNG 和模板参数，空白内容或损坏图片无法使用。";
    case "not_found": return "条目已不存在，请重新选择。";
    case "busy": return "操作繁忙，请稍后再试。";
    case "permission_unknown": return "当前内容不允许读取，或无法确认读取权限。";
    case "clipboard_changed": return "剪贴板已变化，请核对后重新预览。";
    default: return "操作结果未确认，请核对后再试。";
  }
}
