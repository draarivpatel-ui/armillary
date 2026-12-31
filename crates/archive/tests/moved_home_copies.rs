//! Cross-store copies of chats in documented moved agent homes.

mod common;

use common::agent;
use orrery_archive::*;

fn source_in_profile(root: &str, revision: u64, generation: u64, profile: &str) -> SourceProvenance {
    SourceProvenance {
        store: StoreIdentity::new("goose-history", root, profile),
        source_id: "history".into(),
        adapter_id: "goose".into(),
        adapter_version: "1".into(),
        source_path: "sessions.db".into(),
        file_identity: format!("synthetic:{root}"),
        generation,
        checkpoint: Checkpoint {
            revision,
            offset: generation * 1000 + revision * 100,
            records: revision,
            digest: stable_id("checkpoint", &[root, &generation.to_string(), &revision.to_string()]),
        },
    }
}

fn source_at(root: &str, revision: u64, generation: u64) -> SourceProvenance {
    source_in_profile(root, revision, generation, "default")
}

fn source(root: &str, revision: u64) -> SourceProvenance {
    source_at(root, revision, 1)
}

fn message(session_id: &str, seq: u32, text: &str) -> Message {
    let native = format!("event-{seq}");
    Message {
        id: stable_message_id(session_id, &native),
        session_id: session_id.into(),
        native_id: Some(native),
        seq,
        role: if seq % 2 == 1 { "user".into() } else { "assistant".into() },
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

fn fallback_normalized(source: &SourceProvenance, native: &str, words: &[&str]) -> NormalizedSession {
    let mut out = normalized(source, native, words);
    let session_id = out.session.id.clone();
    let key = source.key();
    for message in &mut out.messages {
        message.native_id = None;
        message.id = normalized_message_id(&session_id, None, &key, source.generation, message.seq);
    }
    out
}

fn taken_back(source: &SourceProvenance, native: &str, words: &[&str]) -> NormalizedSession {
    let back_native = taken_back_id(native);
    let id = stable_session_id(&source.store.id, &back_native);
    let parent = stable_session_id(&source.store.id, native);
    let mut out = normalized(source, &back_native, words);
    out.session.id.clone_from(&id);
    out.session.parent_id = Some(parent);
    out.session.native_parent_id = Some(native.into());
    for (index, m) in out.messages.iter_mut().enumerate() {
        let original_seq = index as u32 + 3;
        m.session_id.clone_from(&id);
        m.native_id = Some(format!("event-{original_seq}"));
        m.id = stable_message_id(&id, m.native_id.as_deref().unwrap());
    }
    out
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
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("goose")).unwrap();
    a
}

#[test]
fn a_copy_and_a_conflict_do_not_stop_a_new_chat_in_the_same_database() {
    let a = archive();
    let default = source("fixture://default", 1);
    let copied = normalized(&default, "copied", &["same one", "same two"]);
    a.import_batch(&batch(default, vec![copied])).unwrap();

    let moved1 = source("fixture://moved", 1);
    let conflict_before = fallback_normalized(&moved1, "conflict", &["before"]);
    let conflict_id = conflict_before.session.id.clone();
    a.import_batch(&batch(moved1, vec![conflict_before])).unwrap();

    // A rotated database gives fallback message ids a new generation. The conflict chat is the
    // kind of rotation conflict the archive already knows how to isolate.
    let moved2 = source_at("fixture://moved", 1, 2);
    let copy = normalized(&moved2, "copied", &["same one", "same two"]);
    let conflict_after = fallback_normalized(&moved2, "conflict", &["after"]);
    let fresh = normalized(&moved2, "fresh", &["fresh chat"]);
    let fresh_id = fresh.session.id.clone();
    let outcome = a.import_batch(&batch(moved2, vec![copy, conflict_after, fresh])).unwrap();

    assert_eq!(outcome.reason.as_deref(), Some("conflicting_sequence"));
    assert!(a.get_session(&conflict_id).unwrap().is_some());
    assert!(a.get_session(&fresh_id).unwrap().is_some(), "the unrelated new chat must still import");
}

#[test]
fn copies_that_later_diverge_become_two_chats_and_the_copy_still_grows() {
    let a = archive();
    let native = "same-chat";
    let default1 = source("fixture://default", 1);
    let default_id = normalized(&default1, native, &["one", "two"]).session.id;
    a.import_batch(&batch(default1, vec![normalized(&source("fixture://default", 1), native, &["one", "two"])])).unwrap();

    let moved1 = source("fixture://moved", 1);
    a.import_batch(&batch(moved1, vec![normalized(&source("fixture://moved", 1), native, &["one", "two"])])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 1);

    let default2 = source("fixture://default", 2);
    a.import_batch(&batch(default2.clone(), vec![normalized(&default2, native, &["one", "two", "default three"])])).unwrap();

    let moved2 = source("fixture://moved", 2);
    let diverged = normalized(&moved2, native, &["one", "two", "moved three"]);
    let diverged_id = diverged.session.id.clone();
    a.import_batch(&batch(moved2, vec![diverged])).unwrap();
    assert_ne!(diverged_id, default_id);
    assert!(a.get_session(&diverged_id).unwrap().is_some(), "a diverged copy is its own chat");
    assert_eq!(a.stats().unwrap().sessions, 2);

    let moved3 = source("fixture://moved", 3);
    a.import_batch(&batch(moved3.clone(), vec![normalized(&moved3, native, &["one", "two", "moved three", "moved four"])])).unwrap();
    assert_eq!(a.session_messages(&diverged_id).unwrap().len(), 4, "the copy must keep receiving its own new messages");
}

#[test]
fn removal_fingerprint_keeps_an_unrelated_same_native_chat_alive() {
    let a = archive();
    let native = "shared-native";
    let default1 = source("fixture://default", 1);
    let default_chat = normalized(&default1, native, &["default first", "default second"]);
    let default_id = default_chat.session.id.clone();
    a.import_batch(&batch(default1, vec![default_chat])).unwrap();

    let moved1 = source("fixture://moved", 1);
    let moved_chat = normalized(&moved1, native, &["different first", "different second"]);
    let moved_id = moved_chat.session.id.clone();
    a.import_batch(&batch(moved1, vec![moved_chat])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 2);

    assert!(a.remove_session(&default_id).unwrap());
    let moved2 = source("fixture://moved", 2);
    a.import_batch(&batch(moved2.clone(), vec![normalized(&moved2, native, &["different first", "different second", "different third"])])).unwrap();
    assert!(a.get_session(&moved_id).unwrap().is_some(), "the unrelated chat must not be removed");
    assert_eq!(a.session_messages(&moved_id).unwrap().len(), 3, "and it must keep growing");
}

#[test]
fn a_removed_chat_does_not_return_from_a_content_identical_moved_copy() {
    let a = archive();
    let native = "remove-me";
    let default1 = source("fixture://default", 1);
    let default_chat = normalized(&default1, native, &["same first", "same second"]);
    let default_id = default_chat.session.id.clone();
    a.import_batch(&batch(default1, vec![default_chat])).unwrap();

    let moved1 = source("fixture://moved", 1);
    a.import_batch(&batch(moved1.clone(), vec![normalized(&moved1, native, &["same first", "same second"])])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 1);

    assert!(a.remove_session(&default_id).unwrap());
    let moved2 = source("fixture://moved", 2);
    a.import_batch(&batch(moved2.clone(), vec![normalized(&moved2, native, &["same first", "same second", "same third"])])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 0, "the moved copy must not resurrect the removed chat");
}

#[test]
fn removal_in_one_profile_does_not_remove_the_same_copy_in_another_profile() {
    let a = archive();
    let native = "profile-copy";
    let one = source_in_profile("fixture://same-root", 1, 1, "one");
    let first = normalized(&one, native, &["same first", "same second"]);
    let first_id = first.session.id.clone();
    a.import_batch(&batch(one, vec![first])).unwrap();

    let two = source_in_profile("fixture://same-root", 1, 1, "two");
    let second = normalized(&two, native, &["same first", "same second"]);
    let second_id = second.session.id.clone();
    a.import_batch(&batch(two, vec![second])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 2, "profiles never unify into each other");

    assert!(a.remove_session(&first_id).unwrap());
    let two_next = source_in_profile("fixture://same-root", 2, 1, "two");
    a.import_batch(&batch(two_next.clone(), vec![normalized(&two_next, native, &["same first", "same second", "same third"])])).unwrap();
    assert!(a.get_session(&second_id).unwrap().is_some());
    assert_eq!(a.session_messages(&second_id).unwrap().len(), 3);
}

#[test]
fn removing_a_moved_chat_removes_its_taken_back_part_in_every_home() {
    let a = archive();
    let native = "rewound";
    let default1 = source("fixture://default", 1);
    let main = normalized(&default1, native, &["one", "two"]);
    let main_id = main.session.id.clone();
    let back = taken_back(&default1, native, &["three", "four"]);
    let back_id = back.session.id.clone();
    a.import_batch(&batch(default1, vec![main, back])).unwrap();

    let moved1 = source("fixture://moved", 1);
    let moved_main = normalized(&moved1, native, &["one", "two"]);
    let moved_back = taken_back(&moved1, native, &["three", "four"]);
    a.import_batch(&batch(moved1, vec![moved_main, moved_back])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 2, "main and taken-back copies each unify to one document");

    assert!(a.remove_session(&main_id).unwrap());
    assert!(a.get_session(&back_id).unwrap().is_none());

    let moved2 = source("fixture://moved", 2);
    let main = normalized(&moved2, native, &["one", "two"]);
    let back = taken_back(&moved2, native, &["three", "four"]);
    a.import_batch(&batch(moved2, vec![main, back])).unwrap();
    assert_eq!(a.stats().unwrap().sessions, 0, "neither the chat nor its taken-back text returns");
}
