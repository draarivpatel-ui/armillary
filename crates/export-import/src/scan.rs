use crate::json_stream::read_array;
use crate::normalize::{parse, ParsedConversation};
use armillary_model::Agent;
use orrery_adapters::boundary::{digest, ReadBoundary};
use serde_json::Value;
use std::fs::Metadata;
use std::io::Read;
use std::path::Path;
use zip::unstable::read::ZipIterable;

pub(crate) const TOO_LARGE: &str = "This export is too large to read safely.";
const NOT_EXPORT: &str = "This file is not a ChatGPT or Claude export.";
const NOT_ZIP: &str = "This zip is not a ChatGPT or Claude export.";
const CHANGED: &str = "The export changed while being read, so the import stopped.";
const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExportService {
    ChatGpt,
    Claude,
}

impl ExportService {
    pub fn agent(self) -> Agent {
        let (id, name, vendor, family) = match self {
            Self::ChatGpt => ("chatgpt-export", "ChatGPT export", "OpenAI", "openai"),
            Self::Claude => ("claude-export", "Claude export", "Anthropic", "anthropic"),
        };
        Agent {
            id: id.into(),
            name: name.into(),
            vendor: vendor.into(),
            family: family.into(),
            kind: "cloud".into(),
        }
    }
    pub fn store_namespace(self) -> &'static str {
        match self {
            Self::ChatGpt => "chatgpt-export-history",
            Self::Claude => "claude-export-history",
        }
    }
}

#[derive(Debug)]
pub struct ExportError {
    pub code: &'static str,
    pub message: &'static str,
}

impl ExportError {
    pub(crate) fn plain(message: &'static str) -> Self {
        Self { code: "invalid_input", message }
    }
    pub(crate) fn cancelled() -> Self {
        Self { code: "cancelled", message: "Import cancelled. Finished conversations stay in the archive." }
    }
    pub(crate) fn io(_: std::io::Error) -> Self {
        Self::plain("The export could not be read or is damaged.")
    }
}

#[derive(Debug, Default)]
pub struct ScanSummary {
    pub files: u32,
    pub conversations: u32,
    pub damaged: u32,
    pub other_answers: u32,
}

pub struct ScannedConversation {
    pub service: ExportService,
    pub parsed: ParsedConversation,
    pub raw_digest: String,
    pub raw_len: u64,
}

fn unchanged(path: &Path, before: &Metadata) -> Result<(), ExportError> {
    let now = path.metadata().map_err(|_| ExportError::plain(CHANGED))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if now.dev() != before.dev() || now.ino() != before.ino() {
            return Err(ExportError::plain(CHANGED));
        }
    }
    if before.len() != now.len() || before.modified().ok() != now.modified().ok() {
        return Err(ExportError::plain(CHANGED));
    }
    Ok(())
}

fn shard(name: &str) -> Option<u32> {
    let base = name.rsplit('/').next()?;
    if base == "conversations.json" {
        return Some(0);
    }
    let n = base.strip_prefix("conversations-")?.strip_suffix(".json")?;
    n.bytes().all(|b| b.is_ascii_digit()).then(|| n.parse().ok())?
}

/// Open only the chosen file, once. A replacement at its path cannot supply any bytes.
pub fn scan_export(
    path: &Path,
    cancel: &dyn Fn() -> bool,
    mut visit: impl FnMut(ScannedConversation) -> Result<(), ExportError>,
) -> Result<ScanSummary, ExportError> {
    if cancel() {
        return Err(ExportError::cancelled());
    }
    let ext = path.extension().and_then(|s| s.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "zip" | "json") || !path.is_file() {
        return Err(ExportError::plain("Choose a .json or .zip export file."));
    }
    let parent = path.parent().ok_or_else(|| ExportError::plain(NOT_EXPORT))?;
    let source = ReadBoundary::new(&[parent.to_owned()])
        .and_then(|root| root.open(path))
        .map_err(|_| ExportError::plain("Armillary cannot open this file."))?;
    let before = source.metadata;
    if before.len() > if ext == "zip" { 2 * GIB } else { GIB } {
        return Err(ExportError::plain(TOO_LARGE));
    }
    let mut summary = ScanSummary::default();
    let mut recognized = false;
    let mut remaining = GIB;
    let mut scan = |input: &mut dyn Read| {
        summary.files += 1;
        read_array(input, &mut remaining, cancel, |bytes| {
            if summary.conversations + summary.damaged >= 100_000 {
                return Err(ExportError::plain(TOO_LARGE));
            }
            let value = serde_json::from_slice::<Value>(bytes).unwrap_or(Value::Null);
            let service = if value["mapping"].is_object() {
                Some(ExportService::ChatGpt)
            } else if value["chat_messages"].is_array() {
                Some(ExportService::Claude)
            } else {
                None
            };
            recognized |= service.is_some();
            let Some((service, parsed)) = service.and_then(|s| parse(s, &value).map(|chat| (s, chat))) else {
                summary.damaged += 1;
                return Ok(());
            };
            unchanged(path, &before)?;
            summary.conversations += 1;
            summary.other_answers += parsed.other_answers;
            visit(ScannedConversation { service, parsed, raw_digest: digest(bytes), raw_len: bytes.len() as u64 })
        })
    };
    if ext == "zip" {
        // ZipArchive builds an index before len() can reject it. Walk the directory
        // lazily instead, keeping only the selected headers in numeric order.
        let mut archive =
            ZipIterable::try_new(source.file, Default::default()).map_err(|_| ExportError::plain(NOT_ZIP))?;
        if archive.len() > 10_000 {
            return Err(ExportError::plain(TOO_LARGE));
        }
        let files = archive.files().map_err(|_| ExportError::plain(NOT_ZIP))?;
        let mut chosen = Vec::new();
        let mut first = None;
        let mut total = 0u64;
        let mut size = 0u64;
        for file in files.by_ref() {
            if cancel() {
                return Err(ExportError::cancelled());
            }
            let file = file.map_err(|_| ExportError::plain(NOT_ZIP))?;
            let start = file.central_header_start();
            total = total.saturating_add(file.size());
            if start - *first.get_or_insert(start) > 8 * 1024 * 1024 || total > 2 * GIB {
                return Err(ExportError::plain(TOO_LARGE));
            }
            if let Some(n) = file.name().ok().and_then(|name| shard(&name)) {
                size = size.saturating_add(file.size());
                if size > GIB {
                    return Err(ExportError::plain(TOO_LARGE));
                }
                chosen.push((n, file));
            }
        }
        if chosen.is_empty() {
            return Err(ExportError::plain(NOT_ZIP));
        }
        chosen.sort_by_key(|(n, _)| *n);
        for (_, file) in chosen {
            if cancel() {
                return Err(ExportError::cancelled());
            }
            let mut entry = file
                .with_reader(files.reader_mut(), Default::default())
                .map_err(|_| ExportError::plain("This zip uses an unsupported format."))?;
            scan(&mut entry)?;
        }
    } else {
        scan(&mut { source.file })?;
    }
    unchanged(path, &before)?;
    if !recognized {
        return Err(ExportError::plain(NOT_EXPORT));
    }
    Ok(summary)
}
