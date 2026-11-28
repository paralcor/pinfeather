// @vitest-environment jsdom
import { cleanup, render, screen, fireEvent,act } from "@testing-library/react";
import { afterEach, expect, it,vi } from "vitest";
import App from "./App";
import type { DesktopBridge } from "./lib/desktop";
import { parseStatusResult, type StatusResult } from "./lib/ipc";
import type { AutoPasteSnapshot } from "./lib/auto-paste";
afterEach(cleanup);
const status:StatusResult={revision:"1",state:"paused",services:{listener:"ready",worker:"not_started",storage:"ready",hotkey:"ready",target_observer:"not_started"},capture:{user_enabled:false,admission_open:false,policy_epoch:1},counters:{observed:"1",captured:"1",persisted:"1",ignored:"0",superseded:"0",failed:"0",overloaded:"0",cancelled:"0"},queue:{items:0,bytes:0},history:{items:1,payload_bytes:100,favorites:0,revision:"1"},data_dir:"D:\\Synthetic",versions:{app:"0.1.0",schema:2,worker_protocol:1},last_paste:null};
const state:AutoPasteSnapshot={revision:"1",enabled:true,eligible:true,session_id:"a".repeat(32),request_id:null,clip_id:null,operation_id:null,phase:"bound",clipboard:"not_written",input:"not_sent",reason:null};
function fixture(capability=true, editorResult?: AutoPasteSnapshot["editor_result"]){
  const paste=vi.fn(async (): Promise<AutoPasteSnapshot> => ({
    ...state, revision:"2", eligible:false, request_id:"r", clip_id:"1",
    operation_id:"b".repeat(32), phase:"terminal",
    ...(editorResult
      ? {editor_result:editorResult, clipboard:"not_written", input:"not_sent"}
      : {clipboard:"written", input:"complete"}),
  }));
  const copy=vi.fn(async(request_id:string,clip_id:string)=>({request_id,clip_id,outcome:"copied" as const,reason:null}));
  const bridge:DesktopBridge={available:true,status:async()=>status,list:async request_id=>({request_id,normalized_query:"",summaries:[{favorited:false,id:"1",captured_at_ms:1,kind:"text",preview:"synthetic preview",format_names:["CF_UNICODETEXT"],omitted_format_count:0,payload_bytes:100,source_process:null,source_confidence:"unknown"}],next_cursor:null}),getText:async(request_id,clip_id)=>({request_id,clip_id,text:"partial body",next_offset:12}),copyText:copy,setEnabled:async()=>status,subscribe:async()=>()=>{},...(capability?{autoPaste:{snapshot:async()=>state,request:paste,subscribe:async()=>()=>{}}}:{})};
  const hide = vi.fn();
  render(<App bridge={bridge} panel={{hide}}/>);return{paste,copy,hide};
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
it("Enter in results still copies and never becomes paste",async()=>{
  const f=fixture();await browse();const list=screen.getByRole("list",{name:"历史条目"});
  fireEvent.keyDown(list,{key:"Enter",code:"Enter"});fireEvent.keyUp(list,{key:"Enter",code:"Enter"});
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
