import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import {
  applyPolicy, doubleCopy, loadClipTags, loadSettings, loadTags, previewPolicy, replaceTags,
  sameNames, updateTag, validPolicy, validTag, type Policy, type Preview, type TagCount,
} from "./lib/history-tools";
import "./styles/history-tools.css";

interface HistoryState { revision: string; disabled: boolean }
type PreferencesProps = HistoryState & { ready: boolean; onApplied(changed: boolean | "unknown"): void };
type EditorProps = HistoryState & { id: string; onChanged(): void };
type PickerProps = HistoryState & {
  value: string; onChange(name: string): void;
  beforeChange?(name: string): (() => void) | undefined;
  onCommitted?(previous: string, replacement: string): void;
};

function useRead<T>(load: () => Promise<T>, version: string) {
  const [attempt, retry] = useState(0);
  const key = `${version}:${attempt}`;
  const [result, set] = useState<{ key: string; data?: T }>();
  useEffect(() => {
    let active = true;
    void load().then(data => { if (active) set({ key, data }); },
      () => { if (active) set({ key }); });
    return () => { active = false; };
  }, [key, load]);
  return {
    data: result?.key === key ? result.data : undefined,
    previous: result?.data,
    failed: result?.key === key && !result.data,
    reload: () => retry(n => n + 1),
    update: (data: T) => set(current => current?.key === key ? { key, data } : current),
  };
}

function ReadState({ failed, reload, disabled }: { failed: boolean; reload(): void; disabled: boolean }) {
  return failed ? <div className="tool-line">
    <span className="error" role="alert">读取失败，请刷新后再试。</span>
    <button type="button" disabled={disabled} onClick={reload}>重新读取</button>
  </div> : <p role="status">正在读取…</p>;
}

// A timeout can follow a committed transaction. Only refresh, never replay it.
function useAction() {
  const lock = useRef(false);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<{ text: string; failed: boolean }>();
  async function run(action: () => Promise<string>, uncertain?: () => void, stale?: () => void) {
    if (lock.current) return;
    lock.current = true;
    setBusy(true);
    setNotice(undefined);
    try {
      const text = await action();
      if (text) setNotice({ text, failed: false });
    } catch (error) {
      const code = error && typeof error === "object" && "code" in error ? error.code : null;
      let text: string;
      if (code === "target_changed" || code === "not_found") {
        text = "历史或标签已变化，请核对最新内容后重新操作。";
        stale?.();
      } else if (code === "capacity_exceeded") {
        text = "超出容量限制，请核对保留上限或标签数量。";
      } else if (code === "invalid_input") {
        text = "输入无效，请检查填写的内容。";
      } else if (code === "busy") {
        text = "当前无法操作，请检查收录状态后再试。";
      } else if (uncertain) {
        text = "保存结果未确认，已请求重新读取。请先核对最新内容。";
        uncertain();
      } else {
        text = "未能核对预览结果，请重新预览。";
      }
      setNotice({ text, failed: true });
    } finally {
      lock.current = false;
      setBusy(false);
    }
  }
  const feedback = busy ? <p role="status">正在处理…</p> : notice &&
    <p className={notice.failed ? "error" : "tool-success"} role={notice.failed ? "alert" : "status"}>{notice.text}</p>;
  return { busy, run, feedback, clear: () => setNotice(undefined) };
}

export function HistoryPreferences(props: PreferencesProps) {
  const [open, setOpen] = useState(false);
  const action = useAction();
  return <section className="status-card history-tools" aria-label="历史保留与连续复制" aria-busy={action.busy}>
    <div className="toolbar">
      <h2>历史保留与连续复制</h2>
      <button type="button" disabled={props.disabled || action.busy} aria-expanded={open}
        onClick={() => { setOpen(!open); action.clear(); }}>{open ? "收起规则" : "展开规则"}</button>
    </div>
    {open && <PreferencesBody {...props} action={action} />}
    {action.feedback}
  </section>;
}

type Action = ReturnType<typeof useAction>;
function PreferencesBody({ ready, revision, disabled, onApplied, action }: PreferencesProps & { action: Action }) {
  const read = useRead(loadSettings, "");
  const settings = read.data;
  const blocked = disabled || !ready || action.busy;
  function refreshUnknown(changed: boolean) { read.reload(); onApplied(changed ? "unknown" : false); }
  if (!settings) return <ReadState {...read} disabled={disabled} />;
  return <>
    {!ready && <p className="notice">修改前请暂停收录，等待未保存队列清空。</p>}
    <RetentionFields key={`${revision}:${ready}:${disabled}`} saved={settings.policy} blocked={blocked}
      action={action} onUnknown={refreshUnknown} onStale={read.reload} onSave={preview => {
        read.update({ ...settings, policy: preview.policy });
        onApplied(preview.remove_items > 0);
      }} />
    <div className="tool-stack tool-divider">
      <label className="tool-check">
        <input type="checkbox" checked={settings.double_copy} disabled={blocked}
          onChange={event => {
            const enabled = event.currentTarget.checked;
            void action.run(async () => {
              read.update(await doubleCopy(enabled));
              onApplied(false);
              return enabled ? "已开启连续复制收藏。" : "已关闭连续复制收藏。";
            }, () => refreshUnknown(false), read.reload);
          }} />
        连续复制收藏
      </label>
      <p className="tool-hint">默认关闭。在同一进程和窗口内，间隔 180–1500 毫秒连续复制两次相同内容，可自动收藏第二条。遇到未识别的附加格式或图片读取重试时跳过。应用重复写入也可能触发，可撤销或手动取消收藏。</p>
    </div>
  </>;
}

const MIB = 1024 * 1024;
function RetentionFields({ saved, blocked, action, onSave, onUnknown, onStale }: {
  saved: Policy; blocked: boolean; action: Action; onSave(preview: Preview): void; onUnknown(changed: boolean): void; onStale(): void;
}) {
  // Preserve exact limits from existing databases, even for a fractional MiB.
  const unit = saved.max_payload_bytes % MIB === 0 ? MIB : 1;
  const [enabled, setEnabled] = useState(saved.enabled);
  const [days, setDays] = useState(String(saved.max_days));
  const [items, setItems] = useState(String(saved.max_items));
  const [size, setSize] = useState(String(saved.max_payload_bytes / unit));
  const [preview, setPreview] = useState<Preview>();
  const policy = enabled ? { enabled, max_days: Number(days), max_items: Number(items), max_payload_bytes: Number(size) * unit }
    : { ...saved, enabled: false };
  const valid = !enabled || ([days, items, size].every(value => /^\d+$/.test(value)) && validPolicy(policy));
  function invalidate() { setPreview(undefined); action.clear(); }
  function review() {
    if (blocked || !valid) return;
    setPreview(undefined);
    void action.run(async () => {
      setPreview(await previewPolicy(policy));
      return "";
    });
  }
  function confirm() {
    if (blocked || !preview?.can_apply) return;
    setPreview(undefined);
    void action.run(async () => {
      await applyPolicy(preview);
      onSave(preview);
      return preview.policy.enabled ? `已保存规则，本次清理 ${preview.remove_items} 条历史。` : "已关闭自动清理，历史保持不变。";
    }, () => onUnknown(preview.remove_items > 0), onStale);
  }
  return <div className="tool-stack">
    <label className="tool-check">
      <input type="checkbox" disabled={blocked} checked={enabled}
        onChange={event => { invalidate(); setEnabled(event.currentTarget.checked); }} />
      自动清理未收藏历史
    </label>
    {enabled ? <>
      <div className="retention-fields">
        <label>保留天数<input type="number" min="0" max="36500" disabled={blocked} value={days}
          onChange={event => { invalidate(); setDays(event.currentTarget.value); }} /></label>
        <label>条数上限<input type="number" min="1" max="10000" disabled={blocked} value={items}
          onChange={event => { invalidate(); setItems(event.currentTarget.value); }} /></label>
        <label>容量上限（{unit === MIB ? "MiB" : "字节"}）<input type="number" min="1" max={256 * MIB / unit}
          disabled={blocked} value={size} onChange={event => { invalidate(); setSize(event.currentTarget.value); }} /></label>
      </div>
      <p className="tool-hint">0 天表示不限时间。启动和收录时先清理过期记录，再按从旧到新的顺序清理到上限以内。收藏计入上限，始终保留。</p>
      {!valid && <p className="error" role="alert">请填写整数。天数 0–36500，条数 1–10000，容量 1–{256 * MIB / unit}。</p>}
    </> : <p className="tool-hint">关闭后不自动清理。达到 10,000 条或 256 MiB 时停止收录新内容。</p>}
    <div className="tool-line">
      <button type="button" disabled={blocked || !valid} onClick={review}>预览保留规则</button>
      <span className="tool-hint">确认后才生效</span>
    </div>
    {preview && (preview.can_apply ? <div className="tool-confirm" role="group" aria-label="确认保留规则">
      <p>{!preview.policy.enabled ? "关闭自动清理，不删除任何历史。" :
        `将永久删除 ${preview.remove_items} 条未收藏历史（${preview.remove_bytes} 字节），保留 ${preview.usage.favorites} 条收藏。集合副本不受影响。`}</p>
      {preview.policy.enabled && <p>此规则适用于全部历史。此后自动清理时不再询问，删除无法撤销。</p>}
      <div className="tool-line">
        <button type="button" disabled={blocked} onClick={invalidate}>取消</button>
        <button type="button" className={preview.remove_items ? "tool-danger" : "tool-primary"} disabled={blocked} onClick={confirm}>
          {!preview.policy.enabled ? "确认关闭自动清理" : preview.remove_items ? "确认应用并永久删除" : "确认启用保留规则"}
        </button>
      </div>
    </div> : <p className="error" role="alert">现有 {preview.usage.favorites} 条收藏占用超过上限，无法应用。请提高上限或先取消部分收藏。不会删除任何历史。</p>)}
  </div>;
}

export function ClipTagsEditor(props: EditorProps) {
  const [open, setOpen] = useState(false);
  return <ClipTagSection key={props.id} {...props} open={open} toggle={() => setOpen(!open)} />;
}

function ClipTagSection(props: EditorProps & { open: boolean; toggle(): void }) {
  const action = useAction();
  return <div className="history-tools">
    <div className="tool-line">
      <button type="button" disabled={props.disabled || action.busy} aria-expanded={props.open}
        onClick={() => { action.clear(); props.toggle(); }}>{props.open ? "收起标签" : "编辑标签"}</button>
    </div>
    {props.open && <ClipTagFields {...props} action={action} />}
  </div>;
}

function ClipTagFields({ id, revision, disabled, onChanged, action }: EditorProps & { action: Action }) {
  const load = useCallback(() => loadClipTags(id), [id]);
  const read = useRead(load, revision);
  const [draft, setDraft] = useState<{ expected: string[]; tags: string[] }>();
  const [name, setName] = useState("");
  // Keep the input mounted during background reads. Only current data can authorize a write.
  const blocked = disabled || action.busy || !read.data;
  const data = read.data ?? read.previous;
  const selected = draft?.tags ?? data?.tags ?? [];
  const stale = !action.busy && draft && data && !sameNames(data.tags, draft.expected);
  const validNew = validTag(name) && !selected.includes(name) && selected.length < 16;
  function reset() { setDraft(undefined); setName(""); action.clear(); }
  function edit(tags: string[]) {
    if (blocked || !data || stale) return;
    action.clear();
    setDraft(sameNames(tags, data.tags) ? undefined : { expected: data.tags, tags });
  }
  function add() {
    if (!blocked && !stale && validNew) { edit([...selected, name]); setName(""); }
  }
  function save() {
    if (!data || blocked || !draft || name || stale) return;
    void action.run(async () => {
      const tags = await replaceTags(id, draft.expected, draft.tags);
      read.update({ tags, choices: data.choices });
      setDraft(undefined);
      onChanged();
      return "已保存此条历史的标签。";
    }, () => { reset(); read.reload(); onChanged(); }, read.reload);
  }
  return <div className="tool-stack tool-inset" aria-busy={action.busy || (!read.data && !read.failed)}>
    {!data ? <ReadState {...read} disabled={disabled} /> : <>
      <div className="tool-line">
        <strong>本条标签 · {selected.length}/16</strong>
        {(draft || name) && <button type="button" disabled={blocked} onClick={reset}>放弃更改</button>}
      </div>
      {stale && <p className="error" role="alert">标签已在其他位置更新，请放弃更改后重新编辑。</p>}
      <div className="tag-choices" role="group" aria-label="为本条历史选择标签">
        {selected.map(tag => <button key={tag} type="button" aria-pressed="true" disabled={blocked || stale}
          aria-label={`移除标签 ${tag}`} onClick={() => edit(selected.filter(value => value !== tag))}>
          <bdi>{tag}</bdi> <span aria-hidden="true">×</span>
        </button>)}
        {data.choices.filter(tag => !selected.includes(tag.name)).map(tag => <button key={tag.name} type="button"
          aria-label={`添加标签 ${tag.name}`} aria-pressed="false" disabled={blocked || stale || selected.length >= 16}
          onClick={() => edit([...selected, tag.name])}><bdi>{tag.name}</bdi></button>)}
        {!selected.length && !data.choices.length && <p className="tool-hint">还没有标签，可在下方新建。</p>}
      </div>
      <div className="tool-line">
        <label className="tool-name">新标签<input autoComplete="off" type="text" value={name} disabled={action.busy || stale} readOnly={disabled}
          onChange={event => { action.clear(); setName(event.currentTarget.value); }}
          onKeyDown={event => {
            if (event.key === "Enter" && !event.nativeEvent.isComposing) { event.preventDefault(); add(); }
          }} /></label>
        <button type="button" disabled={blocked || stale || !validNew} onClick={add}>添加</button>
        <button type="button" className="tool-primary" disabled={blocked || stale || !draft || !!name} onClick={save}>保存标签</button>
      </div>
      {!!name && !validNew && <p className="error" role="alert">{selected.length >= 16 ? "一条历史最多添加 16 个标签。"
        : selected.includes(name) ? "已选中这个标签。" : "标签限 1–32 个字符，首尾不能有空白，不能含控制字符。"}</p>}
      {!!name && validNew && <p className="tool-hint">先添加，再保存标签。</p>}
    </>}
    {action.feedback}
  </div>;
}

export function TagPicker(props: PickerProps) {
  const [open, setOpen] = useState(false);
  const action = useAction();
  const blocked = props.disabled || action.busy;
  return <div className="history-tools tag-picker" aria-busy={action.busy}>
    <div className="tool-line">
      <button type="button" disabled={blocked} aria-expanded={open}
        onClick={() => { setOpen(!open); action.clear(); }}>{open ? "收起标签筛选" : "选择标签"}</button>
      {props.value && <button type="button" aria-label="清除标签筛选" disabled={blocked} className="active-tag"
        onClick={() => { props.onChange(""); action.clear(); }}><bdi>{props.value}</bdi> <span aria-hidden="true">×</span></button>}
    </div>
    {open && <PickerBody {...props} action={action} />}
    {action.feedback}
  </div>;
}

function PickerBody({ value, revision, disabled, onChange, beforeChange, onCommitted, action }: PickerProps & { action: Action }) {
  const read = useRead(loadTags, revision);
  const blocked = disabled || action.busy;
  const latest = useRef(value);
  useLayoutEffect(() => { latest.current = value; }, [value]);
  const current = (read.data ?? read.previous)?.find(tag => tag.name === value);
  function commit(tag: TagCount, replacement: string | null) {
    if (blocked || !read.data) return;
    void action.run(async () => {
      const release = beforeChange?.(tag.name);
      try {
        const result = await updateTag(tag, revision, replacement).catch(async error => {
          // A timeout can follow a committed rename. Reconcile once before
          // releasing the list, without submitting another write.
          const code = typeof error === "object" && error && "code" in error ? error.code : null;
          if (release && onCommitted && !["busy", "invalid_input", "capacity_exceeded", "target_changed", "not_found"].includes(String(code))) {
            const actual = await loadTags().catch(() => null);
            if (!actual?.some(item => item.name === tag.name)) {
              const match = actual?.find(item => item.name === replacement && item.count === tag.count);
              // If the read also failed, remove only this uncertain tag filter.
              onCommitted(tag.name, match?.name ?? "");
            }
          }
          throw error;
        });
        read.update(result);
        if (onCommitted) onCommitted(tag.name, replacement ?? "");
        else if (latest.current === tag.name) onChange(replacement ?? "");
        return replacement === null ? "已移除标签，历史正文保持不变。" : "已重命名标签。";
      } finally { release?.(); }
    }, read.reload, read.reload);
  }
  return <div className="tool-stack tool-inset">
    {!read.data ? <ReadState {...read} disabled={disabled} /> : <div role="group" aria-label="按标签筛选" className="tag-choices">
      {read.data.map(tag => <button type="button" key={tag.name} aria-pressed={value === tag.name}
        aria-label={`筛选 ${tag.name}，${tag.count} 条`} disabled={blocked}
        onClick={() => { action.clear(); onChange(tag.name); }}>
        <bdi>{tag.name}</bdi> <span>{tag.count}</span>
      </button>)}
    </div>}
    {value ? <TagManagement key={value} revision={revision}
      tag={current} tags={read.data} disabled={blocked} onCommit={commit} />
      : read.data && <p className="tool-hint">{read.data.length ? "选择标签后可重命名或移除。" : "还没有标签。可在内容预览中添加。"}</p>}
  </div>;
}

function TagManagement({ tag, tags, disabled, revision, onCommit }: HistoryState & {
  tag?: TagCount; tags?: TagCount[];
  onCommit(tag: TagCount, replacement: string | null): void;
}) {
  const [editing, setEditing] = useState(false);
  const [name, setName] = useState("");
  const [confirmation, setConfirmation] = useState<string | null>();
  // A new snapshot invalidates the confirmation, not the name the user typed.
  useLayoutEffect(() => {
    setConfirmation(undefined);
    if (!name && confirmation !== undefined) setEditing(false);
  }, [revision, disabled]);
  if (!tag) return tags ? <p className="tool-hint">该标签已不存在，可清除筛选。
    {name && <>未保存的新名称为「<bdi>{name}</bdi>」。</>}
  </p> : null;
  const duplicate = tags?.some(item => item.name === name);
  if (!editing) return <div className="tool-line">
    <button type="button" disabled={disabled} onClick={() => setEditing(true)}>管理此标签</button>
  </div>;
  if (confirmation !== undefined) return <div role="group" className="tool-confirm" aria-label="确认标签更改">
    <p>将{confirmation === null ? "移除标签" : "重命名标签"}「<bdi>{tag.name}</bdi>」
      {confirmation !== null && <>为「<bdi>{confirmation}</bdi>」</>}，影响 {tag.count} 条历史，不删除或修改正文。</p>
    <div className="tool-line">
      <button type="button" disabled={disabled} onClick={() => setConfirmation(undefined)}>取消</button>
      <button type="button" className={confirmation === null ? "tool-danger" : "tool-primary"} disabled={disabled}
        onClick={() => { setConfirmation(undefined); onCommit(tag, confirmation); }}>
        {confirmation === null ? "确认移除标签" : "确认重命名"}
      </button>
    </div>
  </div>;
  return <div className="tool-stack tool-divider">
    <strong>管理「<bdi>{tag.name}</bdi>」· {tag.count} 条历史</strong>
    <div className="tool-line">
      <label className="tool-name">新的标签名<input autoComplete="off" type="text" disabled={disabled} value={name}
        onChange={event => setName(event.currentTarget.value)} /></label>
      <button type="button" disabled={disabled || !tags || !validTag(name) || duplicate} onClick={() => setConfirmation(name)}>重命名</button>
      <button type="button" disabled={disabled || !tags} className="tool-danger" onClick={() => setConfirmation(null)}>移除标签</button>
      <button type="button" disabled={disabled} onClick={() => { setName(""); setEditing(false); }}>取消</button>
    </div>
    {!!name && (duplicate || !validTag(name)) && <p className="error" role="alert">{duplicate ? "已有同名标签。"
      : "标签限 1–32 个字符，首尾不能有空白，不能含控制字符。"}</p>}
  </div>;
}
