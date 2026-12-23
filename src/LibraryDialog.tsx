import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { SendCollection } from "./LanSettings";
import type { CollectionReceipt } from "./lib/lan";
import { LibraryEditor, replaceCollection, type Edit } from "./LibraryEditor";
import { CollectionBoard } from "./CollectionBoard";
import { ImageHint, MaterialPreview } from "./MaterialPreview";
import { DynamicTemplatePreview } from "./DynamicTemplatePreview";
import {
  chooseCollection, currentCollection, deliver, discardDynamic, exportPng, finishDynamic, libraryError, requestLibrary, revoke, shareStatus, templateFields, validText,
  describeItem, type Delivery, type Library, type LibraryWrite, type Preview,
} from "./lib/library";
import "./styles/library.css";

export type HistoryPick = { id: string; preview: string; png?: boolean; text?: boolean };

export function PngExport({ id, disabled }: { id: string; disabled: boolean }) {
  const [pending, setPending] = useState(false);
  const [path, setPath] = useState("");
  const [error, setError] = useState("");
  async function save() {
    if (pending || disabled) return;
    setPending(true);
    setError("");
    setPath("");
    try { setPath(await exportPng(id)); }
    catch (error) { setError(libraryError(error, true)); }
    finally { setPending(false); }
  }
  return <div className="library-actions">
    <button disabled={pending || disabled} onClick={save}>{pending ? "正在导出…" : "导出 PNG"}</button>
    {path && <p role="status">已导出至 {path}</p>}
    {error && <p className="error" role="alert">{error}</p>}
  </div>;
}

type Props = { picks: HistoryPick[]; onAdded(): void; onClose(): void; closing: boolean; copyBusy: boolean;
  devicesEnabled?: boolean; arrival?: CollectionReceipt | null; transferEpoch?: number;
  onLoaded?(receipt: CollectionReceipt): void };

export function LibraryDialog({ picks, onAdded, onClose, closing, copyBusy,
  devicesEnabled = false, arrival = null, transferEpoch = 0, onLoaded }: Props) {
  const first = useRef(arrival);
  const lastTransfer = useRef(transferEpoch);
  const changed = !!arrival && first.current !== arrival;
  const dialog = useRef<HTMLDialogElement>(null);
  const [library, setLibrary] = useState<Library | null>(null);
  const [collectionId, setCollectionId] = useState("");
  const [board, setBoard] = useState(false);
  const [destination, setDestination] = useState<string | null>();
  const activeDestination = library?.collections.find(c => c.id === destination);
  const [boardItem, setBoardItem] = useState("");
  const [templateId, setTemplateId] = useState("");
  const [params, setParams] = useState<Record<string, string>>({});
  const [edit, setEdit] = useState<Edit | null>(null);
  const [discard, setDiscard] = useState(false);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [usePng, setUsePng] = useState<Set<string>>(new Set());
  const pngIds = picks.filter(p => p.png && (!p.text || usePng.has(p.id))).map(p => p.id);
  const [confirming, setConfirming] = useState(false);
  const [consent, setConsent] = useState(false);
  const [shared, displayShare] = useState<string | null | undefined>(null);
  const shareVersion = useRef(0);
  function setShared(status: string | null | undefined) {
    ++shareVersion.current;
    displayShare(status);
  }
  async function refreshShare() {
    setShared(undefined);
    const check = shareVersion.current;
    const status = await shareStatus().catch(() => undefined);
    if (check === shareVersion.current) setShared(status);
  }
  const [token, setToken] = useState<string | null>(null);
  const [busy, setBusy] = useState("正在读取…");
  const [message, setMessage] = useState("");
  const [error, setError] = useState("");
  const pending = useRef(false);
  const visibilityEpoch = useRef(0);
  const collection = library?.collections.find(c => c.id === collectionId);
  const mixed = !!collection?.items.some(i => i.png);
  const copied = mixed ? "已复制图文。若应用仅显示文字或图片编号，请导出 HTML。" : "已复制结果。";
  const template = library?.templates.find(t => t.id === templateId);
  const fields = template ? templateFields(template.body) : null;
  const inputs = fields?.inputs ?? [];
  const canPreview = !!collection?.items.length && inputs.every(name => Object.hasOwn(params, name) && validText(params[name], 32));

  useLayoutEffect(() => {
    const element = dialog.current!;
    element.showModal();
    return () => element.close();
  }, []);
  useEffect(() => {
    let active = true;
    const transferAtRequest = lastTransfer.current;
    void Promise.allSettled([requestLibrary({ op: "load" }), shareStatus()]).then(([data, status]) => {
      if (!active) return;
      if (data.status === "fulfilled") {
        setLibrary(data.value);
        const list = data.value.collections;
        const received = first.current;
        if (received && BigInt(data.value.revision) >= BigInt(received.revision)) {
          const found = list.find(c => c.id === received.collection_id);
          setCollectionId(found?.id ?? "");
          if (!found) setMessage("收到的集合已被移除。");
          onLoaded?.(received);
        } else {
          setCollectionId(list[0]?.id ?? "");
        }
      } else setError("无法读取集合与模板，请关闭后重新打开。");
      if (lastTransfer.current === transferAtRequest) {
        setShared(status.status === "fulfilled" ? status.value : undefined);
      }
      setBusy("");
    });
    return () => { active = false; };
  }, []);

  useEffect(() => {
    function forgetToken() {
      if (!document.hidden) return;
      ++visibilityEpoch.current;
      setToken(null);
    }
    document.addEventListener("visibilitychange", forgetToken);
    return () => document.removeEventListener("visibilitychange", forgetToken);
  }, []);

  function resetOutput() {
    setPreview(null);
    setConfirming(false);
    setConsent(false);
    setMessage("");
    setError("");
  }
  useLayoutEffect(() => {
    if (lastTransfer.current === transferEpoch) return;
    lastTransfer.current = transferEpoch;
    ++visibilityEpoch.current;
    setToken(null);
    if (shared !== null || !library) {
      // The host may have accepted a fresh grant after revocation but before
      // this event arrived. Hide the token immediately and check the live
      // grant without letting this read overwrite a later user action.
      void refreshShare();
    }
    resetOutput();
    if (!arrival) setMessage("局域网收件尚未确认，已清除交付预览。");
  }, [arrival, transferEpoch]);

  async function loadReceived() {
    if (!library || !arrival) return;
    const saved = await requestLibrary({ op: "load" });
    if (BigInt(saved.revision) < BigInt(arrival.revision)) {
      setError("尚未读到收到的集合，请稍后重试。");
      return;
    }
    // Loading a received collection may preserve a draft only if its base
    // has not been edited elsewhere. Do not overwrite another local edit.
    if (edit && (JSON.stringify(library.templates) !== JSON.stringify(saved.templates)
        || JSON.stringify(library.collections) !== JSON.stringify(saved.collections.slice(0, library.collections.length)))) {
      setError("原集合或模板也有修改。请先保留编辑中的文字，再重新打开集合。");
      return;
    }
    resetOutput();
    setLibrary(saved);
    const found = saved.collections.find(c => c.id === arrival.collection_id);
    if (!edit) selectCollection(found?.id ?? "");
    if (!found) setMessage("收到的集合已被移除。");
    onLoaded?.(arrival);
  }

  function startEdit(next: Edit | null) {
    resetOutput();
    setDiscard(false);
    setEdit(next);
  }
  function selectCollection(id: string, item = "") {
    resetOutput();
    if (collectionId !== id) setParams({});
    setCollectionId(id);
    setBoardItem(item);
  }
  function dismiss() {
    if (pending.current) return;
    if (edit) setDiscard(true);
    else onClose();
  }

  // Serialize side effects. A failed transport may already have written; never replay it.
  async function run(label: string, action: () => Promise<void>) {
    if (closing || busy || pending.current) return;
    pending.current = true;
    setBusy(label);
    setMessage("");
    setError("");
    try { await action(); }
    catch (error) { setError(libraryError(error)); }
    finally { pending.current = false; setBusy(""); }
  }
  function write(request: LibraryWrite, next?: { collection?: string; template?: string; item?: string }) {
    void run("正在保存…", async () => {
      const transferAtRequest = lastTransfer.current;
      const saved = await requestLibrary(request).catch(async error => {
        // The host revokes before attempting the write, but may refuse a busy request even earlier.
        if (shared !== null && lastTransfer.current === transferAtRequest) {
          const status = await shareStatus().catch(() => undefined);
          if (lastTransfer.current === transferAtRequest) setShared(status);
        }
        throw error;
      });
      setLibrary(saved);
      setShared(null);
      startEdit(null);
      if (next?.collection !== undefined) setCollectionId(next.collection);
      if (next?.item !== undefined) setBoardItem(next.item);
      else if (board && edit?.kind === "材料" && edit.index === undefined) {
        setBoardItem(saved.collections.find(c => c.id === collectionId)?.items.at(-1)?.id ?? "");
      }
      if (next?.template !== undefined) setTemplateId(next.template);
      setParams({});
      if (request.op !== "save") onAdded();
      setMessage(request.op === "append_mixed" ? "已按选择顺序加入材料副本。" : "已保存。");
    });
  }
  function move(index: number, delta: number) {
    if (!library || !collection) return;
    const items = [...collection.items];
    const to = index + delta;
    if (!items[to]) return;
    [items[index], items[to]] = [items[to], items[index]];
    write({ op: "save", library: replaceCollection(library, { ...collection, items }) });
  }
  function output(op: Delivery) {
    if (!library || !collection || fields?.dynamic || edit || !canPreview || (op !== "preview" && !preview)) return;
    if (op === "share" && (mixed || templateId || !confirming || !consent)) return;
    void run("正在处理…", async () => {
      if (op === "share") {
        setConfirming(false);
        setConsent(false);
        setShared(undefined);
      }
      const transferAtRequest = lastTransfer.current;
      const visibleAtRequest = visibilityEpoch.current;
      try {
        const result = await deliver(op, {
          revision: library.revision, collection_id: collection.id, template_id: templateId || null, params,
        }, collection.items, op === "share" ? preview?.shareGeneration : undefined);
        if ((op === "preview" || op === "share") && lastTransfer.current !== transferAtRequest) return;
        if (op === "preview") setPreview(result);
        if (op === "copy") setMessage(copied);
        if (op === "export") setMessage("已导出至 " + result.path);
        if (op === "share") {
          if (!document.hidden && visibilityEpoch.current === visibleAtRequest) setToken(result.token);
          setShared(collection.name);
        }
      } finally {
        // A delayed import notice may predate a genuine new confirmation.
        // Never revoke it based on notification order or redisplay a late token.
        if (op === "share" && lastTransfer.current !== transferAtRequest) {
          setToken(null);
          await refreshShare();
        }
      }
    });
  }
  function outputDynamic(op: "copy" | "export", ticket: string) {
    void run("正在处理…", async () => {
      try {
        const path = await finishDynamic(op, ticket, mixed);
        setMessage(op === "copy" ? copied : "已导出至 " + path);
      } catch (error) {
        discardDynamic(ticket);
        throw error;
      }
    });
  }
  function revokeAccess() {
    void run("正在撤销…", async () => {
      await revoke();
      setShared(null);
      setToken(null);
      resetOutput();
      setMessage("已撤销授权。");
    });
  }

  return <dialog className="library" ref={dialog} aria-labelledby="library-title"
    onCancel={event => { event.preventDefault(); dismiss(); }}>
    <div className="library-head">
      <h2 id="library-title">集合与模板</h2>
      {library && !edit && !token && !confirming && <div className="layout-switch" role="group" aria-label="集合视图">
        <button type="button" aria-pressed={!board} disabled={closing || !!busy}
          onClick={() => { if (board) { resetOutput(); setBoard(false); } }}>单个集合</button>
        <button type="button" aria-pressed={board} disabled={closing || !!busy}
          onClick={() => { if (!board) { resetOutput(); setBoard(true); } }}>集合看板</button>
      </div>}
      <button aria-label="关闭集合与模板" disabled={!!busy && !!library} onClick={dismiss}>关闭</button>
    </div>
    <fieldset disabled={closing || !!busy} className="library-content">
      {changed && library && <div className="library-warning library-actions" role="status">
        <span>材料库有新收件，已清除交付预览。</span>
        <button type="button" onClick={() => void run("正在载入…", loadReceived)}>载入收到的集合</button>
      </div>}
      {shared !== null && <div className="library-warning library-actions">
        <p>{shared ? <>只读授权中 · <bdi>{shared}</bdi>。更新集合或模板后自动撤销。</> : "授权状态未知，可主动撤销。"}</p>
        <button className="library-danger" onClick={revokeAccess}>撤销授权</button>
      </div>}
      {token ? <div className="library-editor">
        <h3>本次会话的只读令牌</h3>
        <p>仅显示一次。请在可信客户端的当前进程中设置以下环境变量，退出片羽后失效。</p>
        <p className="library-warning">请勿公开或写入配置文件。复制前请暂停系统和第三方剪贴板历史。</p>
        <label>PINFEATHER_TOKEN
          <input autoFocus readOnly spellCheck={false} autoComplete="off" value={token} onFocus={event => event.target.select()} />
        </label>
        <div className="library-actions"><button className="library-primary" onClick={() => setToken(null)}>隐藏令牌</button></div>
      </div> : library && (edit ? <>
        <LibraryEditor edit={edit} library={library} cancel={() => edit.kind === "材料" && edit.index !== undefined && edit.collection.items[edit.index].png ? startEdit(null) : setDiscard(true)}
          save={(next, selection) => write({ op: "save", library: next }, selection)} />
        {discard && <div className="library-warning library-actions" role="group" aria-label="放弃编辑确认">
          <p>放弃未保存的修改？</p>
          <button onClick={() => setDiscard(false)}>继续编辑</button>
          <button className="library-danger" onClick={() => startEdit(null)}>放弃修改</button>
        </div>}
      </> : confirming ? <div className="library-editor">
        <h3>授权读取「<bdi>{collection?.name}</bdi>」</h3>
        <p>持有令牌的本机客户端可读取集合名称和以下全部正文。新授权会替换旧授权，退出片羽后失效。</p>
        <pre className="preview-body" tabIndex={0}>{preview?.text}</pre>
        <label className="library-consent">
          <input autoFocus type="checkbox" checked={consent} onChange={e => setConsent(e.target.checked)} />
          我已检查正文，了解客户端可能发送给模型。
        </label>
        <div className="library-actions">
          <button onClick={() => { setConfirming(false); setConsent(false); }}>取消</button>
          <button className="library-primary" disabled={!consent} onClick={() => output("share")}>确认授权</button>
        </div>
      </div> : board ? <CollectionBoard library={library} collection={collection} itemId={boardItem}
        disabled={closing || !!busy} select={selectCollection} edit={startEdit}
        save={(next, selection) => write({ op: "save", library: next }, selection)} />
      : <div className="library-grid">
        <section className="library-column" aria-label="集合材料">
          <div className="library-actions">
            <label className="library-grow">当前集合
              <select value={collectionId} disabled={!collection} onChange={e => selectCollection(e.target.value)}>
                {!collection && <option value="">尚无集合</option>}
                {library.collections.map(c => <option key={c.id} value={c.id}>{c.name}</option>)}
              </select>
            </label>
            <button disabled={library.collections.length >= 64} onClick={() => startEdit({ kind: "集合" })}>新建集合</button>
            <button aria-expanded={destination !== undefined} onClick={() => {
              if (destination !== undefined) setDestination(undefined);
              else void run("正在读取快捷集合…", async () => setDestination(await currentCollection(library)));
            }}>面板快捷收集</button>
          </div>
          {destination !== undefined && <div className="library-append">
            <p role="status">{activeDestination ? "快捷集合为「" + activeDestination.name + "」。" : "未指定快捷集合。"}</p>
            <p>本次运行中，在快捷面板浏览时按 Ctrl+Shift+S 可加入原始材料。更改集合会撤销只读授权。</p>
            <div className="library-actions">
              {collection && collection.id !== destination && <button onClick={() => void run("正在指定…", async () => {
                await chooseCollection(library.revision, collection.id);
                setDestination(collection.id);
              })}>指定此集合</button>}
              {activeDestination && <button onClick={() => void run("正在取消…", async () => {
                await chooseCollection(library.revision, null);
                setDestination(null);
              })}>取消指定</button>}
            </div>
          </div>}
          {picks.length > 0 && <div className="library-append">
            <details open={picks.some(p => p.png)}>
              <summary>从历史选中 {picks.length} 条 · 按顺序加入副本</summary>
              <ol>{picks.map(p => <li key={p.id}>
                {p.png && p.text && <select aria-label={`历史 ${p.id} 的材料格式`} value={usePng.has(p.id) ? "png" : "text"}
                  onChange={e => {
                    const next = new Set(usePng);
                    if (e.target.value === "png") next.add(p.id);
                    else next.delete(p.id);
                    setUsePng(next);
                  }}>
                  <option value="text">正文</option><option value="png">PNG 图片</option>
                </select>}
                {pngIds.includes(p.id) ? "PNG 图片" : p.preview || "（无摘要）"}
              </li>)}</ol>
            </details>
            {!collection ? <p>请先新建集合。</p>
              : picks.length + collection.items.length > 100 ? <p className="error">每个集合最多 100 条，请减少选择。</p>
              : <button className="library-primary" onClick={() => write({
                op: "append_mixed", png_ids: pngIds,
                revision: library.revision, collection_id: collection.id, clip_ids: picks.map(p => p.id),
              })}>加入当前集合</button>}
          </div>}
          {collection && <div className="library-actions">
            <h3 className="library-grow">材料 · {collection.items.length}</h3>
            <button onClick={() => startEdit({ kind: "集合", target: collection })}>编辑集合</button>
            <button disabled={collection.items.length >= 100} onClick={() => startEdit({ kind: "材料", collection })}>添加材料</button>
          </div>}
          {devicesEnabled && collection && <SendCollection key={collection.id} revision={library.revision}
            collectionId={collection.id} collectionName={collection.name}
            disabled={closing || !!busy || changed || !collection.items.length} />}
          {collection?.items.length ? <ol className="library-items">
            {collection.items.map((item, index) => <li key={item.id}>
              <span className="library-number">{index + 1}</span>
              <p className="preview">{describeItem(item)}</p>
              <div className="library-actions">
                <button aria-label={`上移第 ${index + 1} 条材料`} disabled={!index} onClick={() => move(index, -1)}>↑</button>
                <button aria-label={`下移第 ${index + 1} 条材料`} disabled={index === collection.items.length - 1}
                  onClick={() => move(index, 1)}>↓</button>
                <button aria-label={`${item.png ? "查看" : "编辑"}第 ${index + 1} 条材料`}
                  onClick={() => startEdit({ kind: "材料", collection, index })}>{item.png ? "查看" : "编辑"}</button>
              </div>
            </li>)}
          </ol> : <div className="library-empty">
            <h3>{collection ? "还没有材料" : "把相关内容放在一起"}</h3>
            <p>{collection ? "添加文本、链接或代码，也可以关闭窗口，从历史中勾选正文或图片。" : "新建集合后，可从历史中勾选正文或图片，或手动添加材料。"}</p>
          </div>}
          <p className="library-hint">集合保存在本机。清空历史后，已加入的副本仍会保留。</p>
        </section>
        <section className="library-column" aria-label="输出设置">
          <div className="library-actions">
            <label className="library-grow">输出模板
              <select value={templateId} onChange={e => { resetOutput(); setTemplateId(e.target.value); setParams({}); }}>
                <option value="">不使用模板</option>
                {library.templates.map(t => <option key={t.id} value={t.id}>{t.name}</option>)}
              </select>
            </label>
            <button disabled={library.templates.length >= 64} onClick={() => startEdit({ kind: "模板" })}>新建模板</button>
          </div>
          {template ? <>
            <div className="library-actions">
              <p className="library-grow library-hint">参数均为必填，仅用于本次输出。</p>
              <button onClick={() => startEdit({ kind: "模板", target: template })}>编辑模板</button>
            </div>
            {inputs.map(name => <label key={name}>{name}
              <input value={Object.hasOwn(params, name) ? params[name] : ""} autoComplete="off" required
                onChange={e => { resetOutput(); setParams({ ...params, [name]: e.target.value }); }} />
              {Object.hasOwn(params, name) && !validText(params[name], 32) &&
                <span className="error">请输入非空白内容，最多 32 KiB。</span>}
            </label>)}
          </> : <p className="library-hint">按材料顺序拼接，每两条之间留一个空行。</p>}
          {mixed && <ImageHint />}
          {template && collection && fields?.dynamic ? <DynamicTemplatePreview key={transferEpoch} items={collection.items}
            output={{ revision: library.revision, collection_id: collectionId, template_id: template.id, params }}
            clipboard={fields.clipboard} canPreview={canPreview} copyBusy={copyBusy} disabled={closing || !!busy}
            clearFeedback={resetOutput} finish={outputDynamic} /> : <>
          <div className="library-actions">
            <h3 className="library-grow">{mixed ? "图文" : "Markdown"}</h3>
            <button className="library-primary" disabled={!canPreview} onClick={() => output("preview")}>预览结果</button>
          </div>
          {preview ? <>
            <MaterialPreview revision={library.revision} preview={preview} />
            <div className="library-actions">
              <button className="library-primary" disabled={copyBusy} onClick={() => output("copy")}>{mixed ? "复制图文" : "复制结果"}</button>
              <button onClick={() => output("export")}>{mixed ? "导出 HTML" : "导出 Markdown"}</button>
            </div>
            {!template && !mixed && <div className="library-access">
              <p className="library-hint">允许本机 CLI 或 MCP 客户端读取这份快照。</p>
              <button onClick={() => { setMessage(""); setError(""); setConfirming(true); }}>授权只读访问</button>
            </div>}
          </> : <div className="library-empty">
            <p>{!collection?.items.length ? "添加材料后即可预览、复制或导出。" : mixed ? "预览后可复制图文或导出 HTML 文件。" : "预览后可复制或导出 Markdown 文件。"}</p>
          </div>}
          </>}
        </section>
      </div>)}
    </fieldset>
    {(error || message || busy) && <div className="library-feedback">
      {error ? <p role="alert" className="error">{error}</p> : <p role="status">{busy || message}</p>}
    </div>}
  </dialog>;
}
