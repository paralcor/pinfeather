import {beforeEach,expect,it,vi} from "vitest";
import fixture from "../../tests/fixtures/contracts/auto_paste_v1.json";
import listEnterFixture from "../../tests/fixtures/contracts/list_enter_v1.json";
const mocks=vi.hoisted(()=>({invoke:vi.fn(),listen:vi.fn(async()=>()=>{})}));
vi.mock("@tauri-apps/api/core",()=>({invoke:mocks.invoke,isTauri:()=>true}));
vi.mock("@tauri-apps/api/event",()=>({listen:mocks.listen}));
import {nativePanelControl} from "./desktop";
beforeEach(() => { mocks.invoke.mockReset(); });
it("sends only a history ID in the active session and verifies the collection receipt", async () => {
  const session = "c".repeat(32);
  const panel = nativePanelControl.history(session);
  mocks.invoke.mockImplementation(async (_name, { request }) => ({
    session_id: session, request_id: request.request.request_id, name: "项目", material: "text",
  }));
  await expect(panel.appendToCurrent!("7")).resolves.toEqual({ name: "项目", material: "text" });
  expect(mocks.invoke).toHaveBeenCalledExactlyOnceWith("append_panel_collection_v1", {
    request: { session_id: session, request: { request_id: expect.any(String), clip_id: "7" } },
  });
  mocks.invoke.mockResolvedValue({ session_id: session, request_id: "stale", name: "项目", material: "text" });
  await expect(panel.appendToCurrent!("7")).rejects.toThrow();
  await expect(panel.appendToCurrent!("bad")).rejects.toThrow();
  expect(mocks.invoke).toHaveBeenCalledTimes(2);
});
it("uses the real V1 command with only session/request/clip IDs",async()=>{
  const terminal=fixture.states.find(c=>c.valid&&c.value.phase==="terminal")!.value;
  mocks.invoke.mockResolvedValue({...terminal,request_id:"r"});const session="a".repeat(32);
  await nativePanelControl.history(session).autoPaste!.request("r","1");
  expect(mocks.invoke.mock.calls).toEqual([["request_auto_paste_v1",{request:{session_id:session,request_id:"r",clip_id:"1"}}]]);
});
it("rejects a stale session or a reply for another admitted request",async()=>{
  const terminal=fixture.states.find(c=>c.valid&&c.value.phase==="terminal")!.value;
  const auto=nativePanelControl.history("a".repeat(32)).autoPaste!;
  for(const change of [{session_id:"c".repeat(32)},{request_id:"other"},{clip_id:"2"}]){
    mocks.invoke.mockResolvedValue({...terminal,request_id:"r",...change});await expect(auto.request("r","1")).rejects.toThrow();
  }
});
it("rejects unknown or malformed host state and handles old-host capability absence",async()=>{
  const auto=nativePanelControl.history("a".repeat(32)).autoPaste!;
  mocks.invoke.mockRejectedValue(new Error("unknown command"));await expect(auto.snapshot()).rejects.toThrow();
  mocks.invoke.mockResolvedValue({...fixture.default,eligible:true});await expect(auto.snapshot()).rejects.toThrow();
});
it("uses request_list_enter_v1 with three IDs, accepts copied reply, and rejects mismatched replies", async () => {
  const session = "a".repeat(32);
  const auto = nativePanelControl.history(session).autoPaste!;
  mocks.invoke.mockResolvedValue({ ...listEnterFixture.terminal.copied, request_id: "enter-42" });
  const reply = await auto.requestListEnter!("enter-42", "1");
  expect(reply.reason).toBe("copied");
  expect(mocks.invoke.mock.calls).toEqual([["request_list_enter_v1", { request: { session_id: session, request_id: "enter-42", clip_id: "1" } }]]);
  for (const mismatch of [{ session_id: "c".repeat(32) }, { request_id: "other" }, { clip_id: "2" }]) {
    mocks.invoke.mockResolvedValue({ ...listEnterFixture.terminal.copied, request_id: "enter-42", ...mismatch });
    await expect(auto.requestListEnter!("enter-42", "1")).rejects.toThrow();
  }
});
it("preserves the latest desktop facts and unresolved editor marker in the main receipt", async () => {
  const reply = { ...listEnterFixture.terminal.copied, input: "partial", reason: "input_result_unknown", unresolved_editor: true };
  mocks.invoke.mockResolvedValue(reply);
  await expect(nativePanelControl.autoPasteState!()).resolves.toEqual(reply);
  expect(mocks.invoke).toHaveBeenCalledExactlyOnceWith("get_auto_paste_state_v1");
});

it("accepts a missing destination only with a null material receipt", async () => {
  const session = "f".repeat(32);
  const panel = nativePanelControl.history(session);
  for (const [name, material] of [[null, "png"], ["目标", null], ["目标", "image"], [null, null]]) {
    mocks.invoke.mockImplementationOnce(async (_name, { request }) => ({
      session_id: session, request_id: request.request.request_id, name, material,
    }));
    if (name === null && material === null) await expect(panel.appendToCurrent!("13")).resolves.toBeNull();
    else await expect(panel.appendToCurrent!("13")).rejects.toThrow();
  }
});
