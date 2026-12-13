import { useLayoutEffect, useRef, useState, type KeyboardEvent } from "react";
import type { Edit } from "./LibraryEditor";
import { MaterialImage } from "./MaterialPreview";
import { describeItem, type Collection, type Library } from "./lib/library";
import "./styles/board.css";

interface Props {
  library: Library;
  collection?: Collection;
  itemId: string;
  disabled: boolean;
  select(collection: string, item: string): void;
  save(next: Library, selection: { collection: string; item: string }): void;
  edit(next: Edit): void;
}

function swap<T>(entries: T[], index: number, to: number) {
  const next = [...entries];
  [next[index], next[to]] = [next[to], next[index]];
  return next;
}

export function CollectionBoard({ library, collection, itemId, disabled, select, save, edit }: Props) {
  const { collections } = library;
  const [destination, setDestination] = useState("");
  const active = useRef<HTMLButtonElement>(null);
  const create = useRef<HTMLButtonElement>(null);
  const column = collection ? collections.indexOf(collection) : -1;
  const row = collection?.items.findIndex(item => item.id === itemId) ?? -1;
  const item = collection?.items[row];
  const target = collections.find(c => c.id === destination && c !== collection);
  const canTransfer = !!target && target.items.length < 100;

  // Re-entering the board or finishing a write must focus the saved selection,
  // or the original one if the host rejected the change.
  useLayoutEffect(() => {
    if (!disabled) (active.current ?? create.current)?.focus();
  }, [disabled, collection, item]);

  function choose(entry: Collection, index: number) {
    setDestination("");
    select(entry.id, entry.items[index]?.id ?? "");
  }

  function reorder(from: Collection, index: number, axis: "column" | "row", delta: number) {
    if (disabled) return;
    const selection = { collection: from.id, item: from.items[index]?.id ?? "" };
    const position = collections.indexOf(from);
    if (axis === "column") {
      if (!collections[position + delta]) return;
      save({ ...library, collections: swap(collections, position, position + delta) }, selection);
    } else {
      if (index < 0 || !from.items[index + delta]) return;
      const items = swap(from.items, index, index + delta);
      save({ ...library, collections: collections.map(c => c === from ? { ...c, items } : c) }, selection);
    }
  }

  function shortcut(event: KeyboardEvent, from: Collection, index: number) {
    if (disabled || event.ctrlKey || event.metaKey || event.shiftKey || event.nativeEvent.isComposing) return;
    const horizontal = event.key === "ArrowLeft" || event.key === "ArrowRight";
    if (!horizontal && event.key !== "ArrowUp" && event.key !== "ArrowDown") return;
    event.preventDefault();
    const delta = event.key === "ArrowLeft" || event.key === "ArrowUp" ? -1 : 1;
    if (event.altKey) {
      if (!event.repeat) reorder(from, index, horizontal ? "column" : "row", delta);
      return;
    }
    const next = horizontal ? collections[collections.indexOf(from) + delta] : from;
    if (next) choose(next, horizontal ? Math.min(index, next.items.length - 1)
      : Math.max(-1, Math.min(index + delta, next.items.length - 1)));
  }

  function transfer(copy: boolean) {
    if (disabled || !collection || !item || !canTransfer) return;
    const added = copy ? { ...item, id: crypto.randomUUID() } : item;
    // Both columns are committed in one revision. Never delete first or update the UI optimistically.
    const next = collections.map(c => {
      if (c === target) return { ...c, items: [...c.items, added] };
      if (c === collection && !copy) return { ...c, items: c.items.filter(entry => entry !== item) };
      return c;
    });
    save({ ...library, collections: next }, { collection: target.id, item: added.id });
  }

  return <div className="collection-board">
    <div className="library-actions board-toolbar">
      <h3 className="library-grow">集合 · {collections.length}</h3>
      {collection && <>
        <button disabled={column === 0} onClick={() => reorder(collection, row, "column", -1)}>前移集合</button>
        <button disabled={column === collections.length - 1} onClick={() => reorder(collection, row, "column", 1)}>后移集合</button>
        <button onClick={() => edit({ kind: "集合", target: collection })}>编辑集合</button>
        <button disabled={collection.items.length >= 100} onClick={() => edit({ kind: "材料", collection })}>添加材料</button>
      </>}
      <button ref={create} disabled={collections.length >= 64} onClick={() => edit({ kind: "集合" })}>新建集合</button>
    </div>
    {collection ? <>
      <div className="board-track" role="group" aria-label="集合列表" aria-describedby="board-keys">
        {collections.map((entry, index) => {
          const current = collection === entry;
          return <section key={entry.id} className="board-column" aria-label={entry.name} data-current={current}>
            <button className="board-title" aria-pressed={current} tabIndex={current && !item ? 0 : -1}
              ref={current && !item ? active : null}
              onClick={() => choose(entry, -1)}
              onKeyDown={event => shortcut(event, entry, -1)}>
              <span className="library-number">{index + 1}</span><bdi>{entry.name}</bdi>
              <span className="board-count">{entry.items.length} 条</span>
            </button>
            {entry.items.length ? <ol className="board-items">
              {entry.items.map((material, position) => <li key={material.id}>
                <button aria-pressed={item === material} ref={item === material ? active : null} tabIndex={item === material ? 0 : -1}
                  aria-label={`材料 ${position + 1} · ${describeItem(material).slice(0, 80)}`}
                  onClick={() => choose(entry, position)}
                  onKeyDown={event => shortcut(event, entry, position)}>
                  <span className="library-number">{position + 1}</span>
                  <span className="preview">{describeItem(material).slice(0, 180)}</span>
                </button>
              </li>)}
            </ol> : <p className="library-hint">还没有材料</p>}
          </section>;
        })}
      </div>
      {item ? <section className="board-selection" aria-label="所选材料">
        <div className="library-actions">
          <h3 className="library-grow"><bdi>{collection.name}</bdi> · 第 {row + 1} 条</h3>
          <button disabled={row === 0} onClick={() => reorder(collection, row, "row", -1)}>上移材料</button>
          <button disabled={row === collection.items.length - 1} onClick={() => reorder(collection, row, "row", 1)}>下移材料</button>
          <button onClick={() => edit({ kind: "材料", collection, index: row })}>{item.png ? "管理图片" : "编辑材料"}</button>
        </div>
        {item.png ? <MaterialImage key={item.id} revision={library.revision} id={item.id} />
          : <pre key={item.id} tabIndex={0} className="preview-body" aria-label="材料预览">{item.text}</pre>}
        {collections.length > 1 ? <div className="library-actions board-transfer">
          <label className="library-grow">目标集合
            <select value={target?.id ?? ""} onChange={e => setDestination(e.target.value)}>
              <option value="">请选择</option>
              {collections.map((c, i) => c !== collection && <option key={c.id} value={c.id} disabled={c.items.length >= 100}>
                {i + 1} · {c.name}{c.items.length >= 100 ? "（已满）" : ""}
              </option>)}
            </select>
          </label>
          <button disabled={!canTransfer} onClick={() => transfer(false)}>移动到集合</button>
          <button disabled={!canTransfer} onClick={() => transfer(true)}>复制到集合</button>
        </div> : <p className="library-hint">新建另一个集合后，可以移动材料或创建独立副本。</p>}
      </section> : <p className="library-hint">选择材料可预览全文、排序，或移入其他集合。选择列标题可整理集合。</p>}
      <p className="library-hint" id="board-keys">← → 切换集合，↑ ↓ 选择材料。按住 Alt 再按方向键可调整顺序。进入「单个集合」可使用模板或加入历史条目。</p>
    </> : <div className="library-empty"><h3>还没有集合</h3><p>新建集合后，可手动添加材料，或在「单个集合」中加入已选历史。</p></div>}
  </div>;
}
