//! Manual history transformations. Never read the clipboard or evaluate markup.
use crate::contracts::{ContractError, ContractResult, MAX_TEXT_FORMAT_BYTES};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Rule {
    PlainText,
    HtmlToText,
    Trim,
    CollapseBlankLines,
    TabsToSpaces,
    StripTracking,
}

fn invalid() -> ContractError {
    ContractError::invalid_input("invalid cleaning rules, empty text or clipboard limit exceeded")
}

fn check_text(text: &str) -> ContractResult<()> {
    // The clipboard includes a UTF-16 terminator. Reject large strings before copying them.
    if text.len() > MAX_TEXT_FORMAT_BYTES * 3 / 2
        || text.contains('\0')
        || text.trim().is_empty()
        || text.encode_utf16().count() >= MAX_TEXT_FORMAT_BYTES / 2
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn transform(text: &str, rules: &[Rule]) -> ContractResult<String> {
    transform_inner(text, rules, None)
}

pub(crate) fn transform_before(text: &str, rules: &[Rule], deadline: Instant) -> ContractResult<String> {
    transform_inner(text, rules, Some(deadline))
}

fn transform_inner(text: &str, rules: &[Rule], deadline: Option<Instant>) -> ContractResult<String> {
    use Rule::*;
    if rules.is_empty()
        || rules.len() > 5
        || (rules.contains(&PlainText) && rules.len() != 1)
        || rules
            .iter()
            .enumerate()
            .any(|(i, rule)| rules[..i].contains(rule))
    {
        return Err(invalid());
    }
    check_text(text)?;
    // The checkbox order, never the order of user clicks, defines the transformation.
    let mut result = if rules.contains(&HtmlToText) {
        html_text(text, deadline)?
    } else {
        text.to_owned()
    };
    if rules.contains(&Trim) {
        result = result.trim().to_owned();
    }
    if rules.contains(&CollapseBlankLines) {
        result = collapse_blank_lines(&result);
    }
    if rules.contains(&TabsToSpaces) {
        let units = result.encode_utf16().count() + result.matches('\t').count() * 3;
        if units >= MAX_TEXT_FORMAT_BYTES / 2 {
            return Err(invalid());
        }
        result = result.replace('\t', "    ");
    }
    if rules.contains(&StripTracking) {
        result = strip_tracking(&result);
    }
    check_text(&result)?;
    Ok(result)
}

fn collapse_blank_lines(mut text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut previous_blank = false;
    while !text.is_empty() {
        let end = text.find(['\r', '\n']).unwrap_or(text.len());
        let rest = &text[end..];
        let newline = if rest.starts_with("\r\n") {
            2
        } else {
            usize::from(!rest.is_empty())
        };
        let blank = text[..end].trim().is_empty();
        if !(previous_blank && blank) {
            result.push_str(&text[..end + newline]);
        }
        previous_blank = blank;
        text = &rest[newline..];
    }
    result
}

fn strip_tracking(text: &str) -> String {
    // Only whitespace separates candidates. Apostrophes and punctuation can
    // occur before a signature in the same URL, e.g. name=O'Reilly&sig=...
    let mut result = String::with_capacity(text.len());
    for part in text.split_inclusive(char::is_whitespace) {
        let start = part.trim_start_matches(|c| "([（{<\"'“‘".contains(c));
        let link = start.trim_end_matches(|c: char| {
            c.is_whitespace() || ">\"'”’，。！？、；)）]},.!;".contains(c)
        });
        result.push_str(&part[..part.len() - start.len()]);
        append_link(&mut result, link);
        result.push_str(&start[link.len()..]);
    }
    result
}

fn append_link(out: &mut String, link: &str) {
    let (without_fragment, fragment) = link.split_at(link.find('#').unwrap_or(link.len()));
    let Some((base, query)) = without_fragment.split_once('?') else {
        out.push_str(link);
        return;
    };
    let (scheme, authority_path) = base.split_once("://").unwrap_or_default();
    // The URL parser can silently repair malformed schemes and escapes.
    // Avoid guessing about query delimiters, nested links or surrounding prose.
    if !(scheme.eq_ignore_ascii_case("http") || scheme.eq_ignore_ascii_case("https"))
        || authority_path.is_empty()
        || authority_path.starts_with('/')
        || link.contains('\\')
        || query.contains("://")
        || query.contains(|c| ";<>\"“”‘’，。！？、；".contains(c))
        || link.match_indices('%').any(|(i, _)| {
            !link
                .as_bytes()
                .get(i + 1..i + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit))
        })
    {
        out.push_str(link);
        return;
    }
    let Ok(url) = tauri::Url::parse(link) else {
        out.push_str(link);
        return;
    };
    // Decode names for the safety check (including %73ig). Never serialize the parsed
    // URL: doing so can change an unrelated path, port, query encoding or fragment.
    let sensitive = url.query_pairs().any(|(key, _)| {
        let key = key.to_ascii_lowercase();
        matches!(
            key.as_str(),
            "sig"
                | "sign"
                | "signature"
                | "token"
                | "access_token"
                | "auth"
                | "auth_key"
                | "expires"
                | "hmac"
                | "policy"
                | "key-pair-id"
                | "awsaccesskeyid"
                | "ossaccesskeyid"
                | "code"
        ) || key.starts_with("x-amz-")
            || key.starts_with("x-goog-")
            || key.starts_with("x-oss-")
            || key.ends_with("_signature")
            || key.ends_with("-signature")
    });
    if sensitive || !url.has_host() || !url.username().is_empty() || url.password().is_some() {
        out.push_str(link);
        return;
    }
    out.push_str(base);
    let mut separator = '?';
    for pair in query.split('&') {
        let key = pair.split_once('=').map_or(pair, |(key, _)| key);
        if key.eq_ignore_ascii_case("spm")
            || key.eq_ignore_ascii_case("from")
            || key
                .get(..4)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("utm_"))
        {
            continue;
        }
        out.push(separator);
        out.push_str(pair);
        separator = '&';
    }
    out.push_str(fragment);
}

fn html_text(text: &str, deadline: Option<Instant>) -> ContractResult<String> {
    use html5ever::tendril::StrTendril;
    use html5ever::tokenizer::{
        states::RawKind, BufferQueue, CharacterTokens, StartTag, TagToken, Token, TokenSink,
        TokenSinkResult, Tokenizer,
    };
    use std::cell::{Cell, RefCell};

    #[derive(Default)]
    struct Extract {
        output: RefCell<String>,
        hidden: RefCell<Option<(html5ever::LocalName, usize)>>,
        block_break: Cell<bool>,
    }

    impl TokenSink for Extract {
        type Handle = ();
        fn process_token(&self, token: Token, _: u64) -> TokenSinkResult<()> {
            match token {
                CharacterTokens(s) if self.hidden.borrow().is_none() => {
                    let mut out = self.output.borrow_mut();
                    if self.block_break.replace(false)
                        && !out.is_empty()
                        && !out.ends_with('\n')
                        && !s.starts_with('\n')
                    {
                        out.push('\n');
                    }
                    out.push_str(&s);
                }
                TagToken(tag) => {
                    let opening = tag.kind == StartTag;
                    let name = tag.name.as_ref();
                    let mut hidden = self.hidden.borrow_mut();
                    if let Some((outer, depth)) = &mut *hidden {
                        if *outer == tag.name {
                            if opening {
                                *depth += 1;
                            } else if *depth == 1 {
                                *hidden = None;
                            } else {
                                *depth -= 1;
                            }
                        }
                    } else if opening
                        && matches!(name, "head" | "script" | "style" | "template" | "noscript")
                    {
                        *hidden = Some((tag.name.clone(), 1));
                    } else if name == "br" && opening {
                        self.output.borrow_mut().push('\n');
                    } else if matches!(
                        name,
                        "p" | "div"
                            | "li"
                            | "ul"
                            | "ol"
                            | "tr"
                            | "td"
                            | "th"
                            | "pre"
                            | "hr"
                            | "blockquote"
                            | "section"
                            | "article"
                            | "header"
                            | "footer"
                            | "main"
                            | "h1"
                            | "h2"
                            | "h3"
                            | "h4"
                            | "h5"
                            | "h6"
                    ) {
                        self.block_break.set(true);
                    }
                    if opening {
                        match name {
                            "script" => return TokenSinkResult::RawData(RawKind::ScriptData),
                            "style" => return TokenSinkResult::RawData(RawKind::Rawtext),
                            "textarea" | "title" => {
                                return TokenSinkResult::RawData(RawKind::Rcdata)
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            TokenSinkResult::Continue
        }
    }

    // Tokenization alone creates no DOM and cannot fetch resources. Bound work
    // even when one malformed tag holds thousands of attributes.
    let parser = Tokenizer::new(Extract::default(), Default::default());
    let queue = BufferQueue::default();
    let html_deadline = Instant::now() + Duration::from_secs(1);
    let deadline = deadline.map_or(html_deadline, |outer| outer.min(html_deadline));
    let mut remaining = text;
    while !remaining.is_empty() {
        if Instant::now() >= deadline {
            return Err(ContractError::new(
                crate::contracts::ErrorCode::Timeout,
                "HTML conversion timed out",
            ));
        }
        let (chunk, tail) = remaining.split_at(remaining.floor_char_boundary(1024));
        queue.push_back(StrTendril::from_slice(chunk));
        let _ = parser.feed(&queue);
        remaining = tail;
    }
    parser.end();
    Ok(parser.sink.output.into_inner())
}

#[cfg(test)]
mod tests {
    use super::{Rule::*, *};

    #[test]
    fn plain_text_is_literal_and_rules_are_strict() {
        let literal = " \r\n<b>原文</b>&amp;\t{{材料}} 😺\r\n";
        assert_eq!(transform(literal, &[PlainText]).unwrap(), literal);
        for rules in [&[][..], &[PlainText, Trim], &[Trim, Trim]] {
            assert!(transform(literal, rules).is_err());
        }
        let names = r#"["plain_text","html_to_text","trim","collapse_blank_lines","tabs_to_spaces","strip_tracking"]"#;
        assert_eq!(
            serde_json::from_str::<Vec<Rule>>(names).unwrap(),
            [
                PlainText,
                HtmlToText,
                Trim,
                CollapseBlankLines,
                TabsToSpaces,
                StripTracking
            ]
        );
        assert!(serde_json::from_str::<Rule>(r#""script""#).is_err());
    }

    #[test]
    fn validates_utf16_limits_before_and_after_cleaning() {
        let exact = "a".repeat(MAX_TEXT_FORMAT_BYTES / 2 - 1);
        assert_eq!(transform(&exact, &[PlainText]).unwrap(), exact);
        assert!(transform(&(exact + " "), &[Trim]).is_err());
        assert!(transform(&"😺".repeat(MAX_TEXT_FORMAT_BYTES / 4), &[PlainText]).is_err());
        assert!(transform(
            &("a".to_string() + &"\t".repeat(MAX_TEXT_FORMAT_BYTES / 8)),
            &[TabsToSpaces]
        )
        .is_err());
        for invalid in ["", "\u{3000}\r\n", "a\0b"] {
            assert!(transform(invalid, &[PlainText]).is_err());
        }
    }

    #[test]
    fn fixed_order_preserves_indentation_line_endings_and_literal_text() {
        let source = " \u{3000}甲\r\n\r\n \r\n\t\r\n\t乙\r\n";
        for rules in [
            [Trim, CollapseBlankLines, TabsToSpaces],
            [TabsToSpaces, Trim, CollapseBlankLines],
        ] {
            assert_eq!(transform(source, &rules).unwrap(), "甲\r\n\r\n    乙");
        }
        assert_eq!(
            transform("甲\n\n\n乙\r\r\r丙", &[CollapseBlankLines]).unwrap(),
            "甲\n\n乙\r\r丙"
        );
        assert_eq!(
            transform("<x>\t探针", &[TabsToSpaces]).unwrap(),
            "<x>    探针"
        );
    }

    #[test]
    fn html_only_extracts_text_and_decodes_entities_once() {
        let html = r#"<head><title>隐藏</title></head><p>A &amp; <b>乙</b></p><!--ignored--><script>if (x < 2) { print("NO") }</script><style>.bad{}</style><template>NO</template><div>&lt;img&gt;<br>😺 &amp;lt;<img src="file:///missing"></div>"#;
        assert_eq!(
            transform(html, &[HtmlToText]).unwrap(),
            "A & 乙\n<img>\n😺 &lt;"
        );
        assert!(transform("<script>alert(1)</script>", &[HtmlToText]).is_err());
        assert_eq!(
            transform(
                "<p> https://example.test/?a=1&amp;from=feed </p>",
                &[StripTracking, Trim, HtmlToText]
            )
            .unwrap(),
            "https://example.test/?a=1"
        );
    }

    #[test]
    fn signed_links_are_checked_as_whole_tokens_before_stripping_any_query_pairs() {
        for link in [
            "https://e.test/?utm_source=x&name=O'Reilly&sig=abc",
            "https://e.test/?utm_source=x&name=O’Reilly&%73ignature=abc",
            "https://e.test/?from=feed&name=甲，乙&X-Amz-Signature=abc",
            "https://e.test/?utm_source=x;sig=abc",
            "https://e.test/?utm_source=x&amp;token=abc",
            "https://e.test/?utm_source=x，另见https://e.test/?sig=abc",
            "https://e.test/?from=feed&name=%xx",
            "https:///ambiguous?from=x",
        ] {
            let input = format!("访问 {link} 完成");
            assert_eq!(transform(&input, &[StripTracking]).unwrap(), input);
        }
        let input = "https://e.test/?utm_source=x&name=O'Reilly#Book%20Title https://e.test/?spm=a";
        assert_eq!(
            transform(input, &[StripTracking]).unwrap(),
            "https://e.test/?name=O'Reilly#Book%20Title https://e.test/"
        );
    }

    #[test]
    fn tracking_removal_preserves_original_query_encoding_fragments_and_other_text() {
        let input = "见 https://EXAMPLE.test:443/%2f?UTM_Source=x&b=one+two&spm=1&b=%2f&from=t#utm_x=keep，另见 (http://e.test?utm_medium=post)。\n?utm_x=raw";
        assert_eq!(transform(input, &[StripTracking]).unwrap(),
            "见 https://EXAMPLE.test:443/%2f?b=one+two&b=%2f#utm_x=keep，另见 (http://e.test)。\n?utm_x=raw");
        for key in [
            "sig",
            "X-Amz-Signature",
            "X-Goog-Algorithm",
            "token",
            "%73ignature",
            "auth_key",
            "expires",
        ] {
            let signed = format!("https://e.test/download?from=a&{key}=a%2fb#p");
            assert_eq!(transform(&signed, &[StripTracking]).unwrap(), signed);
        }
        for unchanged in [
            "ftp://e.test/?from=1",
            "https://e.test/#?from=1",
            "https://e.test/?utm=keep&from_id=keep",
            "javascript:thing?from=1",
        ] {
            assert_eq!(transform(unchanged, &[StripTracking]).unwrap(), unchanged);
        }
    }
}
