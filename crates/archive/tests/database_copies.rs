//! A shared database can hold a chat that went on in two ways. The first reading stays the
//! conversation, and the other one is a saved copy of its own.

mod common;

use common::*;
use orrery_archive::*;
use std::collections::BTreeMap;

fn text(words: &str) -> ContentBlock {
    ContentBlock::Text { text: words.into() }
}

fn rows(rows: &[(&str, &str)]) -> Vec<Message> {
    rows.iter()
        .enumerate()
        .map(|(at, (id, words))| Message {
            id: String::new(),
            session_id: String::new(),
            native_id: Some((*id).into()),
            seq: (at + 1) as u32,
            role: if at % 2 == 0 { "user".into() } else { "assistant".into() },
            at: Some(1_700_000_000_000 + at as i64 * 1000),
            blocks: vec![text(words)],
        })
        .collect()
}

fn database(generation: u64, revision: u64, one: Vec<Message>, two: Vec<Message>) -> ImportBatch {
    let source = SourceProvenance {
        store: StoreIdentity::new("test-history", "fixture://test", "database-copies"),
        source_id: "hermes-state-db".into(),
        adapter_id: "hermes-agent-cli".into(),
        adapter_version: "1".into(),
        source_path: "state.db".into(),
        file_identity: format!("synthetic:inode:{generation}"),
        generation,
        checkpoint: Checkpoint {
            revision,
            offset: generation * 100 + revision,
            records: 1,
            digest: stable_id("checkpoint", &[&generation.to_string(), &revision.to_string()]),
        },
    };
    let mut sessions = Vec::new();
    for (native, title, messages) in [
        ("one", "First chat", one),
        ("two", "Second chat", two),
    ] {
        let id = stable_session_id(&source.store.id, native);
        let mut messages = messages;
        for m in &mut messages {
            m.session_id = id.clone();
            m.id = stable_message_id(&id, m.native_id.as_deref().unwrap());
        }
        let turns = messages.iter().filter(|m| m.role == "user").count() as u32;
        sessions.push(NormalizedSession {
            session: Session {
                id,
                agent_id: "hermes-agent-cli".into(),
                installation_id: None,
                native_id: Some(native.into()),
                provenance: source.clone(),
                project_root: Some("/synthetic".into()),
                title: Some(title.into()),
                started_at: Some(1_700_000_000_000),
                ended_at: None,
                model: Some("test-model".into()),
                status: "unknown".into(),
                completion: None,
                turns,
                usage: Usage::default(),
                parent_id: None,
                native_parent_id: None,
            },
            messages,
        });
    }
    ImportBatch {
        source,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions,
        diagnostics: vec![],
        live_updates: vec![],
    }
}

fn without_message_ids(mut batch: ImportBatch) -> ImportBatch {
    let key = batch.source.key();
    for n in &mut batch.sessions {
        for m in &mut n.messages {
            m.native_id = None;
            m.id = normalized_message_id(&n.session.id, None, &key, batch.source.generation, m.seq);
        }
    }
    batch
}

fn without_message_ids_or_times(mut batch: ImportBatch) -> ImportBatch {
    batch = without_message_ids(batch);
    for n in &mut batch.sessions {
        for m in &mut n.messages {
            m.at = None;
        }
    }
    batch
}

fn add_taken_back(batch: &mut ImportBatch, words: &str) {
    let message = rows(&[("t1", words)]).remove(0);
    add_taken_back_message(batch, message, words);
}

fn add_taken_back_message(batch: &mut ImportBatch, message: Message, words: &str) {
    let first = batch.sessions[0].clone();
    let native = armillary_model::taken_back_id("one");
    let id = stable_session_id(&batch.source.store.id, &native);
    let mut message = message;
    message.seq = 1;
    message.session_id = id.clone();
    message.id = stable_message_id(&id, message.native_id.as_deref().unwrap());
    batch.sessions.push(NormalizedSession {
        session: Session {
            id: id.clone(),
            agent_id: "hermes-agent-cli".into(),
            installation_id: None,
            native_id: Some(native),
            provenance: batch.source.clone(),
            project_root: Some("/synthetic".into()),
            title: Some(format!("Taken back: {words}")),
            started_at: first.session.started_at,
            ended_at: None,
            model: first.session.model.clone(),
            status: "unknown".into(),
            completion: None,
            turns: 1,
            usage: Usage::default(),
            parent_id: Some(first.session.id.clone()),
            native_parent_id: Some("one".into()),
        },
        messages: vec![message],
    });
}

fn hermes() -> Archive {
    let archive = archive();
    archive.register_agent(&agent("hermes-agent-cli")).unwrap();
    archive
}

fn words(archive: &Archive, session: &str) -> Vec<String> {
    archive
        .session_messages(session)
        .unwrap()
        .into_iter()
        .map(|m| {
            m.blocks
                .into_iter()
                .map(|b| match b {
                    ContentBlock::Text { text } => text,
                    _ => String::new(),
                })
                .collect()
        })
        .collect()
}

fn copies(archive: &Archive) -> Vec<Session> {
    let mut copies: Vec<_> = archive
        .sessions_query(&SessionFilter::default())
        .unwrap()
        .items
        .into_iter()
        .filter(|s| s.title.as_deref().is_some_and(|t| t.starts_with("Saved copy of ")))
        .collect();
    copies.sort_by(|a, b| a.id.cmp(&b.id));
    copies
}

fn hits_by_session(archive: &Archive, query: &str) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for hit in archive.search(query, &SearchFilter::default()).unwrap() {
        *out.entry(hit.session_id).or_default() += 1;
    }
    out
}

fn first_reading() -> ImportBatch {
    database(
        1,
        1,
        rows(&[("m1", "shared start"), ("m2", "original turn")]),
        rows(&[("b1", "other start")]),
    )
}

fn branch_reading(generation: u64) -> ImportBatch {
    database(
        generation,
        1,
        rows(&[
            ("m1", "shared start"),
            ("m2", "branch turn"),
            ("m3", "branch continues"),
        ]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    )
}

fn import_first_and_branch(archive: &Archive) -> (ImportBatch, ImportBatch) {
    let first = first_reading();
    archive.import_batch(&first).unwrap();
    let branch = branch_reading(2);
    archive.import_batch(&branch).unwrap();
    (first, branch)
}

#[test]
fn only_the_chat_that_went_on_differently_becomes_a_saved_copy() {
    let archive = hermes();
    let first = first_reading();
    archive.import_batch(&first).unwrap();
    let branch = branch_reading(2);
    let outcome = archive.import_batch(&branch).unwrap();

    assert_eq!(outcome.reason, None);
    assert!(outcome.refused.is_empty());
    assert_eq!(archive.stats().unwrap().sessions, 3);
    let copies = copies(&archive);
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].title.as_deref(), Some("Saved copy of First chat"));
    assert_eq!(copies[0].native_id, None);

    let original = &first.sessions[0].session.id;
    let other = &first.sessions[1].session.id;
    assert_eq!(copies[0].parent_id.as_deref(), Some(original.as_str()));
    assert_eq!(words(&archive, original), ["shared start", "original turn"]);
    assert_eq!(words(&archive, &copies[0].id), ["shared start", "branch turn", "branch continues"]);
    assert_eq!(words(&archive, other), ["other start", "other continues"]);
}

#[test]
fn two_chats_with_the_same_row_identity_keep_apart() {
    let archive = hermes();
    archive.import_batch(&database(
        1,
        1,
        rows(&[("m1", "same shared start"), ("m2", "same original turn")]),
        rows(&[("m1", "same shared start"), ("m2", "same original turn")]),
    )).unwrap();
    let outcome = archive.import_batch(&database(
        2,
        1,
        rows(&[("m1", "same shared start"), ("m2", "first chat branch")]),
        rows(&[("m1", "same shared start"), ("m2", "second chat branch")]),
    )).unwrap();

    assert_eq!(outcome.reason, None);
    let copies = copies(&archive);
    assert_eq!(copies.len(), 2);
    let first = copies.iter().find(|s| s.title.as_deref() == Some("Saved copy of First chat")).unwrap();
    let second = copies.iter().find(|s| s.title.as_deref() == Some("Saved copy of Second chat")).unwrap();
    assert_eq!(words(&archive, &first.id), ["same shared start", "first chat branch"]);
    assert_eq!(words(&archive, &second.id), ["same shared start", "second chat branch"]);
}

#[test]
fn a_second_split_gets_a_second_copy_and_repeated_reads_add_nothing() {
    let archive = hermes();
    let (_first, branch) = import_first_and_branch(&archive);
    let first_copy = copies(&archive)[0].id.clone();

    let before = archive.stats().unwrap();
    let outcome = archive.import_batch(&branch).unwrap();
    assert!(outcome.applied);
    assert_eq!(archive.stats().unwrap().messages, before.messages);
    assert_eq!(copies(&archive).len(), 1);
    assert_eq!(hits_by_session(&archive, "branch")[&first_copy], 2);

    let continued = database(
        3,
        1,
        rows(&[
            ("m1", "shared start"),
            ("m2", "branch turn"),
            ("m3", "branch continues"),
            ("m4", "branch grows"),
        ]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    archive.import_batch(&continued).unwrap();
    assert_eq!(copies(&archive).len(), 1);
    assert_eq!(words(&archive, &first_copy).len(), 4);

    let split_again = database(
        4,
        1,
        rows(&[
            ("m1", "shared start"),
            ("m2", "branch turn"),
            ("m3", "second split"),
            ("m5", "second split grows"),
        ]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    let outcome = archive.import_batch(&split_again).unwrap();
    assert_eq!(outcome.reason, None);
    let copies = copies(&archive);
    assert_eq!(copies.len(), 2);
    assert_eq!(words(&archive, &first_copy), ["shared start", "branch turn", "branch continues", "branch grows"]);

    let second_copy = copies.iter().find(|s| s.id != first_copy).unwrap();
    assert_eq!(words(&archive, &second_copy.id), ["shared start", "branch turn", "second split", "second split grows"]);
    let hits = hits_by_session(&archive, "shared");
    assert_eq!(hits[&first_copy], 1);
    assert_eq!(hits[&second_copy.id], 1);
}

#[test]
fn a_copy_message_that_streams_longer_is_kept() {
    let archive = hermes();
    let (_first, branch) = import_first_and_branch(&archive);
    let copy = copies(&archive)[0].id.clone();

    let continued = branch.sessions[0].messages[2].clone();
    let mut shortened = database(
        3,
        1,
        rows(&[("m1", "shared start"), ("m2", "branch turn")]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    add_taken_back_message(&mut shortened, continued.clone(), "branch continues");
    archive.import_batch(&shortened).unwrap();

    let mut streamed = database(
        4,
        1,
        rows(&[("m1", "shared start"), ("m2", "branch turn and more words")]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    add_taken_back_message(&mut streamed, continued, "branch continues");
    let outcome = archive.import_batch(&streamed).unwrap();
    assert_eq!(outcome.reason, None);
    assert_eq!(words(&archive, &copy), ["shared start", "branch turn", "branch continues"]);
    let conversations: Vec<_> = copies(&archive)
        .into_iter()
        .filter(|s| s.title.as_deref() == Some("Saved copy of First chat"))
        .collect();
    assert_eq!(conversations.len(), 2);
    let grown = conversations.iter().find(|s| s.id != copy).unwrap();
    assert_eq!(words(&archive, &grown.id), ["shared start", "branch turn and more words"]);
}

#[test]
fn a_rewound_stream_does_not_join_an_older_sibling_copy() {
    let archive = hermes();
    let (_first, _branch) = import_first_and_branch(&archive);
    assert_eq!(copies(&archive).len(), 1);

    let split = database(
        3,
        1,
        rows(&[
            ("m1", "shared start"),
            ("m2", "branch turn"),
            ("m4", "second tail"),
        ]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    let rewound = split.sessions[0].messages[2].clone();
    archive.import_batch(&split).unwrap();
    assert_eq!(copies(&archive).iter().filter(|s| s.title.as_deref() == Some("Saved copy of First chat")).count(), 2);

    let mut shortened = database(
        4,
        1,
        rows(&[("m1", "shared start"), ("m2", "branch turn")]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    add_taken_back_message(&mut shortened, rewound.clone(), "second tail");
    archive.import_batch(&shortened).unwrap();

    let mut streamed = database(
        5,
        1,
        rows(&[("m1", "shared start"), ("m2", "branch turn and more words")]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    add_taken_back_message(&mut streamed, rewound, "second tail");
    let outcome = archive.import_batch(&streamed).unwrap();
    assert_eq!(outcome.reason, None);

    let conversations: Vec<_> = copies(&archive)
        .into_iter()
        .filter(|s| s.title.as_deref() == Some("Saved copy of First chat"))
        .collect();
    assert_eq!(conversations.len(), 3);
    assert!(conversations.iter().any(|s| words(&archive, &s.id) == ["shared start", "branch turn and more words"]));
    assert!(conversations.iter().any(|s| words(&archive, &s.id) == ["shared start", "branch turn", "branch continues"]));
    assert!(conversations.iter().any(|s| words(&archive, &s.id) == ["shared start", "branch turn", "second tail"]));
}

#[test]
fn a_copy_goes_on_when_its_messages_have_no_ids() {
    let archive = hermes();
    let first = without_message_ids(first_reading());
    archive.import_batch(&first).unwrap();
    let branch = without_message_ids(branch_reading(2));
    archive.import_batch(&branch).unwrap();
    let copy = copies(&archive)[0].id.clone();

    let continued = without_message_ids(database(
        3,
        1,
        rows(&[
            ("m1", "shared start"),
            ("m2", "branch turn"),
            ("m3", "branch continues"),
            ("m4", "branch grows"),
        ]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    ));
    let outcome = archive.import_batch(&continued).unwrap();
    assert_eq!(outcome.reason, None);
    assert_eq!(copies(&archive).len(), 1);
    assert_eq!(words(&archive, &copy), ["shared start", "branch turn", "branch continues", "branch grows"]);
    assert_eq!(archive.stats().unwrap().messages, 8);
}

#[test]
fn a_conflict_in_another_chat_does_not_reject_a_database_copy() {
    let archive = hermes();
    let first = database(
        1,
        1,
        rows(&[("m1", "hi"), ("m2", "orig")]),
        rows(&[("b1", "keep"), ("b2", "old")]),
    );
    let other = first.sessions[1].session.id.clone();
    archive.import_batch(&first).unwrap();

    let reading = database(
        2,
        1,
        rows(&[("m1", "hi"), ("m3", "branch")]),
        rows(&[("f1", "foreign")]),
    );
    let outcome = archive.import_batch(&reading).unwrap();

    assert_eq!(outcome.reason.as_deref(), Some("conflicting_sequence"));
    assert_eq!(outcome.refused, [other.clone()]);
    assert_eq!(copies(&archive).len(), 1);
    assert_eq!(words(&archive, &other), ["keep", "old"]);
}

#[test]
fn rows_without_ids_or_times_are_refused_instead_of_copied() {
    let archive = hermes();
    let first = without_message_ids_or_times(first_reading());
    archive.import_batch(&first).unwrap();
    let branch = without_message_ids_or_times(branch_reading(2));
    let outcome = archive.import_batch(&branch).unwrap();

    assert_eq!(outcome.reason.as_deref(), Some("conflicting_sequence"));
    assert!(copies(&archive).is_empty());
    assert_eq!(hits_by_session(&archive, "other").len(), 1);
}

#[test]
fn rows_taken_back_stay_in_the_first_version_when_it_splits() {
    let archive = hermes();
    let first = database(
        1,
        1,
        rows(&[("m1", "shared start"), ("m2", "original turn"), ("m3", "original tail")]),
        rows(&[("b1", "other start")]),
    );
    archive.import_batch(&first).unwrap();
    let taken = first.sessions[0].messages[1].clone();
    let original = first.sessions[0].session.id.clone();

    let mut branch = database(
        2,
        1,
        rows(&[("m1", "shared start"), ("x2", "branch turn"), ("x3", "branch continues")]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    add_taken_back_message(&mut branch, taken, "original turn");
    let outcome = archive.import_batch(&branch).unwrap();
    assert_eq!(outcome.reason, None);

    assert_eq!(words(&archive, &original), ["shared start", "original turn", "original tail"]);
    let copies = copies(&archive);
    assert_eq!(copies.len(), 2);
    let conversation = copies.iter().find(|s| s.title.as_deref() == Some("Saved copy of First chat")).unwrap();
    let back = copies.iter().find(|s| s.id != conversation.id).unwrap();
    assert_eq!(words(&archive, &conversation.id), ["shared start", "branch turn", "branch continues"]);
    assert_eq!(words(&archive, &back.id), ["original turn"]);
    assert_eq!(back.parent_id.as_deref(), Some(conversation.id.as_str()));
}

#[test]
fn turns_taken_back_go_with_their_copy() {
    let archive = hermes();
    archive.import_batch(&first_reading()).unwrap();
    let mut branch = branch_reading(2);
    add_taken_back(&mut branch, "rewound question");
    let outcome = archive.import_batch(&branch).unwrap();
    assert_eq!(outcome.reason, None);

    let copies = copies(&archive);
    assert_eq!(copies.len(), 2);
    let conversation = copies.iter().find(|s| s.title.as_deref() == Some("Saved copy of First chat")).unwrap();
    let back = copies.iter().find(|s| s.id != conversation.id).unwrap();
    assert_eq!(back.parent_id.as_deref(), Some(conversation.id.as_str()));
    assert_eq!(back.native_parent_id, None);
    assert_eq!(words(&archive, &back.id), ["rewound question"]);
}

#[test]
fn a_taken_back_reading_keeps_a_copy_of_its_own() {
    let archive = hermes();
    let first = database(
        1,
        1,
        rows(&[("m1", "hi"), ("m2", "orig"), ("m3", "tail")]),
        rows(&[("b1", "other start")]),
    );
    archive.import_batch(&first).unwrap();

    let rewound = rows(&[("m1", "hi")]).remove(0);
    let mut branch = database(
        2,
        1,
        rows(&[("m1", "hi"), ("m2", "branch"), ("m3", "cont")]),
        rows(&[("b1", "other start")]),
    );
    add_taken_back_message(&mut branch, rewound.clone(), "hi");
    archive.import_batch(&branch).unwrap();
    let before = copies(&archive);
    assert_eq!(before.len(), 2);
    let conversation = before.iter().find(|s| s.title.as_deref() == Some("Saved copy of First chat")).unwrap().id.clone();
    let taken_back = before.iter().find(|s| s.id != conversation).unwrap().id.clone();

    let mut continued = database(
        3,
        1,
        rows(&[("m1", "hi"), ("m2", "branch"), ("m3", "cont"), ("m4", "more")]),
        rows(&[("b1", "other start")]),
    );
    add_taken_back_message(&mut continued, rewound, "hi");
    let outcome = archive.import_batch(&continued).unwrap();
    assert_eq!(outcome.reason, None);

    let copies = copies(&archive);
    assert_eq!(copies.len(), 2);
    let conversation_copy = copies.iter().find(|s| s.id == conversation).unwrap();
    let taken_back_copy = copies.iter().find(|s| s.id == taken_back).unwrap();
    assert_eq!(words(&archive, &conversation_copy.id), ["hi", "branch", "cont", "more"]);
    assert_eq!(words(&archive, &taken_back_copy.id), ["hi"]);
    assert_eq!(taken_back_copy.parent_id.as_deref(), Some(conversation_copy.id.as_str()));
    assert_ne!(conversation_copy.title, taken_back_copy.title);
}

#[test]
fn growth_after_a_take_back_is_one_new_branch_copy() {
    let archive = hermes();
    archive.import_batch(&database(
        1,
        1,
        rows(&[("m1", "hi"), ("m2", "orig")]),
        rows(&[("b1", "other")]),
    )).unwrap();
    let branch = database(
        2,
        1,
        rows(&[("m1", "hi"), ("m2", "branch"), ("m3", "cont")]),
        rows(&[("b1", "other")]),
    );
    let cont = branch.sessions[0].messages[2].clone();
    archive.import_batch(&branch).unwrap();
    assert_eq!(copies(&archive).len(), 1);

    let mut shortened = database(
        3,
        1,
        rows(&[("m1", "hi"), ("m2", "branch")]),
        rows(&[("b1", "other")]),
    );
    add_taken_back_message(&mut shortened, cont.clone(), "cont");
    archive.import_batch(&shortened).unwrap();

    let mut grown = database(
        4,
        1,
        rows(&[("m1", "hi"), ("m2", "branch"), ("m4", "new")]),
        rows(&[("b1", "other")]),
    );
    add_taken_back_message(&mut grown, cont.clone(), "cont");
    let outcome = archive.import_batch(&grown).unwrap();
    assert_eq!(outcome.reason, None);

    let mut continued = database(
        5,
        1,
        rows(&[("m1", "hi"), ("m2", "branch"), ("m4", "new"), ("m5", "more")]),
        rows(&[("b1", "other")]),
    );
    add_taken_back_message(&mut continued, cont, "cont");
    let outcome = archive.import_batch(&continued).unwrap();
    assert_eq!(outcome.reason, None);

    let conversations: Vec<_> = copies(&archive)
        .into_iter()
        .filter(|s| s.title.as_deref() == Some("Saved copy of First chat"))
        .collect();
    assert_eq!(conversations.len(), 2);
    let mut lines: Vec<_> = conversations.iter().map(|s| words(&archive, &s.id)).collect();
    lines.sort();
    assert_eq!(lines, vec![
        vec!["hi".to_string(), "branch".to_string(), "cont".to_string()],
        vec!["hi".to_string(), "branch".to_string(), "new".to_string(), "more".to_string()],
    ]);
}

#[test]
fn an_unmarked_row_in_a_copy_reading_is_refused_instead_of_copied_again() {
    let archive = hermes();
    archive.import_batch(&database(
        1,
        1,
        rows(&[("m1", "hi"), ("m2", "orig")]),
        rows(&[("b1", "other")]),
    )).unwrap();
    archive.import_batch(&database(
        2,
        1,
        rows(&[("m1", "hi"), ("m2", "branch draft")]),
        rows(&[("b1", "other")]),
    )).unwrap();
    assert_eq!(copies(&archive).len(), 1);

    let mut continued = database(
        3,
        1,
        rows(&[("m1", "hi"), ("m2", "branch draft")]),
        rows(&[("b1", "other")]),
    );
    let key = continued.source.key();
    let session = continued.sessions[0].session.id.clone();
    continued.sessions[0].messages.push(Message {
        id: normalized_message_id(&session, None, &key, continued.source.generation, 3),
        session_id: session,
        native_id: None,
        seq: 3,
        role: "user".into(),
        at: None,
        blocks: vec![text("unmarked")],
    });
    let outcome = archive.import_batch(&continued).unwrap();

    assert_eq!(outcome.reason.as_deref(), Some("conflicting_sequence"));
    let copies = copies(&archive);
    assert_eq!(copies.len(), 1);
    assert_eq!(words(&archive, &copies[0].id), ["hi", "branch draft"]);
}

#[test]
fn a_reading_with_nothing_of_its_own_gets_no_document() {
    let archive = hermes();
    let first = database(
        1,
        1,
        rows(&[("m1", "shared start"), ("m2", "original turn"), ("m3", "original tail")]),
        rows(&[("b1", "other start")]),
    );
    archive.import_batch(&first).unwrap();

    let mut one = rows(&[("m1", "shared start"), ("m3", "original tail")]);
    // The row moved up when m2 went away, but it is still the same event with its own role and time.
    one[1].role = "user".into();
    one[1].at = Some(1_700_000_002_000);
    let shorter = database(
        2,
        1,
        one,
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    let outcome = archive.import_batch(&shorter).unwrap();
    assert_eq!(outcome.reason.as_deref(), Some("conflicting_sequence"));
    assert_eq!(outcome.refused, [first.sessions[0].session.id.clone()]);
    assert!(copies(&archive).is_empty());
    assert_eq!(archive.stats().unwrap().sessions, 2);
}

#[test]
fn the_first_database_fits_the_first_version_again() {
    let archive = hermes();
    let (first, _branch) = import_first_and_branch(&archive);
    let copy = copies(&archive)[0].id.clone();

    let back = database(
        3,
        1,
        rows(&[
            ("m1", "shared start"),
            ("m2", "original turn"),
            ("m6", "original continues"),
        ]),
        rows(&[("b1", "other start"), ("b2", "other continues")]),
    );
    let outcome = archive.import_batch(&back).unwrap();
    assert_eq!(outcome.reason, None);
    assert_eq!(copies(&archive).len(), 1);

    let original = &first.sessions[0].session.id;
    assert_eq!(words(&archive, original), ["shared start", "original turn", "original continues"]);
    assert_eq!(words(&archive, &copy), ["shared start", "branch turn", "branch continues"]);

    let shared = hits_by_session(&archive, "shared");
    assert_eq!(shared[original], 1);
    assert_eq!(shared[&copy], 1);
    assert_eq!(archive.search("branch", &SearchFilter::default()).unwrap().len(), 2);
    assert_eq!(archive.search("original", &SearchFilter::default()).unwrap().len(), 2);

    let before = archive.stats().unwrap();
    archive.import_batch(&back).unwrap();
    assert_eq!(archive.stats().unwrap().messages, before.messages);
    assert_eq!(hits_by_session(&archive, "shared"), shared);
}

/// The proof workflow writes this archive with the released v0.1.9 crates. Without that file
/// there is nothing to open here, because making it with this checkout would prove nothing.
#[test]
fn an_archive_written_by_v019_opens_and_takes_the_copy() {
    let Ok(path) = std::env::var("ARMILLARY_COPY_V019_ARCHIVE") else {
        eprintln!("ARMILLARY_COPY_V019_ARCHIVE is not set: the v0.1.9 handoff runs in the proof workflow");
        return;
    };
    let archive = Archive::open(std::path::Path::new(&path)).unwrap();
    archive.register_agent(&agent("hermes-agent-cli")).unwrap();
    let first = first_reading();
    assert_eq!(words(&archive, &first.sessions[0].session.id), ["shared start", "original turn"]);

    let branch = branch_reading(2);
    let outcome = archive.import_batch(&branch).unwrap();
    assert_eq!(outcome.reason, None);
    assert_eq!(copies(&archive).len(), 1);
    assert_eq!(archive.schema_version().unwrap(), 5);
}
