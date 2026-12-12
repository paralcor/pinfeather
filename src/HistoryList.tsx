import { useLayoutEffect, useMemo, useRef, useState, type ReactNode, type RefObject } from "react";
import type { Appearance } from "./Appearance";
import type { ClipSummary } from "./lib/ipc";

interface HistoryListProps {
  items: ClipSummary[];
  selectedId: string | null;
  query: string;
  revision: number;
  layout: Appearance["history"];
  density: Appearance["density"];
  viewportRef: RefObject<HTMLDivElement | null>;
  listRef: RefObject<HTMLOListElement | null>;
  tabIndex?: number;
  onFirst?: () => void;
  disabled: boolean;
  children(item: ClipSummary): ReactNode;
}

// Summaries are line-clamped. Reserve a separate action line below them in narrow panes.
function geometry(width: number, cards: boolean, standard: boolean) {
  const columns = cards ? Math.max(1, Math.floor(width / 216)) : 1;
  const stacked = cards || width < 280;
  const pitch = cards ? 164 : stacked ? 112 : 80;
  return { columns, stacked, pitch: pitch + (standard ? 16 : 0) + (width < 212 ? 44 : 0) };
}

export function HistoryList({
  items, selectedId, query, revision, layout, density, viewportRef, listRef, tabIndex, onFirst, disabled, children,
}: HistoryListProps) {
  const [size, setSize] = useState({ width: 360, height: 360 });
  const [top, setTop] = useState(0);
  const [focusedId, setFocusedId] = useState<string | null>(null);
  const focusFirst = useRef(false);
  const cards = layout === "cards";
  const { columns, stacked, pitch } = geometry(size.width, cards, density === "standard");
  const height = Math.ceil(items.length / columns) * pitch;
  useLayoutEffect(() => {
    const viewport = viewportRef.current!;
    const measure = () => {
      if (viewport.clientWidth && viewport.clientHeight) {
        setSize({ width: viewport.clientWidth, height: viewport.clientHeight });
      }
    };
    measure();
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(measure) : null;
    observer?.observe(viewport);
    return () => observer?.disconnect();
  }, [viewportRef]);

  // Reflow keeps the first visible item near the top. A new query/page replaces the anchor.
  const previous = useRef({ pitch, columns, query, revision });
  useLayoutEffect(() => {
    const old = previous.current;
    previous.current = { pitch, columns, query, revision };
    const viewport = viewportRef.current!;
    if (old.query !== query || old.revision !== revision) {
      viewport.scrollTop = 0;
    } else if (old.pitch !== pitch || old.columns !== columns) {
      const anchor = Math.floor(top / old.pitch) * old.columns;
      viewport.scrollTop = Math.floor(anchor / columns) * pitch;
    }
    setTop(viewport.scrollTop);
  }, [pitch, columns, query, revision, viewportRef, height, top]);

  // Keep the active DOM control and its Tab neighbours mounted after a manual scroll.
  // The panel's existing arrow handler must also be able to reveal its selection synchronously.
  const anchors = useMemo(() => [selectedId, focusedId].map(id =>
    id === null ? -1 : items.findIndex(item => item.id === id)), [items, selectedId, focusedId]);
  // After a list shrinks, scrollTop can still refer to its previous extent for one frame.
  const visibleTop = Math.max(0, Math.min(top, height - size.height));
  const start = Math.max(0, Math.floor(visibleTop / pitch) - 3) * columns;
  const end = Math.min(items.length, (Math.ceil((visibleTop + size.height) / pitch) + 3) * columns);
  const indices = new Set<number>();
  for (let index = start; index < end; index++) indices.add(index);
  for (const anchor of anchors) {
    if (anchor < 0) continue;
    for (let index = Math.max(0, anchor - 1); index <= Math.min(items.length - 1, anchor + 1); index++) {
      indices.add(index);
    }
  }

  useLayoutEffect(() => {
    if (focusFirst.current && top === 0) {
      focusFirst.current = false;
      listRef.current?.querySelector("button")?.focus({ preventScroll: true });
    }
  }, [top, listRef]);

  return <>
    <div ref={viewportRef} className="history-viewport" role="region" aria-label="历史列表滚动区域"
      onScroll={event => setTop(event.currentTarget.scrollTop)}>
      <ol ref={listRef} className="history-list" aria-label="历史条目" tabIndex={tabIndex}
        data-layout={layout} data-stacked={stacked} style={{ height }}
        onFocusCapture={event => setFocusedId(event.target.closest<HTMLElement>("[data-history-id]")?.dataset.historyId ?? null)}
        onBlurCapture={() => setFocusedId(null)}>
        {[...indices].sort((a, b) => a - b).map(index => {
          const item = items[index];
          return <li key={item.id} data-history-id={item.id} aria-current={selectedId === item.id || undefined}
            aria-posinset={index + 1} aria-setsize={items.length}
            style={{ top: Math.floor(index / columns) * pitch, height: pitch - (cards ? 8 : 0),
              left: `${index % columns * 100 / columns}%`, width: `calc(${100 / columns}% - ${cards ? 8 : 0}px)` }}>
            {children(item)}
          </li>;
        })}
      </ol>
    </div>
    {visibleTop > size.height && <button type="button" disabled={disabled} className="history-first" onClick={() => {
      focusFirst.current = !onFirst;
      viewportRef.current!.scrollTop = 0;
      setTop(0);
      onFirst?.();
    }}>回到首条</button>}
  </>;
}
