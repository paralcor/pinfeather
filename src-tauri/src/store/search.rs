//! Advanced search is opt-in. Neither mode accepts SQL or an FTS query language.
use super::{sql_error, unavailable, Store};
use crate::contracts::{
    parse_list_clips_request, parse_list_clips_result, positive_id_as_i64, ClipSummary,
    ContractError, ContractResult, ListClipsRequest, ListClipsResult, ListCursor,
    JS_SAFE_INTEGER_MAX, MAX_PAGE_JSON_BYTES,
};
use rusqlite::{functions::FunctionFlags, params_from_iter, types::Value, Connection};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    #[default]
    Literal,
    All,
    Any,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    #[default]
    All,
    Text,
    Link,
    Png,
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Filters {
    pub mode: Mode,
    pub kind: Kind,
    pub source: String,
    pub tag: String,
    pub since_ms: Option<i64>,
    pub until_ms: Option<i64>,
}

/// These functions live only on the current connection. The arguments are
/// the original body, a fold flag, and up to 16 bound literal substrings.
/// Avoid repeating SQLite lower/instr over a long body for every term.
pub(super) fn register(conn: &Connection) -> ContractResult<()> {
    let flags = FunctionFlags::SQLITE_UTF8
        | FunctionFlags::SQLITE_DETERMINISTIC
        | FunctionFlags::SQLITE_DIRECTONLY;
    for (name, any) in [("pf_any", true), ("pf_all", false)] {
        conn.create_scalar_function(name, -1, flags, move |ctx| {
            if !(3..=18).contains(&ctx.len()) {
                return Err(rusqlite::Error::InvalidQuery);
            }
            let Some(text) = ctx
                .get_raw(0)
                .as_str_or_null()
                .map_err(|_| rusqlite::Error::InvalidQuery)?
            else {
                return Ok(false);
            };
            let folded;
            let body = if ctx.get::<bool>(1)? {
                folded = text.to_ascii_lowercase();
                folded.as_str()
            } else {
                text
            };
            for i in 2..ctx.len() {
                let term = ctx
                    .get_raw(i)
                    .as_str()
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                if body.contains(term) == any {
                    return Ok(any);
                }
            }
            Ok(!any)
        })
        .map_err(sql_error)?;
    }
    Ok(())
}

fn invalid() -> ContractError {
    ContractError::invalid_input("invalid search filters or terms")
}

impl Filters {
    pub(crate) fn validate(&self) -> ContractResult<()> {
        for (value, limit) in [(&self.source, 256), (&self.tag, 32)] {
            if value.trim() != value
                || value.chars().count() > limit
                || value.chars().any(char::is_control)
            {
                return Err(invalid());
            }
        }
        if [self.since_ms, self.until_ms]
            .into_iter()
            .flatten()
            .any(|v| !(0..=JS_SAFE_INTEGER_MAX).contains(&v))
            || matches!((self.since_ms,self.until_ms), (Some(a),Some(b)) if a>=b)
        {
            return Err(invalid());
        }
        Ok(())
    }

    fn terms(&self, query: &str) -> ContractResult<Vec<String>> {
        if query.is_empty() {
            return Ok(Vec::new());
        }
        if self.mode == Mode::Literal {
            return Ok(vec![query.to_owned()]);
        }
        let mut terms = Vec::new();
        let mut word = String::new();
        let mut quoted = false;
        let mut quote_start = 0;
        let mut chars = query.chars().peekable();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' if chars.peek() == Some(&'"') => {
                    chars.next();
                    word.push('"');
                }
                '"' => {
                    if quoted && word[quote_start..].trim().is_empty() {
                        return Err(invalid());
                    }
                    quoted = !quoted;
                    quote_start = word.len();
                }
                c if !quoted && c.is_whitespace() => {
                    if !word.is_empty() {
                        terms.push(std::mem::take(&mut word));
                    }
                }
                _ => word.push(ch),
            }
        }
        if !word.is_empty() {
            terms.push(word);
        }
        if quoted || terms.is_empty() || terms.len() > 16 {
            return Err(invalid());
        }
        Ok(terms)
    }

    // Only constant fragments form the statement. All search data is bound.
    fn predicate(&self, query: &str, values: &mut Vec<Value>) -> ContractResult<String> {
        self.validate()?;
        let mut sql = String::new();
        match self.kind {
            Kind::All => {}
            Kind::Text => sql.push_str(" AND c.text_full IS NOT NULL"),
            Kind::Png => sql.push_str(
                " AND EXISTS(SELECT 1 FROM payloads WHERE clip_id=c.id AND format_name='PNG')",
            ),
            Kind::Link => sql.push_str(" AND lower(substr(c.text_full,1,8)) GLOB 'http[s:]*'"),
        }
        if !self.tag.is_empty() {
            sql.push_str(" AND EXISTS(SELECT 1 FROM clip_tags WHERE clip_id=c.id AND name=?)");
            values.push(self.tag.clone().into());
        }
        if !self.source.is_empty() {
            sql.push_str(" AND instr(lower(c.source_process),?)>0");
            values.push(self.source.to_ascii_lowercase().into());
        }
        if let Some(at) = self.since_ms {
            sql.push_str(" AND c.captured_at_ms>=?");
            values.push(at.into());
        }
        if let Some(at) = self.until_ms {
            sql.push_str(" AND c.captured_at_ms<?");
            values.push(at.into());
        }
        let terms = self.terms(query)?;
        if !terms.is_empty() {
            sql.push_str(if self.mode == Mode::Any {
                " AND pf_any(c.text_full,?"
            } else {
                " AND pf_all(c.text_full,?"
            });
            let fold = terms
                .iter()
                .any(|term| term.bytes().any(|ch| ch.is_ascii_alphabetic()));
            values.push(Value::Integer(i64::from(fold)));
            for term in terms {
                sql.push_str(",?");
                values.push(term.to_ascii_lowercase().into());
            }
            sql.push(')');
        }
        Ok(sql)
    }
}

impl Store {
    pub(crate) fn search_while_current(
        &self,
        request: &ListClipsRequest,
        filters: &Filters,
        expired: impl Fn() -> bool + Clone + Send + 'static,
    ) -> ContractResult<ListClipsResult> {
        let timeout = || {
            ContractError::new(
                crate::contracts::ErrorCode::Timeout,
                "history query timed out",
            )
        };
        if expired() {
            return Err(timeout());
        }
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        // Only the storage thread uses this connection. Disarm before commit or
        // rollback, even if SQLite interrupted a statement or validation failed.
        tx.progress_handler(128, Some(expired.clone()))
            .map_err(sql_error)?;
        let page = Self::read_page(&tx, request, filters);
        tx.progress_handler(0, None::<fn() -> bool>)
            .map_err(sql_error)?;
        if expired() {
            return Err(timeout());
        }
        let page = page?;
        tx.commit().map_err(sql_error)?;
        Ok(page)
    }

    pub fn search_recent(
        &self,
        request: &ListClipsRequest,
        filters: &Filters,
    ) -> ContractResult<ListClipsResult> {
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let page = Self::read_page(&tx, request, filters)?;
        tx.commit().map_err(sql_error)?;
        Ok(page)
    }

    fn read_page(
        tx: &Connection,
        request: &ListClipsRequest,
        filters: &Filters,
    ) -> ContractResult<ListClipsResult> {
        let request = parse_list_clips_request(&serde_json::json!({
            "request_id": request.request_id, "query": request.query, "limit": request.limit,
            "cursor": request.cursor, "favorites_only": request.favorites_only
        }))?;
        let upper: i64 = if let Some(c) = &request.cursor {
            positive_id_as_i64(&c.upper_id)
        } else {
            tx.query_row("SELECT coalesce(max(id),0) FROM clips", [], |r| r.get(0))
                .map_err(sql_error)?
        };
        let mut args = vec![Value::Integer(upper)];
        let mut sql = String::from("SELECT c.id,c.captured_at_ms,c.preview,c.source_process,
            CASE WHEN EXISTS(SELECT 1 FROM lan_received WHERE clip_id=c.id)
                 THEN 'remote' ELSE c.source_confidence END,c.omitted_formats_json,c.payload_bytes,
            (SELECT group_concat(format_name,char(31)) FROM (SELECT format_name FROM payloads WHERE clip_id=c.id ORDER BY format_name)),
            c.text_full IS NOT NULL,
            CASE WHEN lower(substr(c.text_full,1,7))='http://' OR lower(substr(c.text_full,1,8))='https://' THEN c.text_full ELSE NULL END,
            f.clip_id IS NOT NULL FROM clips c LEFT JOIN favorites f ON f.clip_id=c.id WHERE c.id<=?");
        if let Some(c) = &request.cursor {
            sql.push_str(" AND (c.captured_at_ms,c.id)<(?,?)");
            args.push(c.last_captured_at_ms.into());
            args.push(positive_id_as_i64(&c.last_id).into());
        }
        if request.favorites_only {
            sql.push_str(" AND f.clip_id IS NOT NULL");
        }
        sql.push_str(&filters.predicate(&request.query, &mut args)?);
        sql.push_str(" ORDER BY c.captured_at_ms DESC,c.id DESC");
        // Link classification uses the same URL parser as the summary, so a
        // lookahead must count matches, not merely rows with a URL prefix.
        if filters.kind != Kind::Link {
            sql.push_str(" LIMIT ?");
            args.push(i64::from(request.limit + 1).into());
        }
        let mut statement = tx.prepare(&sql).map_err(sql_error)?;
        let mut rows = statement.query(params_from_iter(args)).map_err(sql_error)?;
        let mut result = ListClipsResult {
            request_id: request.request_id,
            normalized_query: request.query.clone(),
            summaries: vec![],
            next_cursor: None,
        };
        let mut more = false;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let candidate: Option<String> = row.get(9).map_err(sql_error)?;
            let link = candidate.as_ref().is_some_and(|s| {
                !s.chars().any(char::is_whitespace)
                    && tauri::Url::parse(s).is_ok_and(|u| {
                        matches!(u.scheme(), "http" | "https") && u.host_str().is_some()
                    })
            });
            if filters.kind == Kind::Link && !link {
                continue;
            }
            if result.summaries.len() >= request.limit as usize {
                more = true;
                break;
            }
            let formats: String = row.get(7).map_err(sql_error)?;
            let formats: Vec<String> = formats.split('\u{1f}').map(str::to_owned).collect();
            let has_text: bool = row.get(8).map_err(sql_error)?;
            let omitted: String = row.get(5).map_err(sql_error)?;
            let omitted: Vec<String> = serde_json::from_str(&omitted).map_err(|_| unavailable())?;
            result.summaries.push(ClipSummary {
                id: row.get::<_, i64>(0).map_err(sql_error)?.to_string(),
                captured_at_ms: row.get(1).map_err(sql_error)?,
                kind: if link {
                    "link"
                } else if !has_text && formats.iter().any(|n| n == "PNG") {
                    "png"
                } else {
                    "text"
                }
                .into(),
                preview: row.get(2).map_err(sql_error)?,
                format_names: formats,
                omitted_format_count: omitted.len() as u64,
                payload_bytes: u64::try_from(row.get::<_, i64>(6).map_err(sql_error)?)
                    .map_err(|_| unavailable())?,
                source_process: row.get(3).map_err(sql_error)?,
                source_confidence: row.get(4).map_err(sql_error)?,
                favorited: row.get(10).map_err(sql_error)?,
            });
        }
        drop(rows);
        drop(statement);
        // Never rescan the table to decide whether the last cursor exists.
        loop {
            result.next_cursor = if more {
                let last = result.summaries.last().ok_or_else(unavailable)?;
                Some(ListCursor {
                    normalized_query: request.query.clone(),
                    favorites_only: request.favorites_only,
                    upper_id: upper.to_string(),
                    last_captured_at_ms: last.captured_at_ms,
                    last_id: last.id.clone(),
                })
            } else {
                None
            };
            if serde_json::to_vec(&result)
                .map_err(|_| unavailable())?
                .len()
                <= MAX_PAGE_JSON_BYTES
            {
                break;
            }
            result.summaries.pop().ok_or_else(unavailable)?;
            more = true;
        }
        parse_list_clips_result(&serde_json::to_value(&result).map_err(|_| unavailable())?)
            .map_err(|_| unavailable())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expired_search_is_discarded_before_start_or_mid_scan_without_poisoning_writes() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let mut store = Store::open_in_memory().unwrap();
        // Plenty of valid rows for more than one SQLite progress callback.
        for i in 0..80 {
            store
                .insert(&crate::store::Snapshot {
                    capture_id: format!("item-{i}"),
                    captured_at_ms: i,
                    source_process: None,
                    source_confidence: crate::store::SourceConfidence::Unknown,
                    omitted_formats: vec![],
                    payloads: vec![crate::store::Payload {
                        format_name: "CF_UNICODETEXT".into(),
                        data: vec![65, 0, 0, 0],
                    }],
                })
                .unwrap();
        }
        let req =
            parse_list_clips_request(&serde_json::json!({"request_id":"1","query":"missing"}))
                .unwrap();
        let expired = || true;
        let err = store
            .search_while_current(&req, &Filters::default(), expired)
            .unwrap_err();
        assert_eq!(err.code, crate::contracts::ErrorCode::Timeout);
        // Independently count visited rows. A timeout only checked after a
        // complete scan would otherwise look like a successful interruption.
        let visits = Arc::new(AtomicUsize::new(0));
        let rows = visits.clone();
        store
            .conn
            .create_scalar_function("pf_all", -1, FunctionFlags::SQLITE_UTF8, move |_| {
                rows.fetch_add(1, Ordering::Relaxed);
                Ok(false)
            })
            .unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let count = calls.clone();
        let err = store
            .search_while_current(&req, &Filters::default(), move || {
                count.fetch_add(1, Ordering::SeqCst) >= 2
            })
            .unwrap_err();
        assert_eq!(err.code, crate::contracts::ErrorCode::Timeout);
        let total = calls.load(Ordering::SeqCst);
        assert!(total >= 3);
        let interrupted = visits.swap(0, Ordering::Relaxed);
        assert!((1..80).contains(&interrupted), "visited {interrupted} rows");
        assert!(store.conn.is_autocommit());
        assert!(store.set_favorite(1, true, 10).unwrap().0);
        assert_eq!(store.usage().unwrap().favorites, 1);
        assert!(store.list_recent(&req).unwrap().summaries.is_empty());
        assert_eq!(visits.load(Ordering::Relaxed), 80);
        assert_eq!(
            calls.load(Ordering::SeqCst),
            total,
            "no callback leaks into later reads or writes"
        );
    }

    #[test]
    fn connection_local_matching_rejects_views_and_preserves_binary_unicode() {
        let db = Store::open_in_memory().unwrap();
        let conn = &db.conn;
        let query = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, bool>(0));
        assert!(query("SELECT pf_all('A甲é😄',1,'a','甲','é😄')").unwrap());
        assert!(!query("SELECT pf_all('A甲é😄',1,'a','甲','É😄')").unwrap());
        assert!(query("SELECT pf_any('x_%',0,'ABC','_%')").unwrap());
        assert!(!query("SELECT pf_any(NULL,0,'甲')").unwrap());
        assert!(query("SELECT pf_any(1,0,'甲')").is_err());
        assert!(query("SELECT pf_all('a',1)").is_err());
        assert!(query("SELECT pf_all(CAST(x'80' AS TEXT),1,'a')").is_err());
        conn.execute_batch("CREATE VIEW unsafe_filter AS SELECT pf_any('x',0,'x')")
            .unwrap();
        assert!(query("SELECT * FROM unsafe_filter").is_err());
        assert!(query("SELECT pf_any('x',0,'x')").unwrap());
    }
}
