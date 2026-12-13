import { parseManualPanelSessionRequest, parseCopyClipTextRequest } from "./ipc";
export interface AutoPasteSnapshot {
  revision:string; enabled:boolean; eligible:boolean; session_id:string|null;
  request_id:string|null; clip_id:string|null; operation_id:string|null;
  phase:"idle"|"bound"|"running"|"terminal";
  clipboard:"not_written"|"written"|"changed"|"unknown";
  input:"not_sent"|"zero"|"complete"|"partial"|"unknown"; reason:string|null;
  editor_result?:"committed"|"refused"|"unknown";
  unresolved_editor?: true;
}
export interface AutoPasteControl {
  snapshot():Promise<AutoPasteSnapshot>;
  request(requestId:string,clipId:string):Promise<AutoPasteSnapshot>;
  requestListEnter?(requestId:string,clipId:string):Promise<AutoPasteSnapshot>;
  subscribe(callback:(value:AutoPasteSnapshot)=>void):Promise<()=>void>;
}
export function parseAutoPasteRequest(value:unknown):{session_id:string;request_id:string;clip_id:string}|null {
  if(typeof value!=="object"||value===null||Array.isArray(value))return null;
  const v=value as Record<string,unknown>;
  if(Object.keys(v).sort().join(",")!=="clip_id,request_id,session_id")return null;
  const session=parseManualPanelSessionRequest({session_id:v.session_id});
  const copy=parseCopyClipTextRequest({request_id:v.request_id,clip_id:v.clip_id});
  return session.ok&&copy.ok?{session_id:session.value.session_id,...copy.value}:null;
}
export function parseAutoPasteSnapshot(value:unknown):AutoPasteSnapshot|null {
  if(typeof value!=="object"||value===null||Array.isArray(value))return null;
  const v=value as Record<string,unknown>;
  const keys = Object.keys(v).sort().join(",");
  const legacyKeys = "clip_id,clipboard,eligible,enabled,input,operation_id,phase,reason,request_id,revision,session_id";
  const editorKeys = "clip_id,clipboard,editor_result,eligible,enabled,input,operation_id,phase,reason,request_id,revision,session_id";
  const unresolvedKeys = legacyKeys + ",unresolved_editor";
  if(keys !== legacyKeys && keys !== editorKeys && keys !== unresolvedKeys)return null;
  if(typeof v.revision!=="string"||!/^(0|[1-9][0-9]*)$/.test(v.revision)||BigInt(v.revision)>18446744073709551615n)return null;
  if(typeof v.enabled!=="boolean"||typeof v.eligible!=="boolean"||v.eligible&&!v.enabled)return null;
  if(!["idle","bound","running","terminal"].includes(v.phase as string)||!["not_written","written","changed","unknown"].includes(v.clipboard as string)||!["not_sent","zero","complete","partial","unknown"].includes(v.input as string))return null;
  if(v.reason!==null&&!["copied","cleaning_failed","permission_unknown","input_state_unknown","input_result_unknown","cancelled","clipboard_changed","clipboard_check_unknown","busy","target_changed","timeout","write_result_unknown","write_not_executed"].includes(v.reason as string))return null;
  if(v.reason==="copied"&&(v.phase!=="terminal"||v.clipboard!=="written"||v.input!=="not_sent"))return null;
  if(v.reason==="cleaning_failed"&&(v.phase!=="terminal"||v.clipboard!=="not_written"||v.input!=="not_sent"))return null;
  for(const name of ["session_id","operation_id"]){if(v[name]!==null&&(typeof v[name]!=="string"||!/^[a-fA-F0-9]{32}$/.test(v[name])))return null;}
  if(v.request_id!==null||v.clip_id!==null){if(!parseCopyClipTextRequest({request_id:v.request_id,clip_id:v.clip_id}).ok)return null;}
  const active=v.phase==="running"||v.phase==="terminal";
  if(v.phase==="idle"?v.session_id!==null:v.session_id===null)return null;
  if(active&&(v.session_id===null||v.operation_id===null||v.request_id===null||v.clip_id===null||v.eligible))return null;
  if(!active&&(v.operation_id!==null||v.request_id!==null||v.clip_id!==null||v.input!=="not_sent"||v.clipboard!=="not_written"))return null;
  if(v.eligible&&(v.phase!=="bound"||v.session_id===null))return null;
  if(["zero","complete","partial"].includes(v.input as string)&&v.clipboard!=="written")return null;
  if(keys === editorKeys && (v.phase !== "terminal" || v.input !== "not_sent" ||
    v.clipboard !== "not_written" || v.reason !== null ||
    !["committed", "refused", "unknown"].includes(v.editor_result as string)))return null;
  if(keys === unresolvedKeys && (v.phase !== "terminal" || v.unresolved_editor !== true))return null;
  return v as unknown as AutoPasteSnapshot;
}
export function autoPasteMessage(value:AutoPasteSnapshot):string {
  switch (value.editor_result) {
    case "committed": return "已回贴到原应用。";
    case "refused": return "此次回贴未写入原应用。";
    case "unknown": return "回贴结果不确定，请在原应用核对；不会自动重试。";
  }
  if(value.input==="complete")return "已发送粘贴指令，请在目标应用确认。";
  if(value.input==="partial"||value.input==="unknown"||value.reason==="input_state_unknown")return "输入结果不确定，自动回贴已关闭；请检查按键状态，不会自动重试。";
  if(value.clipboard==="changed")return "剪贴板已变化，已取消回贴。";
  if(value.clipboard==="unknown")return "剪贴板状态不确定，未继续自动回贴。";
  if(value.phase==="terminal"&&value.clipboard==="written"){
    if(value.input==="zero")return "已复制；系统未接收粘贴输入，请先核对剪贴板。";
    if(value.reason==="copied")return "已复制，可手动粘贴。";
    let detail:string;
    switch(value.reason){
      case "target_changed":detail="原应用恢复或目标核验未通过";break;
      case "permission_unknown":detail="无法确认目标权限或输入状态";break;
      case "timeout":detail="按键释放等待或操作截止检查未通过";break;
      case "cancelled":detail="操作已取消";break;
      default:return "已复制，未发送粘贴指令；请先核对剪贴板。";
    }
    return `已复制，未发送粘贴指令；${detail}，请先核对剪贴板。`;
  }
  if(value.phase==="terminal"&&value.reason==="write_not_executed")return "未写入剪贴板，未发送粘贴指令。";
  if(value.phase==="terminal"&&value.reason==="cleaning_failed")return "自动清洗失败，未写入剪贴板，未发送粘贴指令。请检查自动清洗规则，或选择「复制原文」。";
  if(value.phase==="terminal")return "回贴已取消，未发送粘贴指令。";
  return value.eligible?"按 Enter 或点击「回贴原应用」回贴当前条目。":"当前目标不支持自动回贴；按 Enter 将仅复制当前条目。";
}
