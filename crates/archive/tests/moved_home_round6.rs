//! Round six: a removal touches only its own store's part, a stored parent link never
//! changes, and the copy rule leaves chats that are already their own alone.

mod common;

use common::agent;
use orrery_archive::*;

fn source_with(store: &str, root: &str, path: &str) -> SourceProvenance {
    SourceProvenance {
        store: StoreIdentity::new(store, root, "default"),
        source_id: "history".into(),
        adapter_id: "claude-code".into(),
        adapter_version: "1".into(),
        source_path: path.into(),
        file_identity: format!("synthetic:{root}:{path}"),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: 100,
            records: 1,
            digest: stable_id("checkpoint", &[root, path]),
        },
    }
}

fn source(root: &str) -> SourceProvenance {
    source_with("claude-code-history", root, "session.jsonl")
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

fn normalized(source: &SourceProvenance, agent_id: &str, native: &str, words: &[&str]) -> NormalizedSession {
    let id = stable_session_id(&source.store.id, native);
    let messages = words
        .iter()
        .enumerate()
        .map(|(index, text)| message(&id, index as u32 + 1, text))
        .collect::<Vec<_>>();
    NormalizedSession {
        session: Session {
            id,
            agent_id: agent_id.into(),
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

/// A taken-back part for `main_native` holding `words`, linked to its chat.
fn part(source: &SourceProvenance, agent_id: &str, main_native: &str, words: &[&str]) -> NormalizedSession {
    let mut taken = normalized(source, agent_id, &taken_back_id(main_native), words);
    taken.session.parent_id = Some(stable_session_id(&source.store.id, main_native));
    taken.session.native_parent_id = Some(main_native.into());
    taken
}

/// A taken-back part whose messages keep the sequence numbers they had in the chat, so the
/// archive recognizes them as the same words.
fn part_seqs(source: &SourceProvenance, agent_id: &str, main_native: &str, words: &[(u32, &str)]) -> NormalizedSession {
    let id = stable_session_id(&source.store.id, &taken_back_id(main_native));
    let messages = words
        .iter()
        .map(|(seq, text)| message(&id, *seq, text))
        .collect::<Vec<_>>();
    let mut taken = normalized(source, agent_id, &taken_back_id(main_native), &[]);
    taken.session.id = id.clone();
    taken.messages = messages;
    for m in &mut taken.messages {
        m.session_id = id.clone();
    }
    taken.session.parent_id = Some(stable_session_id(&source.store.id, main_native));
    taken.session.native_parent_id = Some(main_native.into());
    taken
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

fn archive_with(agent_id: &str) -> Archive {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent(agent_id)).unwrap();
    archive
}

fn suppress(archive: &Archive, batch: &mut ImportBatch, partners: &[StoreIdentity]) -> usize {
    suppress_moved_home_copies(archive, batch, partners).unwrap()
}

#[test]
fn moved_claude_machine_row_needs_the_same_transcript_to_match_an_old_user_row() {
    let archive = archive_with("claude-code");
    let mut old = source("/default-home");
    old.adapter_version = "1.4.0".into();
    let mut moved = source("/moved-home");
    moved.adapter_version = "1.5.0".into();
    let words = ["machine context", "answer"];
    let stored = normalized(&old, "claude-code", "chat-x", &words);
    archive.import_batch(&batch(old.clone(), vec![stored])).unwrap();
    let reading = |source: &SourceProvenance| {
        let mut session = normalized(source, "claude-code", "chat-x", &words);
        session.messages[0].role = "system".into();
        batch(source.clone(), vec![session])
    };
    let partners = [old.store.clone()];
    assert_eq!(suppress(&archive, &mut reading(&moved), &partners), 0, "different bytes");
    moved.checkpoint.digest = old.checkpoint.digest;
    let mut changed = reading(&moved);
    changed.sessions[0].messages[1].blocks = vec![ContentBlock::Text { text: "another answer".into() }];
    assert_eq!(suppress(&archive, &mut changed, &partners), 0, "different content");
    assert_eq!(suppress(&archive, &mut reading(&moved), &partners), 1, "unchanged isMeta record");
    moved.adapter_version = "1.9.3".into();
    assert_eq!(suppress(&archive, &mut reading(&moved), &partners), 1, "joined reader");
    moved.adapter_version = "1.4.0".into();
    assert_eq!(suppress(&archive, &mut reading(&moved), &partners), 0, "no reader change");
}

#[test]
fn moved_gemini_context_matches_only_an_older_reading_with_the_same_blocks() {
    let source = |root: &str, version: &str| {
        let mut src = source_with("gemini-cli-chats", root, "project/chats/session-x.jsonl");
        src.adapter_id = "gemini-cli".into();
        src.adapter_version = version.into();
        src
    };
    for (before, after, copies) in [
        ("0.8.0-unverified", "0.12.1-unverified", 1),
        ("0.8.0", "0.12.1", 1),
        ("0.12.1", "0.12.1", 0),
        ("0.12.1-unverified", "0.12.1", 0),
        ("0.13.0-unverified", "0.12.1-unverified", 0),
        ("0.12.1", "0.8.0", 0),
        ("unknown", "0.12.1", 0),
    ] {
        let archive = archive_with("gemini-cli");
        let old = source("/default/.gemini/tmp", before);
        let moved = source("/moved/.gemini/tmp", after);
        let words = ["<session_context>project</session_context>", "answer", "my question"];
        let chat = |src: &SourceProvenance| {
            let mut chat = normalized(src, "gemini-cli", "chat-x", &words);
            chat.messages[2].blocks.push(ContentBlock::Text { text: "my second part".into() });
            chat
        };
        archive.import_batch(&batch(old.clone(), vec![chat(&old)])).unwrap();
        // The old folder is gone. Only its archived reading is available, and the
        // new reader includes .project_root in the digest.
        let partners = [old.store];
        let mut reading = chat(&moved);
        reading.messages[0].role = "system".into();
        let mut copy = batch(moved, vec![reading]);
        let mut other_context = copy.clone();
        other_context.sessions[0].messages[0].blocks[0] = ContentBlock::Text {
            text: "<session_context>elsewhere</session_context>".into(),
        };
        assert_eq!(suppress(&archive, &mut other_context, &partners), 0, "context changed");
        let mut changed = copy.clone();
        changed.sessions[0].messages[2].blocks[1] = ContentBlock::Text { text: "new words".into() };
        assert_eq!(suppress(&archive, &mut changed, &partners), 0, "typed words changed");
        let mut reordered = copy.clone();
        reordered.sessions[0].messages[2].blocks.reverse();
        assert_eq!(suppress(&archive, &mut reordered, &partners), 0, "block order changed");
        assert_eq!(suppress(&archive, &mut copy, &partners), copies, "{before} to {after}");
        archive.import_batch_paired(&copy, &partners).unwrap();
        assert_eq!(archive.stats().unwrap().sessions, if copies == 1 { 1 } else { 2 });
    }
}

/// One chat in two folders, each entry with its own taken-back part. `go_on` makes the moved
/// chat a chat of its own.
fn two_entries_each_with_a_part(agent_id: &str) -> (Archive, SourceProvenance, SourceProvenance, ImportBatch) {
    let archive = archive_with(agent_id);
    let default = source_with(&format!("{agent_id}-history"), "/default-home", "session.jsonl");
    let moved = source_with(&format!("{agent_id}-history"), "/moved-home", "session.jsonl");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![
                normalized(&default, agent_id, "chat-x", &["a", "b", "e"]),
                part(&default, agent_id, "chat-x", &["c", "d"]),
            ],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![
            normalized(&moved, agent_id, "chat-x", &["a", "b", "e", "f"]),
            part(&moved, agent_id, "chat-x", &["c", "d"]),
        ],
    );
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch_paired(&copy, &[default.store.clone()]).unwrap();
    (archive, default, moved, copy)
}

fn moved_part_id(moved: &SourceProvenance) -> String {
    stable_session_id(&moved.store.id, &taken_back_id("chat-x"))
}

#[test]
fn removing_one_entry_keeps_the_other_entrys_part() {
    for remove_default in [true, false] {
        let (archive, default, moved, copy) = two_entries_each_with_a_part("claude-code");
        assert_eq!(archive.stats().unwrap().sessions, 4, "two chats, each with its part");
        let removed = if remove_default {
            stable_session_id(&default.store.id, "chat-x")
        } else {
            stable_session_id(&moved.store.id, "chat-x")
        };
        let kept_store = if remove_default { &moved } else { &default };
        assert!(archive.remove_session(&removed).unwrap());
        let kept_part = stable_session_id(&kept_store.store.id, &taken_back_id("chat-x"));
        assert!(
            archive.get_session(&kept_part).unwrap().is_some(),
            "the kept entry's taken-back part stays when the other entry is removed (remove_default={remove_default})"
        );
        assert_eq!(
            archive.session_messages(&kept_part).unwrap().len(),
            2,
            "the kept part still holds its words"
        );
        // The next import of the kept folder changes nothing and does not refuse the part.
        let again = copy.clone();
        archive.import_batch_paired(&again, &[default.store.clone()]).unwrap();
        assert!(
            archive.get_session(&kept_part).unwrap().is_some(),
            "the kept part is still there after the next import"
        );
    }
}

#[test]
fn removing_one_goose_chat_keeps_the_other_chats_part() {
    let archive = archive_with("goose");
    let default = source_with("goose-history", "/default-home", "db1");
    let moved = source_with("goose-history", "/moved-home", "db2");
    // Two DIFFERENT chats under the same day number D_1, one in each folder.
    archive
        .import_batch(&batch(
            default.clone(),
            vec![
                normalized(&default, "goose", "D_1", &["p", "q"]),
                part(&default, "goose", "D_1", &["r"]),
            ],
        ))
        .unwrap();
    let mut copy = batch(
        moved.clone(),
        vec![
            normalized(&moved, "goose", "D_1", &["s", "t"]),
            part(&moved, "goose", "D_1", &["u"]),
        ],
    );
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch_paired(&copy, &[default.store.clone()]).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 4, "two different goose chats, each with its part");

    assert!(archive.remove_session(&stable_session_id(&default.store.id, "D_1")).unwrap());
    let other_part = stable_session_id(&moved.store.id, &taken_back_id("D_1"));
    assert!(
        archive.get_session(&other_part).unwrap().is_some(),
        "the other goose chat's part stays: it is a different chat that only shares the day number"
    );
    assert_eq!(archive.session_messages(&other_part).unwrap().len(), 1);
}

#[test]
fn a_part_of_a_chat_that_lives_on_comes_in_after_the_old_entry_is_removed() {
    let archive = archive_with("claude-code");
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(default.clone(), vec![normalized(&default, "claude-code", "chat-x", &["a", "b", "e"])]))
        .unwrap();
    let mut copy = batch(moved.clone(), vec![normalized(&moved, "claude-code", "chat-x", &["a", "b", "e", "f"])]);
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch_paired(&copy, &[default.store.clone()]).unwrap();
    assert_eq!(archive.stats().unwrap().sessions, 2, "two entries, no parts yet");

    // The old entry is removed. The mark for its taken-back part is written although there is none.
    assert!(archive.remove_session(&stable_session_id(&default.store.id, "chat-x")).unwrap());

    // Words are taken back in the chat that lives on: the part must come in.
    let mut rewound = batch(
        moved.clone(),
        vec![
            normalized(&moved, "claude-code", "chat-x", &["a", "b", "e"]),
            part_seqs(&moved, "claude-code", "chat-x", &[(4, "f")]),
        ],
    );
    advance_read(&mut rewound, 2);
    suppress(&archive, &mut rewound, &[default.store.clone()]);
    archive.import_batch_paired(&rewound, &[default.store.clone()]).unwrap();
    let moved_part = stable_session_id(&moved.store.id, &taken_back_id("chat-x"));
    assert!(
        archive.get_session(&moved_part).unwrap().is_some(),
        "the taken-back part of the chat that lives on comes in"
    );
    assert_eq!(archive.session_messages(&moved_part).unwrap().len(), 1);
}

#[test]
fn a_part_removed_alone_stays_away_through_the_other_folder() {
    let archive = archive_with("claude-code");
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(
            default.clone(),
            vec![
                normalized(&default, "claude-code", "chat-x", &["a", "b", "e"]),
                part(&default, "claude-code", "chat-x", &["c", "d"]),
            ],
        ))
        .unwrap();
    // The person removes only the taken-back part, not the chat.
    assert!(archive.remove_session(&stable_session_id(&default.store.id, &taken_back_id("chat-x"))).unwrap());

    // The moved folder holds the same chat gone on, with the same rewind history.
    let mut copy = batch(
        moved.clone(),
        vec![
            normalized(&moved, "claude-code", "chat-x", &["a", "b", "e", "f"]),
            part(&moved, "claude-code", "chat-x", &["c", "d"]),
        ],
    );
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch_paired(&copy, &[default.store.clone()]).unwrap();
    assert!(
        archive
            .get_session(&stable_session_id(&moved.store.id, &taken_back_id("chat-x")))
            .unwrap()
            .is_none(),
        "a part the person removed alone does not come back through the other folder"
    );
    assert!(
        archive
            .get_session(&stable_session_id(&moved.store.id, "chat-x"))
            .unwrap()
            .is_some(),
        "the chat itself is archived as a chat of its own"
    );
    assert!(archive.remove_session(&stable_session_id(&default.store.id, "chat-x")).unwrap());
    assert_replay_is_clean(&archive, &copy, &[default.store.clone()]);
    copy.sessions[0] = normalized(&moved, "claude-code", "chat-x", &["a", "b", "e", "f", "g"]);
    advance_read(&mut copy, 2);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    assert!(archive.import_batch_paired(&copy, &[default.store.clone()]).unwrap().applied);
    assert!(archive.get_session(&stable_session_id(&moved.store.id, &taken_back_id("chat-x"))).unwrap().is_none());
    assert_eq!(archive.session_message_count(&stable_session_id(&moved.store.id, "chat-x")).unwrap(), 5);
}

/// Read a fork on either side of the first import of its parent's moved copy.
fn fork_chain(fork_first: bool, goes_on: bool) -> (Archive, SourceProvenance, ImportBatch) {
    let archive = archive_with("claude-code");
    let default = source_with("claude-code-history", "/default-home", "session-p.jsonl");
    archive
        .import_batch(&batch(default.clone(), vec![normalized(&default, "claude-code", "parent-p", &["root", "branch"])]))
        .unwrap();
    // The parent copy in the moved folder, unchanged: left out as a copy, never stored.
    let moved_parent = source_with("claude-code-history", "/moved-home", "chats/session-p.jsonl");
    let mut parent_copy = batch(
        moved_parent.clone(),
        vec![normalized(&moved_parent, "claude-code", "parent-p", &["root", "branch"])],
    );
    advance_read(&mut parent_copy, 1);
    let mut read_parent = || {
        suppress(&archive, &mut parent_copy, &[default.store.clone()]);
        archive.import_batch_paired(&parent_copy, &[default.store.clone()]).unwrap();
    };
    if !fork_first {
        read_parent();
    }

    // The link goes to the copy that was kept.
    let moved_fork = source_with("claude-code-history", "/moved-home", "chats/subagent-f.jsonl");
    let mut fork = normalized(&moved_fork, "claude-code", "fork-f", &["root", "branch", "own"]);
    fork.session.native_parent_id = Some("parent-p".into());
    fork.session.parent_id = Some(stable_session_id(&moved_fork.store.id, "parent-p"));
    let fork_batch = batch(moved_fork.clone(), vec![fork]);
    let mut reading = fork_batch.clone();
    suppress(&archive, &mut reading, &[default.store.clone()]);
    archive.import_batch_paired(&reading, &[default.store.clone()]).unwrap();
    if fork_first {
        read_parent();
    }

    if goes_on {
        // Later the parent goes on in the moved folder and becomes a chat of its own.
        let mut parent_longer = batch(
            moved_parent.clone(),
            vec![normalized(&moved_parent, "claude-code", "parent-p", &["root", "branch", "more"])],
        );
        advance_read(&mut parent_longer, 2);
        suppress(&archive, &mut parent_longer, &[default.store.clone()]);
        archive.import_batch_paired(&parent_longer, &[default.store.clone()]).unwrap();
    }
    (archive, default, fork_batch)
}

fn assert_replay_is_clean(archive: &Archive, replay: &ImportBatch, partners: &[StoreIdentity]) {
    let before = archive.recent_diagnostics(9).unwrap().len();
    let mut replay = replay.clone();
    suppress(archive, &mut replay, partners);
    archive.import_batch_paired(&replay, partners).unwrap();
    let after = archive.recent_diagnostics(9).unwrap();
    assert_eq!(
        after.len(),
        before,
        "an unchanged file must not be refused: no error, no rejected note (got {:?})",
        after.iter().map(|d| d.code.clone()).collect::<Vec<_>>()
    );
}

#[test]
fn a_subagent_link_read_before_its_parent_does_not_turn() {
    let (archive, default, fork_batch) = fork_chain(true, true);
    assert_replay_is_clean(&archive, &fork_batch, &[default.store.clone()]);
}

#[test]
fn a_fork_link_whose_parent_goes_on_later_does_not_turn() {
    // The parent copy is a plain copy first and goes on only after the fork was read.
    let (archive, default, fork_batch) = fork_chain(false, true);
    assert_replay_is_clean(&archive, &fork_batch, &[default.store.clone()]);
}

#[test]
fn a_fork_link_survives_the_removal_of_the_parent() {
    let (archive, default, fork_batch) = fork_chain(false, false);
    assert!(archive.remove_session(&stable_session_id(&default.store.id, "parent-p")).unwrap());
    assert_replay_is_clean(&archive, &fork_batch, &[default.store.clone()]);
}

#[test]
fn a_chat_of_its_own_whose_last_words_are_taken_back_is_updated_at_once() {
    let archive = archive_with("claude-code");
    let default = source("/default-home");
    let moved = source("/moved-home");
    archive
        .import_batch(&batch(default.clone(), vec![normalized(&default, "claude-code", "chat-x", &["a", "b"])]))
        .unwrap();
    let mut copy = batch(moved.clone(), vec![normalized(&moved, "claude-code", "chat-x", &["a", "b", "c"])]);
    advance_read(&mut copy, 1);
    suppress(&archive, &mut copy, &[default.store.clone()]);
    archive.import_batch_paired(&copy, &[default.store.clone()]).unwrap();
    let own = stable_session_id(&moved.store.id, "chat-x");
    assert_eq!(
        archive.session_messages(&own).unwrap().len(),
        3,
        "the continued copy is a chat of its own"
    );

    // The last words are taken back in the moved folder.
    let mut rewound = batch(
        moved.clone(),
        vec![
            normalized(&moved, "claude-code", "chat-x", &["a", "b"]),
            part_seqs(&moved, "claude-code", "chat-x", &[(3, "c")]),
        ],
    );
    advance_read(&mut rewound, 2);
    suppress(&archive, &mut rewound, &[default.store.clone()]);
    archive.import_batch_paired(&rewound, &[default.store.clone()]).unwrap();
    assert_eq!(
        archive.session_messages(&own).unwrap().len(),
        2,
        "the chat of its own is updated at once when its last words are taken back"
    );
    let own_part = stable_session_id(&moved.store.id, &taken_back_id("chat-x"));
    assert!(
        archive.get_session(&own_part).unwrap().is_some(),
        "the taken-back words move to the part"
    );
}
