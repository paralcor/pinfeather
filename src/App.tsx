import { LibraryDialog, PngExport, type HistoryPick } from "./LibraryDialog";
import { LanSettings } from "./LanSettings";
import { HistoryManagement } from "./HistoryManagement";
import { AdvancedSearch } from "./AdvancedSearch";
import { ClipTagsEditor, HistoryPreferences } from "./HistoryTools";
import { CleanText } from "./CleanText";
import { AutomaticCleaningSettingsPanel } from "./AutomaticCleaningSettings";
import { nativeAutomaticCleaningControl, type AutomaticCleaningControl } from "./lib/automatic-cleaning";
import { HistoryList } from "./HistoryList";
import { AppearanceSettings, useAppearance } from "./Appearance";
import { PanelActions, usePanelActions, useQuickCollectionShortcutConflict } from "./PanelActions";
import { nativeManagement, type ManagementRequest } from "./lib/history-management";
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useStore } from "zustand";
import type { CollectionReceipt } from "./lib/lan";
import { nativeBridge, nativeEditorControl, nativeHotkeySettingsControl, nativePanelControl, nativeResidencyControl, nativeSettingsControl, nativeStartupCaptureControl, type DesktopBridge, type ManualPanelControl } from "./lib/desktop";
import { ExclusionSettings } from "./ExclusionSettings";
import { HotkeySettings } from "./HotkeySettings";
import { StartupCaptureSettings } from "./StartupCaptureSettings";
import type { HotkeySettingsControl } from "./lib/hotkey-settings";
import type { SettingsControl } from "./lib/settings";
import type { StartupCaptureControl } from "./lib/startup-capture";
import { useResidency, type ResidencyControl } from "./lib/residency";
import { useManualPanel } from "./lib/manual-panel-state";
import { ManualPanelInput, isImeKey, isMergeAction, panelChord, type PanelAction, type PanelIntent } from "./lib/manual-panel-input";
import { canPauseWhileStarting, createHistoryModel, isDrainingCaptureQueue } from "./lib/history-store";
import { normalizeQuery, type ClipSummary } from "./lib/ipc";
import { PngThumbnail } from "./MaterialPreview";
import { appendSearchSample, interactiveInput, searchSampleLimit, searchTimingsTsv, type SearchSample } from "./lib/measurement";
import { autoPasteMessage,type AutoPasteSnapshot } from "./lib/auto-paste";
import type { NativeEditorControl, NativeEditorOpenResult, NativeEditorState, NativeEditorUnavailable } from "./lib/native-editor";

function HistoryItem({ item, selected, disabled, onSelect, merge, pick }: {
  pick?: { index: number; disabled: boolean; toggle(): void };
  item: ClipSummary; selected: boolean; disabled: boolean; onSelect: (id: string) => void;
  merge?: { index: number; disabled: boolean };
}) {
  const date = new Date(item.captured_at_ms);
  const validTime = Number.isFinite(date.getTime());
  const text = item.format_names.includes("CF_UNICODETEXT");
  const previewButton = <button type="button" aria-pressed={selected} disabled={disabled} onClick={() => onSelect(item.id)}>{item.kind === "png" ? "查看图片" : "查看正文"}</button>;
  return (
    <>
      <p className="preview">{item.preview
        ? <span data-paste-summary={merge && text ? true : undefined}>{item.preview}</span>
        : item.kind === "png" ? "已保存 PNG 样本" : "已保存非文本内容"}</p>
      <p className="item-meta">
        {item.favorited && <span className="favorite-mark">★ 已收藏</span>}
        <time dateTime={validTime ? date.toISOString() : undefined} title={validTime ? date.toLocaleString() : undefined}>{validTime ? date.toLocaleString(undefined, { month: "numeric", day: "numeric", hour: "2-digit", minute: "2-digit" }) : "时间超出可显示范围"}</time>
        <span>{item.kind === "png" ? "PNG" : item.kind === "link" ? "链接" : "文本"}</span>
        <span>{item.source_confidence === "remote" ? "来自配对设备" : item.source_confidence === "unknown" ? "来源未知" : "来源已核对"}</span>
      </p>
      {merge ? <div className="history-row-actions">
        {previewButton}
        <button type="button" data-merge-action="toggle-merge" data-clip-id={item.id} aria-pressed={merge.index >= 0} disabled={merge.disabled || !text}>
          {!text ? "仅支持文本" : merge.index < 0 ? "加入合并" : `已选 #${merge.index + 1} · 取消`}
        </button>
      </div> : pick && (text || item.format_names.includes("PNG")) ? <div className="history-row-actions">
        {previewButton}
        <label className="library-pick">
          <input type="checkbox" aria-label={`选入集合 · 历史 ${item.id}`} checked={pick.index >= 0}
            disabled={pick.disabled} onChange={pick.toggle} />
          {pick.index >= 0 ? `已选 #${pick.index + 1}` : "选入集合"}
        </label>
      </div> : previewButton}
    </>
  );
}

function historyPick(row: ClipSummary): HistoryPick {
  return { id: row.id, preview: row.preview, png: row.format_names.includes("PNG"), text: row.format_names.includes("CF_UNICODETEXT") };
}

function quickCollectionMaterial(row: ClipSummary | undefined): "text" | "png" | null {
  if (row?.format_names.includes("CF_UNICODETEXT")) return "text";
  return row?.format_names.includes("PNG") ? "png" : null;
}

const editorUnavailable: Record<NativeEditorUnavailable, string> = {
  missing: "找不到配套编辑器。请将两个程序放到同一目录，再重启片羽。",
  invalid: "配套编辑器路径无效。请检查程序目录后重启片羽。",
  reparse_in_path: "配套编辑器路径含不支持的重解析点。请将两个程序移至非同步、非联接的本地目录。",
  busy: "配套程序文件被占用。请解除占用后重启片羽。",
  host_path_unsupported: "片羽的程序路径不受支持。请从本地目录启动配套程序。",
  disabled_by_mode: "当前启动模式未启用配套编辑器。",
};

const editorOpenMessages: Record<Exclude<NativeEditorOpenResult["status"], "unavailable" | "path_unavailable">, string> = {
  focused: "配套编辑器已打开。",
  already_open_unfocused: "编辑器已打开，请从任务栏切换。",
  starting_not_ready: "编辑器正在启动或暂未就绪，请稍后重试。",
  conflict: "发现多个配套编辑器窗口。请关闭多余的窗口后重试。",
  busy: "配套程序文件暂时被占用，请稍后重试打开。",
  changed_since_discovery: "配套编辑器文件已更换，请重启片羽。",
  stopped: "片羽正在退出，暂无法打开配套编辑器。",
  start_failed: "配套编辑器启动失败，请检查程序文件后重试。",
};

function NativeEditorAccess({ control, closing }: { control: NativeEditorControl; closing: boolean }) {
  const [state, setState] = useState<NativeEditorState | null>(null);
  const [readFailed, setReadFailed] = useState(false);
  const [pending, setPending] = useState(false);
  const [message, setMessage] = useState("");
  const sequence = useRef(0);
  const opening = useRef(false);
  const initialQuery = useRef<{ control: NativeEditorControl; response: Promise<NativeEditorState> } | null>(null);
  useEffect(() => {
    const request = ++sequence.current;
    if (initialQuery.current?.control !== control) {
      initialQuery.current = { control, response: control.snapshot() };
    }
    setState(null);
    setReadFailed(false);
    setMessage("");
    setPending(false);
    void initialQuery.current.response.then(
      next => { if (sequence.current === request) setState(next); },
      () => { if (sequence.current === request) setReadFailed(true); },
    );
    return () => {
      ++sequence.current;
      opening.current = false;
    };
  }, [control]);

  const unavailable = state && state.status !== "paired" ? editorUnavailable[state.status] : "";
  const disabled = closing || pending || readFailed || !!unavailable;
  async function open() {
    if (disabled || opening.current) return;
    const request = ++sequence.current;
    opening.current = true;
    setPending(true);
    setMessage("");
    try {
      const result = await control.open();
      if (sequence.current === request) {
        if (result.status === "unavailable") setState({ status: result.reason });
        const feedback = "reason" in result
          ? editorUnavailable[result.reason]
          : editorOpenMessages[result.status];
        setMessage(feedback);
      }
    } catch {
      if (sequence.current === request) setMessage("无法打开配套编辑器，请重试。");
    } finally {
      if (sequence.current === request) {
        opening.current = false;
        setPending(false);
      }
    }
  }

  const windowNote = state?.status === "paired" && state.window === "conflict" ? editorOpenMessages.conflict : "";
  const feedback = pending ? "正在打开配套编辑器…" : message || unavailable || windowNote ||
    (readFailed ? "无法读取配套编辑器状态，请重启片羽。" : "");
  return <>
    <button type="button" disabled={disabled} onClick={() => void open()}>打开配套编辑器</button>
    {feedback && <p role="status">{feedback}</p>}
  </>;
}

export default function App({ bridge = nativeBridge, panel, panelControl = nativePanelControl, residencyControl = nativeResidencyControl, settingsControl = nativeSettingsControl, hotkeyControl = nativeHotkeySettingsControl, startupCaptureControl = nativeStartupCaptureControl, automaticCleaningControl = nativeAutomaticCleaningControl, editorControl = nativeEditorControl, readOnlyView = false }: { bridge?: DesktopBridge; panel?: { hide(afterCopy?: true): void | Promise<void> }; panelControl?: ManualPanelControl; residencyControl?: ResidencyControl; settingsControl?: SettingsControl; hotkeyControl?: HotkeySettingsControl; startupCaptureControl?: StartupCaptureControl; automaticCleaningControl?: AutomaticCleaningControl; editorControl?: NativeEditorControl; readOnlyView?: boolean }) {
  const libraryEnabled = !panel && !readOnlyView && bridge.available && !bridge.measurement;
  const [autoFavoriteId, setAutoFavoriteId] = useState<string | null>(null);
  const [selection, setPicks] = useState<HistoryPick[] | { verifyFavorites: string[] }>([]);
  const model = useMemo(() => createHistoryModel(bridge, libraryEnabled ? {
    onFavoriteChanged(id) {
      setAutoFavoriteId(current => current === id ? null : current);
    },
    onPruned(ids) {
      setPicks(previous => Array.isArray(previous) ? previous.filter(p => !ids.has(p.id))
        : { verifyFavorites: previous.verifyFavorites.filter(id => !ids.has(id)) });
      setAutoFavoriteId(current => current && ids.has(current) ? null : current);
    },
  } : undefined), [bridge, libraryEnabled]);
  const view = useStore(model.store);
  useEffect(() => model.start(), [model]);
  const panelState = useManualPanel(panelControl, !panel);
  const residency = useResidency(residencyControl, !panel);
  const [settingsBlocked, setSettingsBlocked] = useState(settingsControl.available);
  const closing = residency.pending || (!!residency.snapshot && residency.snapshot.phase !== "running");
  const input = useMemo(() => new ManualPanelInput(), []);
  const [imeBlocksHide, setImeBlocksHide] = useState(false);
  const focusVersion = useRef(0);
  const hidePending = useRef(false);
  const [mode, setMode] = useState<"search" | "browse">("search");
  const titleRef = useRef<HTMLHeadingElement>(null);
  const [showBackToTop, setShowBackToTop] = useState(false);
  const searchRef = useRef<HTMLInputElement>(null);
  const listRef = useRef<HTMLOListElement>(null);
  const diagnosticsRef = useRef<HTMLDetailsElement>(null);
  const previousDiagnosticReasons = useRef(0);
  const viewportRef = useRef<HTMLDivElement>(null);
  const browsing = !!panel && mode === "browse";
  const actionsAllowed = !closing;
  const timeSearch = !panel && !readOnlyView && !!bridge.measurement;
  const composingQuery = useRef(false);
  const [samples, setSamples] = useState<SearchSample[]>([]);
  const timingsTsv = useMemo(() => samples.length ? searchTimingsTsv(samples) : "", [samples]);
  const display = useAppearance(!readOnlyView && bridge.available && !bridge.measurement);
  const quickActionsEnabled = !!panel && !readOnlyView && bridge.available && !bridge.measurement;
  const quick = usePanelActions(quickActionsEnabled);
  const appendAvailable = quickActionsEnabled && !!bridge.appendToCurrent;
  const appendShortcutConflict = useQuickCollectionShortcutConflict(hotkeyControl, appendAvailable);
  const previewHeading = useRef<HTMLHeadingElement>(null);
  const pressPoint = useRef<{ x: number; y: number; summary: boolean } | null>(null);
  const lastPointer = useRef<{ x: number; y: number } | null>(null);
  const hoverSelection = useRef<string | null>(null);
  const [quickNote, setQuickNote] = useState("");
  useEffect(() => {
    const reset = () => { input.invalidate(); pressPoint.current = null; lastPointer.current = null; };
    window.addEventListener("blur", reset);
    return () => window.removeEventListener("blur", reset);
  }, [input]);
  const appending = useRef(false);
  useEffect(() => {
    if (!libraryEnabled || !bridge.onAutoFavorite) return;
    let active = true;
    const off = bridge.onAutoFavorite(id => { if (active) setAutoFavoriteId(id); }).catch(() => null);
    return () => { active = false; void off.then(dispose => dispose?.()); };
  }, [bridge, libraryEnabled]);
  useEffect(() => {
    if (!autoFavoriteId) return;
    const timer = setTimeout(() => setAutoFavoriteId(null), 12000);
    return () => clearTimeout(timer);
  }, [autoFavoriteId]);
  const settingsRef = useRef<HTMLHeadingElement>(null);
  const [libraryOpen, setLibraryOpen] = useState(false);
  const [arrival, setArrival] = useState<CollectionReceipt | null>(null);
  const [transferEpoch, setTransferEpoch] = useState(0);
  const latestArrival = useRef(0n);
  const devicesEnabled = libraryEnabled && !!bridge.onLibraryReceived;
  useEffect(() => {
    if (!devicesEnabled || !bridge.onLibraryReceived) return;
    let live = true;
    const off = bridge.onLibraryReceived(receipt => {
      if (!live) return;
      if (receipt) {
        if (BigInt(receipt.revision) <= latestArrival.current) return;
        latestArrival.current = BigInt(receipt.revision);
        setArrival(receipt);
      }
      setTransferEpoch(n => n + 1);
    }).catch(() => null);
    return () => { live = false; void off.then(dispose => dispose?.()); };
  }, [bridge, devicesEnabled]);
  const picks = Array.isArray(selection) ? selection : [];
  function afterRemoval(request: Exclude<ManagementRequest, { action: "backup" }>) {
    model.refreshAfterRemoval();
    setPicks(previous => {
      if (!Array.isArray(previous)) return [];
      // Discard stale snippets, including those from other pages. Only IDs survive a bulk clear.
      return request.action === "clear" ? { verifyFavorites: previous.map(p => p.id) }
        : previous.filter(p => p.id !== request.clip_id);
    });
  }
  useEffect(() => {
    if (Array.isArray(selection) || view.loading || view.error) return;
    const favorites = new Map(view.summaries.filter(item => item.favorited).map(item => [item.id, item]));
    setPicks(selection.verifyFavorites.flatMap(id => {
      const row = favorites.get(id);
      return row ? [historyPick(row)] : [];
    }));
  }, [selection, view.loading, view.error, view.summaries]);
  function togglePick({ id }: ClipSummary) {
    const current = model.store.getState();
    const row = current.summaries.find(item => item.id === id);
    if (current.loading || current.error || !row) return;
    setPicks(previous => {
      if (!Array.isArray(previous)) return previous;
      if (previous.some(p => p.id === id)) return previous.filter(p => p.id !== id);
      return previous.length < 100 ? [...previous, historyPick(row)] : previous;
    });
  }
  const [autoState,setAutoState]=useState<AutoPasteSnapshot|null>(null);
  const [autoBusy,setAutoBusy]=useState(false);
  const [autoError,setAutoError]=useState<string|null>(null);
  const autoPending=useRef(false);
  const bridgeRef=useRef(bridge);bridgeRef.current=bridge;
  const autoOp=useRef(0);
  const applyAutoState=(next:AutoPasteSnapshot)=>setAutoState(old=>!old||BigInt(next.revision)>=BigInt(old.revision)?next:old);
  useEffect(()=>{
    let active=true;let off:(()=>void)|undefined;
    autoOp.current++;autoPending.current=false;setAutoBusy(false);setAutoState(null);setAutoError(null);
    const auto=bridge.autoPaste;
    const accept=(next:AutoPasteSnapshot)=>{if(active){setAutoError(null);applyAutoState(next);}};
    if(auto)void(async()=>{try{off=await auto.subscribe(accept);if(!active){off();return;}accept(await auto.snapshot());}catch{if(active){setAutoState(null);setAutoError("无法读取自动回贴状态，可使用「复制纯文本」手动复制。");}}})();
    return()=>{active=false;off?.();};
  },[bridge]);
  async function runAutoOperation(invokeOp: () => Promise<AutoPasteSnapshot>, uncertainMessage: string) {
    const currentBridge = bridge;
    if (autoPending.current || model.store.getState().copyBusy) return;
    const op = ++autoOp.current;
    autoPending.current = true; setAutoBusy(true); input.invalidate(); setAutoError(null);
    try {
      const next = await invokeOp();
      if (bridgeRef.current === currentBridge && autoOp.current === op) applyAutoState(next);
    } catch {
      if (bridgeRef.current === currentBridge && autoOp.current === op) {
        setAutoState(null); setAutoError(uncertainMessage);
      }
    } finally {
      if (autoOp.current === op) { autoPending.current = false; setAutoBusy(false); }
    }
  }
  async function pasteText(){
    const id=model.store.getState().selectedId;const auto=bridge.autoPaste;
    if(!auto||!id||!autoState?.eligible)return;
    await runAutoOperation(()=>auto.request(`paste-${crypto.randomUUID()}`,id),"回贴结果不确定，请在原应用核对；不会自动重试。");
  }
  useEffect(() => {
    const syncPageScroll = () => setShowBackToTop(window.scrollY > 200);
    syncPageScroll();
    window.addEventListener("scroll", syncPageScroll, { passive: true });
    return () => window.removeEventListener("scroll", syncPageScroll);
  }, []);
  function backToTop() {
    if (!actionsAllowed || view.status?.state === "stopping") return;
    window.scrollTo({ top: 0, behavior: "instant" });
    titleRef.current?.focus({ preventScroll: true });
  }
  function revealSelection(id: string | null) {
    const viewport = viewportRef.current;
    const row = listRef.current?.querySelector<HTMLElement>(`[data-history-id="${id}"]`);
    if (!viewport || !row || viewport.clientHeight === 0) return;
    const bounds = viewport.getBoundingClientRect(), item = row.getBoundingClientRect();
    const top = bounds.top + viewport.clientTop, bottom = top + viewport.clientHeight;
    if (item.height > viewport.clientHeight || item.top < top) viewport.scrollTop += item.top - top;
    else if (item.bottom > bottom) viewport.scrollTop += item.bottom - bottom;
  }
  useLayoutEffect(() => {
    if (view.selectedId !== hoverSelection.current) revealSelection(view.selectedId);
    hoverSelection.current = null;
  }, [view.selectedId]);
  useEffect(() => { if (panel) searchRef.current?.focus({ preventScroll: true }); }, [panel !== undefined]);
  useEffect(() => {
    if (!panel) return;
    const cancel = () => { input.invalidate(); focusVersion.current++; };
    window.addEventListener("blur", cancel);
    return () => { window.removeEventListener("blur", cancel); cancel(); };
  }, [input, panel !== undefined]);
  useEffect(() => {
    const receipt = model.measurementReceipt();
    if (!receipt) return;
    const check = () => {
      if (interactiveInput(searchRef.current, listRef.current, !!panel, receipt.content, actionsAllowed)) model.acknowledgeMeasurement(receipt, document.activeElement === searchRef.current);
    };
    check();
    window.addEventListener("focus", check); document.addEventListener("focusin", check); document.addEventListener("visibilitychange", check);
    return () => { window.removeEventListener("focus", check); document.removeEventListener("focusin", check); document.removeEventListener("visibilitychange", check); };
  }, [model, view, panel, actionsAllowed]);
  useEffect(() => {
    if (!timeSearch) return;
    const cancel = () => {
      composingQuery.current = false;
      model.cancelSearchTiming();
    };
    const hidden = () => { if (document.hidden) cancel(); };
    window.addEventListener("blur", cancel);
    document.addEventListener("visibilitychange", hidden);
    return () => {
      window.removeEventListener("blur", cancel);
      document.removeEventListener("visibilitychange", hidden);
    };
  }, [model, timeSearch]);
  useEffect(() => {
    if (!timeSearch) return;
    const sample = model.finishSearchTiming(view, () =>
      document.activeElement === searchRef.current &&
      interactiveInput(searchRef.current, listRef.current, false, view.summaries.length ? "nonempty" : "empty", actionsAllowed));
    if (sample) setSamples(previous => appendSearchSample(previous, sample));
  }, [model, timeSearch, view, actionsAllowed]);
  function enterBrowse(id?: string) {
    if (closing) return false;
    const state = model.store.getState();
    if (state.loading || state.error || state.summaries.length === 0) return false;
    const selected = id ?? state.selectedId ?? state.summaries[0].id;
    if (!state.summaries.some(item => item.id === selected)) return false;
    input.invalidate();
    model.selectClip(selected);
    setMode("browse");
    listRef.current?.focus({ preventScroll: true });
    return true;
  }
  function returnToSearch() {
    input.invalidate();
    setMode("search");
    model.selectClip(null);
    searchRef.current?.focus({ preventScroll: true });
  }
  function updateQuery(value: string, composing = false) {
    const timing = timeSearch && value ? { input: performance.now(), composing: composingQuery.current || composing } : undefined;
    if (closing || value === model.store.getState().query) return;
    input.invalidate();
    if (panel) setMode("search");
    model.setQuery(value, timing);
  }
  function newInput() {
    input.invalidate(); setMode("search");
    if (model.store.getState().selectedId !== null) model.selectClip(null);
  }
  function compositionQuery(target: EventTarget) {
    const editor = searchRef.current;
    if (!editor || target !== editor) return undefined;
    return { value: editor.value, start: editor.selectionStart ?? editor.value.length, end: editor.selectionEnd ?? editor.value.length };
  }
  function intent(action: PanelAction | null, target: HTMLElement, clipId?: string, hover = false): PanelIntent | null {
    if (!action || closing || hidePending.current) return null;
    const state = model.store.getState();
    if (action === "row" || action === "preview-row" || action === "number" || action === "append") {
      if (!panel || readOnlyView || bridge.measurement || state.loading || state.error || state.copyBusy ||
          autoPending.current || appending.current || state.status?.services.storage !== "ready" || state.status.state === "stopping") return null;
      if ((action === "row" || action === "preview-row") && !hover && input.pointerBlocked) return null;
      if (action === "append" && target instanceof HTMLButtonElement && target.disabled) return null;
      if (action === "append") clipId = state.selectedId ?? undefined;
      if (!clipId || !state.summaries.some(row => row.id === clipId)) return null;
      return { action, target, clipId, results: state.summaries,
        context: [model.copyIdentity(), state.listRevision, autoState?.revision, quick.choices.click].join(":") };
    }
    if (isMergeAction(action)) {
      if (state.status?.state === "stopping" || (target instanceof HTMLButtonElement && target.disabled)) return null;
      if ((action === "copy-merged" || action === "copy-merged-original") &&
          (autoPending.current || !model.canCopyMergedText(action === "copy-merged-original"))) return null;
      if (action === "toggle-merge") {
        clipId ??= state.selectedId ?? undefined;
        if (state.loading || state.error || !state.summaries.some(item => item.id === clipId)) return null;
      }
      return { action, target, clipId, context: model.mergeIdentity() };
    }
    if (action === "copy" || action === "plain-enter" || action === "copy-original" || action === "copy-png" || action === "paste") {
      if (!browsing || state.loading || state.error || state.copyBusy || autoPending.current || !state.status || state.status.state === "stopping" || state.status.services.storage !== "ready") return null;
      if (action === "copy-png" && (!bridge.copyPng || state.pngPreview?.phase !== "ready")) return null;
      if ((action === "copy" || action === "plain-enter") && target === listRef.current && bridge.autoPaste?.requestListEnter && autoState === null) return null;
      if (action === "copy-original" && !bridge.copyOriginalText) return null;
      if (action === "paste" && (!autoState?.eligible || !bridge.autoPaste)) return null;
      const format = action === "copy-png" ? "PNG" : "CF_UNICODETEXT";
      if (!state.summaries.some(item => item.id === state.selectedId && item.format_names.includes(format))) return null;
    }
    if (action === "favorite" || action === "star") {
      const item = state.summaries.find(row => row.id === state.selectedId);
      if (!browsing || !item || !bridge.setFavorite || state.loading || state.error || state.favoriteBusy ||
          state.status?.services.storage !== "ready" || state.status.state === "stopping") return null;
      return { action, target, context: `${model.copyIdentity()}:${item.id}:${!item.favorited}` };
    }
    if (action === "hide" && input.imeBlocksHide) return null;
    const bound = action === "paste" || ((action === "copy" || action === "plain-enter") && target === listRef.current);
    return { action, target, context: model.copyIdentity() + (bound ? ":" + autoState?.revision : "") };
  }
  function rowAt(target: EventTarget) {
    if (!(target instanceof HTMLElement) || target.closest("button, input, a, select, label, textarea, [contenteditable]")) return null;
    const row = target.closest<HTMLElement>("[data-history-id]");
    return row && row.closest("ol") === listRef.current ? row : null;
  }
  function pointerIntent(target: EventTarget, modified: boolean) {
    const ctrl = control(target);
    if (ctrl) return ctrl.action === "append" && (modified || input.pointerBlocked)
      ? null : intent(ctrl.action, ctrl.target, ctrl.clipId);
    const row = modified ? null : rowAt(target);
    if (!row) return null;
    const summary = target instanceof HTMLElement ? target.closest<HTMLElement>("[data-paste-summary]") : null;
    return summary && row.contains(summary)
      ? intent("row", summary, row.dataset.historyId)
      : intent("preview-row", row, row.dataset.historyId);
  }
  function control(target: EventTarget): { action: PanelAction; target: HTMLButtonElement; clipId?: string } | null {
    const element = (target as HTMLElement).closest<HTMLButtonElement>("button");
    if (element?.dataset.pasteAction === "true") return { action: "paste", target: element };
    if (element?.dataset.copyAction === "true") return { action: "copy" as const, target: element };
    if (element?.dataset.copyAction === "original") return { action: "copy-original", target: element };
    if (element?.dataset.copyAction === "png") return { action: "copy-png" as const, target: element };
    if (element?.dataset.appendAction === "true") return { action: "append", target: element };
    if (element?.dataset.favoriteAction === "true") return { action: "favorite" as const, target: element };
    if (element?.dataset.hideAction === "true") return { action: "hide" as const, target: element };
    if (element && isMergeAction(element.dataset.mergeAction)) {
      return { action: element.dataset.mergeAction, target: element, clipId: element.dataset.clipId };
    }
    return null;
  }
  function panelShortcut(target: HTMLElement, event: KeyboardEvent): PanelAction | null {
    const { key, code } = event;
    if (key === "Escape" || (code === "Escape" && isImeKey(event))) return "hide";
    const chord = panelChord(event);
    if (chord === "append" && appendShortcutConflict) return null;
    if (chord === "number" && (target === listRef.current || target === searchRef.current)) return chord;
    if (!browsing) return null;
    if (chord && target === listRef.current) return chord;
    if (key === "Enter" && target === listRef.current) return "copy";
    if (key === " " && target === listRef.current) return "toggle-merge";
    return null;
  }
  async function hidePanel(afterCopy?: true) {
    if (!panel || hidePending.current) return;
    hidePending.current = true;
    focusVersion.current++;
    try {
      await (afterCopy ? panel.hide(true) : panel.hide());
    } finally {
      hidePending.current = false;
    }
  }
  async function copyFromList(target: HTMLElement) {
    const focus = focusVersion.current;
    const context = model.copyIdentity();
    const copied = await model.copyText();
    if (
      copied && focusVersion.current === focus && target.ownerDocument.activeElement === target &&
      model.copyIdentity() === context && model.store.getState().status?.state !== "stopping"
    ) {
      await hidePanel(true);
    }
  }
  async function activateFromList(target: HTMLElement) {
    const listEnter = bridge.autoPaste?.requestListEnter;
    if (!listEnter || autoState?.enabled === false) {
      await copyFromList(target);
      return;
    }
    if (!autoState) return;
    const id = model.store.getState().selectedId;
    if (!id) return;
    await runAutoOperation(
      () => listEnter(`enter-${crypto.randomUUID()}`, id),
      "回贴或复制结果不确定，请先核对剪贴板或原应用；不会自动重试。",
    );
  }
  function useRow(action: "number" | "row" | "preview-row", id: string) {
    const item = model.store.getState().summaries.find(row => row.id === id);
    if (!item || !enterBrowse(id) || !item.format_names.includes("CF_UNICODETEXT")) return;
    if (action === "number" && listRef.current) void activateFromList(listRef.current);
    // An explicit click only authorizes paste. It cannot fall back to a silent copy.
    if (action === "row" && quick.choices.click && autoState?.eligible) void pasteText();
  }
  async function addCurrent(clipId: string) {
    const material = quickCollectionMaterial(model.store.getState().summaries.find(row => row.id === clipId));
    if (!material) return;
    if (!bridge.appendToCurrent) {
      setQuickNote("请先在主窗口的集合页指定当前集合。");
      return;
    }
    appending.current = true;
    setQuickNote("正在加入集合…");
    try {
      const saved = await bridge.appendToCurrent(clipId);
      setQuickNote(saved ? (saved.material === "png" ? "图片已加入「" : "已加入「") + saved.name + "」。"
        : "请先在主窗口的集合页指定当前集合。");
    } catch (error) {
      const code = typeof error === "object" && error !== null && "code" in error ? error.code : null;
      switch (code) {
        case "invalid_input": setQuickNote("此条目的内容无法加入快捷集合。"); break;
        case "not_found": setQuickNote("历史条目或快捷集合已不存在。"); break;
        case "capacity_exceeded": setQuickNote("快捷集合已满，或此条目超出大小限制。"); break;
        case "busy": setQuickNote("当前操作繁忙，请稍后重试。"); break;
        default: setQuickNote("无法确认是否已加入，请在集合中核对后再试。");
      }
    } finally { appending.current = false; }
  }
  function perform(action: PanelAction, clipId?: string) {
    if (action === "copy") void model.copyText();
    else if (action === "copy-original") void model.copyOriginalText();
    else if (action === "copy-png") void model.copyPng();
    else if (action === "paste") void pasteText();
    else if (action === "favorite" || action === "star") void model.setFavorite();
    else if ((action === "row" || action === "preview-row" || action === "number") && clipId) useRow(action, clipId);
    else if (action === "append" && clipId) void addCurrent(clipId);
    else if (action === "hide") void hidePanel();
    else if (action === "copy-merged" || action === "copy-merged-original") void model.copyMergedText(action === "copy-merged-original");
    else if (action === "merge-clear") model.clearMergeItems();
    else if (clipId) {
      if (action === "merge-remove") model.removeMergeItem(clipId);
      else if (action === "merge-up") model.moveMergeItem(clipId, -1);
      else if (action === "merge-down") model.moveMergeItem(clipId, 1);
      else if (action === "toggle-merge") {
        const item = model.store.getState().summaries.find(row => row.id === clipId);
        if (item) model.toggleMergeItem(item);
      }
    }
  }
  function copyText() { if (actionsAllowed && !panel) void model.copyText(); }
  function copyOriginalText() { if (actionsAllowed && !panel) void model.copyOriginalText(); }
  function copyPng() { if (actionsAllowed && !panel) void model.copyPng(); }
  const status = view.status;
  const normalizedQuery = normalizeQuery(view.query);
  const searching = normalizedQuery.ok && normalizedQuery.value.length > 0;
  const checkingHistory = status?.services.storage === "starting";
  const label = !status ? "正在读取状态" : checkingHistory ? "正在检查历史记录，收录已暂停" : ({ listening: "正在收录", paused: "已暂停", overloaded: "已停止新增：队列或历史容量已满", failed: "存储或抓取异常", stopping: "正在退出", startup: "正在启动" })[status.state];
  const retryCapture = status?.services.storage === "failed" && status.queue.items > 0;
  const pauseWhileStarting = canPauseWhileStarting(view);
  const captureChanging = (!!view.changing && !pauseWhileStarting) || isDrainingCaptureQueue(status);
  const exitFailed = residency.snapshot?.phase === "failed";
  const queuedWithoutCapture = !!status && status.queue.items > 0 && !status.capture.admission_open;
  const capacityMisses = status?.counters.overloaded ?? "0";
  const diagnosticReasons = (exitFailed ? 1 : 0) | (status?.state === "overloaded" ? 2 : 0)
    | (status?.state === "failed" ? 4 : 0) | (queuedWithoutCapture ? 8 : 0) | (capacityMisses !== "0" ? 16 : 0);
  useLayoutEffect(() => {
    const details = diagnosticsRef.current;
    const previous = previousDiagnosticReasons.current;
    previousDiagnosticReasons.current = details ? diagnosticReasons : 0;
    if (!details) return;
    if (diagnosticReasons & ~previous) details.open = true;
    else if (previous && !diagnosticReasons) details.open = false;
  }, [diagnosticReasons, view.hostMissing, panel !== undefined]);
  const historyCount = status && <div><dt>已存历史</dt><dd>{status.history.items} 条</dd></div>;
  const diagnosticCounts = status && (
    <dl className="counts">
      {panel && historyCount}
      <div><dt>未保存队列</dt><dd>{status.queue.items} 条 · {Math.ceil(status.queue.bytes / 1024)} KiB</dd></div>
      <div><dt>已忽略 / 已覆盖</dt><dd>{status.counters.ignored} / {status.counters.superseded}</dd></div>
      <div><dt>已取消</dt><dd>{status.counters.cancelled}</dd></div>
    </dl>
  );
  const selectedItem = view.summaries.find(item => item.id === view.selectedId);
  const historyRevision = status?.history.revision ?? "0";
  const maintenanceReady = !!status && !closing && !status.capture.user_enabled && status.queue.items === 0 &&
    status.services.storage === "ready" && !view.copyBusy && !view.loading;
  const undoDisabled = !actionsAllowed || !bridge.setFavorite || view.favoriteBusy ||
    status?.state === "stopping" || status?.services.storage !== "ready";
  const selectedFormats = selectedItem?.format_names;
  const copyHasText = selectedFormats?.includes("CF_UNICODETEXT") ?? false;
  const hasPng = selectedFormats?.includes("PNG") ?? false;
  const imageOnly = hasPng && !copyHasText;
  const copyDisabled = !actionsAllowed || (!!panel && !browsing) || autoBusy || !!view.copyBusy || view.loading || !status || status.state === "stopping" || status.services.storage !== "ready";
  const mergeEditingDisabled = !actionsAllowed || checkingHistory || status?.state === "stopping";
  const favoriteDisabled = !actionsAllowed || (!!panel && !browsing) || view.favoriteBusy ||
    view.loading || !!view.error || status?.state === "stopping" || status?.services.storage !== "ready";
  return (
    <main className="shell history-shell" data-panel={panel ? display.appearance.panel : undefined} onCompositionStartCapture={event => {
      if (timeSearch && event.target === searchRef.current) {
        composingQuery.current = true;
        model.cancelSearchTiming();
      }
      if (!panel) return;
      input.compositionStart(compositionQuery(event.target));
      setImeBlocksHide(input.imeBlocksHide);
      newInput();
    }} onCompositionUpdateCapture={event => {
      if (!panel) return;
      input.compositionUpdate(compositionQuery(event.target));
      setImeBlocksHide(input.imeBlocksHide);
      newInput();
    }} onCompositionEndCapture={event => {
      if (timeSearch && event.target === searchRef.current) {
        composingQuery.current = false;
        model.confirmComposition(!!event.data && searchRef.current?.value === model.store.getState().query);
      }
      if (!panel) return;
      const editor = searchRef.current;
      const query = input.compositionEnd(event.target === editor ? event.data : "", event.target === editor ? editor?.value : undefined);
      setImeBlocksHide(input.imeBlocksHide);
      if (query !== null) updateQuery(query);
    }} onKeyUpCapture={event => {
      if (!panel) return;
      const target = event.target as HTMLElement;
      const shortcut = panelShortcut(target, event.nativeEvent);
      const ctrl = shortcut === "hide" ? null : control(target);
      const action = ctrl?.action ?? shortcut;
      const candidate = intent(action, ctrl?.target ?? target, action === "number" ? view.summaries[Number(event.key) - 1]?.id : ctrl?.clipId);
      const accepted = input.keyUp(event.nativeEvent, candidate);
      setImeBlocksHide(input.imeBlocksHide);
      const handled = shortcut === "hide" ? accepted === "hide" :
        action || (input.composingSearch && target.closest("button") && (event.key === "Enter" || event.key === " "));
      if (handled) {
        event.preventDefault(); event.stopPropagation();
      }
      if ((accepted === "copy" || accepted === "plain-enter") && !ctrl) void activateFromList(target);
      else if (accepted) perform(accepted, candidate?.clipId);
    }} onKeyDownCapture={event => {
      if (!panel) return;
      const key = event.key, ime = isImeKey(event.nativeEvent);
      const target = event.target as HTMLElement;
      if (ime) newInput();
      const shortcut = panelShortcut(target, event.nativeEvent);
      const ctrl = shortcut === "hide" ? null : control(target);
      const action = ctrl?.action ?? shortcut;
      const candidate = intent(action, ctrl?.target ?? target, action === "number" ? view.summaries[Number(event.key) - 1]?.id : ctrl?.clipId);
      const independentArrowDown = input.keyDown(
        event.nativeEvent, candidate, compositionQuery(event.target), browsing && ctrl?.action === "copy",
      );
      setImeBlocksHide(input.imeBlocksHide);
      if (target === listRef.current && key === "Tab" && browsing && view.selectedId && display.appearance.panel === "single" &&
          !event.shiftKey && !event.ctrlKey && !event.altKey && !event.metaKey && !ime && !input.imeBlocksHide) {
        event.preventDefault();
        previewHeading.current?.focus();
        return;
      }
      if (shortcut && panelChord(event) === shortcut) {
        event.preventDefault(); event.stopPropagation(); return;
      }
      if (shortcut === "hide") {
        if (input.hasKeyIntent) { event.preventDefault(); event.stopPropagation(); }
        return;
      }
      if ((action && (key === "Enter" || key === " ")) ||
          (input.composingSearch && target.closest("button") && (key === "Enter" || key === " "))) {
        event.preventDefault(); event.stopPropagation(); return;
      }
      if (target.id === "history-search") {
        if (independentArrowDown) {
          const first = model.store.getState().summaries[0];
          if (first && enterBrowse(first.id)) {
            event.preventDefault();
            event.stopPropagation();
          }
        } else if (key === "Enter" && !ime) {
          event.preventDefault();
        }
        return;
      }
      if (ime || event.repeat || closing) { if (target.closest("button")) event.preventDefault(); event.stopPropagation(); return; }
      if (browsing && (key === "ArrowUp" || key === "ArrowDown") && target.closest(".history-list") !== null) {
        input.invalidate();
        event.preventDefault();
        const anchor = target.closest<HTMLElement>("[data-history-id]")?.dataset.historyId ?? view.selectedId;
        const index = view.summaries.findIndex(item => item.id === anchor);
        const next = index < 0 ? (key === "ArrowDown" ? 0 : view.summaries.length - 1) : Math.max(0, Math.min(view.summaries.length - 1, index + (key === "ArrowDown" ? 1 : -1)));
        if (view.summaries[next]) {
          const id = view.summaries[next].id;
          if (target !== listRef.current) listRef.current?.focus({ preventScroll: true });
          model.selectClip(id);
          if (id === view.selectedId) revealSelection(id);
        }
      }
    }} onPointerMoveCapture={event => {
      if (!panel) return;
      const { clientX: x, clientY: y } = event;
      if (pressPoint.current) {
        const point = pressPoint.current;
        if (Math.hypot(x - point.x, y - point.y) > (point.summary ? 0 : 6)) input.invalidate();
        return;
      }
      if (!quick.choices.hover || event.pointerType !== "mouse" || event.buttons || input.imeBlocksHide ||
          (lastPointer.current?.x === x && lastPointer.current.y === y)) return;
      lastPointer.current = { x, y };
      const row = rowAt(event.target);
      const id = row?.dataset.historyId;
      if (!id || !row || id === view.selectedId || !intent("row", row, id, true)) return;
      input.invalidate();
      hoverSelection.current = id;
      model.selectClip(id);
    }} onScrollCapture={() => {
      if (pressPoint.current) input.invalidate();
    }} onPointerDownCapture={event => {
      if (!panel) return;
      const candidate = pointerIntent(event.target, event.ctrlKey || event.altKey || event.metaKey || event.shiftKey);
      pressPoint.current = { x: event.clientX, y: event.clientY, summary: candidate?.action === "row" };
      input.pointerDown(event.nativeEvent, candidate);
    }} onPointerUpCapture={event => {
      if (!panel) return;
      const point = pressPoint.current;
      pressPoint.current = null;
      if (point && Math.hypot(event.clientX - point.x, event.clientY - point.y) > (point.summary ? 0 : 6)) {
        input.invalidate();
        return;
      }
      input.pointerUp(event.nativeEvent, pointerIntent(event.target, event.ctrlKey || event.altKey || event.metaKey || event.shiftKey));
    }} onBlurCapture={event => { input.focusLeft(event.target); focusVersion.current++; }} onPointerCancelCapture={() => {
      pressPoint.current = null;
      input.invalidate();
    }} onClickCapture={event => {
      if (!panel) return;
      const candidate = pointerIntent(event.target, event.ctrlKey || event.altKey || event.metaKey || event.shiftKey);
      if (!control(event.target) && !rowAt(event.target)) { input.invalidate(); return; }
      event.preventDefault(); event.stopPropagation();
      if (input.takeClick(event.detail, candidate) && candidate && (candidate.action !== "row" || event.detail === 1)) {
        perform(candidate.action, candidate.clipId);
      }
    }}>
      <header><h1 ref={titleRef} tabIndex={-1}>{panel ? "片羽 · 快捷面板" : "片羽"}</h1><p className="tagline">{readOnlyView ? "只读合成条目；浏览和选择不会复制或回贴。" : panel ? browsing ? (bridge.autoPaste?.requestListEnter && !autoState ? (autoError ? "回贴状态暂不可用，可使用「复制纯文本」手动复制。Esc 收起。" : "正在确认回贴状态… Esc 收起。") : bridge.autoPaste?.requestListEnter && autoState?.eligible ? "上下键选择，空格加入或取消合并，Enter 回贴当前条目，Esc 收起。" : "上下键选择，空格加入或取消合并，Enter 复制当前条目并收起。Esc 收起。") : "输入搜索词，按 ↓ 浏览结果。Esc 收起。" : "本地剪贴板历史"}</p>
        {panel ? <button type="button" data-hide-action="true" disabled={!actionsAllowed || imeBlocksHide}>隐藏快捷面板</button> : <>
          <button type="button" disabled={closing || !panelControl.available || panelState.snapshot?.phase === "stopping" || panelState.snapshot?.phase === "unavailable"} onClick={() => void panelState.open()}>打开快捷面板</button>
          {libraryEnabled && <button type="button" className="library-entry" disabled={mergeEditingDisabled}
            onClick={() => setLibraryOpen(true)}>集合与模板</button>}
          {!view.hostMissing && <button type="button" onClick={() => settingsRef.current?.focus()}>设置</button>}
          {!readOnlyView && editorControl.available && <NativeEditorAccess control={editorControl} closing={closing} />}
          {panelState.snapshot?.error && <p role="alert">{panelState.snapshot.error}</p>}
          {panelState.error && <p role="alert">{panelState.error}</p>}
          <button type="button" disabled={!residency.snapshot || residency.pending || residency.snapshot.phase === "stopping" || residency.snapshot.phase === "exited"} onClick={() => void residency.exit()}>{exitFailed ? "重试退出片羽" : "退出片羽"}</button>
          {residency.snapshot?.phase === "stopping" && <p role="status">正在退出片羽，等待保存和资源回收。</p>}
          {(!exitFailed || view.hostMissing) && residency.snapshot?.error && <p role="alert">{residency.snapshot.error}</p>}
          {residency.error && <p role="alert">{residency.error}</p>}
          {!residencyControl.available && <p role="status">当前环境未提供驻留与退出控制。</p>}
        </>}
      </header>
      {view.hostMissing ? <p className="notice" role="status">需要桌面宿主。请从片羽桌面程序打开此界面。</p> : <>
        <section className="status-card capture-bar" aria-label="收录状态">
          <div className="toolbar"><p role="status" aria-live="polite">{label}</p>
            {!panel && status && <dl className="counts">{historyCount}</dl>}
            {!panel && <button disabled={closing || !status || checkingHistory || captureChanging || (!status.capture.user_enabled && settingsBlocked) || (status.state === "stopping" && !retryCapture)} onClick={() => void (retryCapture ? model.toggle() : model.setEnabled(!status?.capture.user_enabled))}>{captureChanging ? "正在更改…" : retryCapture ? "重试保存" : status?.capture.user_enabled ? "暂停收录" : "开始收录"}</button>}
          </div>
          {panel ? <>
            {diagnosticCounts}
            {status && <details><summary>数据目录</summary><p className="data-path">{status.data_dir}</p></details>}
            {status?.state === "failed" && <p className="error" role="alert">{status.queue.items > 0 ? "仍有未保存内容。可重试保存，退出未完成时窗口会保留。" : "服务暂不可用，请检查隔离目录或重启程序。"}</p>}
          </> : <details ref={diagnosticsRef} className="capture-diagnostics">
            <summary>收录诊断</summary>
            <div className="capture-diagnostics-body">
              {capacityMisses !== "0" && <p className="notice" role="status">本次运行有 {capacityMisses} 次复制因容量不足未保存。队列或历史已满、同步收件临时占用空间时，都可能出现这种情况。</p>}
              {status?.state === "overloaded" && <p className="notice">队列处理完后，可暂停再开始收录。历史容量用完时，可暂停收录后在历史管理中释放空间。</p>}
              {status?.state === "failed" && <p className="error" role="alert">{retryCapture ? "仍有未保存内容，可重试保存。" : "服务暂不可用，请检查数据目录或重启程序。"}</p>}
              {queuedWithoutCapture && status.state !== "failed" && !exitFailed && <p className="notice">还有 {status.queue.items} 条内容待处理，待队列归零后可管理历史。</p>}
              {exitFailed && <p className="error" role="alert">退出未完成，仍有 {status?.queue.items ?? "待确认"} 条未保存内容。收录和复制保持关闭。</p>}
              {exitFailed && residency.snapshot?.error && <p className="error" role="alert">{residency.snapshot.error}</p>}
              {exitFailed && retryCapture && <div className="toolbar"><button disabled={residency.pending} onClick={() => void residency.retrySaving().then(() => model.refresh(false))}>仅重试保存</button></div>}
              {diagnosticCounts}
              {status && <dl className="counts"><div><dt>数据目录</dt><dd>{status.data_dir}</dd></div></dl>}
              <p className="notice">暂停确认后会取消尚未保存的旧收录任务，已保存的历史仍可浏览和复制。重试保存用于留在队列中的失败任务。</p>
            </div>
          </details>}
        </section>
        {!checkingHistory && view.error && <p className="error" role="alert">{view.error}</p>}
        <div className="history-workspace">
        <div className="history-column">
        <section className="history-results" aria-labelledby="history-heading" aria-busy={view.loading}>
          <div className="toolbar">
            <h2 id="history-heading">最近历史</h2>
            {libraryEnabled && <div className="layout-switch" role="group" aria-label="列表样式">
              <button type="button" aria-pressed={display.appearance.history === "rows"} onClick={() => display.update({ history: "rows" })}>列表</button>
              <button type="button" aria-pressed={display.appearance.history === "cards"} onClick={() => display.update({ history: "cards" })}>卡片</button>
            </div>}
            <button disabled={!actionsAllowed || view.loading} onClick={() => { if (actionsAllowed) void model.refresh(); }}>刷新</button>
            {libraryEnabled && <AppearanceSettings {...display} />}
          </div>
          {panel && !readOnlyView && <PanelActions {...quick} eligible={!!autoState?.eligible}
            appendAvailable={appendAvailable} appendShortcutConflict={appendShortcutConflict} />}
          {appendShortcutConflict && <p className="notice" role="status">Ctrl+Shift+S 与全局快捷面板热键冲突。请点击「加入快捷集合」。</p>}
          {panel && quickNote && <p role="status">{quickNote}</p>}
          {display.unsaved && <p role="status">外观更改仅在当前窗口生效。</p>}
          <div className="search-bar">
            <label className="search-label" htmlFor="history-search">搜索历史正文</label>
            <input ref={searchRef} id="history-search" className="search-input" type="search" value={view.query} onChange={event => updateQuery(event.target.value, (event.nativeEvent as InputEvent).isComposing)}
              onBlur={timeSearch ? () => { composingQuery.current = false; model.cancelSearchTiming(); } : undefined} autoComplete="off" />
            <button type="button" disabled={!actionsAllowed} onClick={() => { updateQuery(""); if (panel) searchRef.current?.focus({ preventScroll: true }); }}>清空搜索</button>
            <button type="button" className="favorites-filter" aria-pressed={view.favoritesOnly} disabled={!actionsAllowed} onClick={() => {
              if (!actionsAllowed) return;
              if (panel) input.invalidate();
              model.setFavoritesOnly(!view.favoritesOnly);
            }}>只看收藏</button>
            {panel && (browsing ? <button key="return-search" type="button" onClick={returnToSearch}>返回搜索</button> : <button key="enter-browse" type="button" disabled={!actionsAllowed || view.loading || !!view.error || view.summaries.length === 0} onClick={() => enterBrowse()}>浏览结果</button>)}
          </div>
          {libraryEnabled && bridge.search && <AdvancedSearch value={view.filters} revision={historyRevision}
            disabled={mergeEditingDisabled} apply={model.setFilters} beforeTagChange={model.beginTagChange} />}
          {devicesEnabled && !libraryOpen && arrival && <div className="auto-favorite" role="status">
            <span>配对设备发来了新集合。</span>
            <button type="button" disabled={mergeEditingDisabled} onClick={() => setLibraryOpen(true)}>查看收到的集合</button>
          </div>}
          {libraryEnabled && autoFavoriteId && <div className="auto-favorite" role="status">
            <span>已收藏连续复制的内容。</span>
            <button type="button" disabled={undoDisabled} onClick={() => {
              if (undoDisabled) return;
              void model.setFavorite(autoFavoriteId);
              setAutoFavoriteId(null);
            }}>撤销自动收藏</button>
            <button type="button" onClick={() => setAutoFavoriteId(null)}>知道了</button>
          </div>}
          {timeSearch && samples.length > 0 && <details>
            <summary>搜索耗时 · 最近 {samples.length} 次</summary>
            <p className="notice">仅记录当前主窗已可交互的非空搜索，最多保留 {searchSampleLimit} 条。各列依次为防抖、派发等待、查询往返、渲染及总耗时，单位为毫秒。</p>
            <textarea className="search-input" rows={6} cols={80} wrap="off" readOnly
              style={{ width: "100%", maxWidth: "100%" }} aria-label="搜索耗时原始数据（毫秒）" value={timingsTsv} />
          </details>}
          {libraryEnabled && picks.length > 0 && <div className="library-batch">
            <span>{picks.length === 100 ? "已选满 100 条" : "按勾选顺序加入正文或图片"}</span>
            <button type="button" disabled={mergeEditingDisabled} onClick={() => setPicks([])}>清除选择</button>
            <button type="button" className="library-primary" disabled={mergeEditingDisabled}
              onClick={() => setLibraryOpen(true)}>加入集合（{picks.length} 条）</button>
          </div>}
          {panel && <p className="notice input-status" role="status">{view.loading ? "正在搜索，结果更新后可查看。" : view.error ? "暂时无法浏览，请刷新后重试。" : view.summaries.length === 0 ? "当前没有可浏览的结果。" : `结果对应搜索词：${view.query || "全部历史"}。${browsing ? "" : "按 ↓ 预览首条。"}`}</p>}
          {!checkingHistory && view.loading && <p role="status">正在读取历史…</p>}
          {!checkingHistory && !view.loading && !view.error && view.summaries.length === 0 && (view.favoritesOnly
            ? <p className="notice" role="status">{searching ? "没有匹配的收藏。" : "暂无收藏。"}</p>
            : searching
            ? <p className="notice" role="status">没有匹配的历史正文。</p>
            : status?.services.storage === "ready" && <p className="notice" role="status">暂无历史。开始收录后，在其他应用中复制内容。</p>)}
          <HistoryList viewportRef={viewportRef} listRef={listRef} tabIndex={panel ? browsing ? 0 : -1 : undefined}
            items={view.summaries} selectedId={view.selectedId} query={view.query} revision={view.listRevision}
            onFirst={panel ? () => {
              if (!browsing || !enterBrowse(view.summaries[0]?.id)) returnToSearch();
            } : undefined}
            disabled={!actionsAllowed || view.loading || status?.state === "stopping"}
            density={display.appearance.density} layout={panel ? "rows" : display.appearance.history}>
          {item => <HistoryItem item={item} selected={view.selectedId === item.id} disabled={!actionsAllowed || view.loading} onSelect={id => panel ? enterBrowse(id) : model.selectClip(id)} merge={panel ? {
            index: view.mergeItems.findIndex(row => row.id === item.id), disabled: mergeEditingDisabled || view.loading || !!view.error,
          } : undefined} pick={libraryEnabled ? {
            index: picks.findIndex(p => p.id === item.id),
            disabled: mergeEditingDisabled || view.loading || !!view.error || (picks.length === 100 && !picks.some(p => p.id === item.id)),
            toggle: () => togglePick(item),
          } : undefined} />}
          </HistoryList>
          {view.cursor && <button disabled={!actionsAllowed || view.loading} onClick={event => {
            if (!actionsAllowed || view.loading) return;
            // Transfer focus before the button is disabled. A late page must not steal it back.
            if (browsing && document.activeElement === event.currentTarget) listRef.current?.focus({ preventScroll: true });
            void model.more();
          }}>加载更多</button>}
        </section>
        {panel && view.mergeItems.length > 0 && <section className="merge-card" aria-labelledby="merge-heading">
          <div className="toolbar">
            <h2 id="merge-heading">已选合并</h2>
            <div className="merge-actions">
              <button type="button" data-merge-action="merge-clear" disabled={mergeEditingDisabled}>清空已选</button>
              {bridge.copyMergedOriginalText && <button type="button" data-merge-action="copy-merged-original"
                disabled={!actionsAllowed || autoBusy || !model.canCopyMergedText(true)}>
                {view.copyBusy === "merged-original" ? "正在合并复制原文…" : "合并复制原文"}
              </button>}
              <button type="button" data-merge-action="copy-merged" disabled={!actionsAllowed || autoBusy || !model.canCopyMergedText()}>
                {view.copyBusy === "merged" ? "正在合并复制…" : `合并复制（${view.mergeItems.length} 条）`}
              </button>
            </div>
          </div>
          <ol className="merge-items">
            {view.mergeItems.map(({ id, preview }, index) => <li key={id}>
              <div className="merge-item">
                <div className="merge-item-content">
                  <div className="merge-item-label">
                    <span>#{id}</span>
                    {view.mergeMissingClipId === id && <strong>已不存在</strong>}
                  </div>
                  <div className="merge-item-preview">{preview || "（空文本）"}</div>
                </div>
                <div className="merge-actions">
                  <button type="button" data-merge-action="merge-up" data-clip-id={id} aria-label={`上移第 ${index + 1} 条`} disabled={mergeEditingDisabled || index === 0}>上移</button>
                  <button type="button" data-merge-action="merge-down" data-clip-id={id} aria-label={`下移第 ${index + 1} 条`} disabled={mergeEditingDisabled || index === view.mergeItems.length - 1}>下移</button>
                  <button type="button" data-merge-action="merge-remove" data-clip-id={id} aria-label={`移出第 ${index + 1} 条`} disabled={mergeEditingDisabled}>移出</button>
                </div>
              </div>
            </li>)}
          </ol>
          <p className="notice">每条最多预览 200 个字符，合并复制时将按 ID 读取完整正文</p>
          <pre className="preview-body merge-preview" aria-label="合并预览">{view.mergeItems.map(item => item.preview).join("\n\n")}</pre>
        </section>}
        {panel && view.mergeError && <p className="error" role="alert">{view.mergeError}</p>}
        {panel && view.mergeCopyMessage && <p className="notice" role="status" aria-live="polite">{view.mergeCopyMessage}</p>}
        </div>
        <section className="preview-card" aria-labelledby="preview-heading">
          <div className="toolbar">
            <h2 id="preview-heading" ref={previewHeading} tabIndex={-1}>{hasPng ? "内容预览" : "正文预览"}</h2>
            {!imageOnly && <button type="button" data-copy-action="true" disabled={copyDisabled || !view.copyAvailable || !copyHasText} onClick={copyText}>{view.copyBusy === "text" ? "复制中…" : "复制纯文本"}</button>}
            {copyHasText && bridge.copyOriginalText && <button type="button" data-copy-action="original" disabled={copyDisabled} onClick={copyOriginalText}>{view.copyBusy === "text-original" ? "正在复制原文…" : "复制原文"}</button>}
            {hasPng && bridge.copyPng && <button type="button" data-copy-action="png" disabled={copyDisabled || view.pngPreview?.phase !== "ready"} onClick={copyPng}>{view.copyBusy === "png" ? "复制中…" : "复制图片"}</button>}
            {appendAvailable && <button type="button" data-append-action="true" disabled={copyDisabled || !!view.error ||
              appending.current || !quickCollectionMaterial(selectedItem)}
              title="非空正文优先，没有可用正文时加入 PNG 图片">加入快捷集合</button>}
            {panel && <button type="button" data-paste-action="true" disabled={copyDisabled || !bridge.autoPaste || !autoState?.eligible || !!view.error || !copyHasText}>回贴原应用</button>}
            {selectedItem && bridge.setFavorite && <button type="button" data-favorite-action="true" disabled={favoriteDisabled} onClick={() => {
              if (!panel && !favoriteDisabled) void model.setFavorite();
            }}>{selectedItem.favorited ? "取消收藏" : "收藏"}</button>}
            {view.selectedId && <button type="button" disabled={!actionsAllowed} onClick={() => { if (!actionsAllowed) return; model.selectClip(null); if (browsing) listRef.current?.focus({ preventScroll: true }); }}>{hasPng ? "关闭预览" : "关闭正文预览"}</button>}
          </div>
          {libraryEnabled && selectedItem && <div className="clip-actions">
            <ClipTagsEditor key={selectedItem.id} id={selectedItem.id} revision={historyRevision} disabled={favoriteDisabled}
              onChanged={() => void model.refresh(!!view.filters?.tag, true)} />
            {copyHasText && <CleanText id={selectedItem.id} disabled={copyDisabled || !!view.error} revision={historyRevision} />}
          </div>}
          {!imageOnly && !view.copyAvailable && <p className="notice">当前宿主不支持复制纯文本。</p>}
          {view.favoriteMessage && <p role="alert">{view.favoriteMessage}</p>}
          {view.copyMessage && <p role="status" aria-live="polite">{view.copyMessage}</p>}
          {appendAvailable && selectedItem && !quickCollectionMaterial(selectedItem) &&
            <p className="notice">此条目没有可加入快捷集合的文字或 PNG 图片。</p>}
          {panel && <p role="status" aria-live="polite">{autoError??(autoState?autoPasteMessage(autoState):bridge.autoPaste?"正在读取自动回贴状态…":"当前宿主未提供自动回贴能力。")}</p>}
          {!panel && panelControl.autoPasteState && <><button type="button" onClick={()=>void panelControl.autoPasteState?.().then(next=>{setAutoError(null);applyAutoState(next);}).catch(()=>setAutoError("无法读取回贴状态。"))}>查看最近回贴状态</button>{(autoState||autoError)&&<p role="status" aria-live="polite">{autoError??(autoState?autoPasteMessage(autoState):"")}</p>}</>}
          {!panel && autoState?.unresolved_editor && <p className="error" role="alert">
            此前的配套编辑器回贴结果仍不确定，请在原应用核对。
          </p>}
          {!view.selectedId ? <p className="notice">从列表中选择一条历史以预览正文。</p> : <>
            {hasPng && <>
              {!bridge.getPngPreview && <p className="notice">当前宿主无法预览 PNG。</p>}
              {view.pngPreview?.phase === "loading" && <p role="status">正在读取图片…</p>}
              {view.pngPreview?.phase === "ready" && <>
                <PngThumbnail image={view.pngPreview.image} />
                {libraryEnabled && <PngExport key={view.selectedId} id={view.selectedId} disabled={copyDisabled} />}
                {imageOnly && panel && bridge.copyPng && <p className="notice">使用「复制图片」将此图片写入剪贴板。</p>}
              </>}
              {view.pngPreview?.phase === "failed" && <>
                <p className="error" role="alert">{view.pngPreview.message}</p>
                <button type="button" disabled={!actionsAllowed || view.loading} onClick={model.retryPng}>重试读取图片</button>
              </>}
            </>}
            {view.previewLoading && <p role="status">正在读取正文…</p>}
            {view.previewError && <p className="error" role="alert">{view.previewError}</p>}
            {view.previewText !== "" && <pre className="preview-body" tabIndex={0}>{view.previewText}</pre>}
            {view.previewError
              ? <button type="button" onClick={() => (view.previewNextOffset === null ? model.retryPreview() : model.morePreview())}>{view.previewNextOffset === null ? "重试读取正文" : "重试继续读取正文"}</button>
              : view.previewNextOffset !== null
                ? <button type="button" disabled={view.previewLoading} onClick={() => model.morePreview()}>继续读取正文</button>
                : !imageOnly && !view.previewLoading && (view.previewText === ""
                  ? <p className="notice">无可预览正文。</p>
                  : <p className="notice" role="status">读取完毕。</p>)}
            {selectedItem && <dl className="preview-details">
              <div><dt>来源进程</dt><dd><bdi>{selectedItem.source_confidence === "remote" ? "来自配对设备" : selectedItem.source_confidence === "owner" && selectedItem.source_process || "来源未知"}</bdi></dd></div>
              <div><dt>收录时间</dt><dd>{Number.isFinite(new Date(selectedItem.captured_at_ms).getTime()) ? new Date(selectedItem.captured_at_ms).toLocaleString() : "时间超出可显示范围"}</dd></div>
              <div><dt>保存格式</dt><dd>{selectedItem.format_names.join(" · ")}</dd></div>
              <div><dt>大小</dt><dd>{Math.ceil(selectedItem.payload_bytes / 1024)} KiB</dd></div>
            </dl>}
          </>}
        </section>
        </div>
        <p className="notice">列表只显示已提交的历史；未保存队列单独计数。隐私标记、内部写回及应用排除会跳过收录。{panel ? (bridge.autoPaste?.requestListEnter && autoState?.eligible ? "目标可回贴时，按 Enter 或点击「回贴原应用」会回贴到原应用；其余情况按 Enter 仅复制。" : "面板收起后，在目标应用按 Ctrl+V 粘贴。") : "复制后请自行切回目标应用粘贴。"}</p>
        {!panel && <section className="workspace-settings" aria-labelledby="settings-heading">
          <h2 id="settings-heading" tabIndex={-1} ref={settingsRef}>设置</h2>
          {!readOnlyView && automaticCleaningControl.available && <AutomaticCleaningSettingsPanel control={automaticCleaningControl} closing={closing || status?.state === "stopping"} />}
          {devicesEnabled && <LanSettings closing={closing || status?.state === "stopping"} />}
          {startupCaptureControl.available && <StartupCaptureSettings control={startupCaptureControl} closing={closing || status?.state === "stopping"} />}
          {!readOnlyView && hotkeyControl.available && <HotkeySettings control={hotkeyControl} closing={closing} />}
          <ExclusionSettings control={settingsControl} closing={closing} onApplied={() => void model.refresh(false)} onBlocked={setSettingsBlocked} />
          {libraryEnabled && <HistoryPreferences revision={historyRevision} ready={maintenanceReady}
            disabled={mergeEditingDisabled || status?.services.storage !== "ready"} onApplied={removed => {
              // Committed removals have an exact history_pruned event. Only an
              // unconfirmed destructive operation invalidates all cached picks.
              if (removed === "unknown") {
                setPicks([]);
                model.refreshAfterRemoval();
              } else void model.refresh(removed, true);
            }} />}
          <HistoryManagement control={nativeManagement} ready={maintenanceReady} items={status?.history.items ?? 0} favorites={status?.history.favorites ?? 0} historyRevision={status?.history.revision ?? "0"} selectedId={view.selectedId} selectedFavorited={selectedItem?.favorited ?? false} onChanged={afterRemoval} onUnconfirmed={afterRemoval} />
        </section>}
      </>}
      {libraryEnabled && libraryOpen && <LibraryDialog picks={picks} onAdded={() => setPicks([])}
        devicesEnabled={devicesEnabled} arrival={arrival} transferEpoch={transferEpoch}
        onLoaded={receipt => setArrival(current => current === receipt ? null : current)}
        onClose={() => setLibraryOpen(false)} closing={mergeEditingDisabled} copyBusy={!!view.copyBusy} />}
      {showBackToTop && <button type="button" className="back-to-top" disabled={!actionsAllowed || status?.state === "stopping"} onClick={backToTop}>返回顶部</button>}
    </main>
  );
}
