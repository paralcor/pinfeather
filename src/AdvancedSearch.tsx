import { useLayoutEffect, useRef, useState } from "react";
import { TagPicker } from "./HistoryTools";
import { noFilters, sameFilters, type SearchFilters } from "./lib/search";
import "./styles/advanced-search.css";

const modes = { literal:"完整字面", all:"全部关键词", any:"任一关键词" };
const kinds = { all:"全部类型", text:"含文字", link:"链接", png:"含图片" };

function localDay(ms: number | null) {
  if (ms === null) return "";
  const d = new Date(ms);
  return [String(d.getFullYear()).padStart(4, "0"), String(d.getMonth() + 1).padStart(2, "0"), String(d.getDate()).padStart(2, "0")].join("-");
}
function midnight(value: string, next = false) {
  if (!value) return null;
  const d = new Date(value + "T00:00:00");
  if (next) d.setDate(d.getDate() + 1);
  return Math.max(0, d.getTime());
}
function summaryOf(filter: SearchFilters) {
  return [
    filter.mode !== "literal" && modes[filter.mode], filter.kind !== "all" && kinds[filter.kind],
    filter.source, filter.tag && "#" + filter.tag,
    filter.since_ms !== null && localDay(filter.since_ms) + " 起",
    filter.until_ms !== null && "至 " + localDay(filter.until_ms - 1),
  ].filter(Boolean).join(" · ");
}

interface Props {
  value: SearchFilters | null;
  revision: string;
  disabled: boolean;
  beforeTagChange?(name: string): (() => void) | undefined;
  apply(filters: SearchFilters | null, reason?: "retarget"): void;
}

export function AdvancedSearch({value, revision, disabled, apply, beforeTagChange}: Props) {
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState<SearchFilters>(value ?? noFilters);
  const [error, setError] = useState("");
  const latest = useRef<Pick<Props, "value" | "apply"> | null>(null);
  useLayoutEffect(() => {
    latest.current = { value, apply };
    return () => { latest.current = null; };
  }, [value, apply]);

  // The picker may have closed, or the user may have changed either filter while saving.
  // Retarget only the tag in each snapshot. Never submit the rest of the draft here.
  function tagCommitted(previous: string, tag: string) {
    const current = latest.current;
    if (!current) return;
    setDraft(state => state.tag === previous ? { ...state, tag } : state);
    if (current.value?.tag !== previous) return;
    const next = { ...current.value, tag };
    current.apply(sameFilters(next, noFilters) ? null : next, "retarget");
  }
  function patch(fields: Partial<SearchFilters>) {
    setError("");
    setDraft(state => ({...state, ...fields}));
  }
  function submit() {
    const filters = {...draft, source: draft.source.trim()};
    if (filters.since_ms !== null && filters.until_ms !== null && filters.since_ms >= filters.until_ms) {
      setError("结束日期不能早于开始日期。");
      return;
    }
    if (Array.from(filters.source).length > 256 || /\p{Cc}/u.test(filters.source)) {
      setError("请使用不超过 256 字的应用名称或路径片段。");
      return;
    }
    apply(sameFilters(filters, noFilters) ? null : filters);
    setOpen(false);
  }
  return <div className="advanced-search">
    <div className="filter-summary">
      <button type="button" aria-expanded={open} disabled={disabled} onClick={() => {
        setDraft(value ?? noFilters);
        setError("");
        setOpen(!open);
      }}>{open ? "收起筛选" : "高级搜索"}</button>
      {value && <>
        <span><bdi>{summaryOf(value)}</bdi></span>
        <button type="button" disabled={disabled} onClick={() => {
          setDraft(noFilters);
          setError("");
          apply(null);
        }}>清除筛选</button>
      </>}
    </div>
    {open && <div className="filter-body" role="group" aria-label="高级搜索条件">
      <div className="filter-fields">
        <label>匹配方式<select value={draft.mode} disabled={disabled}
          onChange={e => patch({mode:e.target.value as SearchFilters["mode"]})}>
          {Object.entries(modes).map(([value,text]) => <option key={value} value={value}>{text}</option>)}
        </select></label>
        <label>内容类型<select value={draft.kind} disabled={disabled}
          onChange={e => patch({kind:e.target.value as SearchFilters["kind"]})}>
          {Object.entries(kinds).map(([value,text]) => <option key={value} value={value}>{text}</option>)}
        </select></label>
        <label className="filter-source">来源应用<input value={draft.source} placeholder="应用名称或路径片段" disabled={disabled}
          autoComplete="off" spellCheck={false} onChange={e => patch({source:e.target.value})}
          onKeyDown={e => {if (e.key === "Enter" && !e.nativeEvent.isComposing) submit();}} /></label>
        <label>开始日期<input type="date" min="1970-01-01" max="9999-12-31" disabled={disabled} value={localDay(draft.since_ms)}
          onChange={e => patch({since_ms:midnight(e.target.value)})} /></label>
        <label>结束日期<input type="date" min="1970-01-01" max="9999-12-31" disabled={disabled}
          value={draft.until_ms === null ? "" : localDay(draft.until_ms - 1)}
          onChange={e => patch({until_ms:midnight(e.target.value, true)})} /></label>
      </div>
      <TagPicker value={draft.tag} revision={revision} disabled={disabled}
        onChange={tag => patch({tag})} beforeChange={beforeTagChange} onCommitted={tagCommitted} />
      <p>{draft.mode === "literal" ? "完整字面会保留搜索词中的空格和引号。" : '用空格分开关键词，英文双引号内按短语匹配，最多 16 项。'}日期包含所选当天。</p>
      {error && <p className="error" role="alert">{error}</p>}
      <div className="filter-summary">
        <button type="button" className="filter-apply" disabled={disabled} onClick={submit}>应用筛选</button>
        <button type="button" disabled={disabled} onClick={() => { setDraft(noFilters); setError(""); }}>重置条件</button>
      </div>
    </div>}
  </div>;
}
