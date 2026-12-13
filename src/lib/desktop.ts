import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { parseResidencySnapshot, type ResidencyControl } from "./residency";
import { parseSettingsSnapshot, type SettingsControl } from "./settings";
import { parseHotkeyBinding, parseHotkeySettingsSnapshot, type HotkeySettingsControl } from "./hotkey-settings";
import { parseStartupCaptureSnapshot, type StartupCaptureControl } from "./startup-capture";
import { parseManualPanelSnapshot, parseManualPanelSessionRequest, parseManualPanelCopyRequest, type ManualPanelSnapshot } from "./ipc";
import { parseCopyClipTextRequest, parseCopyClipTextResult, parseCopyMergedTextRequest, parseCopyMergedTextResult, parsePngPreviewResult, type CopyClipTextResult, type CopyMergedTextResult, type PngPreview } from "./ipc";
import { parseStatusResult, parseListClipsRequest, parseListClipsResult, parseGetClipTextRequest, parseGetClipTextResult, parseRevisionEvent, type StatusResult, type ListClipsResult, type ListCursor, type GetClipTextResult, type ContractResult } from "./ipc";
import { parseSetExcludedAppsRequest, parseSetFavoriteRequest, parseSetFavoriteResult, parseFavoriteChange, type FavoriteChange, type SetFavoriteResult } from "./ipc";
import { measurementEnabled, nativeMeasurement, type MeasurementTransport } from "./measurement";
import { parseAutoPasteRequest,parseAutoPasteSnapshot,type AutoPasteControl,type AutoPasteSnapshot } from "./auto-paste";
import { parseNativeEditorOpenResult, parseNativeEditorState, type NativeEditorControl } from "./native-editor";

export const nativeEditorControl: NativeEditorControl = {
  available: isTauri(),
  async snapshot() {
    const state = parseNativeEditorState(await invoke("get_native_editor_state"));
    if (!state) throw new Error("invalid native editor state");
    return state;
  },
  async open() {
    const result = parseNativeEditorOpenResult(await invoke("open_native_editor"));
    if (!result) throw new Error("invalid native editor open result");
    return result;
  },
};

function settingsSnapshot(value: unknown) { const state = parseSettingsSnapshot(value); if (!state) throw new Error("invalid settings state"); return state; }
export const nativeSettingsControl: SettingsControl = {
  available: isTauri(),
  async snapshot() { return settingsSnapshot(await invoke("get_settings_state")); },
  async subscribe(callback) { return listen("settings_changed", event => { const revision = parseRevisionEvent(event.payload, "revision"); if (revision.ok) callback(revision.value); }); },
  async apply(paths) { const request = { paths: checked(parseSetExcludedAppsRequest({ paths })) }; return settingsSnapshot(await invoke("apply_excluded_apps", { request })); },
};

function hotkeySnapshot(value: unknown) {
  const snapshot = parseHotkeySettingsSnapshot(value);
  if (!snapshot) throw new Error("无法读取快捷键状态。");
  return snapshot;
}

export const nativeHotkeySettingsControl: HotkeySettingsControl = {
  available: isTauri(),
  async snapshot() { return hotkeySnapshot(await invoke("get_quick_panel_hotkey_state")); },
  async subscribe(callback) {
    return listen("quick-panel-hotkey-state-changed", event => {
      const revision = parseRevisionEvent(event.payload, "revision");
      if (revision.ok) callback(revision.value);
    });
  },
  async apply(binding) {
    const request = parseHotkeyBinding(binding);
    if (!request) throw new Error("请选择支持的修饰键与字母键。");
    return hotkeySnapshot(await invoke("apply_quick_panel_hotkey", { request }));
  },
};

function startupCaptureSnapshot(value: unknown) {
  const snapshot = parseStartupCaptureSnapshot(value);
  if (!snapshot) throw new Error("invalid startup capture state");
  return snapshot;
}
export const nativeStartupCaptureControl: StartupCaptureControl = {
  available: isTauri(),
  async snapshot() { return startupCaptureSnapshot(await invoke("get_startup_capture")); },
  async subscribe(callback) {
    return listen("startup_capture_changed", event => {
      if (parseRevisionEvent(event.payload, "revision").ok) callback();
    });
  },
  async setEnabled(enabled) {
    if (typeof enabled !== "boolean") throw new Error("invalid startup capture request");
    return startupCaptureSnapshot(await invoke("set_startup_capture", { request: { enabled } }));
  },
};

import { searchHistory } from "./search";
import { parseCollectionReceipt, type CollectionReceipt } from "./lan";
import { MAX_HISTORY_ITEMS, parsePositiveId } from "./ipc";

export interface DesktopBridge {
  search?: typeof searchHistory;
  onPruned?(callback: (ids: Set<string>) => void): Promise<() => void>;
  onAutoFavorite?(callback: (clipId: string) => void): Promise<() => void>;
  onLibraryReceived?(callback: (receipt: CollectionReceipt | null) => void): Promise<() => void>;
  autoPaste?:AutoPasteControl;
  appendToCurrent?(clipId: string): Promise<{ name: string; material: "text" | "png" } | null>;
  available: boolean;
  measurement?: MeasurementTransport;
  status(): Promise<StatusResult>;
  list(requestId: string, cursor: ListCursor | null, query?: string, favoritesOnly?: boolean): Promise<ListClipsResult>;
  getText(requestId: string, clipId: string, offset: number): Promise<GetClipTextResult>;
  getPngPreview?(requestId: string, clipId: string): Promise<PngPreview>;
  copyText?(requestId: string, clipId: string): Promise<CopyClipTextResult>;
  copyOriginalText?(requestId: string, clipId: string): Promise<CopyClipTextResult>;
  copyPng?(requestId: string, clipId: string): Promise<CopyClipTextResult>;
  copyMergedText?(requestId: string, clipIds: string[]): Promise<CopyMergedTextResult>;
  copyMergedOriginalText?(requestId: string, clipIds: string[]): Promise<CopyMergedTextResult>;
  setFavorite?(requestId: string, clipId: string, favorited: boolean): Promise<SetFavoriteResult>;
  subscribeFavorite?(callback: (change: FavoriteChange) => void): Promise<() => void>;
  setEnabled(enabled: boolean): Promise<StatusResult>;
  subscribe(name: "history_changed" | "status_changed", callback: () => void): Promise<() => void>;
}
function residencySnapshot(value: unknown) { const state = parseResidencySnapshot(value); if (!state) throw new Error("invalid residency state"); return state; }
export const nativeResidencyControl: ResidencyControl = {
  available: isTauri(),
  async snapshot() { return residencySnapshot(await invoke("get_residency_state")); },
  async subscribe(callback) { return listen("residency_changed", event => { const state = parseResidencySnapshot(event.payload); if (state) callback(state); }); },
  async exit() { return residencySnapshot(await invoke("request_exit")); },
  async retrySaving() { checked(parseStatusResult(await invoke("retry_exit_saving"))); },
};
export interface ManualPanelControl {
  autoPasteState?():ReturnType<AutoPasteControl["snapshot"]>;
  available: boolean;
  snapshot(): Promise<ManualPanelSnapshot>;
  subscribe(callback: (snapshot: ManualPanelSnapshot) => void): Promise<() => void>;
  open(): Promise<ManualPanelSnapshot>;
  ready(session: string): Promise<ManualPanelSnapshot>;
  hide(session: string, afterCopy?: true): Promise<ManualPanelSnapshot>;
  history(session: string): DesktopBridge;
}
function panelSnapshot(value: unknown) { const result = parseManualPanelSnapshot(value); if (!result) throw new Error("invalid panel state"); return result; }
// This WebView can replace its model on reopen while the old IPC is still unsettled.
let manualPanelCopyPending = false;
export const nativePanelControl: ManualPanelControl = {
  async autoPasteState(){return autoSnapshot(await invoke("get_auto_paste_state_v1"));},
  available: isTauri(),
  async snapshot() { return panelSnapshot(await invoke("get_manual_panel_state")); },
  async subscribe(callback) { return listen("manual_panel_changed", event => { const result = parseManualPanelSnapshot(event.payload); if (result) callback(result); }); },
  async open() { return panelSnapshot(await invoke("open_manual_panel")); },
  async ready(session) { return panelSnapshot(await invoke("ready_manual_panel", { request: checked(parseManualPanelSessionRequest({ session_id: session })) })); },
  async hide(session, afterCopy) {
    const request = checked(parseManualPanelSessionRequest({ session_id: session }));
    return panelSnapshot(await invoke("hide_manual_panel", afterCopy ? { request, afterCopy } : { request }));
  },
  history(session) {
    return {
      ...nativeBridge,
      autoPaste: {
        async snapshot(){return autoSnapshot(await invoke("get_auto_paste_state_v1"));},
        async request(requestId,clipId){return runAutoPaste("request_auto_paste_v1",session,requestId,clipId);},
        async requestListEnter(requestId,clipId){return runAutoPaste("request_list_enter_v1",session,requestId,clipId);},
        async subscribe(callback){return listen("auto_paste_changed",event=>{const value=parseAutoPasteSnapshot(event.payload);if(value)callback(value);});},
      },
      getPngPreview: (requestId, clipId) => getPngPreview(requestId, clipId, session),
      setFavorite: (requestId, clipId, favorited) => setFavorite(requestId, clipId, favorited, session),
      async appendToCurrent(clipId) {
        const request = checked(parseCopyClipTextRequest({ request_id: "append-" + crypto.randomUUID(), clip_id: clipId }));
        const envelope = checked(parseManualPanelCopyRequest({ session_id: session, request }));
        const reply = await invoke<Record<string, unknown>>("append_panel_collection_v1", { request: envelope });
        if (!reply || Object.keys(reply).sort().join(",") !== "material,name,request_id,session_id" ||
            reply.session_id !== session || reply.request_id !== request.request_id ||
            (reply.name !== null && (typeof reply.name !== "string" || !reply.name.trim() ||
              /\p{Cc}/u.test(reply.name) || Array.from(reply.name).length > 80))) throw new Error("invalid append receipt");
        if (reply.name === null && reply.material === null) return null;
        if (!reply.name || (reply.material !== "text" && reply.material !== "png")) throw new Error("invalid material type");
        return { name: reply.name, material: reply.material };
      },
      copyText: (requestId, clipId) => copyFromPanel("copy_manual_panel_text", session, requestId, clipId),
      copyOriginalText: (requestId, clipId) => copyFromPanel("copy_manual_panel_original_text", session, requestId, clipId),
      copyPng: (requestId, clipId) => copyFromPanel("copy_manual_panel_png", session, requestId, clipId),
      copyMergedText: (requestId, clipIds) => copyMergedFromPanel("copy_manual_panel_merged_text", session, requestId, clipIds),
      copyMergedOriginalText: (requestId, clipIds) => copyMergedFromPanel("copy_manual_panel_merged_original_text", session, requestId, clipIds),
    };
  },
};
function autoSnapshot(value:unknown){const state=parseAutoPasteSnapshot(value);if(!state)throw new Error("invalid auto paste state");return state;}
async function runAutoPaste(command:"request_auto_paste_v1"|"request_list_enter_v1",session:string,requestId:string,clipId:string):Promise<AutoPasteSnapshot>{
  const request=parseAutoPasteRequest({session_id:session,request_id:requestId,clip_id:clipId});if(!request)throw new Error("invalid auto paste request");
  const state=autoSnapshot(await invoke(command,{request}));
  if(state.session_id!==session||state.request_id!==null&&(state.request_id!==requestId||state.clip_id!==clipId)||state.request_id===null&&(state.phase!=="bound"||state.eligible))throw new Error("uncorrelated auto paste state");
  return state;
}
function checked<T>(result: ContractResult<T>): T {
  if (!result.ok) throw new Error("无法读取宿主数据，请重试。");
  return result.value;
}
type SinglePanelCopyCommand = "copy_manual_panel_text" | "copy_manual_panel_original_text" | "copy_manual_panel_png";
type MergedPanelCopyCommand = "copy_manual_panel_merged_text" | "copy_manual_panel_merged_original_text";

async function copyFromPanel(
  command: SinglePanelCopyCommand, session: string, requestId: string, clipId: string,
): Promise<CopyClipTextResult> {
  const request = checked(parseCopyClipTextRequest({ request_id: requestId, clip_id: clipId }));
  const envelope = checked(parseManualPanelCopyRequest({ session_id: session, request }));
  return copyWithPanelPermit(command, envelope, value => parseCopyClipTextResult(value, request), {
    busy: { ...request, outcome: "not_written", reason: "busy" },
    unknown: { ...request, outcome: "unknown", reason: "protocol_error" },
  });
}

async function copyMergedFromPanel(
  command: MergedPanelCopyCommand, session: string, requestId: string, clipIds: string[],
): Promise<CopyMergedTextResult> {
  const request = checked(parseCopyMergedTextRequest({ request_id: requestId, clip_ids: clipIds }));
  const envelope = { ...checked(parseManualPanelSessionRequest({ session_id: session })), request };
  return copyWithPanelPermit(command, envelope, value => parseCopyMergedTextResult(value, request), {
    busy: { ...request, outcome: "not_written", reason: "busy", missing_clip_id: null },
    unknown: { ...request, outcome: "unknown", reason: "protocol_error", missing_clip_id: null },
  });
}

async function copyWithPanelPermit<T>(
  command: SinglePanelCopyCommand | MergedPanelCopyCommand,
  envelope: { session_id: string; request: { request_id: string } },
  parse: (value: unknown) => ContractResult<T>,
  fallback: { busy: T; unknown: T },
): Promise<T> {
  if (manualPanelCopyPending) return fallback.busy;
  manualPanelCopyPending = true;
  try {
    const raw: unknown = await invoke(command, { request: envelope });
    if (typeof raw === "object" && raw !== null && "session_id" in raw && raw.session_id === envelope.session_id && "result" in raw && Object.keys(raw).sort().join(",") === "result,session_id") {
      const parsed = parse(raw.result);
      if (parsed.ok) return parsed.value;
    }
  } catch { /* An accepted write keeps the permit after the old window session ends. */ }
  finally { manualPanelCopyPending = false; }
  return fallback.unknown;
}

async function copyFromMain(
  command: "copy_clip_text" | "copy_clip_original_text" | "copy_clip_png", requestId: string, clipId: string,
): Promise<CopyClipTextResult> {
  const parsed = parseCopyClipTextRequest({ request_id: requestId, clip_id: clipId });
  if (!parsed.ok) throw new Error("invalid copy request");
  const request = parsed.value;
  try {
    const result = parseCopyClipTextResult(await invoke(command, { request }), request);
    if (result.ok) return result.value;
  } catch { /* A rejected response cannot prove that dispatch had no effects. */ }
  return { ...request, outcome: "unknown", reason: "protocol_error" };
}
async function getPngPreview(requestId: string, clipId: string, session?: string): Promise<PngPreview> {
  const request = checked(parseCopyClipTextRequest({ request_id: requestId, clip_id: clipId }));
  const payload = session === undefined ? request : checked(parseManualPanelCopyRequest({ session_id: session, request }));
  return checked(parsePngPreviewResult(await invoke("get_clip_png_preview", { request: payload }), request));
}
async function setFavorite(requestId: string, clipId: string, favorited: boolean, session?: string): Promise<SetFavoriteResult> {
  const request = checked(parseSetFavoriteRequest({ request_id: requestId, clip_id: clipId, favorited }));
  const payload = session === undefined ? request : {
    ...checked(parseManualPanelSessionRequest({ session_id: session })), request,
  };
  return checked(parseSetFavoriteResult(await invoke("set_clip_favorite", { request: payload }), request));
}
export const nativeBridge: DesktopBridge = {
  search: searchHistory,
  async onPruned(callback) {
    return listen("history_pruned", ({ payload }) => {
      if (!payload || typeof payload !== "object" || !("clip_ids" in payload)
        || Object.keys(payload).length !== 1 || !Array.isArray(payload.clip_ids)
        || !payload.clip_ids.length || payload.clip_ids.length > MAX_HISTORY_ITEMS) return;
      const ids = new Set<string>();
      for (const raw of payload.clip_ids) {
        const id = parsePositiveId(raw);
        if (!id.ok || ids.has(id.value)) return;
        ids.add(id.value);
      }
      callback(ids);
    });
  },
  async onLibraryReceived(callback) {
    return listen("library_transfer_v1", ({ payload }) => {
      const receipt = parseCollectionReceipt(payload);
      if (receipt !== undefined) callback(receipt);
    });
  },
  async onAutoFavorite(callback) {
    return listen("double_copy_favorite", ({ payload }) => {
      if (payload && typeof payload === "object" && "clip_id" in payload) {
        const id = parsePositiveId(payload.clip_id);
        if (id.ok) callback(id.value);
      }
    });
  },
  available: isTauri(),
  get measurement() { return isTauri() && measurementEnabled() ? nativeMeasurement : undefined; },
  async status() { return checked(parseStatusResult(await invoke("get_status"))); },
  async list(requestId, cursor, query = "", favoritesOnly = false) {
    const request = checked(parseListClipsRequest({ request_id: requestId, query, limit: 50, cursor, favorites_only: favoritesOnly }));
    const result = checked(parseListClipsResult(await invoke("list_clips", { request })));
    if (result.request_id !== request.request_id || result.normalized_query !== request.query) throw new Error("无法读取历史，请重试。");
    if (result.summaries.length > request.limit) throw new Error("无法读取历史，请重试。");
    if ((result.next_cursor && result.next_cursor.favorites_only !== request.favorites_only) ||
        (request.favorites_only && result.summaries.some(item => !item.favorited))) throw new Error("无法读取历史，请重试。");
    if (request.cursor && result.next_cursor && result.next_cursor.upper_id !== request.cursor.upper_id) throw new Error("无法读取历史，请重试。");
    return result;
  },
  async getText(requestId, clipId, offset) {
    const request = checked(parseGetClipTextRequest({ request_id: requestId, clip_id: clipId, offset }));
    return checked(parseGetClipTextResult(await invoke("get_clip_text", { request }), request));
  },
  getPngPreview,
  setFavorite,
  async subscribeFavorite(callback) {
    return listen("favorite_changed", event => {
      const change = parseFavoriteChange(event.payload);
      if (change.ok) callback(change.value);
    });
  },
  async setEnabled(enabled) { return checked(parseStatusResult(await invoke("set_capture_enabled", { request: { enabled } }))); },
  copyText: (requestId, clipId) => copyFromMain("copy_clip_text", requestId, clipId),
  copyOriginalText: (requestId, clipId) => copyFromMain("copy_clip_original_text", requestId, clipId),
  copyPng: (requestId, clipId) => copyFromMain("copy_clip_png", requestId, clipId),
  async subscribe(name, callback) { return listen(name, event => { if (parseRevisionEvent(event.payload, "revision").ok) callback(); }); },
};

export function readableError(error: unknown): string {
  const code = typeof error === "object" && error !== null && "code" in error ? error.code : null;
  if (code === "capacity_exceeded") return "历史容量已满，已停止新增收录。";
  if (code === "storage_unavailable") return "存储暂不可用，请检查隔离数据目录。未保存内容仍保留在队列中。";
  if (code === "busy") return "当前操作暂不可用，请稍后重试。";
  if (code === "cleanup_failed") return "退出或资源回收未完成，请保留窗口并重试。";
  return "无法完成操作，请重试。";
}
