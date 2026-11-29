const portName = "pinfeather-jupyterlab-v1";
const standbyPortName = "pinfeather-jupyterlab-standby-v1";
const nativeHost = "com.pinfeather.jupyterlab";
const captureMs = 2000;
const standbyMs = 60_000;
const returnEventWaitMs = 200;
const maxQueuedMessages = 54;
const id = /^[0-9a-f]{32}$/;
const documentId = /^[0-9a-f]{32}$/i;

function isId(value) {
  return typeof value === "string" && id.test(value);
}
function hasFields(value, fields) {
  return !!value && typeof value === "object" && Object.keys(value).sort().join(",") === fields;
}
function originOf(value) {
  try { return new URL(value).origin; }
  catch { return null; }
}
function browserDocument(port, approvedOrigin) {
  const sender = port.sender;
  if ((port.name !== portName && port.name !== standbyPortName) || !approvedOrigin || !sender || sender.id !== undefined ||
      sender.origin !== approvedOrigin || originOf(sender.url) !== approvedOrigin ||
      sender.frameId !== 0 || sender.documentLifecycle !== "active" ||
      typeof sender.documentId !== "string" || !documentId.test(sender.documentId)) return null;
  const tab = sender.tab;
  if (!Number.isSafeInteger(tab?.id) || tab.id < 0 ||
      !Number.isSafeInteger(tab.windowId) || tab.windowId < 0 || tab.incognito !== false) return null;
  return {origin:approvedOrigin, tab_id:tab.id, window_id:tab.windowId, document_id:sender.documentId};
}
function disconnect(port) {
  try { port?.disconnect(); }
  catch { /* Already disconnected. */ }
}

export function startEditorBroker(api, approvedOrigin) {
  if (originOf(approvedOrigin) !== approvedOrigin || !approvedOrigin?.startsWith("http://127.0.0.1:")) {
    approvedOrigin = null;
  }
  let active = null;
  const subscriptions = [];
  function listen(event, listener, owned = subscriptions) {
    event.addListener(listener);
    owned.push(() => event.removeListener(listener));
  }
  function close(scope) {
    if (!scope || scope !== active) return;
    active = null;
    clearTimeout(scope.timer);
    scope.resolveReturnEvent?.(false);
    for (const unsubscribe of scope.subscriptions) unsubscribe();
    disconnect(scope.page);
    disconnect(scope.native);
  }
  async function focused(scope) {
    const {tab_id, window_id} = scope.document;
    const [tab, window] = await Promise.all([api.tabs.get(tab_id), api.windows.get(window_id)]);
    return scope === active && tab.id === tab_id && tab.windowId === window_id &&
      tab.active === true && tab.incognito === false && tab.status === "complete" &&
      window.id === window_id && window.type === "normal" &&
      window.focused === true && window.incognito === false;
  }
  function canVerifyNativeReturn(scope) {
    // The native host checks the original Windows window and the complete
    // panel round trip before sending verify_return. Edge may omit both
    // window events when focus moves to or from a different application.
    if (scope.state === "ready" || scope.state === "returned") return true;
    if (scope.state !== "away") return false;
    return new Promise(resolve => {
      const timer = setTimeout(() => settle(false), returnEventWaitMs);
      function settle(returned) {
        clearTimeout(timer);
        scope.resolveReturnEvent = null;
        resolve(returned);
      }
      scope.resolveReturnEvent = settle;
    });
  }
  function enqueue(scope, task) {
    if (scope !== active) return;
    if (scope.pending >= maxQueuedMessages) { close(scope); return; }
    scope.pending += 1;
    scope.queue = scope.queue.then(() => {
      if (scope === active) return task();
    }).catch(() => close(scope)).finally(() => { scope.pending -= 1; });
  }
  function envelope(scope, message) {
    return message?.version === 1 && message.binding === scope.binding && message.session === scope.session;
  }

  function expireAfter(scope, milliseconds) {
    clearTimeout(scope.timer);
    scope.timer = setTimeout(() => close(scope), milliseconds);
  }

  function sendHello(scope) {
    scope.binding = crypto.randomUUID().replaceAll("-", "");
    scope.state = "awaiting_bind";
    expireAfter(scope, captureMs);
    scope.native.postMessage({version:1, kind:"hello", binding:scope.binding, ...scope.document});
  }

  async function fromNative(scope, message) {
    if (scope.state === "standby") {
      if (!hasFields(message, "kind,version") || message.version !== 1 ||
          message.kind !== "capture_requested") return close(scope);
      expireAfter(scope, captureMs);
      if (!await focused(scope)) return close(scope);
      sendHello(scope);
      return;
    }
    if (scope.state === "awaiting_bind") {
      const bound = hasFields(message, "binding,document_id,kind,lease_ms,origin,session,tab_id,version,window_id") &&
        message.kind === "bind" && message.version === 1 && message.binding === scope.binding &&
        isId(message.session) && Number.isSafeInteger(message.lease_ms) &&
        message.lease_ms > 0 && message.lease_ms <= 0x7fffffff &&
        Object.entries(scope.document).every(([key, value]) => message[key] === value);
      if (!bound || !await focused(scope)) return close(scope);
      scope.session = message.session;
      scope.state = "awaiting_editor";
      expireAfter(scope, message.lease_ms);
      scope.page.postMessage({
        version:1, kind:"bind", binding:scope.binding, session:scope.session, lease_ms:message.lease_ms,
      });
      return;
    }
    if (!envelope(scope, message)) return close(scope);
    if (message.kind === "verify_return") {
      if (!hasFields(message, "binding,kind,session,version") ||
          !await canVerifyNativeReturn(scope) || !await focused(scope)) return close(scope);
      scope.state = "verifying_return";
      scope.page.postMessage(message);
      return;
    }
    if (!isId(message.operation_id)) return close(scope);
    const {kind, operation_id} = message;
    if (kind === "query" && scope.state === "finished" && operation_id === scope.operation &&
        hasFields(message, "binding,kind,operation_id,session,version")) {
      if (scope.result) scope.native.postMessage(scope.result);
      else scope.page.postMessage(message);
      return;
    }
    if (["ready", "verified_return"].includes(scope.state) && kind === "start" &&
        hasFields(message, "binding,byte_length,kind,operation_id,session,version") &&
        Number.isSafeInteger(message.byte_length) && message.byte_length > 0) {
      scope.operation = operation_id;
      scope.state = "streaming";
    } else if (scope.state === "streaming" && operation_id === scope.operation) {
      if (kind === "finish" && hasFields(message, "binding,kind,operation_id,session,version")) {
        if (!await focused(scope)) return close(scope);
        scope.state = "finished";
        scope.page.postMessage(message);
        return;
      }
      if (kind !== "chunk" || !hasFields(message, "binding,index,kind,operation_id,session,text,version") ||
                 message.index !== scope.nextChunk || typeof message.text !== "string" || !message.text) {
        return close(scope);
      } else {
        scope.nextChunk += 1;
      }
    } else {
      return close(scope);
    }
    if (!await focused(scope)) return close(scope);
    scope.page.postMessage(message);
  }
  async function fromPage(scope, message) {
    if (!envelope(scope, message)) return close(scope);
    if (scope.state === "awaiting_editor" && message.kind === "capture_result" &&
        hasFields(message, "binding,kind,result,session,version")) {
      if (message.result === "refused") {
        scope.native.postMessage(message);
        return close(scope);
      }
      if (message.result !== "ready" || !await focused(scope)) return close(scope);
      scope.state = "ready";
      scope.native.postMessage(message);
      return;
    }
    if (scope.state === "verifying_return" && message.kind === "return_result" &&
        hasFields(message, "binding,kind,result,session,version")) {
      if (message.result === "refused") {
        scope.native.postMessage(message);
        return close(scope);
      }
      if (message.result !== "ready" || !await focused(scope)) return close(scope);
      scope.state = "verified_return";
      scope.native.postMessage(message);
      return;
    }
    if (scope.state !== "finished" || message.kind !== "result" ||
        message.operation_id !== scope.operation ||
        !hasFields(message, "binding,kind,operation_id,result,session,version") ||
        !["committed", "refused", "unknown"].includes(message.result) ||
        (scope.result && scope.result.result !== message.result)) return close(scope);
    scope.result = message;
    scope.native.postMessage(message);
  }

  listen(api.runtime.onConnectExternal, page => {
    const document = browserDocument(page, approvedOrigin);
    if (!document || active) { disconnect(page); return; }
    const scope = {
      document, page, native:null, binding:null,
      state:"checking", subscriptions:[], queue:Promise.resolve(), pending:0, nextChunk:0,
    };
    active = scope;
    expireAfter(scope, captureMs);
    listen(page.onDisconnect, () => close(scope), scope.subscriptions);
    listen(page.onMessage, message => enqueue(scope, () => fromPage(scope, message)), scope.subscriptions);
    enqueue(scope, async () => {
      if (!await focused(scope)) return close(scope);
      const native = api.runtime.connectNative(nativeHost);
      scope.native = native;
      listen(native.onDisconnect, () => {
        void api.runtime.lastError;
        close(scope);
      }, scope.subscriptions);
      listen(native.onMessage, message => enqueue(scope, () => fromNative(scope, message)), scope.subscriptions);
      if (page.name === standbyPortName) {
        scope.state = "standby";
        expireAfter(scope, standbyMs);
        native.postMessage({version:1, kind:"standby"});
      } else {
        sendHello(scope);
      }
    });
  });

  listen(api.tabs.onActivated, ({tabId, windowId}) => {
    if (active?.document.window_id === windowId && active.document.tab_id !== tabId) close(active);
  });
  listen(api.tabs.onUpdated, (tabId, change) => {
    if (active?.document.tab_id === tabId && (change.status === "loading" || change.discarded)) close(active);
  });
  const revokeTab = tabId => { if (active?.document.tab_id === tabId) close(active); };
  listen(api.tabs.onRemoved, revokeTab);
  listen(api.tabs.onDetached, revokeTab);
  listen(api.tabs.onReplaced, (_, removed) => revokeTab(removed));
  listen(api.windows.onRemoved, windowId => { if (active?.document.window_id === windowId) close(active); });
  listen(api.windows.onFocusChanged, windowId => {
    if (!active) return;
    if (windowId === active.document.window_id) {
      if (active.state === "away") {
        active.state = "returned";
        active.resolveReturnEvent?.(true);
      }
      return;
    }
    if (windowId === api.windows.WINDOW_ID_NONE) {
      // Edge can report that it lost focus, but only the host can identify
      // the window that took focus. Wait for the host's return request.
      if (active.state === "ready") active.state = "away";
      if (["away", "finished"].includes(active.state)) return;
    }
    close(active);
  });

  return () => {
    close(active);
    for (const unsubscribe of subscriptions.splice(0)) unsubscribe();
  };
}
