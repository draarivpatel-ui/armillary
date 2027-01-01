//! Round five: the removal question inside the write, the chat and its taken-back part as one
//! thing, and parent links that resolve to the kept copy.

mod common;

use std::collections::BTreeSet;

use common::agent;
use orrery_archive::*;

fn source(root: &str) -> SourceProvenance {
    SourceProvenance {
        store: StoreIdentity::new("claude-code-history", root, "default"),
        source_id: "history".into(),
        adapter_id: "claude-code".into(),
        adapter_version: "1".into(),
        source_path: "session.jsonl".into(),
        file_identity: format!("synthetic:{root}"),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: 100,
            records: 1,
            digest: stable_id("checkpoint", &[root, "default"]),
        },
    }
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

fn normalized_with(source: &SourceProvenance, native: &str, words: &[&str], parent: Option<&Session>) -> NormalizedSession {
    let id = stable_session_id(&source.store.id, native);
    let messages = words
        .iter()
        .enumerate()
        .map(|(index, text)| message(&id, index as u32 + 1, text))
        .collect::<Vec<_>>();
    NormalizedSession {
        session: Session {
            id,
            agent_id: "claude-code".into(),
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
            parent_id: parent.map(|p| stable_session_id(&source.store.id, p.native_id.as_deref().unwrap_or("none"))),
            native_parent_id: parent.and_then(|p| p.native_id.clone()),
        },
        messages,
    }
}

fn normalized(source: &SourceProvenance, native: &str, words: &[&str]) -> NormalizedSession {
    normalized_with(source, native, words, None)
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
    batch.source.checkpoint.digest = stable_id("checkpoint", &[&batch.source.store.id, &revision.to_string()]);
    let source = batch.source.clone();
    for session in &mut batch.sessions {
        session.session.provenance = source.clone();
    }
}

fn archive() -> Archive {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    archive
}

fn suppress(archive: &Archive, batch: &mut ImportBatch, partners: &[StoreIdentity]) -> usize {
    suppress_moved_home_copies(archive, batch, partners).unwrap()
}

#[test]
fn a_chat_removed_after_the_snapshot_was_taken_stays_removed() {
    // The importer reads the removal list once per folder before writing. A removal that lands
    // after that read and before the write must still win.
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(default.clone(), vec![normalized(&default, "chat-x", &["one", "two"])]))
        .unwrap();

    let mut copy = batch(moved.clone(), vec![normalized(&moved, "chat-x", &["one", "two"])]);
    advance_read(&mut copy, 1);
    // The snapshot the importer took before the person removed the chat.
    let stale: BTreeSet<String> = archive.removed_sessions().unwrap().into_iter().collect();
    assert!(stale.is_empty());
    let stored_id = stable_session_id(&default.store.id, "chat-x");
    assert!(archive.remove_session(&stored_id).unwrap());

    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive
        .import_batch_paired(&copy, &[default.store.clone()])
        .unwrap();
    assert!(
        archive
            .get_session(&stable_session_id(&moved.store.id, "chat-x"))
            .unwrap()
            .is_none(),
        "a chat removed while its copy was mid-import must stay removed"
    );
}

#[test]
fn a_rewound_copies_taken_back_part_leaves_with_it_and_removal_leaves_nothing() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![normalized(&default, "chat-x", &["one", "two", "three"])],
        ))
        .unwrap();

    // The moved copy was rewound: a shorter main reading and its taken-back part in one batch.
    let rewound_main = normalized(&moved, "chat-x", &["one", "two"]);
    let taken_native = taken_back_id("chat-x");
    let mut taken = normalized(&moved, &taken_native, &["two", "three"]);
    taken.session.parent_id = Some(stable_session_id(&moved.store.id, "chat-x"));
    taken.session.native_parent_id = Some("chat-x".into());
    let mut copy = batch(moved.clone(), vec![rewound_main, taken]);
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch(&copy).unwrap();

    assert_eq!(
        archive.stats().unwrap().sessions,
        1,
        "the rewound copy and its taken-back part are one thing: both are left out"
    );
    let main_id = stable_session_id(&default.store.id, "chat-x");
    assert!(archive.remove_session(&main_id).unwrap());
    assert_eq!(archive.stats().unwrap().sessions, 0, "removing the only chat leaves no session");
    assert_eq!(archive.stats().unwrap().messages, 0, "removing the only chat leaves no message");
}

#[test]
fn a_continued_fork_points_at_the_parent_copy_that_was_kept() {
    let archive = archive();
    let default = source("/default-home");
    let moved = source("/moved-home");
    let parent = normalized(&default, "parent-p", &["root", "branch"]);
    let mut fork = normalized(&default, "fork-f", &["root", "branch", "own"]);
    fork.session.native_parent_id = Some("parent-p".into());
    fork.session.parent_id = Some(stable_session_id(&default.store.id, "parent-p"));
    archive
        .import_batch(&batch(default.clone(), vec![parent, fork]))
        .unwrap();

    // The whole home was copied. The fork went on in the copy only; the parent copy is unchanged.
    let parent_copy = normalized(&moved, "parent-p", &["root", "branch"]);
    let mut fork_copy = normalized(&moved, "fork-f", &["root", "branch", "own", "new"]);
    fork_copy.session.native_parent_id = Some("parent-p".into());
    fork_copy.session.parent_id = Some(stable_session_id(&moved.store.id, "parent-p"));
    let mut copy = batch(moved.clone(), vec![parent_copy, fork_copy]);
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch(&copy).unwrap();

    let kept_parent = stable_session_id(&default.store.id, "parent-p");
    let stored_fork = archive
        .get_session(&stable_session_id(&moved.store.id, "fork-f"))
        .unwrap()
        .expect("the continued fork is archived as a chat of its own");
    assert_eq!(
        stored_fork.parent_id.as_deref(),
        Some(kept_parent.as_str()),
        "the parent link points to the copy that was kept, not the one that was left out"
    );
}
