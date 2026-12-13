import { useEffect, useRef, useState } from "react";
import {
  cleaningActions, cleaningKinds, MAX_CLEANING_MATCH, MAX_CLEANING_RULES, MAX_CLEANING_SAMPLE,
  type AutomaticCleaningControl, type AutomaticCleaningPreview, type AutomaticCleaningRule,
  type AutomaticCleaningSample, type AutomaticCleaningSettings, type AutomaticCleaningSnapshot,
} from "./lib/automatic-cleaning";
import "./styles/automatic-cleaning.css";

type RuleRow = { id: number; rule: AutomaticCleaningRule };
const emptySample: AutomaticCleaningSample = { source: "", text: "", html: null };

export function AutomaticCleaningSettingsPanel({ control, closing }: {
  control: AutomaticCleaningControl;
  closing: boolean;
}) {
  const [saved, setSaved] = useState<AutomaticCleaningSnapshot | null>(null);
  const [rules, setRules] = useState<RuleRow[]>([]);
  const [enabled, setEnabled] = useState(false);
  const [sample, setSample] = useState(emptySample);
  const [preview, setPreview] = useState<AutomaticCleaningPreview | null>(null);
  const [pending, setPending] = useState<"read" | "save" | "preview" | null>("read");
  const [feedback, setFeedback] = useState("");
  const [error, setError] = useState("");
  const nextId = useRef(0);
  const active = useRef(0);
  const requestPending = useRef(false);
  const addButton = useRef<HTMLButtonElement>(null);

  async function read(token: number) {
    if (requestPending.current) return;
    requestPending.current = true;
    setPending("read");
    setError("");
    try {
      const next = await control.snapshot();
      if (token === active.current) {
        setSaved(next);
        setEnabled(next.settings.enabled);
        setRules(next.settings.rules.map(rule => ({ id: ++nextId.current, rule })));
      }
    } catch {
      if (token === active.current) setError("无法读取自动清洗设置，请重试。");
    } finally {
      if (token === active.current) {
        requestPending.current = false;
        setPending(null);
      }
    }
  }

  useEffect(() => {
    const token = ++active.current;
    requestPending.current = false;
    setSaved(null);
    setPreview(null);
    setFeedback("");
    void read(token);
    return () => { active.current++; };
  }, [control]);

  function clearResult() {
    setPreview(null);
    setFeedback("");
    setError("");
  }

  function updateRules(next: RuleRow[]) {
    setRules(next);
    clearResult();
  }

  function editRule(index: number, values: Partial<AutomaticCleaningRule>) {
    updateRules(rules.map((row, i) => i === index ? { ...row, rule: { ...row.rule, ...values } } : row));
  }

  function moveRule(from: number, to: number) {
    const next = [...rules];
    [next[from], next[to]] = [next[to], next[from]];
    updateRules(next);
  }

  function editSample(values: Partial<AutomaticCleaningSample>) {
    setSample({ ...sample, ...values });
    clearResult();
  }

  const settings: AutomaticCleaningSettings = {
    schema_version: 1,
    enabled,
    rules: rules.map(({ rule }) => ({ ...rule, source: rule.source.trim() })),
  };
  const confirmed = saved?.settings;
  const changed = confirmed !== undefined && (enabled !== confirmed.enabled || settings.rules.length !== confirmed.rules.length ||
    settings.rules.some((rule, index) => {
      const previous = confirmed.rules[index];
      return rule.enabled !== previous.enabled || rule.kind !== previous.kind || rule.source !== previous.source ||
        rule.contains !== previous.contains || rule.action !== previous.action;
    }));
  const disabled = closing || pending !== null || !saved || saved.error !== null;

  async function run(mode: "save" | "preview") {
    if (disabled || !saved || requestPending.current) return;
    const token = active.current;
    requestPending.current = true;
    clearResult();
    setPending(mode);
    try {
      if (mode === "preview") {
        const output = await control.preview(settings, { ...sample, source: sample.source.trim() });
        if (token === active.current) setPreview(output);
      } else {
        const next = await control.save(saved.revision, settings);
        if (token === active.current) {
          setSaved(next);
          if (!next.error) setFeedback("自动清洗设置已保存。");
        }
      }
    } catch (cause) {
      if (token !== active.current) return;
      const code = typeof cause === "object" && cause !== null && "code" in cause ? cause.code : null;
      if (mode === "preview") {
        setError(code === "invalid_input" ? "请检查来源进程名、规则和试算输入。" : "试算失败。请检查规则、HTML 和清洗结果是否为空。");
      } else {
        setError(code === "invalid_input" ? "规则未保存。请检查来源进程名和匹配条件。" : "未能确认设置保存。请核对设置状态后重试。");
        try {
          const latest = await control.snapshot();
          if (token === active.current) setSaved(latest);
        } catch { /* Retain the draft and the last confirmed settings. */ }
      }
    } finally {
      if (token === active.current) {
        requestPending.current = false;
        setPending(null);
      }
    }
  }

  return <section className="status-card automatic-cleaning" aria-labelledby="automatic-cleaning-heading" aria-busy={pending !== null}>
    <h2 id="automatic-cleaning-heading">自动清洗规则</h2>
    <label className="cleaning-checkbox">
      <input type="checkbox" checked={enabled} disabled={disabled} onChange={event => {
        setEnabled(event.currentTarget.checked);
        clearResult();
      }} />
      复用历史纯文本时应用规则
    </label>
    <p className="notice">匹配条件取自历史原文，命中的规则按列表顺序执行。详情中的「复制原文」可直接使用保存的纯文本。</p>
    <p className="notice">历史含 HTML 时，「从 HTML 提取文字」会重新读取保存的 HTML，覆盖前面规则的结果。需要继续加工时，将提取规则排在这些规则前。</p>
    {saved?.error && <p role="alert" className="error">{saved.error}</p>}
    {saved && !saved.error && <>
      <ol className="cleaning-rules">
        {rules.map(({ id, rule }, index) => <li key={id}>
          <fieldset disabled={disabled}>
            <legend>规则 {index + 1}</legend>
            <div className="cleaning-fields">
              <label className="cleaning-checkbox">
                <input type="checkbox" checked={rule.enabled} onChange={event => editRule(index, { enabled: event.currentTarget.checked })} />
                启用本条
              </label>
              <label>来源进程名
                <input type="text" value={rule.source} maxLength={MAX_CLEANING_MATCH} placeholder="可留空，例如 browser.exe"
                  onChange={event => editRule(index, { source: event.currentTarget.value })} />
              </label>
              <label>内容类型
                <select value={rule.kind} onChange={event => editRule(index, { kind: event.currentTarget.value as AutomaticCleaningRule["kind"] })}>
                  {Object.entries(cleaningKinds).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                </select>
              </label>
              <label>原文包含
                <input type="text" value={rule.contains} maxLength={MAX_CLEANING_MATCH} placeholder="可留空"
                  onChange={event => editRule(index, { contains: event.currentTarget.value })} />
              </label>
              <label>清洗操作
                <select value={rule.action} onChange={event => editRule(index, { action: event.currentTarget.value as AutomaticCleaningRule["action"] })}>
                  {Object.entries(cleaningActions).map(([value, label]) => <option key={value} value={value}>{label}</option>)}
                </select>
              </label>
            </div>
            <div className="cleaning-actions">
              <button type="button" aria-label={"上移规则 " + (index + 1)} disabled={index === 0} onClick={() => moveRule(index, index - 1)}>上移</button>
              <button type="button" aria-label={"下移规则 " + (index + 1)} disabled={index === rules.length - 1} onClick={() => moveRule(index, index + 1)}>下移</button>
              <button type="button" aria-label={"删除规则 " + (index + 1)} onClick={() => {
                updateRules(rules.filter(row => row.id !== id));
                if (!addButton.current?.disabled) addButton.current?.focus();
              }}>删除</button>
            </div>
          </fieldset>
        </li>)}
      </ol>
      <div className="cleaning-actions">
        <button type="button" ref={addButton} disabled={disabled || rules.length >= MAX_CLEANING_RULES} onClick={() =>
          updateRules([...rules, { id: ++nextId.current, rule: { enabled: true, source: "", kind: "any", contains: "", action: "trim" } }])
        }>添加规则</button>
        <button type="button" disabled={disabled || !changed} onClick={() => void run("save")}>保存清洗规则</button>
      </div>
      <details>
        <summary>试算清洗结果</summary>
        <div className="cleaning-fields">
          <label>试算来源进程名
            <input disabled={disabled} type="text" maxLength={MAX_CLEANING_MATCH} placeholder="可留空，例如 browser.exe"
              value={sample.source} onChange={event => editSample({ source: event.currentTarget.value })} />
          </label>
          <label>试算纯文本
            <textarea disabled={disabled} rows={3} maxLength={MAX_CLEANING_SAMPLE} value={sample.text}
              onChange={event => editSample({ text: event.currentTarget.value })} />
          </label>
          <label>试算 HTML（可留空）
            <textarea disabled={disabled} rows={3} maxLength={MAX_CLEANING_SAMPLE} value={sample.html ?? ""}
              onChange={event => editSample({ html: event.currentTarget.value || null })} />
          </label>
        </div>
        <button type="button" disabled={disabled || sample.text.length === 0} onClick={() => void run("preview")}>试算当前规则</button>
        {preview && <>
          <p role="status">{preview.matched.length ? "命中规则 " + preview.matched.map(i => i + 1).join("、") : "试算未应用清洗规则。"}</p>
          <pre className="preview-body" aria-label="清洗结果">{preview.text}</pre>
        </>}
      </details>
    </>}
    {pending && <p role="status">{pending === "read" ? "正在读取清洗设置…" : pending === "save" ? "正在保存清洗规则…" : "正在试算…"}</p>}
    {feedback && <p role="status">{feedback}</p>}
    {error && <p role="alert" className="error">{error}</p>}
    {!saved && pending === null && <button type="button" disabled={closing} onClick={() => void read(active.current)}>重读清洗设置</button>}
  </section>;
}
