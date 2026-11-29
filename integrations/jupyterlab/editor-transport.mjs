const version = 1;
const id = /^[0-9a-f]{32}$/;
const maxTextBytes = 3 * 1024 * 1024;
const maxChunkBytes = 64 * 1024;
const maxChunks = Math.ceil(maxTextBytes / (maxChunkBytes - 3));
const encoder = new TextEncoder();
const resultValues = new Set(["committed", "refused", "unknown"]);
const keys = {
  verify_return: "binding,kind,session,version",
  start: "binding,byte_length,kind,operation_id,session,version",
  chunk: "binding,index,kind,operation_id,session,text,version",
  finish: "binding,kind,operation_id,session,version",
  query: "binding,kind,operation_id,session,version",
};

function validId(value) {
  return typeof value === "string" && id.test(value);
}

// The connector supplies an authenticated, single-document port. A binding ID
// correlates frames on that port. It is not a credential or a focus proof.
export function createEditorReceiver({binding, session, connected, target}) {
  if (!validId(binding) || !validId(session)) throw new TypeError("Invalid editor binding");
  let closed = false;
  let disposed = false;
  let returnChecked = false;
  let assembly;
  let receipt;

  function live() {
    try { return !closed && connected() === true; }
    catch { return false; }
  }
  function disposeTarget() {
    if (disposed) return;
    disposed = true;
    target.dispose();
  }
  function close() {
    closed = true;
    assembly = undefined;
    receipt = undefined;
    disposeTarget();
    return null;
  }
  function finish(operation_id) {
    if (!assembly || assembly.received !== assembly.byteLength || !live()) return close();
    const text = assembly.parts.join("");
    assembly = undefined;
    receipt = Object.freeze({version, kind:"result", binding, session, operation_id, result:"unknown"});
    let result = "unknown";
    try {
      const reply = target.commit({session, operation_id, text});
      if (reply?.operation_id === operation_id && resultValues.has(reply.result)) {
        result = reply.result;
      }
    } catch {
      // Once the editor is called, an exception cannot prove no write.
    }
    if (!live()) return close();
    receipt = Object.freeze({version, kind:"result", binding, session, operation_id, result});
    disposeTarget();
    return receipt;
  }
  function accept(frame) {
    if (!live() || !frame || frame.version !== version || frame.binding !== binding ||
        frame.session !== session ||
        typeof frame.kind !== "string" ||
        !Object.hasOwn(keys, frame.kind) ||
        Object.keys(frame).sort().join(",") !== keys[frame.kind]) return close();

    const {kind, operation_id} = frame;
    if (kind === "verify_return") {
      if (returnChecked || assembly || receipt) return close();
      returnChecked = true;
      const ready = target.verifyReturn() === true;
      if (!live()) return close();
      if (!ready) close();
      return Object.freeze({version, kind:"return_result", binding, session, result:ready ? "ready" : "refused"});
    }
    if (!validId(operation_id)) return close();
    if (receipt) {
      return kind === "query" && receipt.operation_id === operation_id ? receipt : null;
    }
    if (kind === "start") {
      if (assembly || !Number.isSafeInteger(frame.byte_length) || frame.byte_length < 1 ||
          frame.byte_length > maxTextBytes) return close();
      assembly = {operation_id, byteLength:frame.byte_length, received:0, parts:[]};
      return null;
    }
    if (kind === "query") return null;
    if (!assembly || assembly.operation_id !== operation_id) return close();
    if (kind === "finish") return finish(operation_id);

    if (frame.index !== assembly.parts.length || frame.index >= maxChunks ||
        typeof frame.text !== "string" || frame.text.length === 0 ||
        frame.text.length > maxChunkBytes || /[\uD800-\uDFFF]/u.test(frame.text)) return close();
    const size = encoder.encode(frame.text).length;
    if (size > maxChunkBytes || assembly.received + size > assembly.byteLength) return close();
    assembly.parts.push(frame.text);
    assembly.received += size;
    return null;
  }

  return Object.freeze({accept, close});
}
