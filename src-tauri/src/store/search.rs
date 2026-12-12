//! Advanced search is opt-in. Neither mode accepts SQL or an FTS query language.
use super::{sql_error, unavailable, Store};
use crate::contracts::{
    parse_list_clips_request, parse_list_clips_result, positive_id_as_i64, ClipSummary,
    ContractError, ContractResult, ListClipsRequest, ListClipsResult, ListCursor,
    JS_SAFE_INTEGER_MAX, MAX_PAGE_JSON_BYTES,
};
use rusqlite::{params_from_iter, types::Value};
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
        for (i, term) in terms.iter().enumerate() {
            sql.push_str(if i == 0 {
                " AND ("
            } else if self.mode == Mode::Any {
                " OR "
            } else {
                " AND "
            });
            if term.bytes().any(|ch| ch.is_ascii_alphabetic()) {
                sql.push_str("instr(lower(c.text_full),?)>0");
            } else {
                sql.push_str("instr(c.text_full,?)>0");
            }
            values.push(term.to_ascii_lowercase().into());
        }
        if !terms.is_empty() {
            sql.push(')');
        }
        Ok(sql)
    }
}

impl Store {
    pub fn search_recent(
        &self,
        request: &ListClipsRequest,
        filters: &Filters,
    ) -> ContractResult<ListClipsResult> {
        let request = parse_list_clips_request(&serde_json::json!({
            "request_id": request.request_id, "query": request.query, "limit": request.limit,
            "cursor": request.cursor, "favorites_only": request.favorites_only
        }))?;
        let tx = self.conn.unchecked_transaction().map_err(sql_error)?;
        let upper: i64 = if let Some(c) = &request.cursor {
            positive_id_as_i64(&c.upper_id)
        } else {
            tx.query_row("SELECT coalesce(max(id),0) FROM clips", [], |r| r.get(0))
                .map_err(sql_error)?
        };
        let mut args = vec![Value::Integer(upper)];
        let mut sql = String::from("SELECT c.id,c.captured_at_ms,c.preview,c.source_process,c.source_confidence,c.omitted_formats_json,c.payload_bytes,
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
        tx.commit().map_err(sql_error)?;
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
