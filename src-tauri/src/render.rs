//! Literal, bounded rendering. Only the stored template is parsed.
use crate::contracts::{ContractError, ContractResult, ErrorCode};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Params = BTreeMap<String, String>;
const MAX_OUTPUT: usize = 1024 * 1024;
const MATERIAL: &str = "材料";

fn invalid() -> ContractError {
    ContractError::invalid_input("invalid template or parameters")
}

fn parts<'a>(
    body: &'a str,
    mut visit: impl FnMut(&'a str, Option<&'a str>) -> ContractResult<()>,
) -> ContractResult<()> {
    if body.len() > 32 * 1024 || body.contains('\0') {
        return Err(invalid());
    }
    let mut rest = body;
    let mut material = false;
    let mut keys = BTreeSet::new();
    while let Some((literal, tail)) = rest.split_once("{{") {
        let (slot, next) = tail.split_once("}}").ok_or_else(invalid)?;
        let key = slot.trim();
        if literal.contains("}}")
            || key.is_empty()
            || key.chars().count() > 40
            || !key.chars().all(|c| {
                c.is_ascii_alphanumeric() || c == '_' || ('\u{4e00}'..='\u{9fff}').contains(&c)
            })
        {
            return Err(invalid());
        }
        if key == MATERIAL {
            material = true;
        } else {
            keys.insert(key);
            if keys.len() > 64 {
                return Err(invalid());
            }
        }
        visit(literal, Some(key))?;
        rest = next;
    }
    if !material || rest.contains("}}") {
        return Err(invalid());
    }
    visit(rest, None)
}

pub(crate) fn validate_template(body: &str) -> ContractResult<()> {
    parts(body, |_, _| Ok(()))
}

fn append(out: &mut String, text: &str) -> ContractResult<()> {
    if text.len() > MAX_OUTPUT - out.len() {
        return Err(ContractError::new(
            ErrorCode::CapacityExceeded,
            "output exceeds 1 MiB",
        ));
    }
    out.push_str(text);
    Ok(())
}

// A preview is also a promise that this exact text fits the native copy path.
fn checked_output(text: String) -> ContractResult<String> {
    if text.encode_utf16().count() >= crate::contracts::MAX_TEXT_FORMAT_BYTES / 2 {
        return Err(ContractError::new(
            ErrorCode::CapacityExceeded,
            "clipboard text too large",
        ));
    }
    Ok(text)
}

pub(crate) fn render<'a>(
    items: impl IntoIterator<Item = &'a str>,
    template: Option<&str>,
    params: &Params,
) -> ContractResult<String> {
    if params.len() > 64
        || params
            .values()
            .any(|v| v.len() > 32768 || v.trim().is_empty() || v.contains('\0'))
    {
        return Err(invalid());
    }
    let mut material = String::new();
    for (i, item) in items.into_iter().enumerate() {
        if i > 0 {
            append(&mut material, "\n\n")?;
        }
        append(&mut material, item)?;
    }
    if material.trim().is_empty() || material.contains('\0') {
        return Err(ContractError::invalid_input("empty or invalid material"));
    }
    let Some(body) = template else {
        return if params.is_empty() {
            checked_output(material)
        } else {
            Err(invalid())
        };
    };
    let mut out = String::new();
    let mut used = BTreeSet::new();
    parts(body, |literal, slot| {
        append(&mut out, literal)?;
        match slot {
            None => Ok(()),
            Some(MATERIAL) => append(&mut out, &material),
            Some(name) => {
                used.insert(name);
                append(&mut out, params.get(name).ok_or_else(invalid)?)
            }
        }
    })?;
    if used.len() != params.len() {
        return Err(invalid());
    }
    checked_output(out)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_preserves_exact_order_and_literal_content() {
        assert_eq!(
            render(["a\r\n", "{{材料}}"], None, &Params::new()).unwrap(),
            "a\r\n\n\n{{材料}}"
        );
        assert!(render([" "], None, &Params::new()).is_err());
    }

    #[test]
    fn substitution_is_single_pass_even_for_code_and_repeated_parameters() {
        let params = Params::from([("任务_1".into(), "{{材料}}".into())]);
        let text = render(
            ["code {{任务_1}}", "中文"],
            Some("{{ 任务_1 }}\n{{材料}}\n{{任务_1}}"),
            &params,
        )
        .unwrap();
        assert_eq!(text, "{{材料}}\ncode {{任务_1}}\n\n中文\n{{材料}}");
    }

    #[test]
    fn malformed_or_ambient_inputs_are_rejected() {
        for body in [
            "",
            "{{用户}}",
            "{{材料}} {{}}",
            "{{材料}} }}",
            "{{材料}} {{x",
            "{{材料}} {{a.b}}",
            "{{{{材料}}}}",
            "{{材料}}\0",
        ] {
            assert!(validate_template(body).is_err(), "{body}");
        }
        assert!(validate_template("{{材料}} {{中文}}").is_ok());
        assert!(render(["x"], Some("{{材料}}{{clipboard}}"), &Params::new()).is_err());
        for (name, value) in [
            ("x", " "),
            ("x", "\0"),
            ("材料", "override"),
            ("extra", "unused"),
        ] {
            let params = Params::from([(name.to_owned(), value.into())]);
            assert!(render(["x"], Some("{{材料}} {{x}}"), &params).is_err());
        }
    }

    #[test]
    fn clipboard_limit_counts_the_trailing_nul_for_each_delivery() {
        let boundary = "a".repeat(MAX_OUTPUT);
        let below = &boundary[1..];
        assert!(render([below], None, &Params::new()).is_ok());
        assert!(render([boundary.as_str()], None, &Params::new()).is_err());
        assert!(render([below], Some("x{{材料}}"), &Params::new()).is_err());
        assert!(render(
            [&format!("é{}", &boundary[2..]) as &str],
            None,
            &Params::new()
        )
        .is_ok());
    }

    #[test]
    fn expansions_stop_at_the_output_budget() {
        assert!(render(
            ["a".repeat(1024 * 1024).as_str()],
            Some("{{材料}}{{材料}}"),
            &Params::new()
        )
        .is_err());
        assert!(render(
            ["x"],
            Some("{{材料}}{{x}}"),
            &Params::from([("x".into(), "a".repeat(32769))])
        )
        .is_err());
    }
}
