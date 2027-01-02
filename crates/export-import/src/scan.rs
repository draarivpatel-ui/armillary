use crate::json_stream::{JsonObject, JsonObjects};
use crate::normalize::{parse_chatgpt, parse_claude, sha256_hex, ParsedConversation};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek};
use std::path::Path;

pub const EXPORT_ADAPTER_VERSION: &str = "1.0.0";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportService {
    ChatGpt,
    Claude,
}

impl ExportService {
    pub fn agent_id(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt-export",
            Self::Claude => "claude-export",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Self::ChatGpt => "ChatGPT",
            Self::Claude => "Claude",
        }
    }
    pub fn store_namespace(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt-export-history",
            Self::Claude => "claude-export-history",
        }
    }
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt",
            Self::Claude => "claude",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportError {
    pub code: String,
    pub message: String,
}

impl ExportError {
    pub fn plain(message: impl Into<String>) -> Self {
        Self { code: "not_export".into(), message: message.into() }
    }
    pub fn cancelled() -> Self {
        Self { code: "cancelled".into(), message: "Import cancelled.".into() }
    }
    pub fn io(error: std::io::Error) -> Self {
        Self { code: "read_error".into(), message: format!("The file could not be read: {error}") }
    }
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}
impl std::error::Error for ExportError {}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanSummary {
    pub files: u32,
    pub conversations: u32,
    pub damaged: u32,
    pub branch_messages: u32,
    pub bytes: u64,
    #[doc(hidden)]
    pub digest: String,
}

#[derive(Debug, Clone)]
pub struct ScannedConversation {
    pub service: ExportService,
    pub parsed: ParsedConversation,
    pub raw_digest: String,
    pub raw_len: u64,
}

struct ScanState {
    service: Option<ExportService>,
    summary: ScanSummary,
    objects_digest: Sha256,
}

fn classify(value: &Value) -> Option<ExportService> {
    if value.get("chat_messages").is_some() || value.get("messages").is_some() && value.get("uuid").is_some() {
        return Some(ExportService::Claude);
    }
    if value.get("mapping").is_some()
        || value.get("messages").is_some()
        || value.get("conversation_id").is_some()
        || value.get("current_node").is_some()
    {
        return Some(ExportService::ChatGpt);
    }
    None
}

fn scan_json<R: Read>(
    mut reader: R,
    state: &mut ScanState,
    cancel: &dyn Fn() -> bool,
    visit: &mut dyn FnMut(ScannedConversation) -> Result<(), ExportError>,
) -> Result<(), ExportError> {
    for object in JsonObjects::new(&mut reader) {
        if cancel() {
            return Err(ExportError::cancelled());
        }
        let object = object?;
        if matches!(object, JsonObject::TooLarge) {
            state.summary.damaged += 1;
            continue;
        }
        let JsonObject::Value(bytes) = object else { continue };
        state.summary.bytes = state.summary.bytes.saturating_add(bytes.len() as u64);
        state.objects_digest.update(&bytes);
        let value = match serde_json::from_slice::<Value>(&bytes) {
            Ok(value) => value,
            Err(_) => {
                state.summary.damaged += 1;
                continue;
            }
        };
        let Some(service) = classify(&value) else {
            state.summary.damaged += 1;
            continue;
        };
        if let Some(known) = state.service {
            if known != service {
                state.summary.damaged += 1;
                continue;
            }
        } else {
            state.service = Some(service);
        }
        let parsed = match service {
            ExportService::ChatGpt => parse_chatgpt(&value),
            ExportService::Claude => parse_claude(&value),
        };
        let parsed = match parsed {
            Ok(parsed) => parsed,
            Err(_) => {
                state.summary.damaged += 1;
                continue;
            }
        };
        state.summary.conversations += 1;
        state.summary.branch_messages = state.summary.branch_messages.saturating_add(parsed.branch_messages.len() as u32);
        visit(ScannedConversation {
            service,
            raw_digest: sha256_hex(&bytes),
            raw_len: bytes.len() as u64,
            parsed,
        })?;
    }
    // Reach the compressed stream's end too: zip verifies the entry checksum there.
    std::io::copy(&mut reader, &mut std::io::sink()).map_err(ExportError::io)?;
    Ok(())
}

fn is_zip(file: &mut File) -> Result<bool, ExportError> {
    let mut magic = [0; 4];
    let read = file.read(&mut magic).map_err(ExportError::io)?;
    file.seek(std::io::SeekFrom::Start(0)).map_err(ExportError::io)?;
    Ok(read >= 2 && magic[0] == b'P' && magic[1] == b'K')
}

fn scan_zip_archive<R: Read + Seek>(
    zip_file: R,
    state: &mut ScanState,
    cancel: &dyn Fn() -> bool,
    visit: &mut dyn FnMut(ScannedConversation) -> Result<(), ExportError>,
    depth: u32,
    uncompressed: &mut u64,
) -> Result<(), ExportError> {
    let mut archive = zip::ZipArchive::new(zip_file).map_err(|_| ExportError::plain("This zip is not a ChatGPT or Claude export."))?;
    if archive.len() > 10_000 || archive.decompressed_size().unwrap_or(0) > 2 * 1024 * 1024 * 1024 {
        return Err(ExportError::plain("This zip unpacks into far too much for Armillary to read safely."));
    }
    let mut chosen = Vec::new();
    let mut nested = Vec::new();
    for index in 0..archive.len() {
        let Some(Ok(name)) = archive.name_for_index(index) else { continue };
        let path = name.replace('\\', "/");
        let lower = path.to_ascii_lowercase();
        let base = path.rsplit('/').next().unwrap_or(path.as_str()).to_string();
        if base == "conversations.json" {
            chosen.push((0, 0, index));
        } else if let Some(number) = base.strip_prefix("conversations-").and_then(|n| n.strip_suffix(".json")) {
            if !number.is_empty() && number.bytes().all(|b| b.is_ascii_digit()) {
                chosen.push((1, number.parse::<u64>().unwrap_or(u64::MAX), index));
            }
        } else if depth == 0 && lower.ends_with(".zip") {
            let priority = if lower.contains("user online activity/") { 0 } else { 1 };
            nested.push((priority, index));
        }
    }
    chosen.sort_by_key(|(kind, number, index)| (*kind, *number, *index));
    if chosen.is_empty() {
        nested.sort_unstable();
        let Some((_, index)) = nested.first().copied() else {
            return Err(ExportError::plain("This zip is not a ChatGPT or Claude export."));
        };
        let mut reader = archive.by_index(index).map_err(|_| ExportError::plain("This zip uses a compression Armillary cannot read."))?;
        let cap = 256 * 1024 * 1024u64;
        if reader.size() > cap {
            return Err(ExportError::plain("This zip unpacks into far too much for Armillary to read safely."));
        }
        let mut bytes = Vec::new();
        reader.by_ref().take(cap + 1).read_to_end(&mut bytes).map_err(ExportError::io)?;
        if bytes.len() as u64 > cap {
            return Err(ExportError::plain("This zip unpacks into far too much for Armillary to read safely."));
        }
        drop(reader);
        return scan_zip_archive(std::io::Cursor::new(bytes), state, cancel, visit, depth + 1, uncompressed);
    }
    state.summary.files = state.summary.files.saturating_add(chosen.len() as u32);
    for (_, _, index) in chosen {
        if cancel() {
            return Err(ExportError::cancelled());
        }
        let reader = archive.by_index(index).map_err(|_| ExportError::plain("This zip uses a compression Armillary cannot read."))?;
        *uncompressed = uncompressed.saturating_add(reader.size());
        if *uncompressed > 1024 * 1024 * 1024 {
            return Err(ExportError::plain("This zip unpacks into far too much for Armillary to read safely."));
        }
        scan_json(reader, state, cancel, visit)?;
    }
    Ok(())
}

/// Read a chosen export file as a stream and call `visit` for every sound conversation.
/// Damaged conversations are counted and skipped. Nothing is written or copied.
pub fn scan_export(
    path: &Path,
    cancel: &dyn Fn() -> bool,
    mut visit: impl FnMut(ScannedConversation) -> Result<(), ExportError>,
) -> Result<ScanSummary, ExportError> {
    if cancel() {
        return Err(ExportError::cancelled());
    }
    let mut file = File::open(path).map_err(ExportError::io)?;
    let mut state = ScanState { service: None, summary: ScanSummary::default(), objects_digest: Sha256::new() };
    if is_zip(&mut file)? {
        let mut uncompressed = 0u64;
        scan_zip_archive(file, &mut state, cancel, &mut visit, 0, &mut uncompressed)?;
    } else {
        state.summary.files = 1;
        scan_json(&mut file, &mut state, cancel, &mut visit)?;
    }
    if state.service.is_none() {
        return Err(ExportError::plain("This file is not a ChatGPT or Claude export."));
    }
    state.summary.digest = format!("{:x}", state.objects_digest.finalize());
    Ok(state.summary)
}
