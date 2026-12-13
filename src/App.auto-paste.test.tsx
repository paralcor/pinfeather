// @vitest-environment jsdom
import { cleanup, render, screen, fireEvent,act } from "@testing-library/react";
import { afterEach, expect, it,vi } from "vitest";
import App from "./App";
import { nativePanelControl, type DesktopBridge } from "./lib/desktop";
import { parseStatusResult, type StatusResult } from "./lib/ipc";
import type { AutoPasteSnapshot } from "./lib/auto-paste";
afterEach(cleanup);
const status:StatusResult={revision:"1",state:"paused",services:{listener:"ready",worker:"not_started",storage:"ready",hotkey:"ready",target_observer:"not_started"},capture:{user_enabled:false,admission_open:false,policy_epoch:1},counters:{observed:"1",captured:"1",persisted:"1",ignored:"0",superseded:"0",failed:"0",overloaded:"0",cancelled:"0"},queue:{items:0,bytes:0},history:{items:1,payload_bytes:100,favorites:0,revision:"1"},data_dir:"D:\\Synthetic",versions:{app:"0.1.0",schema:6,worker_protocol:1},last_paste:null};
const state:AutoPasteSnapshot={revision:"1",enabled:true,eligible:true,session_id:"a".repeat(32),request_id:null,clip_id:null,operation_id:null,phase:"bound",clipboard:"not_written",input:"not_sent",reason:null};
it("shows both the latest partial desktop send and the earlier unresolved editor warning", async () => {
  const reply = {
    ...state, revision: "5", eligible: false, request_id: "partial", clip_id: "1",
    operation_id: "b".repeat(32), phase: "terminal", clipboard: "written",
    input: "partial", reason: "input_result_unknown", unresolved_editor: true,
  } as const;
  const bridge: DesktopBridge = {
    available: true, status: async () => status, setEnabled: async () => status,
    list: async request_id => ({ request_id, normalized_query: "", summaries: [], next_cursor: null }),
    subscribe: async () => () => {}, getText: vi.fn(),
  };
  render(<App bridge={bridge} panelControl={{ ...nativePanelControl, available: false, autoPasteState: async () => reply }} />);
  fireEvent.click(await screen.findByRole("button", { name: "查看最近回贴状态" }));
  await screen.findByText(/输入结果不确定.*请检查按键状态/);
  expect(screen.getByRole("alert").textContent).toContain("此前的配套编辑器回贴结果仍不确定");
});
function fixture(
  capability: boolean | "legacy" = true,
  editorResult?: AutoPasteSnapshot["editor_result"],
  options?: {
    enabled?: boolean;
    eligible?: boolean;
    listEnterError?: Error;
    listEnterReply?: Partial<AutoPasteSnapshot>;
    snapshotPromise?: Promise<AutoPasteSnapshot>;
  },
){
  const enabled = options?.enabled ?? true;
  const eligible = options?.eligible ?? enabled;
  const initialState: AutoPasteSnapshot = { ...state, enabled, eligible };
  const paste=vi.fn(async (request_id: string): Promise<AutoPasteSnapshot> => ({
    ...initialState, revision:"2", eligible:false, request_id, clip_id:"1",
    operation_id:"b".repeat(32), phase:"terminal",
    ...(editorResult
      ? {editor_result:editorResult, clipboard:"not_written", input:"not_sent"}
      : {clipboard:"written", input:"complete"}),
  }));
  const listEnter = vi.fn(async (request_id: string): Promise<AutoPasteSnapshot> => {
    if (options?.listEnterError) throw options.listEnterError;
    return {
      ...initialState, revision: "2", eligible: false, request_id, clip_id: "1",
      operation_id: "b".repeat(32), phase: "terminal",
      ...(options?.listEnterReply
        ? options.listEnterReply
        : editorResult
          ? { editor_result: editorResult, clipboard: "not_written", input: "not_sent" }
          : eligible
            ? { clipboard: "written", input: "complete" }
            : { clipboard: "written", input: "not_sent", reason: "copied" }),
    };
  });
  const copy=vi.fn(async(request_id:string,clip_id:string)=>({request_id,clip_id,outcome:"copied" as const,reason:null}));
  const autoPaste = capability === false
    ? undefined
    : capability === "legacy"
      ? { snapshot: async () => initialState, request: paste, subscribe: async () => () => {} }
      : { snapshot: async () => options?.snapshotPromise ?? initialState, request: paste, requestListEnter: listEnter, subscribe: async () => () => {} };
  const bridge:DesktopBridge={available:true,status:async()=>status,list:async request_id=>({request_id,normalized_query:"",summaries:[{favorited:false,id:"1",captured_at_ms:1,kind:"text",preview:"synthetic preview",format_names:["CF_UNICODETEXT"],omitted_format_count:0,payload_bytes:100,source_process:null,source_confidence:"unknown"}],next_cursor:null}),getText:async(request_id,clip_id)=>({request_id,clip_id,text:"partial body",next_offset:12}),copyText:copy,setEnabled:async()=>status,subscribe:async()=>()=>{},...(autoPaste?{autoPaste}:{})};
  const hide = vi.fn();
  render(<App bridge={bridge} panel={{hide}}/>);return{paste,listEnter,copy,hide};
}
function pointer(target:HTMLElement){fireEvent.pointerDown(target,{button:0,pointerId:1,isPrimary:true});fireEvent.pointerUp(target,{button:0,pointerId:1,isPrimary:true});fireEvent.click(target,{detail:1});}
async function browse(){await screen.findByText("synthetic preview");fireEvent.click(screen.getByRole("button",{name:"浏览结果"}));await screen.findByText("partial body");}
it("uses a status fixture accepted by the desktop IPC parser", () => {
  expect(parseStatusResult(status)).toMatchObject({ ok: true });
});
it("offers an independent disabled paste action when the host has no capability", async () => {
  fixture(false);await screen.findByText("synthetic preview");
  expect((screen.getByRole("button", {name:"回贴原应用"}) as HTMLButtonElement).disabled).toBe(true);
});
it("preview does not write; independent paste sends IDs once despite partial preview",async()=>{
  const f=fixture();await browse();expect(f.paste).toHaveBeenCalledTimes(0);expect(f.copy).toHaveBeenCalledTimes(0);
  const button=screen.getByRole("button",{name:"回贴原应用"});pointer(button);pointer(button);
  expect(f.paste).toHaveBeenCalledTimes(1);expect(f.paste.mock.calls[0]).toEqual([expect.any(String),"1"]);
  await screen.findByText("已发送粘贴指令，请在目标应用确认。");expect(f.copy).toHaveBeenCalledTimes(0);
});
it.each([
  ["committed", "已回贴到原应用。"],
  ["refused", "此次回贴未写入原应用。"],
  ["unknown", "回贴结果不确定，请在原应用核对；不会自动重试。"],
] as const)("reports the editor's %s reply after an explicit click", async (result, message) => {
  const f=fixture(true,result);
  await browse();
  pointer(screen.getByRole("button",{name:"回贴原应用"}));
  await screen.findByText(message);
  expect(f.paste).toHaveBeenCalledTimes(1);
  expect(f.copy).not.toHaveBeenCalled();
});
it("Enter in browse list triggers requestListEnter once on an eligible target without calling copyText or panel.hide", async () => {
  const f = fixture(); await browse(); const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("已发送粘贴指令，请在目标应用确认。");
  expect(f.listEnter).toHaveBeenCalledTimes(1);
  expect(f.listEnter.mock.calls[0]).toEqual([expect.stringMatching(/^enter-/), "1"]);
  expect(f.paste).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
  expect(f.hide).not.toHaveBeenCalled();
});
it("Enter in browse list on an ineligible target degrades atomically via requestListEnter without calling copyText or panel.hide", async () => {
  const f = fixture(true, undefined, { eligible: false }); await browse();
  expect((screen.getByRole("button", { name: "回贴原应用" }) as HTMLButtonElement).disabled).toBe(true);
  const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("已复制，可手动粘贴。");
  expect(f.listEnter).toHaveBeenCalledTimes(1);
  expect(f.copy).not.toHaveBeenCalled();
  expect(f.hide).not.toHaveBeenCalled();
});
it("Enter in browse list on a paired editor target handles editor_result committed", async () => {
  const f = fixture(true, "committed"); await browse(); const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("已回贴到原应用。");
  expect(f.listEnter).toHaveBeenCalledTimes(1);
  expect(f.copy).not.toHaveBeenCalled();
});
it("rejected requestListEnter shows uncertainty notice and never retries or falls back to copyText", async () => {
  const f = fixture(true, undefined, { listEnterError: new Error("ipc failed") }); await browse();
  const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("回贴或复制结果不确定，请先核对剪贴板或原应用；不会自动重试。");
  expect(f.listEnter).toHaveBeenCalledTimes(1);
  expect(f.copy).not.toHaveBeenCalled();
});
it("describes cleaning failure as an observed pre-write result and does not retry", async () => {
  const f = fixture(true, undefined, {
    listEnterReply: { clipboard: "not_written", input: "not_sent", reason: "cleaning_failed" },
  });
  await browse();
  const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" });
  fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText(/自动清洗失败.*未写入剪贴板.*未发送粘贴指令.*复制原文/);
  expect(f.listEnter).toHaveBeenCalledTimes(1);
  expect(f.copy).not.toHaveBeenCalled();
  expect(f.paste).not.toHaveBeenCalled();
});
it("composition-ending Enter on browse list cannot authorize requestListEnter", async () => {
  const f = fixture(); await browse(); const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Process", code: "Enter", keyCode: 229, isComposing: true });
  fireEvent.compositionEnd(list);
  fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await act(async () => {});
  expect(f.listEnter).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
});
it("explicit copy button still calls copyText only", async () => {
  const f = fixture(); await browse();
  pointer(screen.getByRole("button", { name: "复制纯文本" }));
  await screen.findByText("已复制，可手动粘贴。");
  expect(f.copy).toHaveBeenCalledTimes(1);
  expect(f.listEnter).not.toHaveBeenCalled();
  expect(f.paste).not.toHaveBeenCalled();
});
it("does not trigger Enter paste before autoState loads and still allows explicit copy when snapshot fails", async () => {
  let resolveSnapshot!: (value: AutoPasteSnapshot) => void;
  const pending = new Promise<AutoPasteSnapshot>(resolve => { resolveSnapshot = resolve; });
  const f = fixture(true, undefined, { snapshotPromise: pending });
  await browse();
  expect(screen.getByText("正在确认回贴状态… Esc 收起。")).toBeTruthy();
  expect(screen.queryByText(/Enter 复制当前条目并收起/)).toBeNull();
  const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await act(async () => {});
  expect(f.listEnter).not.toHaveBeenCalled();
  expect(f.copy).not.toHaveBeenCalled();
  resolveSnapshot(state);
  await screen.findByText(/Enter 回贴当前条目/);
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("已发送粘贴指令，请在目标应用确认。");
  expect(f.listEnter).toHaveBeenCalledTimes(1);

  cleanup();
  const failed = fixture(true, undefined, { snapshotPromise: Promise.reject(new Error("unavailable")) });
  await browse();
  await screen.findByText("回贴状态暂不可用，可使用「复制纯文本」手动复制。Esc 收起。");
  const list2 = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list2, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list2, { key: "Enter", code: "Enter" });
  await act(async () => {});
  expect(failed.listEnter).not.toHaveBeenCalled();
  pointer(screen.getByRole("button", { name: "复制纯文本" }));
  await screen.findByText("已复制，可手动粘贴。");
  expect(failed.copy).toHaveBeenCalledTimes(1);
});
it("Enter in browse list copies directly when host auto-paste is disabled", async () => {
  const f = fixture(true, undefined, { enabled: false, eligible: false });
  await browse();
  const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("已复制，可手动粘贴。");
  expect(f.copy).toHaveBeenCalledTimes(1);
  expect(f.hide).toHaveBeenCalledExactlyOnceWith(true);
  expect(f.listEnter).not.toHaveBeenCalled();
});
it("legacy bridge without requestListEnter falls back to copyText and panel.hide", async () => {
  const f = fixture("legacy"); await browse(); const list = screen.getByRole("list", { name: "历史条目" });
  fireEvent.keyDown(list, { key: "Enter", code: "Enter" }); fireEvent.keyUp(list, { key: "Enter", code: "Enter" });
  await screen.findByText("已复制，可手动粘贴。");
  expect(f.copy).toHaveBeenCalledTimes(1);
  expect(f.hide).toHaveBeenCalledExactlyOnceWith(true);
  expect(f.paste).not.toHaveBeenCalled();
});
it("composition-ending click and key release cannot authorize paste",async()=>{
  const f=fixture();await browse();const button=screen.getByRole("button",{name:"回贴原应用"});
  fireEvent.pointerDown(button,{button:0,pointerId:1});fireEvent.compositionEnd(button);
  fireEvent.pointerUp(button,{button:0,pointerId:1});fireEvent.click(button,{detail:1});
  fireEvent.keyDown(button,{key:"Process",code:"Enter",keyCode:229,isComposing:true});fireEvent.compositionEnd(button);
  fireEvent.keyUp(button,{key:"Enter",code:"Enter"});expect(f.paste).toHaveBeenCalledTimes(0);
  await act(async()=>{});
});
