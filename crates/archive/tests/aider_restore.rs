//! Aider appends several conversations to a single Markdown history.
mod common;

use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use orrery_archive::{Archive, ContentBlock, SessionFilter};
use std::{fs, path::Path};

const FIRST: &str = "# aider chat started at 2026-12-30 10:00:01\n\n#### first  \n\nanswer\n\n";
const TAIL: &str = "#### amber  \n\ncobalt\n\n";
const OTHER: &str = "# aider chat started at 2026-12-30 10:00:02\n\n#### another  \n\nsecond answer\n\n";

fn read(db: &Archive, dir: &Path, text: &str) {
    fs::write(dir.join(".aider.chat.history.md"), text).unwrap();
    let adapter = get_builtin_adapter("aider").unwrap();
    let mut b = AdapterEngine::fixture_batches(&adapter, dir).unwrap().pop().unwrap();
    if let Some(old) = db.source_checkpoint(&b.source.key()).unwrap() {
        let p = &mut b.source;
        let shorter = p.checkpoint.offset < old.checkpoint.offset || p.checkpoint.records < old.checkpoint.records;
        p.generation = old.generation + u64::from(shorter);
        if !shorter {
            let changed = p.adapter_version != old.adapter_version || p.checkpoint.digest != old.checkpoint.digest;
            p.checkpoint.revision = old.checkpoint.revision + u64::from(changed);
        }
        for n in &mut b.sessions {
            n.session.provenance = p.clone();
            for m in &mut n.messages {
                m.id = orrery_archive::normalized_message_id(&n.session.id, None, &p.key(), p.generation, m.seq);
            }
        }
    }
    let out = db.import_batch(&b).unwrap();
    assert!(out.applied || out.reason.as_deref() == Some("replay"), "{out:?}");
    assert!(out.refused.is_empty(), "{out:?}");
}

fn chats(db: &Archive) -> Vec<Vec<String>> {
    let mut result: Vec<Vec<String>> = db.sessions_query(&SessionFilter::default()).unwrap().items.iter().map(|s| {
        db.session_messages(&s.id).unwrap().into_iter().map(|m| match &m.blocks[0] {
            ContentBlock::Text { text } => text.clone(),
            other => panic!("expected text, got {other:?}"),
        }).collect()
    }).collect();
    result.sort();
    result
}

#[test]
fn restore_aider_then_start_another_chat() {
    for observe in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        let db = Archive::open(&path).unwrap();
        db.register_agent(&common::agent("aider")).unwrap();
        read(&db, dir.path(), &format!("{FIRST}{TAIL}"));
        if observe {
            read(&db, dir.path(), FIRST);
        }
        let now = format!("{FIRST}{OTHER}");
        read(&db, dir.path(), &now);
        drop(db);
        let db = Archive::open(&path).unwrap();
        read(&db, dir.path(), &now);
        assert_eq!(chats(&db), [vec!["another", "second answer"], vec!["first", "answer", "amber", "cobalt"]]);
        for word in ["amber", "cobalt"] {
            assert_eq!(db.search(word, &Default::default()).unwrap().len(), 1);
        }
    }
}

#[test]
fn restore_aider_then_finish_the_same_turn() {
    let dir = tempfile::tempdir().unwrap();
    let db = Archive::in_memory().unwrap();
    db.register_agent(&common::agent("aider")).unwrap();
    let read = |text: &str| read(&db, dir.path(), text);
    read(&format!("{FIRST}{TAIL}"));
    read(&format!("{FIRST}#### amber  \n\ncob"));
    assert_eq!(chats(&db), [vec!["first", "answer", "amber", "cobalt"]]);
    read(&format!("{FIRST}{TAIL}#### later  \n\ngold\n"));
    assert_eq!(chats(&db), [vec!["first", "answer", "amber", "cobalt", "later", "gold"]]);
    let id = db.sessions_query(&Default::default()).unwrap().items[0].id.clone();
    assert!(db.remove_session(&id).unwrap());
    read(&format!("{FIRST}{OTHER}"));
    assert_eq!(chats(&db), [vec!["another", "second answer"]]);
}

#[test]
fn restore_aider_then_remove_the_original_but_keep_writing_in_the_other_entry() {
    let dir = tempfile::tempdir().unwrap();
    let db = Archive::in_memory().unwrap();
    db.register_agent(&common::agent("aider")).unwrap();
    let read = |text: &str| read(&db, dir.path(), text);
    read(&format!("{FIRST}{TAIL}"));
    let id = db.sessions_query(&Default::default()).unwrap().items[0].id.clone();
    let fork = format!("{FIRST}#### apricot  \n\nsilver\n\n");
    read(&fork);
    assert!(db.remove_session(&id).unwrap());
    let grown = format!("{fork}#### later  \n\ngold\n\n");
    read(&grown);
    read(&grown);
    assert_eq!(chats(&db), [vec!["first", "answer", "apricot", "silver", "later", "gold"]]);
    read(&format!("{FIRST}{TAIL}"));
    assert_eq!(chats(&db), [vec!["first", "answer", "apricot", "silver", "later", "gold"]]);
}

#[test]
fn restore_aider_then_continue_differently() {
    for observe in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = Archive::in_memory().unwrap();
        db.register_agent(&common::agent("aider")).unwrap();
        let read = |text: &str| read(&db, dir.path(), text);
        read(&format!("{FIRST}{TAIL}"));
        if observe {
            read(FIRST);
            assert_eq!(chats(&db), [vec!["first", "answer", "amber", "cobalt"]]);
        }
        let fork = format!("{FIRST}#### apricot  \n\nsilver\n\n");
        read(&fork);
        read(&fork);
        let grown = format!("{fork}#### later  \n\ngold\n\n");
        read(&grown);
        read(&grown);
        assert_eq!(chats(&db), [
            vec!["first", "answer", "amber", "cobalt"],
            vec!["first", "answer", "apricot", "silver", "later", "gold"],
        ]);
        let id = db.sessions_query(&Default::default()).unwrap().items.into_iter().find(|s| s.turns == 3).unwrap().id;
        assert!(db.remove_session(&id).unwrap());
        read(&format!("{grown}{OTHER}"));
        assert_eq!(chats(&db), [vec!["another", "second answer"], vec!["first", "answer", "amber", "cobalt"]]);
    }
}

#[test]
fn an_old_aider_reading_and_its_replacement_stay_separate_on_replay() {
    for reply in ["# Title\n\nbody", "# Title"] {
        let dir = tempfile::tempdir().unwrap();
        let db = Archive::in_memory().unwrap();
        db.register_agent(&common::agent("aider")).unwrap();
        let text = format!("{FIRST}#### amber  \n\n{reply}\n\n#### last  \n\nend\n\n");
        let batch = |history: &str| {
            fs::write(dir.path().join(".aider.chat.history.md"), history).unwrap();
            AdapterEngine::fixture_batches(&get_builtin_adapter("aider").unwrap(), dir.path()).unwrap().pop().unwrap()
        };
        // Reader 1.2.0 skipped a leading heading but checkpointed the whole file.
        let mut b = batch(&text.replace("# Title\n", ""));
        let now = batch(&text);
        b.source.checkpoint.digest = now.source.checkpoint.digest;
        b.source.checkpoint.offset = now.source.checkpoint.offset;
        b.source.adapter_version = "1.2.0".into();
        b.sessions[0].session.provenance = b.source.clone();
        let old = &b.sessions[0];
        assert!(db.import_batch(&b).unwrap().applied);
        let newer = vec!["first", "answer", "amber", reply, "last", "end"];
        for _ in 0..2 {
            read(&db, dir.path(), &text);
            assert_eq!(db.session_messages(&old.session.id).unwrap(), old.messages);
            let entries = chats(&db);
            assert_eq!(entries.len(), 2);
            assert!(entries.iter().any(|entry| entry == &newer));
        }
        assert!(db.remove_session(&old.session.id).unwrap());
        read(&db, dir.path(), &text);
        assert_eq!(chats(&db), [newer]);
    }
}

#[test]
fn a_longer_file_cannot_replace_an_answer_with_the_same_words_in_another_role() {
    let dir = tempfile::tempdir().unwrap();
    let db = Archive::in_memory().unwrap();
    db.register_agent(&common::agent("aider")).unwrap();
    read(&db, dir.path(), &format!("{FIRST}{TAIL}"));
    let id = db.sessions_query(&Default::default()).unwrap().items[0].id.clone();
    let before = db.session_messages(&id).unwrap();
    read(&db, dir.path(), &format!("{FIRST}#### amber  \n\n> cobalt  \n\n#### later  \n\nnow\n"));
    assert_eq!(db.session_messages(&id).unwrap(), before);
    assert_eq!(chats(&db).len(), 2);
}

#[test]
fn a_cut_keeps_code_fences_and_typed_spaces_even_if_another_chat_hides_it() {
    for (old, short) in [("#### code  \n\nred\n```\n", "#### code  \n\nred\n"), ("#### q     \n", "#### q  \n")] {
        let dir = tempfile::tempdir().unwrap();
        let db = Archive::in_memory().unwrap();
        db.register_agent(&common::agent("aider")).unwrap();
        read(&db, dir.path(), &format!("{FIRST}{old}"));
        let id = db.sessions_query(&Default::default()).unwrap().items[0].id.clone();
        let before = db.session_messages(&id).unwrap();
        read(&db, dir.path(), &format!("{FIRST}{short}{OTHER}"));
        assert_eq!(db.session_messages(&id).unwrap(), before);
        assert_eq!(chats(&db).len(), 2);
    }
}
