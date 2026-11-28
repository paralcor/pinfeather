import {test} from "node:test";
import assert from "node:assert/strict";
import {startEditorBroker} from "./broker.mjs";

const origin = "http://127.0.0.1:8888";
const document_id = "AAAA1111111111111111111111111111";
const session = "2".repeat(32);
const operation_id = "3".repeat(32);
const drain = () => new Promise(resolve => setImmediate(resolve));

function event() {
  const listeners = new Set();
  return {
    addListener: callback => listeners.add(callback),
    removeListener: callback => listeners.delete(callback),
    emit: (...values) => { for (const listener of [...listeners]) listener(...values); },
  };
}

function port(sender) {
  return {
    name:"pinfeather-jupyterlab-v1", sender, onMessage:event(), onDisconnect:event(),
    messages:[], closed:false,
    postMessage(message) { assert.equal(this.closed, false); this.messages.push(message); },
    disconnect() { this.closed = true; this.onDisconnect.emit(); },
  };
}

function fixture(settings = {}) {
  const tab = {id:4, windowId:5, active:true, incognito:false, status:"complete"};
  const window = {id:5, type:"normal", focused:true, incognito:false};
  const native = port();
  let nativeOpens = 0;
  const api = {
    runtime: {onConnectExternal:event(), connectNative() { nativeOpens += 1; return native; }},
    tabs: {get:async () => tab, onActivated:event(), onUpdated:event(), onRemoved:event(), onDetached:event(), onReplaced:event()},
    windows: {WINDOW_ID_NONE:-1, get:async () => window, onFocusChanged:event(), onRemoved:event()},
  };
  const stop = startEditorBroker(api, settings.origin === undefined ? origin : settings.origin);
  const open = (changes, name = "pinfeather-jupyterlab-v1") => {
    const page = port({origin, url:`${origin}/lab?synthetic=1`, documentId:document_id,
      documentLifecycle:"active", frameId:0, tab, ...changes});
    page.name = name;
    api.runtime.onConnectExternal.emit(page);
    return page;
  };
  return {api, native, stop, open, tab, window, nativeOpens:() => nativeOpens};
}

test("standby keeps document metadata private until the native host invites capture", async () => {
  const f = fixture();
  try {
    const page = f.open({}, "pinfeather-jupyterlab-standby-v1");
    await drain();
    assert.deepEqual(f.native.messages, [{version:1, kind:"standby"}]);
    assert.deepEqual(page.messages, []);
    f.native.onMessage.emit({version:1, kind:"capture_requested"});
    await drain();
    const hello = f.native.messages[1];
    assert.equal(hello.kind, "hello");
    assert.equal(hello.document_id, document_id);
    f.native.onMessage.emit({...hello, kind:"bind", session, lease_ms:2000});
    await drain();
    assert.equal(page.messages[0]?.kind, "bind");
  } finally { f.stop(); }
});

test("standby cannot be invited by the page or reused after a focus round trip", async () => {
  for (const revoke of [
    (f, page) => page.onMessage.emit({version:1, kind:"capture_requested"}),
    f => {
      f.api.windows.onFocusChanged.emit(f.api.windows.WINDOW_ID_NONE);
      f.api.windows.onFocusChanged.emit(f.window.id);
    },
  ]) {
    const f = fixture();
    try {
      const page = f.open({}, "pinfeather-jupyterlab-standby-v1");
      await drain();
      revoke(f, page);
      await drain();
      f.native.onMessage.emit({version:1, kind:"capture_requested"});
      await drain();
      assert.equal(page.closed, true);
      assert.deepEqual(f.native.messages, [{version:1, kind:"standby"}]);
    } finally { f.stop(); }
  }
});

function proof(native) {
  const hello = native.messages[0];
  return {...hello, kind:"bind", session, lease_ms:2000};
}
function captureResult(binding) {
  return {version:1, kind:"capture_result", binding, session, result:"ready"};
}
function start(binding) {
  return {version:1, kind:"start", binding, session, operation_id, byte_length:3};
}

test("wrong ports, frames, origins, extension callers and absent site policy open no native connection", async () => {
  for (const changes of [
    {origin:"http://127.0.0.1:8889"}, {url:"http://127.0.0.1:8889/lab"},
    {frameId:1}, {id:"other-extension"}, {documentId:undefined}, {documentLifecycle:"prerender"},
  ]) {
    const f = fixture();
    try {
      assert.equal(f.open(changes).closed, true);
      assert.equal(f.nativeOpens(), 0);
    } finally { f.stop(); }
  }
  const f = fixture({origin:null});
  try { assert.equal(f.open().closed, true); assert.equal(f.nativeOpens(), 0); }
  finally { f.stop(); }
});

test("native proof and page readiness precede any frames or replies", async () => {
  const f = fixture();
  try {
    const page = f.open();
    await drain();
    const hello = f.native.messages[0];
    assert.deepEqual({origin:hello.origin, tab:hello.tab_id, window:hello.window_id, doc:hello.document_id},
      {origin, tab:4, window:5, doc:document_id});
    assert.equal(JSON.stringify(hello).includes("synthetic"), false);
    assert.deepEqual(page.messages, []);
    const bind = proof(f.native);
    f.native.onMessage.emit(bind);
    await drain();
    assert.deepEqual(page.messages, [{version:1,kind:"bind",binding:hello.binding,session,lease_ms:2000}]);
    page.onMessage.emit(captureResult(hello.binding));
    await drain();
    assert.equal(f.native.messages.at(-1).kind, "capture_result");
    f.native.onMessage.emit(start(hello.binding));
    const envelope = {version:1, binding:hello.binding, session, operation_id};
    f.native.onMessage.emit({...envelope, kind:"chunk", index:0, text:"abc"});
    f.native.onMessage.emit({...envelope, kind:"finish"});
    await drain();
    assert.deepEqual(page.messages.slice(1).map(message => message.kind), ["start","chunk","finish"]);
    const result = {...envelope, kind:"result", result:"committed"};
    page.onMessage.emit(result);
    await drain();
    assert.deepEqual(f.native.messages.at(-1), result);
  } finally { f.stop(); }
});

test("a proof from a different document cannot grant access", async () => {
  const f = fixture();
  try {
    const page = f.open();
    await drain();
    f.native.onMessage.emit({...proof(f.native), document_id:"4".repeat(32)});
    await drain();
    assert.equal(page.closed, true);
    assert.deepEqual(page.messages, []);
  } finally { f.stop(); }
});

test("tab ABA, navigation and document movement retire the previous binding", async () => {
  for (const action of [
    f => { f.api.tabs.onActivated.emit({tabId:6,windowId:5}); f.api.tabs.onActivated.emit({tabId:4,windowId:5}); },
    f => f.api.tabs.onUpdated.emit(4,{status:"loading"}),
    f => f.api.tabs.onDetached.emit(4),
  ]) {
    const f = fixture();
    try {
      const page = f.open();
      await drain();
      const bind = proof(f.native);
      action(f);
      f.native.onMessage.emit(bind);
      await drain();
      assert.equal(page.closed, true);
      assert.equal(f.native.closed, true);
      assert.deepEqual(page.messages, []);
    } finally { f.stop(); }
  }
});

test("disconnect during an asynchronous focus check cannot forward a late proof", async () => {
  const f = fixture();
  try {
    const page = f.open();
    await drain();
    let resolve;
    f.api.windows.get = () => new Promise(done => { resolve = done; });
    f.native.onMessage.emit(proof(f.native));
    await drain();
    page.disconnect();
    resolve(f.window);
    await drain();
    assert.deepEqual(page.messages, []);
    assert.equal(f.native.closed, true);
  } finally { f.stop(); }
});

test("leaving Edge and returning before capture confirmation revokes the connection", async () => {
  for (const phase of ["before-bind", "after-bind"]) {
    const f = fixture();
    try {
      const page = f.open();
      await drain();
      const bind = proof(f.native);
      if (phase === "after-bind") {
        f.native.onMessage.emit(bind);
        await drain();
        assert.equal(page.messages[0]?.kind, "bind");
      }
      f.api.windows.onFocusChanged.emit(f.api.windows.WINDOW_ID_NONE);
      f.api.windows.onFocusChanged.emit(f.window.id);
      if (phase === "before-bind") f.native.onMessage.emit(bind);
      else page.onMessage.emit(captureResult(bind.binding));
      await drain();
      assert.equal(f.native.closed, true, phase);
      assert.equal(f.native.messages.some(message => message.kind === "capture_result"), false);
    } finally { f.stop(); }
  }
});

async function capture(f, leaseMs = 2000) {
  const page = f.open();
  await drain();
  const bind = {...proof(f.native), lease_ms:leaseMs};
  f.native.onMessage.emit(bind);
  await drain();
  page.onMessage.emit(captureResult(bind.binding));
  await drain();
  assert.equal(f.native.messages.at(-1).result, "ready");
  return {page, request:{version:1,kind:"verify_return",binding:bind.binding,session}};
}

function windowRoundTrip(f) {
  f.api.windows.onFocusChanged.emit(f.api.windows.WINDOW_ID_NONE);
  f.api.windows.onFocusChanged.emit(f.window.id);
}

test("the returned editor is checked on the original binding before streaming", async () => {
  const f = fixture();
  try {
    const {page, request} = await capture(f);
    windowRoundTrip(f);
    f.native.onMessage.emit(request);
    await drain();
    assert.deepEqual(page.messages.slice(1), [request]);

    const reply = {...request, kind:"return_result", result:"ready"};
    page.onMessage.emit(reply);
    await drain();
    assert.deepEqual(f.native.messages.at(-1), reply);
    f.native.onMessage.emit(start(request.binding));
    await drain();
    assert.equal(page.messages[2]?.kind, "start");
  } finally { f.stop(); }
});

test("an early return request waits for the original window event", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const f = fixture();
  try {
    const {page, request} = await capture(f);
    f.api.windows.onFocusChanged.emit(f.api.windows.WINDOW_ID_NONE);
    f.native.onMessage.emit(request);
    await drain();
    t.mock.timers.tick(199);
    await drain();
    assert.equal(page.closed, false);
    assert.deepEqual(page.messages.slice(1), []);

    f.api.windows.onFocusChanged.emit(f.window.id);
    await drain();
    assert.deepEqual(page.messages.slice(1), [request]);
    const reply = {...request, kind:"return_result", result:"ready"};
    page.onMessage.emit(reply);
    await drain();
    t.mock.timers.tick(1);
    await drain();
    assert.deepEqual(f.native.messages.at(-1), reply);
    assert.equal(page.closed, false);
  } finally { f.stop(); }
});

test("a missing return event times out and a late event cannot revive the binding", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  const f = fixture();
  try {
    const {page, request} = await capture(f);
    f.api.windows.onFocusChanged.emit(f.api.windows.WINDOW_ID_NONE);
    f.native.onMessage.emit(request);
    await drain();
    assert.equal(page.closed, false);
    t.mock.timers.tick(200);
    await drain();
    assert.equal(page.closed, true);
    f.api.windows.onFocusChanged.emit(f.window.id);
    await drain();
    assert.deepEqual(page.messages.slice(1), []);
    assert.equal(f.native.messages.some(message => message.kind === "return_result"), false);
  } finally { f.stop(); }
});

test("revocation and lease expiration cancel a pending return without forwarding it", async t => {
  t.mock.timers.enable({apis:["setTimeout"]});
  for (const revoke of [
    f => f.api.windows.onFocusChanged.emit(6),
    f => f.api.tabs.onActivated.emit({tabId:6,windowId:5}),
    f => f.api.tabs.onUpdated.emit(f.tab.id, {status:"loading"}),
    (f, page) => page.disconnect(),
    f => f.native.disconnect(),
    () => t.mock.timers.tick(100),
  ]) {
    const f = fixture();
    try {
      const {page, request} = await capture(f, 100);
      f.api.windows.onFocusChanged.emit(f.api.windows.WINDOW_ID_NONE);
      f.native.onMessage.emit(request);
      await drain();
      assert.equal(page.closed, false);
      revoke(f, page);
      f.api.windows.onFocusChanged.emit(f.window.id);
      await drain();
      assert.equal(page.closed, true);
      assert.equal(f.native.closed, true);
      assert.deepEqual(page.messages.slice(1), []);
    } finally { f.stop(); }
  }
});

test("a return without fresh verification or with another focus excursion forwards no body", async () => {
  for (const action of [
    (f, request) => f.native.onMessage.emit(start(request.binding)),
    (f, request) => { windowRoundTrip(f); f.native.onMessage.emit(request); },
    (f, request) => {
      f.api.tabs.onActivated.emit({tabId:6,windowId:5});
      f.api.tabs.onActivated.emit({tabId:4,windowId:5});
      f.native.onMessage.emit(request);
    },
  ]) {
    const f = fixture();
    try {
      const {page, request} = await capture(f);
      windowRoundTrip(f);
      action(f, request);
      await drain();
      assert.equal(page.closed, true);
      assert.deepEqual(page.messages.slice(1), []);
    } finally { f.stop(); }
  }
});

test("return refusal is reported and a forged or stale return cannot authorize transfer", async () => {
  for (const scenario of ["refused", "different-session", "unfocused", "left-during-check"]) {
    const f = fixture();
    try {
      const {page, request} = await capture(f);
      if (scenario === "unfocused") f.window.focused = false; else windowRoundTrip(f);
      f.native.onMessage.emit(request);
      await drain();
      if (scenario !== "unfocused") {
        assert.deepEqual(page.messages.slice(1), [request]);
        if (scenario === "left-during-check") windowRoundTrip(f);
        page.onMessage.emit({...request, kind:"return_result",
          session:scenario === "different-session" ? "4".repeat(32) : session,
          result:scenario === "refused" ? "refused" : "ready"});
      }
      await drain();
      f.native.onMessage.emit(start(request.binding));
      await drain();
      assert.equal(page.closed, true, scenario);
      assert.equal(page.messages.some(message => message.kind === "start"), false, scenario);
      assert.equal(f.native.messages.find(message => message.kind === "return_result")?.result,
        scenario === "refused" ? "refused" : undefined, scenario);
    } finally { f.stop(); }
  }
});

test("a native return reaches the bound editor when Edge emits neither window event", async () => {
  const f = fixture();
  try {
    const {page, request} = await capture(f);
    f.native.onMessage.emit(request);
    await drain();
    assert.equal(page.closed, false);
    assert.deepEqual(page.messages.slice(1), [request]);
    page.onMessage.emit({...request, kind:"return_result", result:"ready"});
    await drain();
    assert.deepEqual(f.native.messages.slice(2), [{...request, kind:"return_result", result:"ready"}]);
    assert.equal(page.messages.some(message => message.kind === "start"), false);
  } finally { f.stop(); }
});

test("without window events the original tab, window and native source still gate the request", async () => {
  for (const invalid of [
    (f, _, request) => { f.tab.active = false; f.native.onMessage.emit(request); },
    (f, _, request) => { f.window.focused = false; f.native.onMessage.emit(request); },
    (f, page, request) => page.onMessage.emit(request),
    (f, _, request) => f.native.onMessage.emit({...request, session:"4".repeat(32)}),
    (f, _, request) => {
      f.api.tabs.onActivated.emit({tabId:6, windowId:f.window.id});
      f.api.tabs.onActivated.emit({tabId:f.tab.id, windowId:f.window.id});
      f.native.onMessage.emit(request);
    },
    (f, _, request) => {
      f.api.tabs.onUpdated.emit(f.tab.id, {status:"loading"});
      f.native.onMessage.emit(request);
    },
  ]) {
    const f = fixture();
    try {
      const {page, request} = await capture(f);
      invalid(f, page, request);
      await drain();
      assert.equal(page.closed, true);
      assert.deepEqual(page.messages.slice(1), []);
      assert.equal(f.native.messages.some(message => message.kind === "return_result"), false);
    } finally { f.stop(); }
  }
});

test("without window events an editor refusal cannot be promoted to ready", async () => {
  const f = fixture();
  try {
    const {page, request} = await capture(f);
    f.native.onMessage.emit(request);
    await drain();
    assert.deepEqual(page.messages.slice(1), [request]);
    page.onMessage.emit({...request, kind:"return_result", result:"refused"});
    await drain();
    assert.equal(page.closed, true);
    assert.deepEqual(f.native.messages.slice(2), [{...request, kind:"return_result", result:"refused"}]);
  } finally { f.stop(); }
});
