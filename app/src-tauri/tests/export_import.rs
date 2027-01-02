#[path = "../src/importer.rs"]
mod importer;
#[path = "../src/archive_api.rs"]
mod archive_api;
#[path = "../src/export_import.rs"]
mod export_import;

use export_import::{export_import_core, export_preview_core};
use orrery_archive::{Archive, SessionFilter};
use orrery_export_import::{stable_session_id_for, ExportService};
use std::fs;
use std::path::Path;

fn write_export(path: &Path, extra_reply: bool) {
    let mut children = serde_json::json!(["m1", "alt1"]);
    let mut current_children = serde_json::json!([]);
    if extra_reply {
        children = serde_json::json!(["m1", "alt1"]);
        current_children = serde_json::json!(["m3"]);
    }
    let second_children = if extra_reply { serde_json::json!(["m3"]) } else { serde_json::json!([]) };
    let mut mapping = serde_json::json!({
        "root": {"id":"root","parent":null,"children":["m1"],"message":null},
        "m1": {"id":"m1","parent":"root","children":["m2"],"message":{
            "id":"m1","author":{"role":"user"},"create_time":1700000001.0,
            "content":{"content_type":"text","parts":["Invented export words"]}
        }},
        "m2": {"id":"m2","parent":"m1","children":second_children,"message":{
            "id":"m2","author":{"role":"assistant"},"create_time":1700000002.0,
            "content":{"content_type":"text","parts":["Invented export answer"]}
        }},
        "alt1": {"id":"alt1","parent":"m1","children":current_children,"message":{
            "id":"alt1","author":{"role":"assistant"},"create_time":1700000003.0,
            "content":{"content_type":"text","parts":["Edited away invented answer"]}
        }}
    });
    if extra_reply {
        mapping.as_object_mut().unwrap().insert("m3".into(), serde_json::json!({
            "id":"m3","parent":"m2","children":[],"message":{
                "id":"m3","author":{"role":"user"},"create_time":1700000004.0,
                "content":{"content_type":"text","parts":["A later invented question"]}
            }
        }));
    }
    let document = serde_json::json!([
        {
            "conversation_id":"invented-conversation","title":"Invented export conversation",
            "create_time":1700000000.0,"update_time":1700000100.0,"default_model_slug":"gpt-invented",
            "current_node": if extra_reply { "m3" } else { "m2" },
            "mapping": mapping
        },
        {"not_a_conversation": true}
    ]);
    fs::write(path, serde_json::to_vec(&document).unwrap()).unwrap();
}

#[test]
fn chosen_export_import_is_idempotent_and_grows_in_place() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("invented.json");
    write_export(&file, false);
    let archive = Archive::in_memory().unwrap();
    let result = export_import_core(&archive, &file, &|| false, &|_| {}).unwrap();
    assert_eq!(result.conversations, 1);
    assert_eq!(result.stored_conversations, 1);
    assert_eq!(result.branch_sessions, 1);
    assert_eq!(result.branch_messages, 1);
    assert_eq!(result.damaged, 1);

    let main_id = stable_session_id_for(ExportService::ChatGpt, "invented-conversation");
    let before = archive.session_messages(&main_id).unwrap();
    assert_eq!(before.len(), 2);
    assert_eq!(archive.sessions_query(&SessionFilter::default()).unwrap().total, 2);

    let again = export_import_core(&archive, &file, &|| false, &|_| {}).unwrap();
    assert_eq!(again.stored_conversations, 1);
    assert_eq!(archive.session_messages(&main_id).unwrap(), before, "the same export changes nothing");

    write_export(&file, true);
    let grown = export_import_core(&archive, &file, &|| false, &|_| {}).unwrap();
    assert_eq!(grown.stored_conversations, 1);
    let after = archive.session_messages(&main_id).unwrap();
    assert_eq!(after.len(), 3);
    assert!(after.iter().any(|m| m.blocks.iter().any(|b| matches!(b, armillary_model::ContentBlock::Text { text } if text == "A later invented question"))));
}

#[test]
fn preview_counts_new_conversations_and_removed_conversations_do_not_return() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("invented.json");
    write_export(&file, false);
    let archive = Archive::in_memory().unwrap();

    let preview = export_preview_core(&archive, &file).unwrap();
    assert_eq!(preview.conversations, 1);
    assert_eq!(preview.new_conversations, 1);
    assert_eq!(preview.damaged, 1);
    assert!(preview.first_at.is_some() && preview.last_at.is_some());

    export_import_core(&archive, &file, &|| false, &|_| {}).unwrap();
    let preview = export_preview_core(&archive, &file).unwrap();
    assert_eq!(preview.new_conversations, 0);

    let main_id = stable_session_id_for(ExportService::ChatGpt, "invented-conversation");
    assert!(archive.remove_session(&main_id).unwrap());
    assert!(archive.get_session(&main_id).unwrap().is_none());
    let preview = export_preview_core(&archive, &file).unwrap();
    assert_eq!(preview.new_conversations, 0);
    let again = export_import_core(&archive, &file, &|| false, &|_| {}).unwrap();
    assert_eq!(again.stored_conversations, 0);
    assert!(archive.get_session(&main_id).unwrap().is_none(), "a removed conversation stays gone");
}

#[test]
fn the_wrong_file_gets_one_plain_sentence() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("not-export.json");
    fs::write(&file, br#"[{"hello":"world"}]"#).unwrap();
    let archive = Archive::in_memory().unwrap();
    let err = export_preview_core(&archive, &file).unwrap_err();
    assert_eq!(err.code, "invalid_input");
    assert_eq!(err.message, "This file is not a ChatGPT or Claude export.");
}
