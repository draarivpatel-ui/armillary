use crate::archive_api::{app_data_dir_of, consent, ApiError, ArchiveHealth, CoreState};
use crate::importer::current_epoch;
use orrery_archive::Archive;
use orrery_export_import::{import_export, ImportResult};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, TryLockError};
use tauri::Emitter;
use tauri_plugin_dialog::DialogExt;

#[cfg(test)]
mod tests;

static CANCEL: AtomicU64 = AtomicU64::new(0);
static PICKER: Mutex<()> = Mutex::new(());

pub fn import_with_picker(
    archive: &Archive,
    data_dir: &Path,
    pick: impl FnOnce() -> Option<PathBuf>,
    progress: impl Fn(u32),
) -> Result<Option<ImportResult>, ApiError> {
    let _guard = match PICKER.try_lock() {
        Ok(guard) => guard,
        Err(TryLockError::Poisoned(err)) => err.into_inner(),
        Err(TryLockError::WouldBlock) => return Err(ApiError::invalid("An export import is already running.")),
    };
    let epoch = CANCEL.load(Ordering::SeqCst);
    let global = current_epoch();
    consent::require(data_dir)?;
    let Some(path) = pick() else { return Ok(None) };
    consent::require(data_dir)?;
    let cancelled = || CANCEL.load(Ordering::SeqCst) != epoch || current_epoch() != global;
    import_export(archive, &path, &cancelled, &progress)
        .map(Some)
        .map_err(|e| ApiError { code: e.code.into(), message: e.message.into() })
}

// The webview can request the native picker, but cannot supply a path.
#[tauri::command]
pub async fn export_file_import(
    app: tauri::AppHandle,
    state: tauri::State<'_, CoreState>,
    health: tauri::State<'_, ArchiveHealth>,
) -> Result<Option<ImportResult>, ApiError> {
    if health.problem.lock().unwrap_or_else(|e| e.into_inner()).is_some() {
        return Err(ApiError::archive_failed("Reopen the archive before importing an export."));
    }
    let data_dir = app_data_dir_of(&app)?;
    let archive = state.archive.clone();
    tauri::async_runtime::spawn_blocking(move || {
        import_with_picker(
            &archive,
            &data_dir,
            || {
                app.dialog()
                    .file()
                    .set_title("Import ChatGPT or Claude export")
                    .add_filter("Export files", &["json", "zip"])
                    .blocking_pick_file()
                    .and_then(|path| path.into_path().ok())
            },
            |count| {
                let _ = app.emit("export-import:progress", count);
            },
        )
    })
    .await
    .unwrap_or_else(|_| Err(ApiError::import_failed("The import stopped unexpectedly.")))
}

#[tauri::command]
pub fn export_file_import_cancel() {
    CANCEL.fetch_add(1, Ordering::SeqCst);
}
