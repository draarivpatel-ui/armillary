//! A database can go back while another conversation in it goes on.
mod common;

use common::*;
use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use orrery_archive::*;

fn read(root: &std::path::Path, id: &str, generation: u64, rev: u64) -> ImportBatch {
    let def = get_builtin_adapter(id).unwrap();
    let mut b = AdapterEngine::fixture_batches(&def, root).unwrap().remove(0);
    b.source.generation = generation;
    b.source.file_identity = format!("synthetic:{generation}");
    revision(&mut b, rev);
    b
}


fn texts(a: &Archive, id: &str) -> Vec<String> {
    a.session_messages(id).unwrap().into_iter().map(|m| m.blocks[0].search_text()).collect()
}

#[test]
fn a_goose_return_with_other_words_does_not_stop_the_chat() {
    for replacement in ["alpha", "completely other words", "alpha beta gamma long form"] {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("sessions")).unwrap();
        let db = rusqlite::Connection::open(home.path().join("sessions/sessions.sqlite")).unwrap();
        db.execute_batch(r#"
            CREATE TABLE sessions(id TEXT PRIMARY KEY);
            CREATE TABLE messages(id INTEGER PRIMARY KEY, message_id TEXT, session_id TEXT,
                role TEXT, content_json TEXT, created_timestamp INTEGER);
            INSERT INTO sessions VALUES ('a');
            INSERT INTO messages VALUES (1,'msg1','a','user','[{"type":"text","text":"alpha beta gamma long form"}]',1700000001);
            INSERT INTO messages VALUES (2,'msg2','a','assistant','[{"type":"text","text":"first answer"}]',1700000002);
        "#).unwrap();
        let a = Archive::in_memory().unwrap();
        a.register_agent(&agent("goose")).unwrap();
        a.import_batch(&read(home.path(), "goose", 1, 1)).unwrap();
        db.execute_batch("DELETE FROM messages WHERE session_id='a'").unwrap();
        check(&a, &read(home.path(), "goose", 1, 2), &[], &["msg1", "msg2"]);

        db.execute("INSERT INTO messages VALUES (7,'msg1','a','user',?1,1700000007)",
            [format!("[{{\"type\":\"text\",\"text\":\"{replacement}\"}}]")]).unwrap();
        db.execute_batch(r#"
            INSERT INTO messages VALUES (8,'msg4','a','user','[{"type":"text","text":"continuation"}]',1700000008);
        "#).unwrap();
        let next = read(home.path(), "goose", 1, 3);
        check(&a, &next, &["msg1", "msg4"], &["msg1", "msg2"]);
        let live = stable_session_id(&next.source.store.id, "a");
        let apart = back_id(&next);
        assert_eq!(texts(&a, &live), [replacement, "continuation"]);
        assert_eq!(texts(&a, &apart), ["alpha beta gamma long form", "first answer"]);
        let stamped = a.session_messages(&apart).unwrap()[0].at;
        assert_eq!(a.search("continuation", &Default::default()).unwrap().len(), 1);

        if replacement == "alpha" {
            let grown = "alpha beta gamma long form and more";
            db.execute("UPDATE messages SET content_json=?1 WHERE message_id='msg1'",
                [format!("[{{\"type\":\"text\",\"text\":\"{grown}\"}}]")]).unwrap();
            check(&a, &read(home.path(), "goose", 1, 4), &["msg1", "msg4"], &["msg1", "msg2"]);
            assert_eq!(texts(&a, &live), [grown, "continuation"]);
            db.execute_batch("DELETE FROM messages WHERE message_id='msg1'").unwrap();
            check(&a, &read(home.path(), "goose", 1, 5), &["msg4"], &["msg1", "msg2"]);
            assert_eq!(texts(&a, &apart), [grown, "first answer"]);
            continue;
        }

        db.execute_batch("DELETE FROM messages WHERE message_id='msg1'").unwrap();
        check(&a, &read(home.path(), "goose", 1, 4), &["msg4"], &["msg1", "msg2"]);
        assert_eq!(texts(&a, &apart), ["alpha beta gamma long form", "first answer"]);
        assert_eq!(a.session_messages(&apart).unwrap()[0].at, stamped);
    }
}

#[test]
fn a_crush_return_with_other_words_does_not_stop_the_chat() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".crush")).unwrap();
    let db = rusqlite::Connection::open(home.path().join(".crush/crush.db")).unwrap();
    db.execute_batch(r#"
        CREATE TABLE sessions(id TEXT PRIMARY KEY);
        CREATE TABLE messages(id TEXT PRIMARY KEY, session_id TEXT, role TEXT, parts TEXT, created_at INTEGER);
        INSERT INTO sessions VALUES ('a');
        INSERT INTO messages VALUES ('msg1','a','assistant','[{"type":"text","data":{"text":"summary long form"}}]',1700000001);
    "#).unwrap();
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("crush")).unwrap();
    a.import_batch(&read(home.path(), "crush", 1, 1)).unwrap();
    db.execute_batch("DELETE FROM messages WHERE id='msg1'").unwrap();
    check(&a, &read(home.path(), "crush", 1, 2), &[], &["msg1"]);
    db.execute_batch(r#"
        INSERT INTO messages VALUES ('msg1','a','assistant','[{"type":"text","data":{"text":"sum"}}]',1700000007);
        INSERT INTO messages VALUES ('msg3','a','user','[{"type":"text","data":{"text":"continuation"}}]',1700000008);
    "#).unwrap();
    let next = read(home.path(), "crush", 1, 3);
    check(&a, &next, &["msg1", "msg3"], &["msg1"]);
    let live = stable_session_id(&next.source.store.id, "a");
    let apart = back_id(&next);
    assert_eq!(texts(&a, &live), ["sum", "continuation"]);
    assert_eq!(texts(&a, &apart), ["summary long form"]);
    db.execute_batch("DELETE FROM messages WHERE id='msg1'").unwrap();
    check(&a, &read(home.path(), "crush", 1, 4), &["msg3"], &["msg1"]);
    assert_eq!(texts(&a, &apart), ["summary long form"]);
}

#[test]
fn a_hermes_return_with_other_words_does_not_stop_the_chat() {
    let home = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(home.path().join("state.db")).unwrap();
    db.execute_batch("
        CREATE TABLE sessions(id TEXT PRIMARY KEY);
        CREATE TABLE messages(id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT, active INTEGER);
        INSERT INTO sessions VALUES ('a');
        INSERT INTO messages VALUES (1,'a','user','question',1), (2,'a','assistant','first answer long form',1);
    ").unwrap();
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("hermes-agent-cli")).unwrap();
    a.import_batch(&read(home.path(), "hermes-agent-cli", 1, 1)).unwrap();
    db.execute_batch("
        UPDATE messages SET active=0 WHERE id<=2;
        INSERT INTO messages VALUES (3,'a','user','continuation',1);
    ").unwrap();
    check(&a, &read(home.path(), "hermes-agent-cli", 2, 1), &["3"], &["1", "2"]);

    db.execute_batch("UPDATE messages SET active=1, content='completely other words' WHERE id=2").unwrap();
    let next = read(home.path(), "hermes-agent-cli", 2, 2);
    check(&a, &next, &["2", "3"], &["1", "2"]);
    let live = stable_session_id(&next.source.store.id, "a");
    let apart = back_id(&next);
    assert_eq!(texts(&a, &live), ["completely other words", "continuation"]);
    assert_eq!(texts(&a, &apart), ["question", "first answer long form"]);
    assert_eq!(a.search("continuation", &Default::default()).unwrap().len(), 1);
}

fn copy_batch(
    adapter: &str,
    path: &str,
    generation: u64,
    rev: u64,
    chats: &[(&str, Vec<(&str, &str)>, Vec<(&str, &str)>)],
) -> ImportBatch {
    let source = SourceProvenance {
        store: StoreIdentity::new("test-history", "fixture://copies", "shared"),
        source_id: "sessions".into(),
        adapter_id: adapter.into(),
        adapter_version: "1".into(),
        source_path: path.into(),
        file_identity: format!("synthetic:{path}"),
        generation,
        checkpoint: Checkpoint {
            revision: rev,
            offset: 1000,
            records: 100,
            digest: stable_id("checkpoint", &[&format!("{path}:{generation}:{rev}")]),
        },
    };
    let mut sessions = Vec::new();
    for (native, rows, back_rows) in chats {
        let id = stable_session_id(&source.store.id, native);
        let messages = rows.iter().enumerate().map(|(i, (mid, text))| {
            let seq = i as u32 + 1;
            Message {
                id: stable_message_id(&id, mid),
                session_id: id.clone(),
                native_id: Some((*mid).into()),
                seq,
                role: if i % 2 == 0 { "user".into() } else { "assistant".into() },
                at: Some(1_700_000_000_000 + i as i64),
                blocks: vec![ContentBlock::Text { text: (*text).into() }],
            }
        }).collect::<Vec<_>>();
        sessions.push(NormalizedSession {
            session: Session {
                id: id.clone(),
                agent_id: adapter.into(),
                installation_id: None,
                native_id: Some((*native).into()),
                provenance: source.clone(),
                project_root: Some("/synthetic".into()),
                title: Some((*native).into()),
                started_at: Some(1_700_000_000_000),
                ended_at: None,
                model: Some("test-model".into()),
                status: "unknown".into(),
                completion: None,
                turns: (rows.len() as u32).div_ceil(2),
                usage: Usage::default(),
                parent_id: None,
                native_parent_id: None,
            },
            messages,
        });
        if back_rows.is_empty() { continue; }
        let back_native = taken_back_id(native);
        let back_id = stable_session_id(&source.store.id, &back_native);
        let messages = back_rows.iter().enumerate().map(|(i, (mid, text))| {
            let seq = i as u32 + 1;
            Message {
                id: stable_message_id(&back_id, mid),
                session_id: back_id.clone(),
                native_id: Some((*mid).into()),
                seq,
                role: if i % 2 == 0 { "user".into() } else { "assistant".into() },
                at: Some(1_700_000_000_000 + i as i64),
                blocks: vec![ContentBlock::Text { text: (*text).into() }],
            }
        }).collect::<Vec<_>>();
        sessions.push(NormalizedSession {
            session: Session {
                id: back_id,
                agent_id: adapter.into(),
                installation_id: None,
                native_id: Some(back_native),
                provenance: source.clone(),
                project_root: Some("/synthetic".into()),
                title: Some("Taken back turns".into()),
                started_at: Some(1_700_000_000_000),
                ended_at: None,
                model: Some("test-model".into()),
                status: "unknown".into(),
                completion: None,
                turns: (back_rows.len() as u32).div_ceil(2),
                usage: Usage::default(),
                parent_id: Some(id),
                native_parent_id: Some((*native).into()),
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

fn copies_batch(path: &str, rev: u64, chats: &[(&str, Vec<(&str, &str)>)]) -> ImportBatch {
    let chats = chats.iter().map(|(native, rows)| (*native, rows.clone(), Vec::new())).collect::<Vec<_>>();
    copy_batch("goose", path, 1, rev, &chats)
}


#[test]
fn a_branching_copy_does_not_delete_hermes_taken_back_rows() {
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("hermes-agent-cli")).unwrap();
    let store = StoreIdentity::new("test-history", "fixture://copies", "shared");
    let back = stable_session_id(&store.id, &taken_back_id("y"));

    let first = copy_batch("hermes-agent-cli", "b/state.db", 2, 1, &[
        ("y", vec![("y1", "question"), ("y2", "answer")], vec![]),
    ]);
    assert!(a.import_batch(&first).unwrap().applied);
    let undo = copy_batch("hermes-agent-cli", "b/state.db", 2, 2, &[
        ("y", vec![("y3", "replacement")], vec![("y1", "question")]),
    ]);
    assert!(a.import_batch(&undo).unwrap().applied);
    assert_eq!(texts(&a, &back), ["question", "answer"]);

    let other_copy = copy_batch("hermes-agent-cli", "a/state.db", 1, 1, &[
        ("x", vec![("x1", "same start"), ("xa", "first copy")], vec![]),
    ]);
    assert!(a.import_batch(&other_copy).unwrap().applied);
    let branching = copy_batch("hermes-agent-cli", "b/state.db", 2, 3, &[
        ("x", vec![("x1", "same start"), ("xb", "second copy")], vec![]),
        ("y", vec![("y3", "replacement")], vec![("y1", "question")]),
    ]);
    let out = a.import_batch(&branching).unwrap();
    assert!(out.applied, "{out:?}");
    assert_eq!(texts(&a, &back), ["question", "answer"]);
    assert_eq!(a.search("answer", &Default::default()).unwrap().len(), 1);
}

#[test]
fn a_branching_copy_is_safe_for_goose_and_crush() {
    for adapter in ["goose", "crush"] {
        let a = Archive::in_memory().unwrap();
        a.register_agent(&agent(adapter)).unwrap();
        let store = StoreIdentity::new("test-history", "fixture://copies", "shared");
        let back = stable_session_id(&store.id, &taken_back_id("y"));

        let first = copy_batch(adapter, "b/state.db", 1, 1, &[
            ("y", vec![("y1", "question"), ("y2", "answer")], vec![]),
        ]);
        assert!(a.import_batch(&first).unwrap().applied);
        let undo = copy_batch(adapter, "b/state.db", 1, 2, &[
            ("y", vec![("y3", "replacement")], vec![]),
        ]);
        assert!(a.import_batch(&undo).unwrap().applied);
        assert_eq!(texts(&a, &back), ["question", "answer"]);

        let other_copy = copy_batch(adapter, "a/state.db", 1, 1, &[
            ("x", vec![("x1", "same start"), ("xa", "first copy")], vec![]),
        ]);
        assert!(a.import_batch(&other_copy).unwrap().applied);
        let branching = copy_batch(adapter, "b/state.db", 1, 3, &[
            ("x", vec![("x1", "same start"), ("xb", "second copy")], vec![]),
            ("y", vec![("y3", "replacement")], vec![]),
        ]);
        let out = a.import_batch(&branching).unwrap();
        assert!(out.applied, "{out:?}");
        assert_eq!(texts(&a, &back), ["question", "answer"], "{adapter}");
        assert_eq!(a.search("answer", &Default::default()).unwrap().len(), 1, "{adapter}");
    }
}

#[test]
fn a_taken_back_session_of_another_copy_does_not_stop_the_file() {
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("goose")).unwrap();
    let first = copies_batch("a/sessions.sqlite", 1, &[
        ("one", vec![("u1", "question"), ("a1", "answer")]),
        ("two", vec![("x1", "first"), ("x2", "second")]),
    ]);
    assert!(a.import_batch(&first).unwrap().applied);
    let edited = copies_batch("a/sessions.sqlite", 2, &[
        ("one", vec![("u1", "question")]),
        ("two", vec![("x1", "first"), ("x2", "second")]),
    ]);
    assert!(a.import_batch(&edited).unwrap().applied);
    let apart = stable_session_id(&first.source.store.id, &taken_back_id("one"));
    assert_eq!(texts(&a, &apart), ["answer"]);

    let copy = copies_batch("z/sessions.sqlite", 1, &[
        ("one", vec![("u1", "question"), ("n1", "new answer")]),
        ("two", vec![("x1", "first"), ("x2", "second")]),
    ]);
    assert!(a.import_batch(&copy).unwrap().applied);
    let next = copies_batch("z/sessions.sqlite", 2, &[
        ("one", vec![("u1", "question")]),
        ("two", vec![("x1", "first"), ("x2", "second"), ("x3", "neighbor")]),
    ]);
    let out = a.import_batch(&next).unwrap();
    assert!(out.applied && out.refused.is_empty(), "{out:?}");
    let live = stable_session_id(&next.source.store.id, "one");
    let other = stable_session_id(&next.source.store.id, "two");
    assert_eq!(texts(&a, &live), ["question"]);
    assert_eq!(texts(&a, &other), ["first", "second", "neighbor"]);
    assert_eq!(texts(&a, &apart), ["answer"]);
}

#[test]
fn an_undo_in_a_backup_leaves_rows_from_before_the_replacement_in_place() {
    let home = tempfile::tempdir().unwrap();
    let db = rusqlite::Connection::open(home.path().join("state.db")).unwrap();
    db.execute_batch("
        CREATE TABLE sessions(id TEXT PRIMARY KEY);
        CREATE TABLE messages(id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT, active INTEGER);
        INSERT INTO sessions VALUES ('a');
        INSERT INTO messages VALUES (1,'a','user','original',1), (2,'a','assistant','answer',1);
    ").unwrap();
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("hermes-agent-cli")).unwrap();
    let first = read(home.path(), "hermes-agent-cli", 1, 1);
    a.import_batch(&first).unwrap();

    // The backup predates the answer. Hermes took back the question there.
    db.execute_batch("
        DELETE FROM messages WHERE id=2;
        UPDATE messages SET active=0 WHERE id=1;
        INSERT INTO sessions VALUES ('b');
        INSERT INTO messages VALUES (2,'b','user','neighbor',1), (3,'a','user','different',1);
    ").unwrap();
    let other = read(home.path(), "hermes-agent-cli", 2, 1);
    check(&a, &other, &["3", "2"], &["1"]);
    assert_eq!(a.search("neighbor", &Default::default()).unwrap().len(), 1);
    let live = stable_session_id(&other.source.store.id, "a");
    assert_eq!(a.search("answer", &Default::default()).unwrap()[0].session_id, live);

    db.execute_batch("INSERT INTO messages VALUES (4,'a','assistant','later',1)").unwrap();
    let next = read(home.path(), "hermes-agent-cli", 2, 2);
    let out = a.import_batch(&next).unwrap();
    assert_eq!(out.reason.as_deref(), Some("conflicting_sequence"));
    assert!(out.refused.contains(&live));
    assert!(out.refused.contains(&back_id(&next)));
    let ids = |id: &str| a.session_messages(id).unwrap().into_iter()
        .map(|m| m.native_id.unwrap()).collect::<Vec<_>>();
    assert_eq!(ids(&live), ["3", "2"]);
    assert_eq!(ids(&back_id(&next)), ["1"]);
}


fn companion_rows(archive: &std::path::Path, id: &str) -> Vec<(String, u32, i64)> {
    let conn = rusqlite::Connection::open(archive).unwrap();
    let mut rows = conn.prepare(
        "SELECT json_extract(payload,'$.native_id'),seq,source_generation FROM messages WHERE session_id=?1 ORDER BY seq,id",
    ).unwrap();
    rows.query_map([id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap()
        .collect::<rusqlite::Result<_>>().unwrap()
}

fn renumbered_companion_history(archive_rows: bool) {
    let home = tempfile::tempdir().unwrap();
    let scratch = tempfile::tempdir().unwrap();
    let archive_path = scratch.path().join("archive.db");
    let db = rusqlite::Connection::open(home.path().join("state.db")).unwrap();
    db.execute_batch("
        CREATE TABLE sessions(id TEXT PRIMARY KEY);
        CREATE TABLE messages(id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content TEXT, active INTEGER, timestamp REAL);
        INSERT INTO sessions VALUES ('a');
        INSERT INTO messages VALUES
            (1,'a','user','back one',0,1700000001),
            (2,'a','assistant','back two',0,1700000002),
            (4,'a','user','start',1,1700000004);
    ").unwrap();
    let a = Archive::open(&archive_path).unwrap();
    a.register_agent(&agent("hermes-agent-cli")).unwrap();
    let first = read(home.path(), "hermes-agent-cli", 1, 1);
    let live = stable_session_id(&first.source.store.id, "a");
    let apart = back_id(&first);
    assert!(a.import_batch(&first).unwrap().applied);
    assert_eq!(companion_rows(&archive_path, &apart).into_iter().map(|(id, ..)| id).collect::<Vec<_>>(), ["1", "2"]);

    db.execute_batch("
        INSERT INTO messages VALUES
            (3,'a','user','archive extra',0,1700000003),
            (5,'a','assistant','backup continuation',1,1700000005);
    ").unwrap();
    let second = read(home.path(), "hermes-agent-cli", 2, 1);
    let out = a.import_batch(&second).unwrap();
    assert!(out.applied && out.refused.is_empty(), "backup: {out:?}");

    db.execute_batch("DELETE FROM messages WHERE id=3").unwrap();
    let deleted = read(home.path(), "hermes-agent-cli", 2, 2);
    let out = a.import_batch(&deleted).unwrap();
    assert!(out.applied && out.refused.is_empty(), "deleted extra: {out:?}");
    if archive_rows {
        let rows = companion_rows(&archive_path, &apart);
        assert_eq!(rows.iter().map(|(id, ..)| id.as_str()).collect::<Vec<_>>(), ["1", "2", "3"]);
        assert_eq!(rows.iter().map(|(_, _, generation)| *generation).collect::<Vec<_>>(), [1, 1, 0]);
    }

    db.execute_batch("
        DELETE FROM messages WHERE id IN (1,2);
        INSERT INTO messages VALUES
            (7,'a','assistant','back two',0,1700000002),
            (8,'a','user','back one',0,1700000001),
            (9,'a','user','after compaction',1,1700000009);
    ").unwrap();
    let third = read(home.path(), "hermes-agent-cli", 2, 3);
    let out = a.import_batch(&third).unwrap();
    assert!(out.applied && out.refused.is_empty(), "renumbered: {out:?}");

    if archive_rows {
        assert_eq!(a.session_messages(&live).unwrap().into_iter().map(|m| m.native_id.unwrap()).collect::<Vec<_>>(), ["4", "5", "9"]);
        let rows = companion_rows(&archive_path, &apart);
        assert_eq!(rows.iter().map(|(id, seq, generation)| (id.as_str(), *seq, *generation)).collect::<Vec<_>>(), [
            ("7", 1, 2), ("8", 2, 2), ("3", 3, 0),
        ]);
        let hits = a.search("archive extra", &Default::default()).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, apart);

        db.execute_batch("
            DELETE FROM messages WHERE id IN (7,8);
            INSERT INTO messages VALUES
                (10,'a','assistant','second scan continuation',1,1700000010),
                (11,'a','assistant','back two',0,1700000002),
                (12,'a','user','back one',0,1700000001),
                (13,'a','user','newly taken',0,1700000013)
        ").unwrap();
        let fourth = read(home.path(), "hermes-agent-cli", 2, 4);
        let out = a.import_batch(&fourth).unwrap();
        assert!(out.applied && out.refused.is_empty(), "second scan: {out:?}");
        assert_eq!(a.session_messages(&live).unwrap().into_iter().map(|m| m.native_id.unwrap()).collect::<Vec<_>>(), ["4", "5", "9", "10"]);
        assert_eq!(companion_rows(&archive_path, &apart).iter().map(|(id, seq, generation)| (id.as_str(), *seq, *generation)).collect::<Vec<_>>(), [
            ("11", 1, 2), ("12", 2, 2), ("13", 3, 2), ("3", 4, 0),
        ]);
        assert_eq!(a.import_batch(&fourth).unwrap().reason.as_deref(), Some("replay"));
        assert_eq!(companion_rows(&archive_path, &apart).iter().map(|(id, seq, generation)| (id.as_str(), *seq, *generation)).collect::<Vec<_>>(), [
            ("11", 1, 2), ("12", 2, 2), ("13", 3, 2), ("3", 4, 0),
        ]);
    }
}

#[test]
fn a_renumbered_hermes_companion_after_a_backup_is_not_refused() {
    renumbered_companion_history(false);
}

#[test]
fn archive_rows_stay_behind_a_renumbered_hermes_companion() {
    renumbered_companion_history(true);
}

fn back_id(b: &ImportBatch) -> String {
    stable_session_id(&b.source.store.id, &taken_back_id("a"))
}

fn check(a: &Archive, b: &ImportBatch, active: &[&str], back: &[&str]) {
    let live = stable_session_id(&b.source.store.id, "a");
    let apart = back_id(b);
    let ids = |id: &str| a.session_messages(id).unwrap().into_iter()
        .map(|m| m.native_id.unwrap()).collect::<Vec<_>>();
    let out = a.import_batch(b).unwrap();
    assert!(out.applied && out.refused.is_empty(), "{out:?}");
    assert_eq!(ids(&live), active);
    assert_eq!(ids(&apart), back);
    if !back.is_empty() {
        let s = a.get_session(&apart).unwrap().unwrap();
        assert_eq!(s.parent_id.as_ref(), Some(&live));
        assert_eq!(s.usage, Usage::default());
        assert!(s.title.unwrap().starts_with("Taken back"));
    }
    assert_eq!(a.import_batch(b).unwrap().reason.as_deref(), Some("replay"));
}

#[test]
fn deleting_a_turn_in_goose_keeps_the_stored_turn() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("sessions")).unwrap();
    let db = rusqlite::Connection::open(home.path().join("sessions/sessions.sqlite")).unwrap();
    db.execute_batch(r#"
        CREATE TABLE sessions(id TEXT PRIMARY KEY);
        CREATE TABLE messages(id INTEGER PRIMARY KEY, message_id TEXT, session_id TEXT,
            role TEXT, content_json TEXT, created_timestamp INTEGER);
        INSERT INTO sessions VALUES ('a');
        INSERT INTO messages VALUES (1,'msg1','a','user','[{"type":"text","text":"original"}]',1700000001);
    "#).unwrap();
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("goose")).unwrap();
    let first = read(home.path(), "goose", 1, 1);
    a.import_batch(&first).unwrap();

    // Goose truncates from the selected message. The SQLite file keeps its size.
    db.execute_batch("DELETE FROM messages WHERE session_id='a' AND created_timestamp>=1700000001").unwrap();
    let undo = read(home.path(), "goose", 1, 2);
    assert_eq!(undo.source.checkpoint.offset, first.source.checkpoint.offset);
    check(&a, &undo, &[], &["msg1"]);
    db.execute_batch(r#"
        INSERT INTO messages VALUES (2,'msg2','a','user','[{"type":"text","text":"instead"}]',1700000002);
        INSERT INTO messages VALUES (3,'msg3','a','assistant','[{"type":"text","text":"second"}]',1700000003);
        INSERT INTO sessions VALUES ('b');
        INSERT INTO messages VALUES (4,'msg4','b','user','[{"type":"text","text":"healthy"}]',1700000004);
    "#).unwrap();
    check(&a, &read(home.path(), "goose", 1, 3), &["msg2", "msg3"], &["msg1"]);
    // The second edit and its answer land between scans. The row count stays the same.
    db.execute_batch(r#"
        DELETE FROM messages WHERE session_id='a';
        INSERT INTO messages VALUES (5,'msg5','a','user','[{"type":"text","text":"third"}]',1700000005);
        INSERT INTO messages VALUES (6,'msg6','a','assistant','[{"type":"text","text":"reply"}]',1700000006);
    "#).unwrap();
    check(&a, &read(home.path(), "goose", 1, 4), &["msg5", "msg6"], &["msg1", "msg2", "msg3"]);
    db.execute_batch(r#"
        INSERT INTO messages VALUES (7,'msg1','a','user','[{"type":"text","text":"original"}]',1700000001);
        INSERT INTO messages VALUES (8,'msg8','a','user','[{"type":"text","text":"more"}]',1700000008);
    "#).unwrap();
    check(&a, &read(home.path(), "goose", 1, 5), &["msg1", "msg5", "msg6", "msg8"], &["msg2", "msg3"]);
    // The file was copied intact. A third edit to that copy still belongs to its current generation.
    check(&a, &read(home.path(), "goose", 2, 1), &["msg1", "msg5", "msg6", "msg8"], &["msg2", "msg3"]);
    db.execute_batch(r#"
        DELETE FROM messages WHERE message_id='msg5';
        INSERT INTO messages VALUES (9,'msg9','a','user','[{"type":"text","text":"revised"}]',1700000005);
    "#).unwrap();
    check(&a, &read(home.path(), "goose", 2, 2), &["msg1", "msg9", "msg6", "msg8"], &["msg2", "msg3", "msg5"]);
    let back = a.get_session(&back_id(&first)).unwrap().unwrap();
    assert_eq!(back.title.as_deref(), Some("Taken back: instead"));
    for word in ["original", "instead", "second", "healthy", "third", "reply", "more", "revised"] {
        assert_eq!(a.search(word, &Default::default()).unwrap().len(), 1, "{word}");
    }
    // The person removes only what was taken back. It stays away when the next turn goes.
    assert!(a.remove_session(&back_id(&first)).unwrap());
    db.execute_batch("DELETE FROM messages WHERE message_id='msg8'").unwrap();
    check(&a, &read(home.path(), "goose", 2, 3), &["msg1", "msg9", "msg6"], &[]);
    assert!(a.get_session(&back_id(&first)).unwrap().is_none());
}

#[test]
fn undoing_a_crush_compaction_keeps_the_summary_apart() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join(".crush")).unwrap();
    let db = rusqlite::Connection::open(home.path().join(".crush/crush.db")).unwrap();
    db.execute_batch(r#"
        CREATE TABLE sessions(id TEXT PRIMARY KEY);
        CREATE TABLE messages(id TEXT PRIMARY KEY, session_id TEXT, role TEXT, parts TEXT, created_at INTEGER);
        INSERT INTO sessions VALUES ('a');
        INSERT INTO messages VALUES ('msg1','a','assistant','[{"type":"text","data":{"text":"summary"}}]',1700000001);
    "#).unwrap();
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("crush")).unwrap();
    let first = read(home.path(), "crush", 1, 1);
    a.import_batch(&first).unwrap();
    db.execute_batch(r#"
        DELETE FROM messages WHERE id='msg1';
        INSERT INTO messages VALUES ('msg2','a','user','[{"type":"text","data":{"text":"continue"}}]',1700000002);
    "#).unwrap();
    let undo = read(home.path(), "crush", 1, 2);
    assert_eq!(undo.source.checkpoint.offset, first.source.checkpoint.offset);
    check(&a, &undo, &["msg2"], &["msg1"]);
    let filter = SearchFilter { agent: Some("crush".into()), ..Default::default() };
    assert_eq!(a.search("summary", &filter).unwrap()[0].session_id, back_id(&undo));
    db.execute_batch(r#"
        INSERT INTO messages VALUES ('msg1','a','assistant','[{"type":"text","data":{"text":"summary"}}]',1700000001);
    "#).unwrap();
    check(&a, &read(home.path(), "crush", 1, 3), &["msg1", "msg2"], &[]);
    assert_eq!(a.search("summary", &filter).unwrap().len(), 1);
    assert_eq!(a.stats().unwrap().sessions, 1);

    // A provider retry writes the same id again. The current stream still follows the file.
    for (rev, text) in [(4, "sum"), (5, "summary revised")] {
        db.execute("UPDATE messages SET parts=json_set(parts,'$[0].data.text',?1) WHERE id='msg1'", [text]).unwrap();
        let next = read(home.path(), "crush", 1, rev);
        check(&a, &next, &["msg1", "msg2"], &[]);
        assert_eq!(a.session_messages(&next.sessions[0].session.id).unwrap(), next.sessions[0].messages);
    }
}
