//! The small cross-store copy rule for documented moved agent homes.

mod common;

use std::collections::BTreeSet;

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

fn archive() -> Archive {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("goose")).unwrap();
    archive
}

fn suppress(archive: &Archive, batch: &mut ImportBatch, partners: &[StoreIdentity]) -> usize {
    let removed: BTreeSet<String> = archive.removed_sessions().unwrap().into_iter().collect();
    suppress_moved_home_copies(archive, batch, partners, &removed).unwrap()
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
fn a_removed_chat_does_not_return_from_the_other_home() {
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

    assert_eq!(suppress(&archive, &mut copy, &[default.store.clone()]), 1);
    archive.import_batch(&copy).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 0);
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
