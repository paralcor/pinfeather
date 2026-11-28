import { useEffect, useMemo, useRef, useState } from "react";
import App from "./App";
import { nativePanelControl, type ManualPanelControl } from "./lib/desktop";
import { useManualPanel } from "./lib/manual-panel-state";
import type { SettingsControl } from "./lib/settings";
import type { ResidencyControl } from "./lib/residency";
interface CheckProps { readOnly?: { settings: SettingsControl; residency: ResidencyControl }; sessionCheck?: (session: string) => Promise<void> }
function Session({ session, control, readOnly, sessionCheck }: { session: string; control: ManualPanelControl } & CheckProps) {
  const bridge = useMemo(() => control.history(session), [control, session]);
  const [error, setError] = useState<string | null>(null);
  const [presented, setPresented] = useState<{ session: string; control: ManualPanelControl } | null>(null);
  const [checkPending, setCheckPending] = useState(false);
  const checkStarted = useRef(false);
  useEffect(() => {
    let active = true;
    setError(null);
    void control.ready(session).then(snapshot => {
      if (!active) return;
      if (snapshot.session_id !== session || snapshot.phase !== "ready") {
        setError("面板会话未就绪，请从主窗口重新打开。"); return;
      }
      setPresented({ session, control });
    }).catch(() => { if (active) { setError("面板会话未就绪，请从主窗口重新打开。"); } });
    return () => { active = false; };
  }, [control, session]);
  // App focuses its editor on mount, after the host has shown and focused this session.
  if (presented?.session !== session || presented.control !== control) {
    return error ? <p role="alert">{error}</p> : <p role="status">正在打开快捷面板…</p>;
  }
  async function hide(afterCopy?: true) {
    try {
      await (afterCopy ? control.hide(session, true) : control.hide(session));
    } catch {
      setError(afterCopy ? "已复制，无法确认面板是否收起。可手动切回粘贴。" : "面板隐藏未完成，请重试。");
    }
  }
  return <>
    {error && <p role="alert">{error}</p>}
    {sessionCheck && <section aria-label="只读验收操作">
      <p>合成只读展示：不复制，不回贴。</p>
      <button type="button" className="session-check-return" aria-disabled={checkPending}
        onMouseDown={event => { if (event.button === 0) event.preventDefault(); }}
        onClick={event => {
          if (!event.nativeEvent.isTrusted || checkStarted.current) return;
          checkStarted.current = true;
          setCheckPending(true);
          void sessionCheck(session).catch(() => setError("本轮验证未确认，请回到聊天，不要重试。"));
        }}>返回原目标并验证</button>
    </section>}
    <App bridge={bridge} panelControl={control} settingsControl={readOnly?.settings} residencyControl={readOnly?.residency}
      readOnlyView={!!readOnly} panel={{ hide }} />
  </>;
}
export default function ManualPanel({ control = nativePanelControl, readOnly, sessionCheck }: { control?: ManualPanelControl } & CheckProps) {
  const { snapshot, error } = useManualPanel(control);
  if (error) return <p role="alert">{error}</p>;
  if (snapshot?.session_id) return <Session key={snapshot.session_id} session={snapshot.session_id} control={control} readOnly={readOnly} sessionCheck={sessionCheck} />;
  return snapshot?.error ? <p role="alert">{snapshot.error}</p> : <p role="status">快捷面板已隐藏。</p>;
}
