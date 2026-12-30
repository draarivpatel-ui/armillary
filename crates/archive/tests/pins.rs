mod common;

use common::*;
use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use orrery_archive::*;
use std::{fs, path::Path};

fn write(root: &Path, path: &str, text: &str) {
    let file = root.join(path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, text).unwrap();
}

fn read(root: &Path, id: &str) -> Vec<ImportBatch> {
    AdapterEngine::fixture_batches(&get_builtin_adapter(id).unwrap(), root).unwrap()
}

fn scan(a: &Archive, root: &Path, id: &str) {
    a.register_agent(&agent(id)).unwrap();
    for mut b in read(root, id) {
        let key = b.source.key();
        if let Some(old) = a.source_checkpoint(&key).unwrap() {
            let (now, before) = (&mut b.source.checkpoint, &old.checkpoint);
            b.source.generation = old.generation;
            now.revision = before.revision;
            if *now != *before {
                now.revision += 1;
            }
            if now.offset < before.offset || now.records < before.records {
                b.source.generation += 1;
                now.revision = 1;
            }
            for n in &mut b.sessions {
                n.session.provenance = b.source.clone();
                for m in &mut n.messages {
                    m.id = normalized_message_id(&n.session.id, m.native_id.as_deref(), &key, b.source.generation, m.seq);
                }
            }
        }
        a.clear_diagnostics(&key).unwrap();
        a.import_batch(&b).unwrap();
    }
}

#[test]
fn a_pin_survives_reimport_growth_replacement_and_restart() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("archive.db");
    let first = batch(4, 1, "p");
    let id = first.sessions[0].session.id.clone();
    {
        let a = Archive::open(&p).unwrap();
        a.register_agent(&agent("test")).unwrap();
        a.import_batch(&first).unwrap();
        let stored = a.get_session(&id).unwrap();
        let stats = a.stats().unwrap();
        a.pin_session(&id).unwrap();
        assert_eq!(a.get_session(&id).unwrap(), stored, "pinning changes no imported session");
        assert_eq!(a.stats().unwrap(), stats, "pinning changes no import count");
        assert!(a.pinned_sessions(&[id.clone()]).unwrap().contains(&id));
    }

    let a = Archive::open(&p).unwrap();
    assert!(a.pinned_sessions(&[id.clone()]).unwrap().contains(&id), "restart");
    let pinned = a.sessions_query(&SessionFilter { pinned: Some(true), ..Default::default() }).unwrap();
    assert_eq!((pinned.total, pinned.items[0].id.as_str()), (1, id.as_str()));
    let unpinned = a.sessions_query(&SessionFilter { pinned: Some(false), ..Default::default() }).unwrap();
    assert_eq!(unpinned.total, 0);

    a.import_batch(&first).unwrap();
    assert!(a.pinned_sessions(&[id.clone()]).unwrap().contains(&id), "unchanged reimport");

    let grown = batch(5, 2, "p");
    a.import_batch(&grown).unwrap();
    assert!(a.pinned_sessions(&[id.clone()]).unwrap().contains(&id), "growth");

    let mut replaced = batch(5, 2, "p");
    replaced.source.file_identity = "synthetic:inode:2".into();
    replaced.source.generation = 2;
    replaced.source.checkpoint.revision = 1;
    for n in &mut replaced.sessions {
        n.session.provenance = replaced.source.clone();
    }
    a.import_batch(&replaced).unwrap();
    assert!(a.pinned_sessions(&[id.clone()]).unwrap().contains(&id), "replaced source file");
    assert_eq!(a.schema_version().unwrap(), 5);
}

#[test]
fn reset_removes_pins_and_the_archive_still_works() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("archive.db");
    let a = Archive::open(&p).unwrap();
    a.register_agent(&agent("test")).unwrap();
    let b = batch(2, 1, "p");
    let id = b.sessions[0].session.id.clone();
    a.import_batch(&b).unwrap();
    a.pin_session(&id).unwrap();

    a.reset_to_empty(&p).unwrap();

    assert!(a.pinned_sessions(&[id.clone()]).unwrap().is_empty());
    assert_eq!(a.sessions_query(&SessionFilter { pinned: Some(true), ..Default::default() }).unwrap().total, 0);
    a.register_agent(&agent("test")).unwrap();
    a.import_batch(&b).unwrap();
    assert!(a.pinned_sessions(&[id.clone()]).unwrap().is_empty());
    assert_eq!(a.sessions_query(&SessionFilter { pinned: Some(false), ..Default::default() }).unwrap().total, 1);
}

#[test]
fn a_pin_for_a_missing_session_is_harmless() {
    let a = archive();
    a.pin_session("missing").unwrap();
    assert_eq!(a.sessions_query(&SessionFilter { pinned: Some(true), ..Default::default() }).unwrap().total, 0);
    assert_eq!(a.sessions_query(&SessionFilter::default()).unwrap().total, 0);
    a.unpin_session("missing").unwrap();
}

const TASK: &str = "tasks/s/api_conversation_history.json";
const BACKUP: &str = "tasks-backup/s/api_conversation_history.json";
const OLD: &str = r#"[{"role":"user","content":"question"},{"role":"assistant","content":"part"}]"#;

#[test]
fn a_pin_is_kept_on_a_branch_that_becomes_a_saved_copy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, BACKUP, &OLD.replace("part", "alternate"));
    let original = read(root, "cline").remove(0);
    let original_id = original.sessions[0].session.id.clone();
    let a = Archive::in_memory().unwrap();
    scan(&a, root, "cline");
    a.pin_session(&original_id).unwrap();

    write(root, TASK, &OLD.replace("part", "current"));
    scan(&a, root, "cline");

    let saved = a.search("alternate", &Default::default()).unwrap();
    assert_eq!(saved.len(), 1);
    assert_ne!(saved[0].session_id, original_id);
    assert!(a.pinned_sessions(&[saved[0].session_id.clone()]).unwrap().contains(&saved[0].session_id));
}

#[test]
fn an_archive_that_cannot_get_the_table_yet_opens_without_pins() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.db");
    let b = batch(3, 1, "p");
    let id = b.sessions[0].session.id.clone();
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    a.import_batch(&b).unwrap();
    drop(a);
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch("DROP TABLE session_pins; BEGIN IMMEDIATE").unwrap();

    // Another copy of the app writes just then.
    let a = Archive::open(&path).unwrap();
    let total = |pinned| a.sessions_query(&SessionFilter { pinned, ..Default::default() }).unwrap().total;
    assert!(a.pinned_sessions(&[&id]).unwrap().is_empty());
    assert_eq!((total(None), total(Some(true)), total(Some(false))), (1, 0, 1));
    a.unpin_session(&id).unwrap();

    db.execute_batch("ROLLBACK").unwrap();
    a.pin_session(&id).unwrap();
    assert_eq!((total(None), total(Some(true)), total(Some(false))), (1, 1, 0));
}
