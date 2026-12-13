import {expect,it} from "vitest";
import fixture from "../../tests/fixtures/contracts/auto_paste_v1.json";
import listEnterFixture from "../../tests/fixtures/contracts/list_enter_v1.json";
import {parseAutoPasteRequest,parseAutoPasteSnapshot,autoPasteMessage} from "./auto-paste";

it("accepts only correlated terminal editor results without native write or input facts", () => {
  const terminal = {
    ...fixture.default, enabled: true, session_id: "a".repeat(32), request_id: "paste-1",
    clip_id: "1", operation_id: "b".repeat(32), phase: "terminal",
  };
  for (const [editor_result, message] of [
    ["committed", "已回贴到原应用。"],
    ["refused", "此次回贴未写入原应用。"],
    ["unknown", "回贴结果不确定，请在原应用核对；不会自动重试。"],
  ]) {
    const value = parseAutoPasteSnapshot({...terminal, editor_result});
    expect(value).not.toBeNull();
    expect(autoPasteMessage(value!)).toBe(message);
  }
  for (const extra of [
    {editor_result: "invented"}, {editor_result: null},
    {editor_result: "committed", clipboard: "written"},
    {editor_result: "committed", input: "complete"},
    {editor_result: "committed", phase: "running"},
    {editor_result: "committed", operation_id: null},
  ]) {
    expect(parseAutoPasteSnapshot({...terminal, ...extra})).toBeNull();
  }
});
it("strictly shares V1 requests with the Rust parser",()=>{for(const c of fixture.requests)expect(parseAutoPasteRequest(c.value)!==null).toBe(c.valid);});
it("strictly parses host states and independent clipboard/input facts",()=>{for(const c of fixture.states)expect(parseAutoPasteSnapshot(c.value)!==null).toBe(c.valid);});
it("never claims that input delivery proves insertion",()=>{for(const c of fixture.states.filter(c=>c.valid)){const value=parseAutoPasteSnapshot(c.value)!;expect(autoPasteMessage(value)).not.toContain("粘贴成功");}});
it("keeps an unverified clipboard receipt distinct from confirmed change",()=>{
  const value=parseAutoPasteSnapshot({...fixture.default,enabled:true,session_id:"a".repeat(32),request_id:"paste-1",clip_id:"1",operation_id:"b".repeat(32),phase:"terminal",clipboard:"unknown",reason:"clipboard_check_unknown"});
  expect(value).not.toBeNull();expect(autoPasteMessage(value!)).toContain("状态不确定");expect(autoPasteMessage(value!)).not.toContain("已变化");
});
it("distinguishes a stopped return from zero accepted input events",()=>{
  const stopped=parseAutoPasteSnapshot({...fixture.default,enabled:true,session_id:"a".repeat(32),request_id:"paste-1",clip_id:"1",operation_id:"b".repeat(32),phase:"terminal",clipboard:"written",reason:"target_changed"})!;
  expect(autoPasteMessage(stopped)).toContain("恢复或目标核验未通过");
  const zero=parseAutoPasteSnapshot({...stopped,input:"zero",reason:null})!;
  expect(autoPasteMessage(zero)).toContain("系统未接收粘贴输入");
  expect(autoPasteMessage(zero)).not.toBe(autoPasteMessage(stopped));
});
it("reports existing stop reasons without claiming a specific native failure",()=>{
  for(const [reason,message] of [["cancelled","操作已取消"],["permission_unknown","无法确认目标权限或输入状态"],["timeout","按键释放等待或操作截止检查未通过"]]){
    const value=parseAutoPasteSnapshot({...fixture.default,enabled:true,session_id:"a".repeat(32),request_id:"paste-1",clip_id:"1",operation_id:"b".repeat(32),phase:"terminal",clipboard:"written",reason})!;
    expect(autoPasteMessage(value)).toContain(message);
    expect(autoPasteMessage(value)).not.toContain("粘贴成功");
  }
});
it("parses and explains list_enter_v1 contract requests, confirmed copies, and non-executed writes", () => {
  expect(parseAutoPasteRequest(listEnterFixture.payload.request)).toEqual(listEnterFixture.payload.request);
  for (const rejected of listEnterFixture.rejected) {
    expect(parseAutoPasteRequest(rejected)).toBeNull();
  }
  for (const [name, raw] of Object.entries(listEnterFixture.terminal)) {
    const parsed = parseAutoPasteSnapshot(raw);
    expect(parsed, name).not.toBeNull();
    expect(autoPasteMessage(parsed!)).not.toContain("粘贴成功");
  }
  expect(autoPasteMessage(parseAutoPasteSnapshot(listEnterFixture.terminal.copied)!)).toBe("已复制，可手动粘贴。");
  expect(autoPasteMessage(parseAutoPasteSnapshot(listEnterFixture.terminal.not_written)!)).toBe("未写入剪贴板，未发送粘贴指令。");
  const copied = listEnterFixture.terminal.copied;
  for (const bad of [
    { ...copied, phase: "running" },
    { ...copied, clipboard: "not_written" },
    { ...copied, input: "complete" },
    { ...copied, editor_result: "committed" },
  ]) {
    expect(parseAutoPasteSnapshot(bad)).toBeNull();
  }
});
it("accepts a distinct unresolved-editor flag only with terminal non-editor results", () => {
  const latest = {
    revision: "5", enabled: true, eligible: false, session_id: "a".repeat(32),
    request_id: "copy", clip_id: "1", operation_id: "b".repeat(32), phase: "terminal",
    clipboard: "written", input: "not_sent", reason: "copied", unresolved_editor: true,
  };
  expect(parseAutoPasteSnapshot(latest)).toEqual(latest);
  for (const invalid of [
    { ...latest, unresolved_editor: false },
    { ...latest, unresolved_editor: null },
    { ...latest, phase: "running", reason: null },
    { ...latest, editor_result: "unknown", clipboard: "not_written", reason: null },
  ]) expect(parseAutoPasteSnapshot(invalid)).toBeNull();
});

it("accepts cleaning_failed only before clipboard write or input", () => {
  const failure = {
    revision: "5", enabled: true, eligible: false, session_id: "a".repeat(32),
    request_id: "clean", clip_id: "1", operation_id: "b".repeat(32), phase: "terminal",
    clipboard: "not_written", input: "not_sent", reason: "cleaning_failed", unresolved_editor: true,
  };
  expect(parseAutoPasteSnapshot(failure)).toEqual(failure);
  for (const invalid of [
    { ...failure, clipboard: "written" },
    { ...failure, input: "unknown" },
    { ...failure, phase: "running" },
    { ...failure, editor_result: "refused" },
  ]) expect(parseAutoPasteSnapshot(invalid)).toBeNull();
});
