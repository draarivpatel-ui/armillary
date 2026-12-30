use serde::Serialize;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ExportError {
    pub code: String,
    pub message: String,
}

impl ExportError {
    fn invalid(message: impl Into<String>) -> Self {
        Self { code: "invalid_input".into(), message: message.into() }
    }

    fn failed(message: impl Into<String>) -> Self {
        Self { code: "export_failed".into(), message: message.into() }
    }
}

impl std::fmt::Display for ExportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.message)
    }
}

impl std::error::Error for ExportError {}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExportSaveStatus {
    Written,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ExportSaveResponse {
    pub status: ExportSaveStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// The page suggests a file name, never a path. One component, no separators and no control characters.
pub fn validate_export_request(default_name: &str, format: &str) -> Result<(), ExportError> {
    let bad_name = default_name.is_empty()
        || default_name == "."
        || default_name == ".."
        || default_name.len() > 240
        || default_name.chars().any(|c| c.is_control() || c == '/' || c == '\\' || c == ':');
    if bad_name {
        return Err(ExportError::invalid("the export needs one plain file name"));
    }
    if format != "markdown" && format != "html" {
        return Err(ExportError::invalid("the export format must be markdown or html"));
    }
    Ok(())
}

fn export_io_error(action: &str, path: &Path, error: &std::io::Error) -> ExportError {
    ExportError::failed(format!("could not {action} {}: {error}", path.display()))
}

/// Write the whole export beside its target, then rename it into place. Until the rename succeeds,
/// the target the user confirmed is byte for byte what it was before.
pub fn write_export_file(target: &Path, contents: &str) -> Result<(), ExportError> {
    if target.file_name().is_none() {
        return Err(ExportError::invalid("the export needs a file, not a folder"));
    }
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let pid = std::process::id();
    let mut last_exists = None;
    for attempt in 0..100_u32 {
        let temp = parent.join(format!(".armillary-export-{pid}-{attempt}.tmp"));
        let opened = OpenOptions::new().write(true).create_new(true).open(&temp);
        let mut file = match opened {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                last_exists = Some(error);
                continue;
            }
            Err(error) => return Err(export_io_error("create", &temp, &error)),
        };
        let written = file
            .write_all(contents.as_bytes())
            .and_then(|()| file.sync_all());
        if let Err(error) = written {
            drop(file);
            let _ = fs::remove_file(&temp);
            return Err(export_io_error("write", &target, &error));
        }
        drop(file);
        if let Err(error) = fs::rename(&temp, target) {
            let _ = fs::remove_file(&temp);
            return Err(export_io_error("replace", &target, &error));
        }
        #[cfg(unix)]
        if let Ok(directory) = fs::File::open(parent) {
            let _ = directory.sync_all();
        }
        return Ok(());
    }
    let _ = last_exists;
    Err(ExportError::failed("could not make a temporary export file"))
}

/// The picker is the only source of a path. In the app it is the native save panel; tests answer it directly.
pub fn save_export_with_picker(
    default_name: &str,
    format: &str,
    contents: &str,
    picker: impl FnOnce() -> Option<PathBuf>,
) -> Result<ExportSaveResponse, ExportError> {
    validate_export_request(default_name, format)?;
    let Some(target) = picker() else {
        return Ok(ExportSaveResponse { status: ExportSaveStatus::Cancelled, name: None });
    };
    write_export_file(&target, contents)?;
    let name = target
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .ok_or_else(|| ExportError::invalid("the export needs a file, not a folder"))?;
    Ok(ExportSaveResponse { status: ExportSaveStatus::Written, name: Some(name) })
}

#[tauri::command]
pub async fn export_save(
    app: tauri::AppHandle,
    default_name: String,
    format: String,
    contents: String,
    redacted: bool,
) -> Result<ExportSaveResponse, ExportError> {
    let _ = redacted;
    validate_export_request(&default_name, &format)?;
    let (filter_name, extension) = if format == "markdown" { ("Markdown", "md") } else { ("HTML", "html") };
    let suggested = default_name.clone();
    save_export_with_picker(&default_name, &format, &contents, move || {
        use tauri_plugin_dialog::DialogExt;
        app.dialog()
            .file()
            .set_title("Export session")
            .set_file_name(suggested)
            .add_filter(filter_name, &[extension])
            .blocking_save_file()
            .and_then(|path| path.into_path().ok())
    })
}
