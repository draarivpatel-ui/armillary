use super::{export_file_import_cancel, import_with_picker};
use crate::archive_api::testkit::{tmp, write_consented, write_declined};
use crate::importer;
use orrery_archive::Archive;

#[test]
fn one_native_picker_at_a_time_and_only_with_consent() {
    let _guard = importer::cancel_test_guard();
    let data = tmp();
    let dir = data.path();
    let archive = Archive::in_memory().unwrap();
    let denied = import_with_picker(&archive, dir, || panic!("picker opened"), |_| {}).unwrap_err();
    assert_eq!(denied.code, "consent_required");
    write_consented(dir);
    let panic = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = import_with_picker(&archive, dir, || panic!("interrupted picker"), |_| {});
    }));
    assert!(panic.is_err());
    let attempt = import_with_picker(
        &archive,
        dir,
        || {
            let err = import_with_picker(&archive, dir, || panic!("second picker"), |_| {}).unwrap_err();
            assert!(err.message.contains("already running"));
            None
        },
        |_| {},
    )
    .unwrap();
    assert!(attempt.is_none());
    let file = dir.join("invented.json");
    std::fs::write(&file, br#"[{"uuid":"one","chat_messages":[{"sender":"human","text":"invented"}]}]"#).unwrap();
    let stopped =
        import_with_picker(&archive, dir, || Some(file.clone()), |_| export_file_import_cancel()).unwrap_err();
    assert_eq!(stopped.code, "cancelled");
    assert_eq!(archive.stats().unwrap().sessions, 0);
    let ok = import_with_picker(&archive, dir, || Some(file.clone()), |_| {}).unwrap().unwrap();
    assert_eq!(ok.added, 1);
    let denied = import_with_picker(
        &archive,
        dir,
        || {
            write_declined(dir);
            Some(file)
        },
        |_| panic!("read after consent was withdrawn"),
    )
    .unwrap_err();
    assert_eq!(denied.code, "consent_required");
}
