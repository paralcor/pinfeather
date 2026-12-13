//! Rules for reusing the immutable Unicode text of history entries.
use super::{HostRuntime, SharedRuntime};
use crate::{
    clean_text::{self, Rule as Action},
    config::{read_settings, replace_settings, stage_settings, ReplaceError},
    contracts::{compare_windows_paths, ContractError, ContractResult, ErrorCode},
    store::Store,
};
use serde::{Deserialize, Serialize};
use std::{
    borrow::Cow,
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

const FILE_NAME: &str = "automatic-cleaning.json";
const MAX_RULES: usize = 16;
const MAX_MATCH_UNITS: usize = 256;
const MAX_SAMPLE_UNITS: usize = 16_384;
const UNREADABLE: &str = "自动清洗设置不可用。请退出后核对 automatic-cleaning.json，再重新启动。";
const CHANGED: &str = "自动清洗设置文件已改变或无法核对。请退出后核对 automatic-cleaning.json，再重新启动。";

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Any,
    Text,
    Link,
    Html,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    enabled: bool,
    source: String,
    kind: Kind,
    contains: String,
    action: Action,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    schema_version: u8,
    enabled: bool,
    rules: Vec<Rule>,
}

impl Default for Settings {
    fn default() -> Self {
        Self { schema_version: 1, enabled: false, rules: Vec::new() }
    }
}

fn valid_source(source: &str) -> bool {
    source.is_empty()
        || (source.trim() == source
            && source.encode_utf16().count() <= MAX_MATCH_UNITS
            && source.rsplit_once('.').is_some_and(|(name, ext)| {
                !name.is_empty() && ext.eq_ignore_ascii_case("exe")
            })
            && !source.contains(|c: char| c.is_control() || r#"\/:*?"<>|"#.contains(c)))
}

fn invalid_settings() -> ContractError {
    ContractError::invalid_input("invalid automatic cleaning rule or version")
}

fn cleaning_failure() -> ContractError {
    ContractError::new(ErrorCode::CleaningFailed, "automatic cleaning could not be applied")
}

fn busy() -> ContractError {
    ContractError::new(ErrorCode::Busy, "automatic cleaning settings are busy")
}

fn check_deadline(deadline: Instant) -> ContractResult<()> {
    if Instant::now() >= deadline {
        return Err(ContractError::new(ErrorCode::Timeout, "automatic cleaning expired"));
    }
    Ok(())
}

fn is_single_http_link(text: &str) -> bool {
    let text = text.trim();
    let Some((scheme, rest)) = text.split_once("://") else { return false; };
    (scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        && !rest.starts_with('/')
        && !text.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '\\' | '<' | '>'))
        && tauri::Url::parse(text).is_ok_and(|url| url.has_host())
}

struct Input<'a> {
    text: &'a str,
    source: Option<&'a str>,
    has_html: bool,
    html: Option<&'a [u8]>,
}

struct Applied<'a> {
    text: Cow<'a, str>,
    matched: Vec<usize>,
}

impl Settings {
    fn validate(&self) -> ContractResult<()> {
        if self.schema_version != 1 || self.rules.len() > MAX_RULES
            || self.rules.iter().any(|rule| {
                !valid_source(&rule.source)
                    || rule.contains.encode_utf16().count() > MAX_MATCH_UNITS
                    || rule.contains.contains(['\0', '\r', '\n'])
                    || rule.action == Action::PlainText
            })
        {
            return Err(invalid_settings());
        }
        Ok(())
    }

    fn applies(&self) -> bool {
        self.enabled && self.rules.iter().any(|rule| rule.enabled)
    }

    fn apply<'a>(&self, input: Input<'a>, deadline: Instant) -> ContractResult<Applied<'a>> {
        let mut applied = Applied { text: Cow::Borrowed(input.text), matched: Vec::new() };
        if !self.applies() {
            return Ok(applied);
        }
        // Classify only when needed, and use the original content for every match.
        let mut kind = None;
        for (index, rule) in self.rules.iter().enumerate().filter(|(_, rule)| rule.enabled) {
            check_deadline(deadline)?;
            if rule.kind != Kind::Any && rule.kind != *kind.get_or_insert_with(|| {
                if input.has_html { Kind::Html } else if is_single_http_link(input.text) { Kind::Link } else { Kind::Text }
            }) {
                continue;
            }
            if !rule.source.is_empty() {
                let matches = input.source
                    .map(|path| path.rsplit(['\\', '/']).next().unwrap_or(path))
                    .map(|name| compare_windows_paths(name, &rule.source))
                    .transpose().map_err(|_| cleaning_failure())?;
                if matches != Some(true) {
                    continue;
                }
            }
            if !input.text.contains(&rule.contains) {
                continue;
            }
            // This action explicitly starts from the captured HTML when available.
            let source = if rule.action == Action::HtmlToText && input.has_html {
                html_fragment(input.html.ok_or_else(cleaning_failure)?)?
            } else {
                applied.text.as_ref()
            };
            applied.text = Cow::Owned(clean_text::transform_before(source, &[rule.action], deadline)
                .map_err(|error| if error.code == ErrorCode::Timeout { error } else { cleaning_failure() })?);
            applied.matched.push(index);
        }
        check_deadline(deadline)?;
        Ok(applied)
    }
}

fn html_fragment(bytes: &[u8]) -> ContractResult<&str> {
    let bytes = bytes.split(|byte| *byte == 0).next().unwrap_or_default();
    if !bytes.starts_with(b"Version:") {
        return std::str::from_utf8(bytes).map_err(|_| cleaning_failure());
    }
    // CF_HTML uses byte offsets. The selected fragment excludes the header,
    // SourceURL, and surrounding context.
    let header_end = bytes[..bytes.len().min(4096)].iter()
        .position(|byte| *byte == b'<').ok_or_else(cleaning_failure)?;
    let offset = |field: &str| {
        let header = std::str::from_utf8(&bytes[..header_end]).ok()?;
        let mut found = header.lines().filter_map(|line| line.strip_prefix(field));
        let value = found.next()?.trim().parse::<usize>().ok()?;
        found.next().is_none().then_some(value)
    };
    let start = offset("StartFragment:").filter(|start| *start >= header_end).ok_or_else(cleaning_failure)?;
    let end = offset("EndFragment:").ok_or_else(cleaning_failure)?;
    let fragment = bytes.get(start..end).ok_or_else(cleaning_failure)?;
    std::str::from_utf8(fragment).map_err(|_| cleaning_failure())
}

#[derive(Debug, Serialize)]
pub(crate) struct Snapshot {
    revision: u32,
    settings: Settings,
    error: Option<&'static str>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SaveRequest {
    revision: u32,
    settings: Settings,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PreviewRequest {
    settings: Settings,
    sample: Sample,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Sample {
    text: String,
    source: String,
    html: Option<String>,
}

#[derive(Debug, Serialize)]
pub(crate) struct Preview {
    text: String,
    matched: Vec<usize>,
}

impl PreviewRequest {
    pub(crate) fn preview(self) -> ContractResult<Preview> {
        self.settings.validate()?;
        if !valid_source(&self.sample.source) || self.sample.text.is_empty()
            || !valid_sample(&self.sample.text)
            || self.sample.html.as_deref().is_some_and(|html| !valid_sample(html))
        {
            return Err(ContractError::invalid_input("invalid automatic cleaning sample"));
        }
        let input = Input {
            text: &self.sample.text,
            source: (!self.sample.source.is_empty()).then_some(self.sample.source.as_str()),
            has_html: self.sample.html.is_some(),
            html: self.sample.html.as_deref().map(str::as_bytes),
        };
        let result = self.settings.apply(input, Instant::now() + Duration::from_secs(2))?;
        Ok(Preview { text: result.text.into_owned(), matched: result.matched })
    }
}

fn valid_sample(sample: &str) -> bool {
    sample.encode_utf16().count() <= MAX_SAMPLE_UNITS && !sample.contains('\0')
}

#[derive(Default)]
pub(super) struct Config {
    path: Option<PathBuf>,
    expected: Option<Vec<u8>>,
    settings: Arc<Settings>,
    revision: u32,
    error: Option<&'static str>,
}

impl Config {
    pub(super) fn load(directory: Option<&Path>) -> Self {
        let Some(directory) = directory else { return Self::default(); };
        let path = directory.join(FILE_NAME);
        let mut config = Self { path: Some(path.clone()), ..Self::default() };
        match read_settings(&path) {
            Ok(None) => {}
            Ok(Some(bytes)) => {
                if let Ok(settings) = serde_json::from_slice::<Settings>(&bytes) {
                    if settings.validate().is_ok() {
                        config.settings = Arc::new(settings);
                        config.expected = Some(bytes);
                        return config;
                    }
                }
                config.error = Some(UNREADABLE);
            }
            Err(_) => config.error = Some(UNREADABLE),
        }
        config
    }

    fn snapshot(&self) -> Snapshot {
        Snapshot { revision: self.revision, settings: self.settings.as_ref().clone(), error: self.error }
    }

    fn save(&mut self, request: SaveRequest, closing: impl Fn() -> bool) -> ContractResult<Snapshot> {
        if let Some(error) = self.error {
            return Err(ContractError::new(ErrorCode::StorageUnavailable, error));
        }
        if request.revision != self.revision {
            return Err(ContractError::new(ErrorCode::TargetChanged, "automatic cleaning settings changed"));
        }
        request.settings.validate()?;
        if *self.settings == request.settings {
            return Ok(self.snapshot());
        }
        let revision = self.revision.checked_add(1).ok_or_else(busy)?;
        let path = self.path.as_ref().ok_or_else(|| {
            ContractError::new(ErrorCode::StorageUnavailable, "automatic cleaning settings directory unavailable")
        })?;
        let save_error = || ContractError::new(ErrorCode::StorageUnavailable, "automatic cleaning settings could not be saved");
        let serialized = serde_json::to_vec_pretty(&request.settings).map_err(|_| save_error())?;
        let staged = stage_settings(path, "automatic-cleaning", serialized).map_err(|_| save_error())?;
        if closing() {
            return Err(busy());
        }
        match replace_settings(path, &mut self.expected, &staged) {
            Ok(()) => {
                self.settings = Arc::new(request.settings);
                self.revision = revision;
                Ok(self.snapshot())
            }
            Err(ReplaceError::Retained) => Err(save_error()),
            Err(ReplaceError::Changed | ReplaceError::Indeterminate) => {
                self.error = Some(CHANGED);
                Err(ContractError::new(ErrorCode::StorageUnavailable, CHANGED))
            }
        }
    }
}

impl HostRuntime {
    pub(crate) fn automatic_cleaning_settings(&self) -> ContractResult<Snapshot> {
        let config = self.shared.automatic_cleaning.try_lock().map_err(|_| busy())?;
        Ok(config.snapshot())
    }

    pub(crate) fn save_automatic_cleaning(&self, request: SaveRequest) -> ContractResult<Snapshot> {
        let closing = || self.shared.closing.closing();
        if closing() {
            return Err(busy());
        }
        self.shared.automatic_cleaning.try_lock().map_err(|_| busy())?.save(request, closing)
    }
}

impl SharedRuntime {
    pub(super) fn cleaning_policy(&self) -> ContractResult<Option<Arc<Settings>>> {
        let config = self.automatic_cleaning.try_lock().map_err(|_| busy())?;
        if config.error.is_some() {
            return Err(cleaning_failure());
        }
        Ok(config.settings.applies().then(|| config.settings.clone()))
    }
}

impl Settings {
    pub(super) fn reuse(&self, store: &Store, id: i64, text: &str, deadline: Instant) -> ContractResult<Option<String>> {
        check_deadline(deadline)?;
        let include_html = self.rules.iter().any(|rule| rule.enabled && rule.action == Action::HtmlToText);
        let metadata = store.get_automatic_cleaning_metadata(id, include_html)?;
        let input = Input {
            text,
            source: metadata.source.as_deref(),
            has_html: metadata.has_html,
            html: metadata.html.as_deref(),
        };
        let result = self.apply(input, deadline)?;
        Ok(match result.text {
            Cow::Owned(cleaned) if cleaned != text => Some(cleaned),
            _ => None,
        })
    }
}

pub(super) fn encode(text: &str) -> Vec<u8> {
    text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(action: Action, kind: Kind, source: &str, contains: &str) -> Rule {
        Rule { enabled: true, source: source.into(), kind, contains: contains.into(), action }
    }

    fn settings(rules: Vec<Rule>) -> Settings {
        Settings { enabled: true, rules, ..Settings::default() }
    }

    fn fixture() -> PathBuf {
        let root = PathBuf::from(std::env::var_os("PINFEATHER_TEST_DATA_ROOT").expect("isolated test root required"));
        assert!(root.is_absolute());
        let dir = root.join(format!("cleaning-settings-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        dir
    }

    #[test]
    fn automatic_cleaning_settings_save_reload_reject_stale_and_preserve_other_bytes() {
        let dir = fixture();
        let path = dir.join(FILE_NAME);
        let mut config = Config::load(Some(&dir));
        assert!(!config.snapshot().settings.enabled);
        assert!(!path.exists());

        let draft = settings(vec![rule(Action::Trim, Kind::Text, "EDITOR.EXE", "正文")]);
        let saved = config.save(SaveRequest { revision: 0, settings: draft.clone() }, || false).unwrap();
        assert_eq!(saved.revision, 1);
        assert_eq!(saved.settings, draft);
        let prior = std::fs::read(&path).unwrap();
        assert_eq!(Config::load(Some(&dir)).snapshot().settings, draft);

        let stale = SaveRequest { revision: 0, settings: Settings::default() };
        assert_eq!(config.save(stale, || false).unwrap_err().code, ErrorCode::TargetChanged);
        let invalid = SaveRequest { revision: 1, settings: settings(vec![rule(Action::Trim, Kind::Any, "C:\\bad.exe", "")]) };
        assert_eq!(config.save(invalid, || false).unwrap_err().code, ErrorCode::InvalidInput);
        let cancelled = SaveRequest { revision: 1, settings: Settings::default() };
        assert_eq!(config.save(cancelled, || true).unwrap_err().code, ErrorCode::Busy);
        assert_eq!(std::fs::read(&path).unwrap(), prior);
        assert_eq!(config.snapshot().settings, draft);

        let external = b"invalid external contents";
        std::fs::write(&path, external).unwrap();
        let request = SaveRequest { revision: 1, settings: Settings::default() };
        assert_eq!(config.save(request, || false).unwrap_err().code, ErrorCode::StorageUnavailable);
        assert!(config.snapshot().error.is_some());
        assert_eq!(std::fs::read(&path).unwrap(), external);

        let mut broken = Config::load(Some(&dir));
        let request = SaveRequest { revision: 0, settings: draft };
        assert_eq!(broken.save(request, || false).unwrap_err().code, ErrorCode::StorageUnavailable);
        assert_eq!(std::fs::read(&path).unwrap(), external);
    }

    #[test]
    fn automatic_cleaning_matches_original_kind_owner_and_literal_and_then_orders_actions() {
        let body = "\tA\t \r\n\r\n\r\nB";
        let mut policy = settings(vec![
            rule(Action::TabsToSpaces, Kind::Text, "编辑器.exe", "\t"),
            rule(Action::CollapseBlankLines, Kind::Text, "编辑器.exe", "\t"),
            rule(Action::Trim, Kind::Link, "", ""),
            rule(Action::HtmlToText, Kind::Html, "", ""),
            rule(Action::Trim, Kind::Text, "other.exe", ""),
        ]);
        policy.rules.push(Rule { enabled: false, ..rule(Action::Trim, Kind::Any, "", "") });
        let run = |policy: &Settings, source| {
            policy.apply(Input { text: body, source, has_html: false, html: None },
                Instant::now() + Duration::from_secs(1)).unwrap()
        };
        let result = run(&policy, Some(r"C:\Synthetic\编辑器.EXE"));
        assert_eq!(result.text, "    A     \r\n\r\nB");
        assert_eq!(result.matched, [0, 1]);
        assert_eq!(run(&policy, None).text, body);

        let link = "  https://e.test/?x=%2B  ";
        let result = policy.apply(Input { text: link, source: None, has_html: false, html: None },
            Instant::now() + Duration::from_secs(1)).unwrap();
        assert_eq!(result.text, "https://e.test/?x=%2B");
        assert_eq!(result.matched, [2]);

        let input = Input { text: "正文", source: None, has_html: true, html: Some(b"<b>body</b>") };
        assert_eq!(policy.apply(input, Instant::now() + Duration::from_secs(1)).unwrap().text, "body");
        policy.enabled = false;
        assert_eq!(run(&policy, Some(r"C:\Synthetic\编辑器.exe")).text, body);

        let mut ordered = settings(vec![
            rule(Action::Trim, Kind::Any, "", ""),
            rule(Action::CollapseBlankLines, Kind::Any, "", ""),
        ]);
        let run_ordered = |policy: &Settings| {
            policy.apply(Input { text: " \n\t\nC\n  \n\t", source: None, has_html: false, html: None },
                Instant::now() + Duration::from_secs(1)).unwrap()
        };
        // Compare trim before HTML extraction with trim applied to extracted text.
        ordered.rules[1] = rule(Action::HtmlToText, Kind::Any, "", "");
        let extract = |policy: &Settings| {
            policy.apply(Input { text: " original ", source: None, has_html: true, html: Some(b"<p> C </p>") },
                Instant::now() + Duration::from_secs(1)).unwrap()
        };
        assert_eq!(extract(&ordered).text, " C ");
        ordered.rules.swap(0, 1);
        assert_eq!(extract(&ordered).text, "C");
        assert_eq!(run_ordered(&ordered).text, "C");
    }

    #[test]
    fn automatic_cleaning_preview_uses_cf_html_fragment_and_rejects_invalid_offsets_and_rules() {
        fn header(start: usize, end: usize) -> String {
            format!("Version:1.0\r\nStartFragment:{start:010}\r\nEndFragment:{end:010}\r\nSourceURL:https://context.test\r\n")
        }
        let prefix = "<html><body>context<!--StartFragment-->";
        let fragment = "<p>片羽 &amp; 安全</p><script>hidden</script>";
        let suffix = "<!--EndFragment-->context</body></html>";
        let start = header(0, 0).len() + prefix.len();
        let end = start + fragment.len();
        let cf_html = header(start, end) + prefix + fragment + suffix;
        let policy = || settings(vec![rule(Action::HtmlToText, Kind::Html, "web.exe", "原文")]);
        let preview = |html: String| PreviewRequest {
            settings: policy(),
            sample: Sample { source: "WEB.EXE".into(), text: "原文".into(), html: Some(html) },
        }.preview();
        let result = preview(cf_html.clone()).unwrap();
        assert_eq!(result.text, "片羽 & 安全");
        assert_eq!(result.matched, [0]);
        for invalid in [
            cf_html.replace(&format!("{start:010}"), "0000000002"),
            cf_html.replace(&format!("{end:010}"), "9999999999"),
            cf_html.replace("EndFragment:", "OtherOffset:"),
        ] {
            assert_eq!(preview(invalid).unwrap_err().code, ErrorCode::CleaningFailed);
        }
        let mut invalid = policy();
        invalid.rules[0].action = Action::PlainText;
        assert_eq!(invalid.validate().unwrap_err().code, ErrorCode::InvalidInput);
        assert!(serde_json::from_value::<SaveRequest>(serde_json::json!({
            "revision": 0, "settings": policy(), "unexpected": true,
        })).is_err());
    }
}
