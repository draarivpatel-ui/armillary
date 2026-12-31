//! Competing transcripts, read through the built-in adapters.
mod common;

use common::agent;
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
    scan_as(a, root, id, None);
}

/// `records`: the count for every file, as from a reader that does not count messages.
fn scan_as(a: &Archive, root: &Path, id: &str, records: Option<u64>) {
    a.register_agent(&agent(id)).unwrap();
    for mut b in read(root, id) {
        let key = b.source.key();
        if let Some(records) = records {
            b.source.checkpoint.records = records;
            b.sessions.iter_mut().for_each(|n| n.session.provenance = b.source.clone());
        }
        // As the app does: a changed file is the next revision, a shorter one the next generation.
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

fn hits(a: &Archive, word: &str) -> usize {
    a.search(word, &Default::default()).unwrap().len()
}

const TASK: &str = "tasks/s/api_conversation_history.json";
const MANIFEST: &str = "sessions/s/s.json";
const MESSAGES: &str = "sessions/s/s.messages.json";
const OLD: &str = r#"[{"role":"user","content":"question"},{"role":"assistant","content":"part"}]"#;
const CONTINUED: &str = r#"{"messages":[
    {"id":"q","role":"user","content":"question","ts":1791800000000},
    {"id":"a","role":"assistant","content":"part finished"},
    {"id":"b","role":"user","content":"followup"}]}"#;

#[test]
fn live_task_precedes_a_divergent_backup() {
    for id in ["cline", "roo-code", "kilo-code", "continue"] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for (suffix, answer) in [("-backup", "discarded"), ("", "current")] {
            if id == "continue" {
                write(root, &format!("sessions{suffix}/s.json"), &format!(
                    r#"{{"sessionId":"s","history":[{{"message":{{"role":"assistant","content":"{answer}"}}}}]}}"#
                ));
            } else {
                write(root, &TASK.replace("tasks", &format!("tasks{suffix}")), &OLD.replace("part", answer));
            }
        }
        let a = Archive::in_memory().unwrap();
        for _ in 0..2 {
            scan(&a, root, id);
            assert_eq!((hits(&a, "current"), hits(&a, "discarded")), (1, 1), "{id}");
            assert_eq!(a.stats().unwrap().sessions, 2);
            for (word, native) in [("current", Some("s")), ("discarded", None)] {
                let hit = a.search(word, &Default::default()).unwrap().remove(0);
                let found = a.get_session(&hit.session_id).unwrap().unwrap();
                assert_eq!(found.native_id.as_deref(), native, "{id}");
                assert_eq!(found.title.unwrap_or_default().contains("Saved copy"), native.is_none(), "{id}");
            }
            assert!(a.recent_diagnostics(10).unwrap().iter().all(|d| d.code != "conflict"));
        }
    }
}

fn continue_task(first: Option<&str>) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = Archive::in_memory().unwrap();
    write(root, TASK, OLD);
    if let Some(text) = first {
        write(root, MANIFEST, r#"{"session_id":"s"}"#);
        write(root, MESSAGES, text);
    }
    scan(&a, root, "cline");
    assert_eq!(hits(&a, "part"), 1);
    write(root, MANIFEST, r#"{"session_id":"s"}"#);
    write(root, MESSAGES, CONTINUED);
    for _ in 0..2 {
        scan(&a, root, "cline");
        assert_eq!(hits(&a, "followup"), 1);
        assert_eq!(hits(&a, "finished"), 1);
        assert_eq!(hits(&a, "question"), 1);
        assert_eq!(a.stats().unwrap().messages, 3);
        let id = &read(root, "cline")[0].sessions[0].session.id;
        assert_eq!(a.get_session(id).unwrap().unwrap().provenance.source_path, MANIFEST);
    }
}

#[test]
fn previously_imported_task_can_continue_as_a_session() {
    continue_task(None);
}

#[test]
fn interrupted_session_can_continue_after_repair() {
    continue_task(Some(r#"{"messages":["#));
}

#[test]
fn empty_session_does_not_hide_a_task() {
    for empty in [r#"{"messages":[]}"#, "{}", r#"{"messages":[{"content":""}]}"#] {
        continue_task(Some(empty));
    }
}

#[test]
fn an_archived_fork_stays_searchable_when_the_live_task_returns() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = root.join("archive.sqlite");
    let backup = "tasks-backup/s/api_conversation_history.json";
    write(root, backup, &OLD.replace("part", "alternate"));
    let original = read(root, "cline").remove(0);
    let id = &original.sessions[0].session.id;
    scan(&Archive::open(&db).unwrap(), root, "cline");
    write(root, TASK, &OLD.replace("part", "current"));

    for _ in 0..2 {
        let a = Archive::open(&db).unwrap();
        scan(&a, root, "cline");
        assert_eq!(a.get_session(id).unwrap().unwrap().provenance.source_path, TASK);
        assert_eq!(hits(&a, "current"), 1);
        let saved = a.search("alternate", &Default::default()).unwrap();
        assert_eq!(saved.len(), 1);
        assert_ne!(&saved[0].session_id, id);
        let copy = a.get_session(&saved[0].session_id).unwrap().unwrap();
        assert!(copy.title.unwrap().contains("Saved copy"));
        assert_eq!(a.session_messages(&copy.id).unwrap().len(), 2);
        assert_eq!(a.stats().unwrap().sessions, 2);
        assert_eq!(a.schema_version().unwrap(), 5);
    }
}

#[test]
fn failure_to_index_the_live_branch_rolls_back_the_saved_copy_too() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = root.join("archive.sqlite");
    let backup = "tasks-backup/s/api_conversation_history.json";
    write(root, backup, OLD);
    let a = Archive::open(&db).unwrap();
    scan(&a, root, "cline");
    let before = a.stats().unwrap();
    write(root, TASK, &OLD.replace("part", "current"));
    let live = read(root, "cline").remove(0);
    let id = &live.sessions[0].session.id;
    let stored = a.session_messages(id).unwrap();
    rusqlite::Connection::open(&db).unwrap().execute_batch(&format!(
        "CREATE TRIGGER no_live_index BEFORE INSERT ON search_rows WHEN NEW.session_id='{id}'
         BEGIN SELECT RAISE(ABORT,'no space'); END;"
    )).unwrap();
    assert!(matches!(a.import_batch(&live), Err(ArchiveError::Sqlite(_))));
    assert_eq!(a.stats().unwrap(), before);
    assert_eq!(a.source_checkpoint(&live.source.key()).unwrap(), None);
    assert_eq!(a.session_messages(id).unwrap(), stored);
    assert_eq!(hits(&a, "part"), 1);
    assert_eq!(hits(&a, "current"), 0);
}

#[test]
fn a_partial_session_does_not_hide_a_longer_task() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    write(root, TASK, OLD);
    write(root, MANIFEST, r#"{"session_id":"s"}"#);
    write(root, MESSAGES, r#"{"messages":[{"id":"q","role":"user","content":"question","ts":1791800000000}]}"#);
    let a = Archive::in_memory().unwrap();
    for _ in 0..2 {
        scan(&a, root, "cline");
        assert_eq!(hits(&a, "part"), 1);
        assert_eq!(a.stats().unwrap().messages, 2);
    }
}

#[test]
fn a_saved_copy_takes_its_own_tokens_along_and_no_others() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = Archive::in_memory().unwrap();
    let tokens = |word: &str| {
        let hit = a.search(word, &Default::default()).unwrap().remove(0);
        a.get_session(&hit.session_id).unwrap().unwrap().usage.input_tokens
    };
    let save = |folder: &str, tokens: u64, words: &str| {
        write(root, &format!("{folder}/s/task_metadata.json"), &format!(r#"{{"taskId":"s","tokensIn":{tokens}}}"#));
        let messages: Vec<_> = words.split(' ').map(|w| format!(r#"{{"role":"user","content":"{w}"}}"#)).collect();
        write(root, &format!("{folder}/s/api_conversation_history.json"), &format!("[{}]", messages.join(",")));
    };
    // The longer backup takes the session over from the shorter one, with its tokens.
    save("tasks-old", 100, "alpha beta");
    scan(&a, root, "cline");
    save("tasks-backup", 150, "alpha beta third");
    scan(&a, root, "cline");
    assert_eq!(tokens("third"), Some(150));
    // Then the usual folder has another branch, which grows.
    for (count, words) in [(120, "alpha other"), (130, "alpha other more")] {
        save("tasks", count, words);
        for _ in 0..2 {
            scan(&a, root, "cline");
            assert_eq!((tokens("other"), tokens("third"), tokens("beta")), (Some(count), Some(150), Some(100)));
        }
    }
}

#[test]
fn the_usual_folder_is_known_by_any_letter_case() {
    // By path alone, which breaks a tie, each of these backups would come before its live folder.
    for (live, backup) in [("Tasks", "Old"), ("TASKS", "Backup")] {
        let dir = tempfile::tempdir().unwrap();
        write(dir.path(), &TASK.replace("tasks", backup), &OLD.replace("part", "discarded"));
        write(dir.path(), &TASK.replace("tasks", live), &OLD.replace("part", "current"));
        let a = Archive::in_memory().unwrap();
        scan(&a, dir.path(), "roo-code");
        let hit = a.search("current", &Default::default()).unwrap().remove(0);
        assert_eq!(a.get_session(&hit.session_id).unwrap().unwrap().native_id.as_deref(), Some("s"), "{live}");
    }
}

#[test]
fn a_copy_that_went_another_way_does_not_keep_the_session_when_its_file_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let a = Archive::in_memory().unwrap();
    let backup = TASK.replace("tasks", "tasks-backup");
    write(root, TASK, OLD);
    write(root, &backup, OLD);
    scan(&a, root, "cline");
    write(root, &backup, &OLD.replace("part", "other"));
    scan(&a, root, "cline");
    assert_eq!((hits(&a, "part"), hits(&a, "other")), (1, 1));
    let sources = read(root, "cline").into_iter().map(|b| a.source_checkpoint(&b.source.key()).unwrap().unwrap());
    let (live, copy): (Vec<_>, Vec<_>) = sources.partition(|s| s.source_path == TASK);
    assert_eq!(a.source_totals(&copy[0].key()).unwrap(), (1, 2), "it has its own document and no other");
    a.confirm_source_deleted(&ConfirmedSourceDeletion {
        source: live[0].clone(),
        evidence: common::evidence("confirmed_source_deletion"),
    }).unwrap();
    assert_eq!((hits(&a, "part"), hits(&a, "other")), (0, 1));
    assert_eq!(a.stats().unwrap().sessions, 1);
}

#[test]
fn a_copy_that_goes_another_way_takes_its_recovered_messages_along() {
    for third in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let a = Archive::in_memory().unwrap();
        let save = |folder: &str, words: &str| {
            let messages: Vec<_> = words.split(' ').map(|w| format!(r#"{{"role":"user","content":"{w}"}}"#)).collect();
            write(root, &TASK.replace("tasks", folder), &format!("[{}]", messages.join(",")));
        };
        // A gap is only filled when the numbers of the file do not show that it got shorter.
        let scan = || for _ in 0..2 {
            scan_as(&a, root, "cline", Some(1));
        };
        let found = || {
            let hit = a.search("beta", &Default::default()).unwrap().remove(0);
            (a.session_messages(&hit.session_id).unwrap().len(), hits(&a, "gamma"))
        };
        let full = "alpha beta gamma delta";
        save("tasks", full);
        save("tasks-backup", full);
        scan();
        save("tasks", "alpha beta");
        scan();
        assert_eq!(found(), (4, 1));
        if third {
            save("tasks-old", full);
            scan();
        }
        save("tasks-backup", "alpha other");
        scan();
        // Now only the third file can still have them.
        assert_eq!(found(), if third { (4, 1) } else { (2, 0) }, "third file: {third}");
        assert_eq!(hits(&a, "other"), 1);
    }
}


#[test]
fn a_removed_saved_copy_stays_out_when_it_grows() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let dbdir = tempfile::tempdir().unwrap();
    let db = dbdir.path().join("archive.db");
    let a = Archive::open(&db).unwrap();
    let backup = "tasks-backup/s/api_conversation_history.json";
    write(root, TASK, &OLD.replace("part", "current"));
    write(root, backup, &OLD.replace("part", "discarded"));
    scan(&a, root, "cline");
    let copy = a.search("discarded", &Default::default()).unwrap().remove(0).session_id;
    assert!(a.get_session(&copy).unwrap().unwrap().title.unwrap().contains("Saved copy"));
    assert!(a.remove_session(&copy).unwrap());
    assert_eq!((hits(&a,"current"),hits(&a,"discarded")), (1,0));
    a.sweep_removed(|| false).unwrap();
    drop(a);
    let a = Archive::open(&db).unwrap();
    write(root, backup, &OLD.replace("part", "discarded expanded"));
    scan(&a, root, "cline");
    let deleted = rusqlite::Connection::open(&db).unwrap().query_row(
        "SELECT count(*) FROM removed_sessions WHERE session_id=?1", [&copy], |r| r.get::<_, i64>(0)).unwrap();
    let result = (hits(&a,"current"), hits(&a,"discarded"), hits(&a,"expanded"), a.get_session(&copy).unwrap().is_some());
    assert_eq!(deleted,1);
    assert_eq!(result,(1,0,0,false));
}

#[test]
fn removing_a_conflicting_chat_removes_the_notice_that_names_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    let initial = common::batch(2,1,"store");
    a.import_batch(&initial).unwrap();
    let mut b = common::batch(3,2,"store");
    // The conflict comes from a replaced file, as it does when the shared database is rewritten.
    b.source.generation = 2;
    b.source.file_identity = "synthetic:inode:2".into();
    b.sessions[0].session.provenance = b.source.clone();
    let mut other = b.sessions[0].clone();
    other.session.native_id = Some("2".into());
    other.session.id = stable_session_id(&b.source.store.id, "2");
    for m in &mut other.messages {
        m.session_id = other.session.id.clone();
        m.id = stable_message_id(&m.session_id, m.native_id.as_ref().unwrap());
    }
    let id = b.sessions[0].session.id.clone();
    other.session.provenance = b.source.clone();
    b.sessions.push(other);
    b.sessions[0].session.title = Some("violetrenamed".into());
    b.sessions[0].messages[0].blocks = vec![ContentBlock::Text {text:"changed first message".into()}];
    let r = a.import_batch(&b).unwrap();
    assert!(r.applied && r.refused.contains(&id),"{r:?}");
    let contains_title = || a.recent_diagnostics(100).unwrap().iter().any(|d|d.code=="conflict" && d.message.contains("violetrenamed"));
    assert!(contains_title());
    assert!(a.remove_session(&id).unwrap());
    a.sweep_removed(|| false).unwrap();
    assert!(a.get_session(&id).unwrap().is_none());
    assert!(!contains_title());
}


#[test]
fn removing_the_current_chat_leaves_its_saved_copy_as_stored() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let backup = "tasks-backup/s/api_conversation_history.json";
    write(root, TASK, &OLD.replace("part", "current"));
    write(root, backup, &OLD.replace("part", "discarded"));
    let a = Archive::in_memory().unwrap();
    scan(&a, root, "cline");
    let current = a.search("current", &Default::default()).unwrap().remove(0).session_id;
    let copy = a.search("discarded", &Default::default()).unwrap().remove(0).session_id;
    assert_ne!(current, copy);
    assert!(a.remove_session(&current).unwrap());
    a.sweep_removed(|| false).unwrap();
    write(root, backup, &OLD.replace("part", "discarded expanded"));
    scan(&a, root, "cline");
    assert_eq!((hits(&a,"current"),hits(&a,"discarded"),hits(&a,"expanded")), (0,1,0));
    assert!(a.get_session(&current).unwrap().is_none());
    assert!(a.get_session(&copy).unwrap().is_some());
}

fn synthetic_copy_reading(path: &str, native: &str, text: &str, revision: u64) -> ImportBatch {
    let mut batch = common::batch(1, revision, "copy-store");
    batch.source.adapter_id = "cline".into();
    batch.source.source_path = path.into();
    batch.source.file_identity = format!("synthetic:{path}");
    batch.source.checkpoint.revision = revision;
    batch.source.checkpoint.offset = revision * 100;
    batch.source.checkpoint.records = 1;
    batch.source.checkpoint.digest = stable_id("checkpoint", &[path, text, &revision.to_string()]);
    let session = &mut batch.sessions[0];
    session.session.provenance = batch.source.clone();
    session.session.agent_id = "cline".into();
    session.session.native_id = Some(native.into());
    session.session.id = stable_session_id(&batch.source.store.id, native);
    session.session.title = Some(format!("synthetic {text}"));
    session.session.turns = 1;
    session.messages.truncate(1);
    let session_id = session.session.id.clone();
    let message = &mut session.messages[0];
    message.session_id = session_id.clone();
    message.native_id = Some(format!("event-{text}"));
    message.id = stable_message_id(&session_id, message.native_id.as_deref().unwrap());
    message.seq = 1;
    message.blocks = vec![ContentBlock::Text { text: text.into() }];
    batch
}

#[test]
fn a_removed_taken_back_part_does_not_return_as_a_saved_copy() {
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("cline")).unwrap();
    let live_path = "sessions/s/s.json";
    let copy_path = "tasks-backup/s/api_conversation_history.json";
    let store = synthetic_copy_reading(live_path, "s", "live words", 1).source.store.id;
    a.import_batch(&synthetic_copy_reading(live_path, "s", "live words", 1)).unwrap();
    a.import_batch(&synthetic_copy_reading(copy_path, "s", "copy words", 1)).unwrap();
    let copy = normalized_session_id(&store, None, copy_path);
    assert!(a.get_session(&copy).unwrap().is_some(), "test setup needs the saved copy");
    let live = stable_session_id(&store, "s");
    assert!(a.remove_session(&live).unwrap());

    let mut taken = synthetic_copy_reading(copy_path, &taken_back_id("s"), "removed derived words", 2);
    taken.sessions[0].session.native_parent_id = Some("s".into());
    a.import_batch(&taken).unwrap();
    assert!(a.search("derived", &Default::default()).unwrap().is_empty());
    let copy_now = a.get_session(&copy).unwrap().unwrap();
    assert_eq!(copy_now.title.as_deref().unwrap_or_default().contains("copy words"), true);
}

fn add_named_second(batch: &mut ImportBatch) -> String {
    let mut other = batch.sessions[0].clone();
    other.session.native_id = Some("2".into());
    other.session.id = stable_session_id(&batch.source.store.id, "2");
    other.session.title = Some("beta-chat".into());
    for message in &mut other.messages {
        message.session_id = other.session.id.clone();
        message.id = stable_message_id(&message.session_id, message.native_id.as_deref().unwrap());
    }
    let id = other.session.id.clone();
    batch.sessions.push(other);
    id
}

fn link_path_copy(db: &Path, key: &str, copy: &str, donor: &str) {
    let conn = rusqlite::Connection::open(db).unwrap();
    let added = conn.execute(
        "INSERT INTO sessions(id,agent_id,native_id,store_id,project_root,title,started_at,ended_at,status,model,payload)
         SELECT ?1,agent_id,NULL,store_id,project_root,title,started_at,ended_at,status,model,payload FROM sessions WHERE id=?2",
        rusqlite::params![copy, donor],
    ).unwrap();
    assert_eq!(added, 1);
    conn.execute("INSERT INTO source_sessions(source_key,session_id) VALUES(?1,?2)", rusqlite::params![key, copy]).unwrap();
}

#[test]
fn replay_saved_copy_identity_is_used_only_for_a_single_chat_reading() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("archive.db");
    let a = Archive::open(&db).unwrap();
    a.register_agent(&agent("cline")).unwrap();

    let single_path = "multi/single.json";
    let single = synthetic_copy_reading(single_path, "single", "single words", 1);
    let single_key = single.source.key();
    let single_donor = single.sessions[0].session.id.clone();
    let single_copy = normalized_session_id(&single.source.store.id, None, single_path);
    a.import_batch(&single).unwrap();

    let multi_path = "multi/several.json";
    let mut multi = synthetic_copy_reading(multi_path, "one", "first words", 1);
    let first = multi.sessions[0].session.id.clone();
    let second = add_named_second(&mut multi);
    let multi_key = multi.source.key();
    let multi_copy = normalized_session_id(&multi.source.store.id, None, multi_path);
    a.import_batch(&multi).unwrap();
    drop(a);

    link_path_copy(&db, &single_key, &single_copy, &single_donor);
    link_path_copy(&db, &multi_key, &multi_copy, &first);
    let a = Archive::open(&db).unwrap();
    let one = a.import_batch(&single).unwrap();
    assert_eq!(one.reason.as_deref(), Some("replay"), "{one:?}");
    assert_eq!(one.stored_sessions, vec![single_copy], "{one:?}");
    let several = a.import_batch(&multi).unwrap();
    assert_eq!(several.reason.as_deref(), Some("replay"), "{several:?}");
    assert_eq!(several.stored_sessions, vec![first, second], "{several:?}");
}

#[test]
fn a_conflict_notice_stays_while_another_chat_in_the_file_conflicts() {
    let a = Archive::in_memory().unwrap();
    a.register_agent(&agent("test")).unwrap();
    let mut initial = common::batch(2, 1, "conflict-store");
    initial.sessions[0].session.title = Some("alpha-chat".into());
    let first = initial.sessions[0].session.id.clone();
    let second = add_named_second(&mut initial);
    a.import_batch(&initial).unwrap();

    let mut replaced = initial.clone();
    replaced.source.generation = 2;
    replaced.source.file_identity = "synthetic:inode:2".into();
    replaced.source.checkpoint.revision = 1;
    replaced.source.checkpoint.digest = stable_id("checkpoint", &["replaced"]);
    for n in &mut replaced.sessions {
        n.session.provenance = replaced.source.clone();
        let title = n.session.title.clone().unwrap_or_default();
        n.messages[0].blocks = vec![ContentBlock::Text { text: format!("changed {title}") }];
    }
    let outcome = a.import_batch(&replaced).unwrap();
    assert_eq!(outcome.reason.as_deref(), Some("conflicting_sequence"), "{outcome:?}");
    let counts = || {
        let rows = a.recent_diagnostics(100).unwrap();
        (
            rows.iter().filter(|d| d.code == "conflicting_sequence").count(),
            rows.iter().filter(|d| d.code == "conflict").count(),
        )
    };
    assert_eq!(counts(), (2, 1));
    assert!(a.remove_session(&first).unwrap());
    let rows = a.recent_diagnostics(100).unwrap();
    assert!(rows.iter().any(|d| d.code == "conflict"), "the file notice stays for the other chat: {rows:?}");
    assert!(!rows.iter().any(|d| d.code == "conflicting_sequence" && d.message.contains(&first)), "removed first technical notice: {rows:?}");
    assert!(rows.iter().any(|d| d.code == "conflicting_sequence" && d.message.contains(&second)), "other technical notice stays: {rows:?}");
}
