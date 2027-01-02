mod json_stream;
mod normalize;
mod scan;

pub use normalize::{export_store, stable_session_id_for, ExportMessage, ParsedConversation};
pub use scan::{scan_export, ExportError, ExportService, ScanSummary, ScannedConversation};

use armillary_model::{Checkpoint, ContentBlock, ImportBatch, ImportMode, ReadStatus, SourceProvenance};
use orrery_archive::{Archive, ArchiveError};
use serde::Serialize;
use std::path::Path;

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportResult {
    pub added: u32,
    pub existing: u32,
    pub grown: u32,
    pub changed: u32,
    pub removed: u32,
    pub damaged: u32,
    pub too_large: u32,
    pub other_answers: u32,
}

impl From<ArchiveError> for ExportError {
    fn from(_: ArchiveError) -> Self {
        Self { code: "archive_failed", message: "Armillary could not save the conversation." }
    }
}

/// An export is a collection of independent snapshots. Its order and shard names
/// can change, so checkpoint each conversation, never its position in the file.
fn store(
    archive: &Archive,
    emptied: usize,
    item: ScannedConversation,
    result: &mut ImportResult,
) -> Result<(), ExportError> {
    let id = stable_session_id_for(item.service, &item.parsed.native_id);
    if archive.session_removed(&id)? {
        result.removed += 1;
        return Ok(());
    }
    let agent = item.service.agent();
    let previous = archive.get_session(&id)?;
    let mut source = SourceProvenance {
        store: export_store(item.service),
        source_id: agent.id.clone(),
        adapter_id: agent.id,
        adapter_version: "1.1.0".into(),
        source_path: format!("conversations/{id}"),
        file_identity: id.clone(),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: item.raw_len,
            records: item.parsed.messages.len() as u64,
            digest: item.raw_digest,
        },
    };
    if let Some(prior) = archive.source_checkpoint(&source.key())? {
        source.generation = prior.generation;
        source.checkpoint.revision = prior.checkpoint.revision + 1;
        source.checkpoint.offset = source.checkpoint.offset.max(prior.checkpoint.offset);
    }
    let mut chat = normalize::normalize(item.parsed, source.clone());
    if let Some(old) = &previous {
        // Compare the overlap before classifying even a shorter or same-length copy.
        let kept = archive.session_messages(&id)?;
        // Only a known older reading of this source can gain blocks. IDs alone
        // cannot distinguish a better reading from an edit that reused an ID.
        let upgrade = old.provenance.adapter_version == "1.0.0"
            && old.provenance.key() == source.key()
            && chat.messages.len() >= kept.len()
            && kept.iter().all(|m| m.native_id.is_some());
        let same_record = old.provenance.checkpoint.digest == source.checkpoint.digest;
        let retains = |old: &ContentBlock, new: &ContentBlock| match (old, new) {
            // A longer string could be an edit. Only fill it out from identical source bytes.
            (ContentBlock::Text { text: a }, ContentBlock::Text { text: b }) if same_record => b.starts_with(a),
            _ => old == new,
        };
        let mut grows = chat.messages.len() > kept.len();
        for (before, now) in kept.into_iter().zip(&mut chat.messages) {
            if before.native_id != now.native_id || before.role != now.role {
                result.changed += 1;
                return Ok(());
            }
            if before.blocks != now.blocks {
                // Every saved part must still be here in order, including repeated blocks.
                let mut blocks = now.blocks.iter();
                if !upgrade || !before.blocks.iter().all(|old| blocks.any(|new| retains(old, new))) {
                    result.changed += 1;
                    return Ok(());
                }
                grows = true;
            }
            now.at = before.at;
        }
        if !grows {
            result.existing += 1;
            return Ok(());
        }
        chat.session.title = old.title.clone().or(chat.session.title);
        chat.session.started_at = old.started_at.or(chat.session.started_at);
    }
    let batch = ImportBatch {
        source,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions: vec![chat],
        diagnostics: vec![],
        live_updates: vec![],
    };
    let saved = archive.import_batch_since(&batch, emptied)?;
    if !saved.stored_sessions.contains(&id) {
        if archive.session_removed(&id)? {
            result.removed += 1;
        } else {
            result.damaged += 1;
        }
    } else if previous.is_some() {
        result.grown += 1;
    } else {
        result.added += 1;
    }
    Ok(())
}

pub fn import_export(
    archive: &Archive,
    path: &Path,
    cancel: &dyn Fn() -> bool,
    progress: &dyn Fn(u32),
) -> Result<ImportResult, ExportError> {
    let emptied = archive.emptied();
    let mut result = ImportResult::default();
    let mut registered = Vec::new();
    let mut read = 0;
    progress(0);
    let summary = scan_export(path, cancel, |item| {
        if !registered.contains(&item.service) {
            archive.register_agent(&item.service.agent())?;
            registered.push(item.service);
        }
        store(archive, emptied, item, &mut result)?;
        read += 1;
        if read % 50 == 0 {
            progress(read);
        }
        Ok(())
    })?;
    result.damaged += summary.damaged;
    result.too_large = summary.too_large;
    result.other_answers = summary.other_answers;
    Ok(result)
}
