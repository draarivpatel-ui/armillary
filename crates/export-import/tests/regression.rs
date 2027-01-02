use orrery_export_import::scan_export;
use std::fs;

#[test]
fn truncated_array_is_not_a_successful_import() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("conversations.json");
    fs::write(&file, br#"[{"uuid":"a","chat_messages":[{"sender":"human","text":"test"}]},"#).unwrap();
    assert!(scan_export(&file, &|| false, |_| Ok(())).is_err());
}

#[test]
fn unknown_senders_are_not_presented_as_people() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("conversations.json");
    fs::write(
        &file,
        br#"[{"uuid":"a","chat_messages":[
      {"sender":"human","text":"question"},{"sender":"internal","text":"not a reply"}
    ]}]"#,
    )
    .unwrap();
    let mut count = 0;
    scan_export(&file, &|| false, |item| {
        count += item.parsed.messages.len();
        Ok(())
    })
    .unwrap();
    assert_eq!(count, 1);
}
