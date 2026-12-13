import { invoke } from "@tauri-apps/api/core";
import { parseListClipsRequest, parseListClipsResult, type ListClipsResult, type ListCursor } from "./ipc";

export interface SearchFilters {
  mode: "literal" | "all" | "any";
  kind: "all" | "text" | "link" | "png";
  source: string;
  tag: string;
  since_ms: number | null;
  until_ms: number | null;
}
export const noFilters: SearchFilters = Object.freeze({
  mode: "literal", kind: "all", source: "", tag: "", since_ms: null, until_ms: null,
});
export function sameFilters(a: SearchFilters, b: SearchFilters) {
  return a.mode === b.mode && a.kind === b.kind && a.source === b.source && a.tag === b.tag &&
    a.since_ms === b.since_ms && a.until_ms === b.until_ms;
}
function matches(value: unknown, filters: SearchFilters): value is SearchFilters {
  return value !== null && typeof value === "object" && !Array.isArray(value) &&
    Object.keys(value).sort().join() === Object.keys(noFilters).sort().join() &&
    sameFilters(value as SearchFilters, filters);
}

// Preserve the original filter set on the cursor even if the user edits the form.
type AdvancedCursor = ListCursor & { filters?: SearchFilters };
export async function searchHistory(requestId: string, cursor: AdvancedCursor | null,
  query: string, favoritesOnly: boolean, filters: SearchFilters): Promise<ListClipsResult> {
  const invalid = () => new Error("筛选条件或结果已变化，请重新搜索。");
  const { filters: previous, ...anchor } = cursor ?? {};
  if (cursor && !matches(previous, filters)) throw invalid();
  const parsed = parseListClipsRequest({ request_id: requestId, query, limit: 50,
    cursor: cursor ? anchor : null, favorites_only: favoritesOnly });
  if (!parsed.ok) throw invalid();
  const request = { page: parsed.value, filters, cursor_filters: previous ?? null };
  const raw = await invoke("search_history_v1", { request });
  if (!raw || typeof raw !== "object" || !("page" in raw) || !("filters" in raw)
    || Object.keys(raw).length !== 2 || !matches(raw.filters, filters)) throw invalid();
  const result = parseListClipsResult(raw.page);
  if (!result.ok) throw invalid();
  const { request_id, normalized_query, next_cursor, summaries } = result.value;
  if (request_id !== requestId || normalized_query !== parsed.value.query || summaries.length > parsed.value.limit ||
      (favoritesOnly && summaries.some(row => !row.favorited)) ||
      (next_cursor && (next_cursor.favorites_only !== favoritesOnly ||
        (cursor && next_cursor.upper_id !== cursor.upper_id)))) throw invalid();
  return { ...result.value, next_cursor: next_cursor && Object.assign({}, next_cursor, { filters: { ...filters } }) };
}
