import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import ManualPanel from "./ManualPanel";
import { createSessionCheckAdapters, type SessionCheckSnapshot } from "./lib/session-check";

import { createFocusEvidenceBoundary, type FocusEvidenceView } from "./lib/focus-evidence";
const outcomeExplanation: Record<string, string> = {
  capture_failed: "未能确认原目标，已停止本轮。请回到聊天，不要重复按快捷键。",
  hotkey_failed: "快捷键注册或运行失败，本轮已停止。请回到聊天，不要重试。",
  gui_failed: "快捷面板操作未完成，本轮已停止。请回到聊天，不要重试。",
  timeout: "本轮等待或操作已到期，不能继续使用本轮快捷键。请回到聊天。",
  refused: "原目标验证未通过，本轮已停止。请回到聊天，不要重试。",
  cancelled: "本轮已取消或不再满足继续条件。请回到聊天，不要重试。",
  protocol_error: "无法确认本轮准备或通信状态，已停止本轮。请回到聊天。",
  cleanup_failed: "本轮资源回收未确认，请保留窗口并回到聊天。",
  observed_no_send: "已返回原目标并完成只读观察，没有发送粘贴输入。",
};
export default function SessionCheck({ panel, focus = false }: { panel: boolean; focus?: boolean }) {
  const [evidence, setEvidence] = useState<FocusEvidenceView | null>(null);
  const adapters = useMemo(() => {
    const boundary = createFocusEvidenceBoundary();
    function accept(raw: unknown) { if (!focus) return raw; const next = boundary(raw); setEvidence(next); return next.native_return; }
    return createSessionCheckAdapters({ invoke: async request => accept(await invoke(focus ? "focus_evidence_v1" : "session_check_v1", { request })), listen: callback => listen(focus ? "focus_evidence_changed" : "session_check_changed", event => { try { callback(accept(event.payload)); } catch { callback(null); } }) });
  }, [focus]);
  const [state, setState] = useState<SessionCheckSnapshot | null>(null);
  const [error, setError] = useState(false);
  useEffect(() => {
    let active = true; let off: (() => void) | undefined;
    void (async () => {
      try {
        const unsubscribe = await adapters.subscribe(next => { if (active) setState(next); }, () => { if (active) setError(true); });
        if (!active) { unsubscribe(); return; } off = unsubscribe;
        const next = await adapters.snapshot(); if (active) setState(next);
      } catch { if (active) setError(true); }
    })();
    return () => { active = false; off?.(); };
  }, [adapters]);
  async function act(action: () => Promise<unknown>) { try { await action(); } catch { setError(true); } }
  if (error) return <main><h1>只读会话验收</h1><p role="alert">无法确认本轮状态。请回到聊天；不要重复操作。</p></main>;
  if (!state) return <p role="status">正在核对只读会话能力…</p>;
  if (panel) return <><ManualPanel control={adapters.panel} readOnly={{ settings: adapters.settings, residency: adapters.residency }} sessionCheck={async session => { await adapters.returnAndCheck(session); }} />{focus && evidence && <FocusSummary evidence={evidence} />}</>;
  return <main><h1>只读会话验收</h1>
    <p>合成只读展示：不复制，不回贴。请先在 Edge 打开聊天提供的合成页，确认目标 A 已准备好，再在聊天确认本轮准备就绪并启用快捷键。</p>
    {focus && <p>准备窗口最长30分钟；点击“启用本轮快捷键”后，才开始最多270秒的操作计时。准备确认不会消耗这270秒，也不会自动续期。</p>}
    <p>启用后回到合成 A，手动按 Ctrl+Alt+V。面板中的独立操作只返回原目标并观察，不发送粘贴输入。</p>
    <p role="status">本轮状态：{state.phase}；结果：{state.outcome ?? "尚未结束"}；资源：{state.resources_closed ? "已回收" : "尚未确认回收"}</p>
    {state.outcome && <p>{outcomeExplanation[state.outcome]}</p>}
    {focus && evidence && <FocusSummary evidence={evidence} />}
    <div className="toolbar">
      <button disabled={state.phase !== "waiting_ready"} onClick={event => { if (event.nativeEvent.isTrusted) void act(() => adapters.arm()); }}>启用本轮快捷键</button>
      <button disabled={state.resources_closed || state.phase === "retained_blocked"} onClick={event => { if (event.nativeEvent.isTrusted) void act(() => adapters.cancel()); }}>取消本轮</button>
      <button onClick={event => { if (event.nativeEvent.isTrusted) void act(() => adapters.exit()); }}>退出验收入口</button>
    </div>
    <p>退出未确认或资源回收失败时，保留窗口并回到聊天，不要重开本轮。</p>
  </main>;
}

function FocusSummary({ evidence }: { evidence: FocusEvidenceView }) { return (<section aria-label="焦点缓存证据">
      <p>原生返回：{evidence.native_return.outcome ?? "not_attempted"}；证据采集：{evidence.focus_evidence.result}。</p>
      <p>本地回收：{evidence.cleanup.terminal}；订阅注销：{evidence.cleanup.subscription_cleanup}。</p>
      <p>缓存比较：相等 {String(evidence.focus_evidence.equal)}，不同 {String(evidence.focus_evidence.different)}，不同后再次相等 {String(evidence.focus_evidence.equal_after_different)}。</p>
      <p>coverage=not_proven；通道 unpaired。缓存相等不证明连续性或同一逻辑控件，也不允许回贴。全局订阅会缓存所有焦点 sender 的 ProcessId、RuntimeId、ControlType；PID 过滤发生在缓存之后，监视器可能影响环境。</p>
    </section>); }
