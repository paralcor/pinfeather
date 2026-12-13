//! Versioned application payload inside an authenticated record. Size and
//! count are checked before allocating. This format cannot encode a process,
//! HTML, a filesystem path field, a clipboard command or an existing item ID.
use super::{capacity, denied, invalid, ContractResult, Payload, Snapshot, SourceConfidence};
use crate::contracts::{MAX_PNG_BYTES, MAX_TEXT_FORMAT_BYTES};
use crate::sharing::contains_ascii_token;

const CLIP: &[u8; 4] = b"PF1C";
const COLLECTION: &[u8; 4] = b"PF1M";
const MAX_SIZE: usize = 16 * 1024 * 1024;
const MAX_ITEM_TEXT: usize = 256 * 1024;
const MAX_ITEMS: usize = 100;
const TEXT: u8 = 1;
const PNG: u8 = 2;

pub(crate) fn is_collection(bytes: &[u8]) -> bool {
    bytes.starts_with(COLLECTION)
}

pub(super) enum Part<'a> {
    Text(&'a str),
    Png(&'a [u8]),
}

pub(super) struct Packet<'a> {
    pub name: Option<&'a str>,
    pub parts: Vec<Part<'a>>,
}

fn field<'a>(input: &mut &'a [u8]) -> ContractResult<&'a [u8]> {
    let size = u32::from_be_bytes(input.split_off(..4).ok_or_else(invalid)?.try_into().unwrap()) as usize;
    input.split_off(..size).ok_or_else(invalid)
}

fn string(data: &[u8]) -> ContractResult<&str> {
    let value = std::str::from_utf8(data).map_err(|_| invalid())?;
    if value.contains('\0') { return Err(invalid()); }
    if contains_ascii_token(data) { return Err(denied()); }
    Ok(value)
}

pub(super) fn decode(mut input: &[u8]) -> ContractResult<Packet<'_>> {
    if input.len() > super::MAX_BODY_BYTES { return Err(capacity()); }
    let name = match input.split_off(..4).ok_or_else(invalid)? {
        tag if tag == CLIP => None,
        tag if tag == COLLECTION => {
            let raw = field(&mut input)?;
            if raw.len() > 320 { return Err(invalid()); }
            let title = string(raw)?;
            if title.trim().is_empty() || title.chars().count() > 80 || title.chars().any(char::is_control) {
                return Err(invalid());
            }
            Some(title)
        }
        _ => return Err(invalid()),
    };
    let count = *input.split_off_first().ok_or_else(invalid)? as usize;
    if count == 0 || count > if name.is_some() { MAX_ITEMS } else { 2 } {
        return Err(invalid());
    }
    let mut size = 0;
    let mut text_size = 0;
    let mut parts = Vec::with_capacity(count);
    let mut last = 0;
    for _ in 0..count {
        let kind = *input.split_off_first().ok_or_else(invalid)?;
        if name.is_none() && kind <= last { return Err(invalid()); }
        last = kind;
        let data = field(&mut input)?;
        size += data.len();
        if size > MAX_SIZE { return Err(capacity()); }
        match kind {
            TEXT => {
                let value = string(data)?;
                text_size += data.len();
                if name.is_some() {
                    if data.len() > MAX_ITEM_TEXT || text_size > 4 * 1024 * 1024 { return Err(capacity()); }
                    if value.trim().is_empty() { return Err(invalid()); }
                } else if value.is_empty() || value.encode_utf16().count() >= MAX_TEXT_FORMAT_BYTES / 2 {
                    return Err(invalid());
                }
                parts.push(Part::Text(value));
            }
            PNG => {
                if data.is_empty() || data.len() > MAX_PNG_BYTES { return Err(invalid()); }
                // Compressed bytes are still untrusted. The consumer validates
                // every image before it can be committed to either store.
                parts.push(Part::Png(data));
            }
            _ => return Err(invalid()),
        }
    }
    if !input.is_empty() { return Err(invalid()); }
    Ok(Packet { name, parts })
}

pub(super) struct Builder {
    bytes: Vec<u8>,
    count_at: usize,
    size: usize,
    budget: crate::png_clip::DecodeBudget,
}

impl Builder {
    pub fn new(name: Option<&str>) -> ContractResult<Self> {
        let mut bytes = Vec::new();
        if let Some(value) = name {
            if value.len() > 320 { return Err(invalid()); }
            bytes.extend_from_slice(COLLECTION);
            bytes.extend_from_slice(&(value.len() as u32).to_be_bytes());
            bytes.extend_from_slice(value.as_bytes());
        } else {
            bytes.extend_from_slice(CLIP);
        }
        let count_at = bytes.len();
        bytes.push(0);
        Ok(Self { bytes, count_at, size: 0, budget: Default::default() })
    }

    fn push(&mut self, tag: u8, data: &[u8]) -> ContractResult<()> {
        if self.bytes[self.count_at] as usize == MAX_ITEMS || data.len() > MAX_SIZE - self.size {
            return Err(capacity());
        }
        self.size += data.len();
        self.bytes[self.count_at] += 1;
        self.bytes.push(tag);
        self.bytes.extend_from_slice(&(data.len() as u32).to_be_bytes());
        self.bytes.extend_from_slice(data);
        Ok(())
    }

    pub fn text(&mut self, value: &str) -> ContractResult<()> {
        self.push(TEXT, value.as_bytes())
    }

    pub fn image(&mut self, data: &[u8]) -> ContractResult<()> {
        self.budget.charge(data)?;
        let visible = crate::png_clip::delivery_png(data)?;
        if visible.len() > MAX_PNG_BYTES { return Err(capacity()); }
        self.push(PNG, &visible)
    }

    pub fn finish(self) -> ContractResult<Vec<u8>> {
        decode(&self.bytes)?;
        Ok(self.bytes)
    }
}

pub(super) fn history(packet: Packet<'_>, capture_id: String, now: i64) -> ContractResult<Snapshot> {
    let mut payloads = Vec::with_capacity(packet.parts.len());
    for part in packet.parts {
        payloads.push(match part {
            Part::Text(text) => Payload { format_name: "CF_UNICODETEXT".into(),
                data: text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect() },
            Part::Png(data) => {
                crate::png_clip::validate(data)?;
                Payload { format_name: "PNG".into(), data: data.to_vec() }
            }
        });
    }
    Ok(Snapshot {
        capture_id, captured_at_ms: now, source_process: None,
        source_confidence: SourceConfidence::Unknown, omitted_formats: vec![], payloads,
    })
}
