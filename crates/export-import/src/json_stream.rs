use crate::scan::{ExportError, TOO_LARGE};
use std::io::Read;

// Frame each element separately. A serde error in one balanced element must not
// hide the next one. Bound both bytes and structural tokens before allocating a DOM.
const MAX_ITEM: usize = 8 * 1024 * 1024;
const MAX_TOKENS: usize = 200_000;

// Retry only failed records. Preserve valid UTF-16 pairs, escaped backslashes
// and the original bytes used for the checkpoint. Serde still checks the JSON.
pub fn parse_item(bytes: &[u8]) -> serde_json::Value {
    if let Ok(value) = serde_json::from_slice(bytes) {
        return value;
    }
    let unit = |i: usize| {
        let escape = bytes.get(i..i + 6)?.strip_prefix(b"\\u")?;
        u16::from_str_radix(std::str::from_utf8(escape).ok()?, 16).ok()
    };
    let mut repaired = None;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'\\' {
            i += 1;
            continue;
        }
        match unit(i) {
            Some(0xd800..=0xdbff) if matches!(unit(i + 6), Some(0xdc00..=0xdfff)) => i += 12,
            Some(0xd800..=0xdfff) => {
                let copy = repaired.get_or_insert_with(|| bytes.to_vec());
                copy[i..i + 6].copy_from_slice(b"\\ufffd");
                i += 6;
            }
            _ => i += 2,
        }
    }
    repaired.and_then(|data| serde_json::from_slice(&data).ok()).unwrap_or_default()
}

pub fn read_array(
    mut input: impl Read,
    remaining: &mut u64,
    cancel: &dyn Fn() -> bool,
    mut visit: impl FnMut(Option<&[u8]>) -> Result<(), ExportError>,
) -> Result<(), ExportError> {
    let invalid = || ExportError::plain("The conversation list is incomplete or damaged.");
    let mut buffer = [0; 32 * 1024];
    let mut item = Vec::new();
    let (mut started, mut ended, mut comma) = (false, false, false);
    let (mut quoted, mut escaped, mut oversized) = (false, false, false);
    let (mut depth, mut tokens) = (0usize, 0usize);
    loop {
        if cancel() {
            return Err(ExportError::cancelled());
        }
        let n = input.read(&mut buffer).map_err(ExportError::io)?;
        if n == 0 {
            return if ended { Ok(()) } else { Err(invalid()) };
        }
        *remaining = remaining.checked_sub(n as u64).ok_or_else(|| ExportError::plain(TOO_LARGE))?;
        for &b in &buffer[..n] {
            if !quoted && item.is_empty() && b.is_ascii_whitespace() {
                continue;
            }
            if !started {
                if b != b'[' {
                    return Err(ExportError::plain("This file is not a ChatGPT or Claude export."));
                }
                started = true;
                continue;
            }
            if ended {
                return Err(invalid());
            }
            if quoted {
                if escaped {
                    escaped = false;
                } else if b == b'\\' {
                    escaped = true;
                } else if b == b'"' {
                    quoted = false;
                }
            } else if depth == 0 && matches!(b, b',' | b']') {
                if item.is_empty() && (comma || b == b',') {
                    return Err(invalid());
                }
                if !item.is_empty() {
                    if cancel() {
                        return Err(ExportError::cancelled());
                    }
                    visit((!oversized).then_some(item.as_slice()))?;
                    item.clear();
                    tokens = 0;
                    oversized = false;
                }
                comma = b == b',';
                ended = !comma;
                continue;
            } else {
                match b {
                    b'"' => quoted = true,
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => depth = depth.checked_sub(1).ok_or_else(invalid)?,
                    _ => {}
                }
                if matches!(b, b',' | b'{' | b'[' | b':') {
                    tokens += 1;
                }
            }
            oversized |= item.len() == MAX_ITEM || tokens > MAX_TOKENS || depth > 120;
            if !oversized {
                item.push(b);
            }
        }
    }
}
