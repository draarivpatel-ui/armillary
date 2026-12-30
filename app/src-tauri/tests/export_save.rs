#[path = "../src/export.rs"]
mod export;

use export::{save_export_with_picker, validate_export_request, write_export_file, ExportSaveStatus};
use std::fs;
use std::path::PathBuf;

fn entries_in(dir: &std::path::Path) -> Vec<String> {
    let mut names = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    names.sort();
    names
}

#[test]
fn export_file_names_are_names_never_paths() {
    validate_export_request("session one.md", "markdown").unwrap();
    validate_export_request("unicode-é.html", "html").unwrap();
    for name in ["", ".", "..", "../session.md", "a/session.md", "a\\session.md", "bad\0name.md", "bad\nname.md"] {
        let err = validate_export_request(name, "markdown").unwrap_err();
        assert_eq!(err.code, "invalid_input", "{name:?}");
    }
    for format in ["", "png", "text", "HTML "] {
        let err = validate_export_request("session.md", format).unwrap_err();
        assert_eq!(err.code, "invalid_input", "{format:?}");
    }
}

#[test]
fn a_cancelled_dialog_writes_nothing_and_says_cancelled() {
    let tmp = tempfile::tempdir().unwrap();
    let inside = tmp.path().join("chosen.md");
    let response = save_export_with_picker("session.md", "markdown", "hello", || None).unwrap();
    assert_eq!(response.status, ExportSaveStatus::Cancelled);
    assert_eq!(response.name, None);
    assert!(!inside.exists());
    assert!(entries_in(tmp.path()).is_empty());
}

#[test]
fn the_chosen_file_is_written_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("chosen.md");
    let picked = target.clone();
    let response = save_export_with_picker("session.md", "markdown", "first line\nsecond line\n", move || Some(picked)).unwrap();
    assert_eq!(response.status, ExportSaveStatus::Written);
    assert_eq!(response.name.as_deref(), Some("chosen.md"));
    assert_eq!(fs::read_to_string(&target).unwrap(), "first line\nsecond line\n");
    assert_eq!(entries_in(tmp.path()), vec!["chosen.md"]);
}

#[test]
fn an_existing_file_is_replaced_whole_after_the_dialog_returns_it() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("chosen.html");
    fs::write(&target, "old contents which are longer than the new ones").unwrap();
    let picked = target.clone();
    let response = save_export_with_picker("session.html", "html", "<!DOCTYPE html>\n", move || Some(picked)).unwrap();
    assert_eq!(response.status, ExportSaveStatus::Written);
    assert_eq!(fs::read_to_string(&target).unwrap(), "<!DOCTYPE html>\n");
    assert_eq!(entries_in(tmp.path()), vec!["chosen.html"]);
}

#[test]
fn a_write_error_changes_no_file_and_leaves_no_temporary_file() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("a-folder");
    fs::create_dir(&target).unwrap();
    let err = write_export_file(&target, "contents").unwrap_err();
    assert_eq!(err.code, "export_failed");
    assert!(target.is_dir());
    assert_eq!(entries_in(tmp.path()), vec!["a-folder"]);

    let missing_parent: PathBuf = tmp.path().join("missing").join("chosen.md");
    let err = write_export_file(&missing_parent, "contents").unwrap_err();
    assert_eq!(err.code, "export_failed");
    assert!(!tmp.path().join("missing").exists());
    assert_eq!(entries_in(tmp.path()), vec!["a-folder"]);
}

#[test]
fn the_export_save_command_contract_has_no_redacted_argument() {
    let source = include_str!("../src/export.rs");
    let start = source.find("pub async fn export_save").unwrap();
    let rest = &source[start..];
    let end = rest.find(") -> Result<ExportSaveResponse, ExportError>").unwrap();
    assert!(!rest[..end].contains("redacted"), "the page's redaction switch is not part of the save command");
}
