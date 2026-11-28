import assert from "node:assert/strict";
import {test} from "node:test";
import {createEditorReceiver} from "./editor-transport.mjs";

const binding = "1".repeat(32);
const session = "2".repeat(32);
const operation_id = "3".repeat(32);
const frame = (kind, extra = {}) => ({version:1, kind, binding, session, operation_id, ...extra});
const result = (value) => frame("result", {result:value});

function fixture(commit = () => ({operation_id, result:"committed"}), canReturn = true) {
  const effects = [];
  let live = true;
  const receiver = createEditorReceiver({
    binding, session, connected: () => live,
    target: {
      verifyReturn() { effects.push("verified return"); return canReturn; },
      commit(request) { effects.push(request); return commit(request); },
      dispose() { effects.push("disposed"); },
    },
  });
  return {receiver, effects, disconnect() { live = false; }};
}

test("collects the full Unicode body before an explicit finish and remembers its receipt", () => {
  const {receiver, effects} = fixture();
  assert.equal(receiver.accept(frame("start", {byte_length:8})), null);
  assert.equal(receiver.accept(frame("chunk", {index:0, text:"中\n"})), null);
  assert.equal(receiver.accept(frame("chunk", {index:1, text:"🪶"})), null);
  assert.deepEqual(effects, []);
  assert.deepEqual(receiver.accept(frame("finish")), result("committed"));
  assert.deepEqual(receiver.accept(frame("query")), result("committed"));
  assert.equal(receiver.accept(frame("finish")), null);
  assert.deepEqual(effects.filter(value => value !== "disposed"),
    [{session, operation_id, text:"中\n🪶"}]);
});

test("return verification reports the original target without calling commit", () => {
  for (const canReturn of [true, false]) {
    const {receiver, effects} = fixture(undefined, canReturn);
    const request = {version:1,kind:"verify_return",binding,session};
    assert.deepEqual(receiver.accept(request), {...request,kind:"return_result",result:canReturn ? "ready" : "refused"});
    assert.deepEqual(effects, canReturn ? ["verified return"] : ["verified return", "disposed"]);
    assert.equal(receiver.accept(request), null);
    assert.equal(receiver.accept(frame("start", {byte_length:3})), null);
    assert.equal(receiver.accept(frame("chunk", {index:0, text:"abc"})), null);
    assert.equal(receiver.accept(frame("finish")), null);
    assert.deepEqual(effects, ["verified return", "disposed"]);
  }
});

test("return verification with an extra field or during assembly closes without reading the editor", () => {
  const request = {version:1,kind:"verify_return",binding,session};
  for (const afterStart of [true, false]) {
    const {receiver, effects} = fixture();
    if (afterStart) receiver.accept(frame("start", {byte_length:3}));
    assert.equal(receiver.accept(afterStart ? request : {...request, text:"abc"}), null);
    assert.deepEqual(effects, ["disposed"]);
  }
});

test("wrong binding, operation, ordering, or declared size prevent all writes", () => {
  for (const invalid of [
    frame("chunk", {index:0,text:"abc", binding:"4".repeat(32)}),
    frame("chunk", {index:0,text:"abc", operation_id:"4".repeat(32)}),
    frame("chunk", {index:1,text:"abc"}),
    frame("chunk", {index:0,text:"abcd"}),
    frame("chunk", {index:0,text:"a", source:"unexpected"}),
    frame("finish"),
  ]) {
    const {receiver, effects} = fixture();
    receiver.accept(frame("start", {byte_length:3}));
    receiver.accept(invalid);
    receiver.accept(frame("chunk", {index:0,text:"abc"}));
    receiver.accept(frame("finish"));
    assert.deepEqual(effects, ["disposed"]);
  }
});

test("disconnect and cancellation discard an incomplete request", () => {
  for (const explicit of [false, true]) {
    const {receiver, effects, disconnect} = fixture();
    receiver.accept(frame("start", {byte_length:3}));
    receiver.accept(frame("chunk", {index:0,text:"abc"}));
    if (explicit) receiver.close();
    else disconnect();
    assert.equal(receiver.accept(frame("finish")), null);
    assert.deepEqual(effects, ["disposed"]);
  }
});

test("a missing or uncorrelated target result is unknown and a query never submits again", () => {
  for (const returned of [null, {operation_id:"4".repeat(32), result:"committed"}]) {
    const {receiver, effects} = fixture(() => returned);
    receiver.accept(frame("start", {byte_length:3}));
    receiver.accept(frame("chunk", {index:0,text:"abc"}));
    assert.deepEqual(receiver.accept(frame("finish")), result("unknown"));
    assert.deepEqual(receiver.accept(frame("query")), result("unknown"));
    assert.equal(effects.filter(value => value !== "disposed").length, 1);
  }
});

test("a reentrant request cannot open another assembly during the editor commit", () => {
  let calls = 0;
  const next = {operation_id:"4".repeat(32)};
  const {receiver} = fixture(() => {
    calls += 1;
    if (calls === 1) {
      receiver.accept(frame("start", {...next, byte_length:3}));
      receiver.accept(frame("chunk", {...next, index:0, text:"abc"}));
      receiver.accept(frame("finish", next));
    }
    return {operation_id, result:"committed"};
  });
  receiver.accept(frame("start", {byte_length:3}));
  receiver.accept(frame("chunk", {index:0, text:"abc"}));
  assert.deepEqual(receiver.accept(frame("finish")), result("committed"));
  assert.equal(calls, 1);
});
