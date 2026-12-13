//! Only locally validated PNG bytes become markup. User text, including fake
//! placeholders, is always literal. No HTML or original BLOB crosses IPC.
use super::{render_at, Params, Snapshot};
use crate::{
    contracts::{ContractError, ContractResult, ErrorCode},
    store::library::Item,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde::Serialize;
use std::collections::HashMap;

const MAX_HTML: usize = 24 * 1024 * 1024;
const MAX_IMAGES: usize = 100;
const PREFIX: &str = "<html><head><meta charset=\"utf-8\"><meta http-equiv=\"Content-Security-Policy\" content=\"default-src 'none'; img-src data:; style-src 'unsafe-inline'\"><title>片羽 · 图文</title></head><body><!--StartFragment-->";
const SUFFIX: &str = "<!--EndFragment--></body></html>";
const WRAP: &str = "<div style=\"white-space:pre-wrap;overflow-wrap:anywhere\">";
const IMG: &str = "<img style=\"max-width:100%;height:auto\" alt=\"";
const SRC: &str = "\" src=\"data:image/png;base64,";

#[derive(Clone, Serialize)]
pub(crate) struct ImageSlot {
    pub item_id: String,
    // The WebView indexes JS strings by UTF-16 code unit. CF_HTML indexes
    // UTF-8 bytes. Both offsets are derived from a single pass over the text.
    offset: usize,
    #[serde(skip)]
    start: usize,
    #[serde(skip)]
    end: usize,
}

pub(crate) struct Document {
    pub text: String,
    pub images: Vec<ImageSlot>,
}

fn large() -> ContractError {
    ContractError::new(ErrorCode::CapacityExceeded, "rich material exceeds output limits")
}

pub(crate) fn document(
    items: &[Item],
    template: Option<&str>,
    params: &Params,
    snapshot: Option<&Snapshot<'_>>,
) -> ContractResult<Document> {
    let mut slots = Vec::new();
    let mut position = 0;
    let mut fields = Vec::with_capacity(items.len());
    let mut encoded = 0;
    for item in items {
        let text = if let Some(png) = &item.png {
            let label = format!("[图片 {}]", slots.len() + 1);
            slots.push((position, label.len(), &item.id));
            encoded += png.bytes.div_ceil(3) * 4;
            std::borrow::Cow::Owned(label)
        } else {
            std::borrow::Cow::Borrowed(item.text.as_str())
        };
        position += text.len() + 2;
        fields.push(text);
    }

    let mut images = Vec::new();
    let mut payload = 0;
    let text = render_at(fields.iter().map(|f| f.as_ref()), template, params, snapshot, |base| {
        payload += encoded;
        if images.len() + slots.len() > MAX_IMAGES || payload > MAX_HTML {
            return Err(large());
        }
        for &(delta, length, item_id) in &slots {
            let start = base + delta;
            images.push(ImageSlot { item_id: item_id.clone(), offset: 0, start, end: start + length });
        }
        Ok(())
    })?;
    if !images.is_empty() {
        let (mut last, mut units) = (0, 0);
        for image in &mut images {
            units += text[last..image.start].encode_utf16().count();
            image.offset = units;
            last = image.start;
        }
        // Include both wrappers and the longer clipboard header in the preview budget.
        let size = header(0, 0, 0, 0).len() + PREFIX.len() + WRAP.len() + "</div>".len() + SUFFIX.len()
            + 1 + text.chars().map(|c| escape(c).map_or(c.len_utf8(), str::len)).sum::<usize>()
            + images.len() * (IMG.len() + SRC.len() + "\">".len()) + payload;
        if size > MAX_HTML { return Err(large()); }
    }
    Ok(Document { text, images })
}

fn escape(c: char) -> Option<&'static str> {
    match c {
        '&' => Some("&amp;"),
        '<' => Some("&lt;"),
        '>' => Some("&gt;"),
        '"' => Some("&quot;"),
        '\'' => Some("&#39;"),
        '\r' => Some("&#13;"),
        _ => None,
    }
}

fn literal(out: &mut String, text: &str) {
    for c in text.chars() {
        match escape(c) {
            Some(entity) => out.push_str(entity),
            None => out.push(c),
        }
    }
}

fn header(start: usize, end: usize, first: usize, last: usize) -> String {
    format!("Version:1.0\r\nStartHTML:{start:010}\r\nEndHTML:{end:010}\r\nStartFragment:{first:010}\r\nEndFragment:{last:010}\r\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::library::PngRef;

    #[test]
    fn secure_media_repeated_delivery_decodes_once_but_checks_full_animation() {
        let source = crate::png_clip::private_animation(128);
        let items: Vec<_> = (0..3).map(|index| Item {
            id: index.to_string(), text: String::new(),
            png: Some(PngRef { id: "same".into(), bytes: source.len(), crc32: 0 }),
        }).collect();
        let mut data: HashMap<_, _> = items.iter().map(|i| (i.id.clone(), source.clone())).collect();
        let doc = document(&items, Some("{{材料}}{{材料}}"), &Params::new(), None).unwrap();
        let html = doc.render_html(&data, false, || false).unwrap();
        crate::png_clip::check_delivered_animation(std::str::from_utf8(&html).unwrap(), 6);
        assert_eq!(doc.render_html(&data, true, || true).unwrap_err().code, ErrorCode::Busy);
        data.insert("1".into(), crate::png_clip::corrupt_fdat_crc_test_png());
        assert_eq!(doc.render_html(&data, false, || false).unwrap_err().code, ErrorCode::InvalidInput);
        data.insert("1".into(), crate::png_clip::private_animation(127));
        data.insert("2".into(), crate::png_clip::private_animation(2));
        assert_eq!(doc.render_html(&data, false, || false).unwrap_err().code, ErrorCode::CapacityExceeded);
    }

    #[test]
    fn mixed_materials_limit_images_by_expanded_bytes_and_count_before_loading() {
        let mut image = Item {
            id: "one".into(), text: String::new(),
            png: Some(PngRef { id: "blob".into(), bytes: crate::contracts::MAX_PNG_BYTES, crc32: 0 }),
        };
        let render = |image: &Item, count| {
            document(std::slice::from_ref(image), Some(&"{{材料}}".repeat(count)), &Params::new(), None)
        };
        assert!(render(&image, 2).is_ok());
        assert!(matches!(render(&image, 3), Err(e) if e.code == ErrorCode::CapacityExceeded));
        image.png.as_mut().unwrap().bytes = 100;
        assert_eq!(render(&image, 100).unwrap().images.len(), 100);
        assert!(matches!(render(&image, 101), Err(e) if e.code == ErrorCode::CapacityExceeded));
    }
}

impl Document {
    pub(crate) fn render_html(&self, data: &HashMap<String, Vec<u8>>, clipboard: bool, closing: impl Fn() -> bool) -> ContractResult<Vec<u8>> {
        let mut out = if clipboard { header(0, 0, 0, 0) } else { "<!doctype html>".into() };
        let start = out.len();
        out.push_str(PREFIX);
        let first = out.len();
        out.push_str(WRAP);
        let mut budget = crate::png_clip::DecodeBudget::default();
        let mut encoded = HashMap::new();
        let mut previous = 0;
        for slot in &self.images {
            literal(&mut out, &self.text[previous..slot.start]);
            out.push_str(IMG);
            out.push_str(&self.text[slot.start..slot.end]);
            out.push_str(SRC);
            let png = data.get(&slot.item_id).ok_or_else(|| ContractError::invalid_input("missing material image"))?;
            if closing() {
                return Err(ContractError::new(ErrorCode::Busy, "material delivery cancelled"));
            }
            // Cache by exact bytes: repeated template slots and board copies
            // decode once. Each occurrence still counts against the HTML limit.
            let clean = match encoded.entry(png.as_slice()) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    budget.charge(png)?;
                    e.insert(crate::png_clip::delivery_png(png)?)
                }
            };
            if out.len() + clean.len().div_ceil(3) * 4 > MAX_HTML { return Err(large()); }
            STANDARD.encode_string(clean, &mut out);
            out.push_str("\">");
            previous = slot.end;
        }
        literal(&mut out, &self.text[previous..]);
        out.push_str("</div>");
        let last = out.len();
        out.push_str(SUFFIX);
        if clipboard {
            out.replace_range(..start, &header(start, out.len(), first, last));
            out.push('\0');
        }
        if out.len() > MAX_HTML { return Err(large()); }
        Ok(out.into_bytes())
    }
}
