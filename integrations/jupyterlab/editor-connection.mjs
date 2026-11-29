import {captureEditorTarget} from "./editor-target.mjs";
import {createEditorReceiver} from "./editor-transport.mjs";

const id = /^[0-9a-f]{32}$/;
const extension = /^[a-p]{32}$/;
const bindFields = "binding,kind,lease_ms,session,version";
const standbyPortName = "pinfeather-jupyterlab-standby-v1";
const firstRetryMs = 250;
const maxRetryMs = 5000;

// The deployed JupyterLab plugin supplies the paired extension ID, its active
// file editor, and qualified IME evidence. No web event authorizes an edit.
export function connectEditorPage({extensionId, activeEditor, imeState}) {
  return openEditorPort({extensionId, activeEditor, imeState}, "pinfeather-jupyterlab-v1")?.close ?? null;
}

function openEditorPort({extensionId, activeEditor, imeState}, name, onClosed = () => {}) {
  const runtime = globalThis.chrome?.runtime;
  if (typeof extensionId !== "string" || !extension.test(extensionId) ||
      typeof runtime?.connect !== "function" || typeof activeEditor !== "function" ||
      typeof imeState !== "function") return null;
  const port = runtime.connect(extensionId, {name});
  const cancel = new AbortController();
  let receiver;
  let closed = false;
  let bindingSeen = false;

  function close() {
    if (closed) return;
    closed = true;
    cancel.abort();
    receiver?.close();
    port.onMessage.removeListener(message);
    port.onDisconnect.removeListener(disconnected);
    globalThis.removeEventListener("pagehide", close);
    try { port.disconnect(); } catch { /* Already disconnected. */ }
    onClosed(Boolean(receiver));
  }
  function disconnected() {
    void runtime.lastError;
    close();
  }
  function bind(frame) {
    if (bindingSeen || Object.keys(frame ?? {}).sort().join(",") !== bindFields ||
        frame.version !== 1 || frame.kind !== "bind" ||
        typeof frame.binding !== "string" || !id.test(frame.binding) ||
        typeof frame.session !== "string" || !id.test(frame.session) ||
        !Number.isSafeInteger(frame.lease_ms) || frame.lease_ms < 1 || frame.lease_ms > 0x7fffffff) {
      close();
      return;
    }
    bindingSeen = true;
    const {binding, session, lease_ms} = frame;
    const widget = activeEditor();
    const target = captureEditorTarget(widget, {
      session,
      deadline: performance.now() + lease_ms,
      signal: cancel.signal,
      authorized: () => !closed && activeEditor() === widget,
      imeState: () => imeState(widget),
    });
    if (target) receiver = createEditorReceiver({binding, session, connected:() => !closed, target});
    port.postMessage({version:1, kind:"capture_result", binding, session, result:target ? "ready" : "refused"});
  }
  function message(frame) {
    if (closed) return;
    try {
      if (!receiver) bind(frame);
      else {
        const reply = receiver.accept(frame);
        if (reply) port.postMessage(reply);
      }
    } catch {
      close();
    }
  }
  port.onMessage.addListener(message);
  port.onDisconnect.addListener(disconnected);
  globalThis.addEventListener("pagehide", close, {once:true});
  return {close, bound:() => Boolean(receiver)};
}

// Called once by the JupyterLab extension when its application shell is ready.
// imeState remains a deployment-supplied capability, including during retries.
export function startEditorStandby(app, {extensionId, imeState}) {
  const shell = app?.shell;
  const changes = shell?.currentChanged;
  const page = globalThis.document;
  if (!page || typeof extensionId !== "string" || !extension.test(extensionId) || typeof imeState !== "function" ||
      typeof changes?.connect !== "function" || typeof changes.disconnect !== "function" ||
      typeof globalThis.chrome?.runtime?.connect !== "function") return null;

  let current = null;
  let timer;
  let retryMs = firstRetryMs;
  let stopped = false;

  function foreground(widget) {
    const editor = widget?.content?.editor;
    return page.visibilityState === "visible" && page.hasFocus() &&
      !widget?.isDisposed && typeof widget?.context?.path === "string" && /\.txt$/i.test(widget.context.path) &&
      typeof editor?.hasFocus === "function" && editor.hasFocus() === true;
  }

  function cancelRetry() {
    clearTimeout(timer);
    timer = undefined;
  }

  function retire() {
    const retired = current;
    current = null;
    retired?.connection?.close();
  }

  function retry(entry, bound) {
    if (current !== entry || stopped) return;
    current = null;
    if (!foreground(shell.currentWidget)) return;
    if (bound || performance.now() - entry.opened >= 45_000) retryMs = firstRetryMs;
    timer = setTimeout(() => { timer = undefined; refresh(); }, retryMs);
    retryMs = Math.min(retryMs * 2, maxRetryMs);
  }

  function refresh() {
    if (stopped) return;
    const widget = shell.currentWidget;
    const eligible = foreground(widget);
    if (current && (current.widget !== widget || (!eligible && !current.connection?.bound()))) retire();
    if (!eligible) {
      cancelRetry();
      retryMs = firstRetryMs;
      return;
    }
    if (current || timer !== undefined) return;
    const entry = {widget, opened:performance.now(), connection:null};
    current = entry;
    try {
      entry.connection = openEditorPort({extensionId, imeState,
        activeEditor:() => shell.currentWidget === widget ? widget : null,
      }, standbyPortName, bound => retry(entry, bound));
      if (!entry.connection) retry(entry, false);
    } catch {
      retry(entry, false);
    }
  }

  function stop() {
    if (stopped) return;
    stopped = true;
    cancelRetry();
    retire();
    changes.disconnect(refresh);
    page.removeEventListener("focusin", refresh);
    page.removeEventListener("visibilitychange", refresh);
    globalThis.removeEventListener("focus", refresh);
    globalThis.removeEventListener("blur", refresh);
    globalThis.removeEventListener("pagehide", stop);
  }

  changes.connect(refresh);
  page.addEventListener("focusin", refresh);
  page.addEventListener("visibilitychange", refresh);
  globalThis.addEventListener("focus", refresh);
  globalThis.addEventListener("blur", refresh);
  globalThis.addEventListener("pagehide", stop, {once:true});
  refresh();
  return stop;
}

export function createEditorPlugin(config) {
  return {
    id:"pinfeather-jupyterlab:standby",
    autoStart:true,
    async activate(app) {
      await app.restored;
      startEditorStandby(app, config);
    },
  };
}
