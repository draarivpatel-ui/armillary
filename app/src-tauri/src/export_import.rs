use armillary_model::{Agent, Checkpoint, ImportBatch, ImportMode, ReadStatus, SourceProvenance};
use orrery_archive::Archive;
use orrery_export_import::{
    export_store, normalized_sessions, scan_export, stable_session_id_for, ExportError, ExportService,
    ScannedConversation, EXPORT_ADAPTER_VERSION, IMPORT_CHUNK,
};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use crate::archive_api::{app_data_dir_of, consent, ApiError, CoreState};

static EXPORT_CANCEL_EPOCH: AtomicU64 = AtomicU64::new(0);
static EXPORT_IMPORT_LOCK: Mutex<()> = Mutex::new(());
static LAST_PICKED_EXPORT: Mutex<Option<(PathBuf, ExportFilePreview)>> = Mutex::new(None);

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExportPickStatus {
    Preview,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportFilePreview {
    pub path: String,
    pub file_name: String,
    pub service: String,
    pub service_name: String,
    pub conversations: u32,
    pub new_conversations: u32,
    pub first_at: Option<i64>,
    pub last_at: Option<i64>,
    pub damaged: u32,
    pub branch_messages: u32,
    pub files: u32,
    #[serde(skip)]
    pub scan_digest: String,
    #[serde(skip)]
    pub file_len: u64,
    #[serde(skip)]
    pub file_modified_ms: u64,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ExportFilePreviewAnswer {
    pub status: ExportPickStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<ExportFilePreview>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportImportDelta {
    pub conversations_before: u32,
    pub conversations_after: u32,
    pub damaged_before: u32,
    pub damaged_after: u32,
    pub branch_messages_before: u32,
    pub branch_messages_after: u32,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportImportResult {
    pub status: String,
    pub service: String,
    pub service_name: String,
    pub conversations: u32,
    pub stored_conversations: u32,
    pub new_conversations: u32,
    pub reimported_conversations: u32,
    pub branch_sessions: u32,
    pub branch_messages: u32,
    pub damaged: u32,
    pub batches: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub since_preview: Option<ExportImportDelta>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct ExportImportProgress {
    pub phase: String,
    pub service: Option<String>,
    pub conversations: u32,
    pub stored_conversations: u32,
    pub damaged: u32,
}

fn export_error(error: ExportError) -> ApiError {
    if error.code == "cancelled" {
        ApiError { code: "cancelled".into(), message: "Import cancelled.".into() }
    } else if error.code == "read_error" {
        ApiError::import_failed(error.message)
    } else {
        ApiError::invalid(error.message)
    }
}

fn valid_export_path(path: &Path) -> Result<(), ApiError> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if ext != "json" && ext != "zip" {
        return Err(ApiError::invalid("Choose a .json or .zip export file."));
    }
    if !path.is_file() {
        return Err(ApiError::invalid("Choose a ChatGPT or Claude export file."));
    }
    Ok(())
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn remember_pick(path: &Path, preview: &ExportFilePreview) {
    *LAST_PICKED_EXPORT.lock().unwrap_or_else(|e| e.into_inner()) = Some((canonical(path), preview.clone()));
}

fn picked_preview(path: &Path) -> Option<ExportFilePreview> {
    let guard = LAST_PICKED_EXPORT.lock().unwrap_or_else(|e| e.into_inner());
    let (picked, preview) = guard.as_ref()?;
    (picked == &canonical(path)).then(|| preview.clone())
}

fn file_identity(path: &Path) -> Result<String, ApiError> {
    let meta = std::fs::metadata(path).map_err(|e| ApiError::import_failed(format!("The file could not be read: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        return Ok(format!("{}:{}:{}", meta.dev(), meta.ino(), meta.len()));
    }
    #[cfg(not(unix))]
    Ok(format!("{}:{}", canonical(path).display(), meta.len()))
}

fn archive_error(error: impl std::fmt::Display) -> ExportError {
    ExportError { code: "archive".into(), message: format!("The archive could not be written: {error}") }
}

pub fn export_preview_core(archive: &Archive, path: &Path) -> Result<ExportFilePreview, ApiError> {
    valid_export_path(path)?;
    let mut service = None;
    let mut ids = Vec::new();
    let mut first_at = None::<i64>;
    let mut last_at = None::<i64>;
    let summary = scan_export(path, &|| false, |item| {
        service = Some(item.service);
        ids.push(item.parsed.native_id.clone());
        let first = item.parsed.started_at.or(item.parsed.updated_at);
        let last = item.parsed.updated_at.or(item.parsed.started_at);
        if let Some(t) = first {
            first_at = Some(first_at.map_or(t, |old| old.min(t)));
        }
        if let Some(t) = last {
            last_at = Some(last_at.map_or(t, |old| old.max(t)));
        }
        Ok(())
    })
    .map_err(export_error)?;
    let service = service.ok_or_else(|| ApiError::invalid("This file is not a ChatGPT or Claude export."))?;
    let mut new_conversations = 0;
    for native_id in &ids {
        let id = stable_session_id_for(service, native_id);
        let present = archive.get_session(&id).map_err(|e| ApiError::archive_failed(e.to_string()))?.is_some();
        let removed = archive.session_removed(&id).map_err(|e| ApiError::archive_failed(e.to_string()))?;
        if !present && !removed {
            new_conversations += 1;
        }
    }
    let meta = std::fs::metadata(path).ok();
    let file_modified_ms = meta
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    Ok(ExportFilePreview {
        path: path.display().to_string(),
        file_name: path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string()),
        service: service.as_str().into(),
        service_name: service.label().into(),
        conversations: summary.conversations,
        new_conversations,
        first_at,
        last_at,
        damaged: summary.damaged,
        branch_messages: summary.branch_messages,
        files: summary.files,
        scan_digest: summary.digest.clone(),
        file_len: meta.as_ref().map(|m| m.len()).unwrap_or(0),
        file_modified_ms,
    })
}

fn combined_digest(items: &[ScannedConversation]) -> String {
    let mut hash = Sha256::new();
    for item in items {
        hash.update(item.raw_digest.as_bytes());
        hash.update(b"\n");
    }
    format!("{:x}", hash.finalize())
}

fn flush_chunk(
    archive: &Archive,
    service: ExportService,
    file_identity: &str,
    chunk_index: u32,
    items: &mut Vec<ScannedConversation>,
    stored: &mut HashSet<String>,
    emptied: usize,
) -> Result<u32, ExportError> {
    if items.is_empty() {
        return Ok(0);
    }
    let records = items.len() as u64;
    let offset = items.iter().map(|i| i.raw_len).sum();
    let digest = combined_digest(items);
    let source_path = format!("{}/part-{chunk_index:05}", service.agent_id());
    let store = export_store(service);
    let key_probe = SourceProvenance {
        store: store.clone(),
        source_id: service.agent_id().into(),
        adapter_id: service.agent_id().into(),
        adapter_version: EXPORT_ADAPTER_VERSION.into(),
        source_path: source_path.clone(),
        file_identity: file_identity.into(),
        generation: 1,
        checkpoint: Checkpoint { revision: 1, offset, records, digest: digest.clone() },
    };
    let key = key_probe.key();
    let prior = archive.source_checkpoint(&key).map_err(archive_error)?;
    let (generation, revision) = match prior {
        Some(old)
            if old.file_identity == file_identity
                && old.checkpoint.digest == digest
                && old.checkpoint.offset == offset
                && old.checkpoint.records == records =>
        {
            (old.generation, old.checkpoint.revision)
        }
        Some(old) => (old.generation.saturating_add(1), 1),
        None => (1, 1),
    };
    let provenance = SourceProvenance {
        store,
        source_id: service.agent_id().into(),
        adapter_id: service.agent_id().into(),
        adapter_version: EXPORT_ADAPTER_VERSION.into(),
        source_path,
        file_identity: file_identity.into(),
        generation,
        checkpoint: Checkpoint { revision, offset, records, digest },
    };
    let mut sessions = Vec::new();
    let mut main_ids = HashSet::new();
    let mut branches = 0u32;
    for item in items.drain(..) {
        if !item.parsed.branch_messages.is_empty() {
            branches += 1;
        }
        main_ids.insert(stable_session_id_for(service, &item.parsed.native_id));
        sessions.extend(normalized_sessions(&item.parsed, &provenance, service));
    }
    let batch = ImportBatch {
        source: provenance,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions,
        diagnostics: vec![],
        live_updates: vec![],
    };
    let outcome = archive.import_batch_since(&batch, emptied).map_err(archive_error)?;
    let stored_now: HashSet<_> = outcome.stored_sessions.into_iter().collect();
    for id in main_ids {
        let present = if stored_now.contains(&id) {
            true
        } else if outcome.applied {
            false
        } else {
            archive.get_session(&id).map_err(archive_error)?.is_some() && !archive.session_removed(&id).map_err(archive_error)?
        };
        if present {
            stored.insert(id);
        }
    }
    Ok(branches)
}

fn register_export_agents(archive: &Archive) -> Result<(), ApiError> {
    let rows = [
        Agent { id: "chatgpt-export".into(), name: "ChatGPT export".into(), vendor: "OpenAI".into(), family: "openai".into(), kind: "cloud".into() },
        Agent { id: "claude-export".into(), name: "Claude export".into(), vendor: "Anthropic".into(), family: "anthropic".into(), kind: "cloud".into() },
    ];
    for agent in rows {
        archive.register_agent(&agent).map_err(|e| ApiError::archive_failed(e.to_string()))?;
    }
    Ok(())
}

pub fn export_import_core(
    archive: &Archive,
    path: &Path,
    prior_preview: Option<&ExportFilePreview>,
    cancel: &dyn Fn() -> bool,
    emit: &dyn Fn(ExportImportProgress),
) -> Result<ExportImportResult, ApiError> {
    valid_export_path(path)?;
    register_export_agents(archive)?;
    let guard = match EXPORT_IMPORT_LOCK.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::WouldBlock) => {
            return Err(ApiError::invalid("An export import is already running."));
        }
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
    };
    let emptied = archive.emptied();
    let identity = file_identity(path)?;
    let mut service = None::<ExportService>;
    let mut chunk = Vec::new();
    let mut chunk_index = 0u32;
    let mut batches = 0u32;
    let mut branch_sessions = 0u32;
    let mut stored_ids = HashSet::new();
    let mut already_ids = HashSet::new();
    let mut progress_seen = 0u32;
    emit(ExportImportProgress { phase: "started".into(), service: None, conversations: 0, stored_conversations: 0, damaged: 0 });
    let scan = scan_export(path, cancel, |item| {
        service = Some(item.service);
        progress_seen += 1;
        let id = stable_session_id_for(item.service, &item.parsed.native_id);
        let present = archive.get_session(&id).map_err(archive_error)?.is_some() && !archive.session_removed(&id).map_err(archive_error)?;
        if present {
            already_ids.insert(id);
        }
        chunk.push(item);
        if chunk.len() == IMPORT_CHUNK {
            branch_sessions += flush_chunk(archive, service.expect("service"), &identity, chunk_index, &mut chunk, &mut stored_ids, emptied)?;
            chunk_index += 1;
            batches += 1;
            emit(ExportImportProgress {
                phase: "progress".into(),
                service: service.map(|s| s.as_str().into()),
                conversations: progress_seen,
                stored_conversations: stored_ids.len() as u32,
                damaged: 0,
            });
        }
        Ok(())
    });
    let summary = match scan {
        Ok(summary) => summary,
        Err(error) => {
            drop(guard);
            return Err(export_error(error));
        }
    };
    if !chunk.is_empty() {
        branch_sessions += flush_chunk(archive, service.expect("service"), &identity, chunk_index, &mut chunk, &mut stored_ids, emptied)
            .map_err(export_error)?;
        batches += 1;
    }
    let service = service.ok_or_else(|| ApiError::invalid("This file is not a ChatGPT or Claude export."))?;
    let since_preview = prior_preview.and_then(|old| {
        let now_meta = std::fs::metadata(path).ok();
        let now_modified_ms = now_meta
            .as_ref()
            .and_then(|m| m.modified().ok())
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let changed = old.scan_digest != summary.digest
            || old.file_len != now_meta.as_ref().map(|m| m.len()).unwrap_or(0)
            || old.file_modified_ms != now_modified_ms
            || old.conversations != summary.conversations
            || old.damaged != summary.damaged
            || old.branch_messages != summary.branch_messages;
        changed.then(|| ExportImportDelta {
            conversations_before: old.conversations,
            conversations_after: summary.conversations,
            damaged_before: old.damaged,
            damaged_after: summary.damaged,
            branch_messages_before: old.branch_messages,
            branch_messages_after: summary.branch_messages,
        })
    });
    let mut new_conversations = 0u32;
    let mut reimported_conversations = 0u32;
    for id in &stored_ids {
        if already_ids.contains(id) {
            reimported_conversations += 1;
        } else {
            new_conversations += 1;
        }
    }
    let result = ExportImportResult {
        status: "done".into(),
        service: service.as_str().into(),
        service_name: service.label().into(),
        conversations: summary.conversations,
        stored_conversations: stored_ids.len() as u32,
        new_conversations,
        reimported_conversations,
        branch_sessions,
        branch_messages: summary.branch_messages,
        damaged: summary.damaged,
        batches,
        since_preview,
    };
    emit(ExportImportProgress {
        phase: "finished".into(),
        service: Some(service.as_str().into()),
        conversations: summary.conversations,
        stored_conversations: stored_ids.len() as u32,
        damaged: summary.damaged,
    });
    drop(guard);
    Ok(result)
}

pub fn preview_with_picker(archive: &Archive, picker: impl FnOnce() -> Option<PathBuf>) -> Result<ExportFilePreviewAnswer, ApiError> {
    let Some(path) = picker() else {
        return Ok(ExportFilePreviewAnswer { status: ExportPickStatus::Cancelled, preview: None });
    };
    valid_export_path(&path)?;
    let preview = export_preview_core(archive, &path)?;
    remember_pick(&path, &preview);
    Ok(ExportFilePreviewAnswer { status: ExportPickStatus::Preview, preview: Some(preview) })
}

#[tauri::command]
pub async fn export_file_preview(
    app: tauri::AppHandle,
    state: tauri::State<'_, CoreState>,
) -> Result<ExportFilePreviewAnswer, ApiError> {
    let data_dir = app_data_dir_of(&app)?;
    consent::require(&data_dir)?;
    let archive = state.archive.clone();
    let chosen = {
        use tauri_plugin_dialog::DialogExt;
        app.dialog()
            .file()
            .set_title("Import ChatGPT or Claude export")
            .add_filter("Export files", &["json", "zip"])
            .blocking_pick_file()
            .and_then(|path| path.into_path().ok())
    };
    preview_with_picker(&archive, move || chosen)
}

#[tauri::command]
pub async fn export_file_import(
    app: tauri::AppHandle,
    state: tauri::State<'_, CoreState>,
    path: String,
) -> Result<ExportImportResult, ApiError> {
    let data_dir = app_data_dir_of(&app)?;
    consent::require(&data_dir)?;
    let path = PathBuf::from(path);
    let Some(prior_preview) = picked_preview(&path) else {
        return Err(ApiError::invalid("Choose the export file first."));
    };
    let archive = state.archive.clone();
    let epoch = EXPORT_CANCEL_EPOCH.load(Ordering::SeqCst);
    tauri::async_runtime::spawn_blocking(move || {
        export_import_core(
            &archive,
            &path,
            Some(&prior_preview),
            &|| EXPORT_CANCEL_EPOCH.load(Ordering::SeqCst) != epoch,
            &|progress| {
                use tauri::Emitter;
                let _ = app.emit("export-import:progress", &progress);
            },
        )
    })
    .await
    .unwrap_or_else(|e| Err(ApiError::import_failed(e.to_string())))
}

#[tauri::command]
pub fn export_file_import_cancel() -> Result<(), ApiError> {
    EXPORT_CANCEL_EPOCH.fetch_add(1, Ordering::SeqCst);
    Ok(())
}
