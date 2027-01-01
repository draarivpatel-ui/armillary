//! The small cross-store copy rule for documented moved agent homes.

mod common;

use common::agent;
use orrery_archive::*;

fn source_in_profile(root: &str, profile: &str) -> SourceProvenance {
    SourceProvenance {
        store: StoreIdentity::new("goose-history", root, profile),
        source_id: "history".into(),
        adapter_id: "goose".into(),
        adapter_version: "1".into(),
        source_path: "sessions.db".into(),
        file_identity: format!("synthetic:{root}"),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: 100,
            records: 1,
            digest: stable_id("checkpoint", &[root, profile]),
        },
    }
}

fn source(root: &str) -> SourceProvenance {
    source_in_profile(root, "default")
}

fn message(session_id: &str, seq: u32, text: &str) -> Message {
    let native = format!("event-{seq}");
    Message {
        id: stable_message_id(session_id, &native),
        session_id: session_id.into(),
        native_id: Some(native),
        seq,
        role: if seq % 2 == 1 {
            "user".into()
        } else {
            "assistant".into()
        },
        at: Some(1_700_000_000_000 + seq as i64 * 1000),
        blocks: vec![ContentBlock::Text { text: text.into() }],
    }
}

fn normalized(source: &SourceProvenance, native: &str, words: &[&str]) -> NormalizedSession {
    let id = stable_session_id(&source.store.id, native);
    let messages = words
        .iter()
        .enumerate()
        .map(|(index, text)| message(&id, index as u32 + 1, text))
        .collect::<Vec<_>>();
    NormalizedSession {
        session: Session {
            id,
            agent_id: "goose".into(),
            installation_id: None,
            native_id: Some(native.into()),
            provenance: source.clone(),
            project_root: Some("/synthetic".into()),
            title: None,
            started_at: Some(1_700_000_000_000),
            ended_at: None,
            model: None,
            status: "unknown".into(),
            completion: None,
            turns: words.len().div_ceil(2) as u32,
            usage: Usage::default(),
            parent_id: None,
            native_parent_id: None,
        },
        messages,
    }
}

fn fallback_normalized(
    source: &SourceProvenance,
    native: &str,
    words: &[&str],
) -> NormalizedSession {
    let mut out = normalized(source, native, words);
    let key = source.key();
    let session_id = out.session.id.clone();
    for message in &mut out.messages {
        message.native_id = None;
        message.id = normalized_message_id(&session_id, None, &key, source.generation, message.seq);
    }
    out
}

fn with_event_names(mut session: NormalizedSession, prefix: &str) -> NormalizedSession {
    for message in &mut session.messages {
        let native = format!("{prefix}-{}", message.seq);
        message.id = stable_message_id(&message.session_id, &native);
        message.native_id = Some(native);
    }
    session
}

fn batch(source: SourceProvenance, sessions: Vec<NormalizedSession>) -> ImportBatch {
    ImportBatch {
        source,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions,
        diagnostics: vec![],
        live_updates: vec![],
    }
}

fn advance_read(batch: &mut ImportBatch, revision: u64) {
    batch.source.checkpoint.revision = revision;
    batch.source.checkpoint.offset = 100 * revision;
    batch.source.checkpoint.records = revision;
    batch.source.checkpoint.digest = stable_id(
        "checkpoint",
        &[&batch.source.store.id, &revision.to_string()],
    );
    let source = batch.source.clone();
    for session in &mut batch.sessions {
        session.session.provenance = source.clone();
    }
}


fn tool_copy(source: &SourceProvenance, call_id: &str) -> NormalizedSession {
    let mut session = normalized(source, "chat", &["one"]);
    let id = session.session.id.clone();
    session.messages.push(Message {
        id: stable_message_id(&id, "event-2"),
        session_id: id,
        native_id: Some("event-2".into()),
        seq: 2,
        role: "assistant".into(),
        at: Some(1_700_000_002_000),
        blocks: vec![ContentBlock::ToolCall {
            call_id: call_id.into(),
            native_id: None,
            name: "benchmark_query".into(),
            input: serde_json::json!({"path": "src/db.rs"}),
            files: vec![],
        }],
    });
    session
}

fn archive() -> Archive {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("goose")).unwrap();
    archive
}

fn suppress(archive: &Archive, batch: &mut ImportBatch, partners: &[StoreIdentity]) -> usize {
    suppress_moved_home_copies(archive, batch, partners).unwrap()
}

#[test]
fn an_exact_copy_is_not_stored_again() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["one", "two"])],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one", "two"])],
    );

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 1);
    assert!(copy.sessions.is_empty());
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 1);
}

#[test]
fn an_older_or_rewound_copy_is_not_stored_again() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["one", "two", "three"])],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one", "two"])],
    );

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 1);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 1);
}

#[test]
fn a_copy_that_went_on_is_stored_whole_beside_the_old_chat() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["one"])],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one", "two"])],
    );

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive.import_batch(&copy).unwrap();
    let stats = archive.stats().unwrap();
    assert_eq!((stats.sessions, stats.messages), (2, 3));
}

#[test]
fn different_words_with_one_native_id_stay_two_chats() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["default words"])],
        ))
        .unwrap();
    let changed = with_event_names(normalized(&moved, "chat", &["moved words"]), "different");
    let mut copy = batch(moved.clone(), vec![changed]);

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 2);
}

#[test]
fn a_removed_goose_chat_can_return_from_a_copied_folder() {
    // The documented price of database-local ids: a Goose removal only counts in the folder
    // where it was made, so a copied folder's longer reading is archived as a chat of its own.
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    let stored = normalized(&default, "chat", &["one"]);
    let stored_id = stored.session.id.clone();
    archive
        .import_batch(&batch(default.clone(), vec![stored]))
        .unwrap();
    assert!(archive.remove_session(&stored_id).unwrap());
    let mut copy = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one", "two"])],
    );

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive
        .import_batch_paired(&copy, &[default.store.clone()])
        .unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 1);
}

#[test]
fn another_profile_is_not_a_copy_match() {
    let archive = archive();
    let default = source_in_profile("/default-home", "one-profile");
    let moved = source_in_profile("/moved-home", "another-profile");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["one"])],
        ))
        .unwrap();
    let mut copy = batch(moved.clone(), vec![normalized(&moved, "chat", &["one"])]);

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 2);
}

#[test]
fn messages_without_native_ids_compare_role_and_text_in_order() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![fallback_normalized(&default, "chat", &["hello", "there"])],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![fallback_normalized(&moved, "chat", &["hello"])],
    );

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 1);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 1);
}

#[test]
fn the_same_message_id_with_longer_text_is_not_a_copy() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["one"])],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one, but longer"])],
    );

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 2);
}

#[test]
fn changed_message_ids_with_the_same_words_are_still_a_copy() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat", &["one", "two"])],
        ))
        .unwrap();
    let same_words_new_ids =
        with_event_names(normalized(&moved, "chat", &["one", "two"]), "copy-event");
    let mut copy = batch(moved.clone(), vec![same_words_new_ids]);

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 1);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 1);
}

fn one_tool_message(session: &mut NormalizedSession, name: &str, input: &str) {
    session.messages[0].role = "assistant".into();
    session.messages[0].blocks = vec![ContentBlock::ToolCall {
        call_id: "call-1".into(),
        native_id: None,
        name: name.into(),
        input: serde_json::json!({ "command": input }),
        files: vec![],
    }];
}

#[test]
fn a_different_tool_call_is_not_a_copy() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    let mut stored = fallback_normalized(&default, "chat", &["unused"]);
    one_tool_message(&mut stored, "first-tool", "first input");
    archive
        .import_batch(&batch(default.clone(), vec![stored]))
        .unwrap();
    let mut reading = fallback_normalized(&moved, "chat", &["unused"]);
    one_tool_message(&mut reading, "second-tool", "second input");
    let mut copy = batch(moved.clone(), vec![reading]);

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 2);
}

#[test]
fn a_picture_only_message_is_not_lost_as_empty_text() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    let mut stored = fallback_normalized(&default, "chat", &["unused"]);
    stored.messages[0].blocks = vec![ContentBlock::Attachment {
        reference: "picture-one".into(),
        mime_type: Some("image/png".into()),
        label: None,
    }];
    archive
        .import_batch(&batch(default.clone(), vec![stored]))
        .unwrap();
    let mut reading = fallback_normalized(&moved, "chat", &["unused"]);
    reading.messages[0].blocks = vec![ContentBlock::Attachment {
        reference: "picture-two".into(),
        mime_type: Some("image/png".into()),
        label: None,
    }];
    let mut copy = batch(moved.clone(), vec![reading]);

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 0);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 2);
}

#[test]
fn a_stored_moved_copy_keeps_updating_after_the_default_is_removed() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    let stored_default = normalized(&default, "chat", &["one"]);
    let default_id = stored_default.session.id.clone();
    archive
        .import_batch(&batch(default.clone(), vec![stored_default]))
        .unwrap();
    let mut continued = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one", "two"])],
    );
    assert_eq!(
        suppress(&archive, &mut continued, &[default.store.clone()]),
        0
    );
    archive.import_batch(&continued).unwrap();
    assert!(archive.remove_session(&default_id).unwrap());

    let mut later = batch(
        moved.clone(),
        vec![normalized(&moved, "chat", &["one", "two", "three"])],
    );
    advance_read(&mut later, 2);
    assert_eq!(suppress(&archive, &mut later, &[default.store.clone()]), 0);
    archive.import_batch(&later).unwrap();
    let stats = archive.stats().unwrap();
    assert_eq!((stats.sessions, stats.messages), (1, 3));
}

#[test]
fn a_stored_default_copy_keeps_updating_after_the_moved_one_is_removed() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    let stored_moved = normalized(&moved, "chat", &["one"]);
    let moved_id = stored_moved.session.id.clone();
    archive
        .import_batch(&batch(moved.clone(), vec![stored_moved]))
        .unwrap();
    let mut continued = batch(
        default.clone(),
        vec![normalized(&default, "chat", &["one", "two"])],
    );
    assert_eq!(
        suppress(&archive, &mut continued, &[moved.store.clone()]),
        0
    );
    archive.import_batch(&continued).unwrap();
    assert!(archive.remove_session(&moved_id).unwrap());

    let mut later = batch(
        default.clone(),
        vec![normalized(&default, "chat", &["one", "two", "three"])],
    );
    advance_read(&mut later, 2);
    assert_eq!(suppress(&archive, &mut later, &[moved.store.clone()]), 0);
    archive.import_batch(&later).unwrap();
    let stats = archive.stats().unwrap();
    assert_eq!((stats.sessions, stats.messages), (1, 3));
}

#[test]
fn a_tool_call_without_an_id_of_its_own_compares_without_the_made_up_id() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![tool_copy(&default, "made-up-inside-the-default-store")],
        ))
        .unwrap();
    let mut reading = batch(
        moved.clone(),
        vec![tool_copy(&moved, "made-up-inside-the-moved-store")],
    );
    assert_eq!(
        suppress(&archive, &mut reading, &[default.store.clone()]),
        1,
        "a call the agent gave no id is the same call in both copies"
    );
    assert!(reading.sessions.is_empty());
}
