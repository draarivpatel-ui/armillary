//! Selective removal of one archived conversation.
mod common;
use common::*;
use orrery_archive::*;

fn read_raw(path: &std::path::Path) -> Vec<u8> {
    let mut all = Vec::new();
    for suffix in ["", "-wal", "-shm", "-journal"] {
        let mut name = path.as_os_str().to_os_string();
        name.push(suffix);
        if let Ok(bytes) = std::fs::read(std::path::PathBuf::from(name)) {
            all.extend(bytes);
        }
    }
    all
}

fn has_word(path: &std::path::Path, word: &str) -> bool {
    read_raw(path).windows(word.len()).any(|w| w == word.as_bytes())
}

fn grow(batch: &mut ImportBatch, messages: u32, revision: u64) {
    let profile = batch.source.store.profile_id.clone();
    *batch = self::batch(messages, revision, &profile);
}

#[test]
fn removal_deletes_only_that_chat_and_blocks_reimport_after_a_restart() {
    let d = tempfile::Builder::new().prefix("armillary-remove-").tempdir_in("/tmp").unwrap();
    let path = d.path().join("archive.db");
    let secret = "qxzprivate31mars";
    let other_word = "otherchat77zephyr";
    let mut b = batch(4, 1, "p");
    b.sessions[0].messages[0].blocks = vec![ContentBlock::Text { text: format!("{secret} must vanish") }];
    let target = b.sessions[0].session.id.clone();
    let mut other = batch(3, 1, "q");
    other.sessions[0].messages[0].blocks = vec![ContentBlock::Text { text: format!("{other_word} stays") }];
    let other_id = other.sessions[0].session.id.clone();
    let other_before = {
        let a = Archive::open(&path).unwrap();
        a.register_agent(&agent("test")).unwrap();
        a.import_batch(&b).unwrap();
        a.import_batch(&other).unwrap();
        let before = (
            a.get_session(&other_id).unwrap().unwrap(),
            a.session_messages(&other_id).unwrap(),
        );
        assert!(has_word(&path, secret), "the test word must start in the raw archive files");
        assert!(!a.search(secret, &SearchFilter::default()).unwrap().is_empty());

        assert!(a.remove_session(&target).unwrap());
        assert!(!a.remove_session(&target).unwrap(), "a second removal is simply absent");

        assert!(a.get_session(&target).unwrap().is_none());
        assert!(a.session_messages(&target).unwrap().is_empty());
        assert!(a.search(secret, &SearchFilter::default()).unwrap().is_empty());
        assert_eq!(a.stats().unwrap().sessions, 1);
        assert!(!a.search(other_word, &SearchFilter::default()).unwrap().is_empty());
        assert!(!has_word(&path, secret), "the raw database, WAL, SHM and journal still hold the removed word");
        before
    };

    let a = Archive::open(&path).unwrap();
    assert_eq!(a.schema_version().unwrap(), 5, "the additive marker must not close the archive to 0.1.10");
    assert_eq!(
        (a.get_session(&other_id).unwrap().unwrap(), a.session_messages(&other_id).unwrap()),
        other_before,
        "every record of the other chat is byte for byte the same"
    );

    grow(&mut b, 6, 2);
    a.import_batch(&b).unwrap();
    assert!(a.get_session(&target).unwrap().is_none(), "the next import must not bring the chat back");
    assert!(a.search("canary6", &SearchFilter::default()).unwrap().is_empty());
    assert_eq!(a.stats().unwrap().sessions, 1);
}

fn taken_back_read(n: u32, back: &[u32], revision: u64) -> ImportBatch {
    let mut b = batch(n, revision, "p");
    b.source.adapter_version = if back.is_empty() { "1" } else { "2" }.into();
    let whole = b.sessions.remove(0);
    let native = whole.session.native_id.clone().unwrap();
    for (id, parent, gone) in [(native.clone(), None, false), (taken_back_id(&native), Some(native), true)] {
        let mut part = whole.clone();
        let s = &mut part.session;
        s.provenance = b.source.clone();
        s.id = stable_session_id(&s.provenance.store.id, &id);
        s.native_id = Some(id);
        s.parent_id = parent.as_ref().map(|p| stable_session_id(&s.provenance.store.id, p));
        s.native_parent_id = parent;
        part.messages.retain(|m| back.contains(&m.seq) == gone);
        let mut counts = vec![];
        for m in &mut part.messages {
            m.session_id.clone_from(&s.id);
            m.id = normalized_message_id(&s.id, m.native_id.as_deref(), &b.source.key(), 1, m.seq);
            counts.push(UsageObservation {
                event_id: normalized_usage_id(&s.id, m.native_id.as_deref(), &b.source.key(), 1, m.seq),
                semantics: UsageSemantics::Delta,
                input_tokens: Some(1),
                output_tokens: Some(1),
                at: m.at,
            });
        }
        s.usage = Usage::from_observations(counts).unwrap();
        s.turns = part.messages.iter().filter(|m| m.role == "user").count() as u32;
        if !gone || !part.messages.is_empty() {
            b.sessions.push(part);
        }
    }
    b
}

#[test]
fn removal_remembers_only_content_free_ids_and_covers_what_was_taken_back() {
    let a = archive();
    a.import_batch(&taken_back_read(6, &[], 1)).unwrap();
    let now = taken_back_read(6, &[3, 4], 2);
    a.import_batch(&now).unwrap();
    let store = &now.source.store.id;
    let main = stable_session_id(store, "1");
    let back_id = stable_session_id(store, &taken_back_id("1"));
    assert!(a.get_session(&main).unwrap().is_some());
    assert!(a.get_session(&back_id).unwrap().is_some());

    assert!(a.remove_session(&main).unwrap());

    assert!(a.get_session(&main).unwrap().is_none());
    assert!(a.get_session(&back_id).unwrap().is_none(), "what was taken back goes with the conversation");
    assert!(a.search("canary3", &SearchFilter::default()).unwrap().is_empty());
    assert!(a.search("canary4", &SearchFilter::default()).unwrap().is_empty());

    a.import_batch(&now).unwrap();
    assert!(a.get_session(&main).unwrap().is_none());
    assert!(a.get_session(&back_id).unwrap().is_none(), "a later reading of the same chat stays away");
}

#[test]
fn removal_marker_has_one_column_and_live_updates_of_the_chat_are_ignored() {
    let d = tempfile::Builder::new().prefix("armillary-remove-").tempdir_in("/tmp").unwrap();
    let path = d.path().join("archive.db");
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    let mut b = batch(3, 1, "p");
    let id = b.sessions[0].session.id.clone();
    a.import_batch(&b).unwrap();
    a.remove_session(&id).unwrap();
    drop(a);

    let conn = rusqlite::Connection::open(&path).unwrap();
    let columns: Vec<String> = conn
        .prepare("SELECT name FROM pragma_table_info('removed_sessions')")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(columns, ["session_id"], "the marker remembers no title, text, path or time");
    let rows: Vec<String> = conn
        .prepare("SELECT session_id FROM removed_sessions ORDER BY session_id")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert!(rows.contains(&id));
    drop(conn);

    let a = Archive::open(&path).unwrap();
    revision(&mut b, 2);
    b.live_updates.push(LiveMutation {
        session_id: id.clone(),
        action: LiveAction::Update { value: live(&id, LiveState::Waiting) },
    });
    a.import_batch(&b).unwrap();
    assert!(a.live_list().unwrap().is_empty(), "a live update of the removed chat must not recreate rows");
    assert!(a.get_session(&id).unwrap().is_none());
}

#[test]
fn opening_a_new_version_removes_rows_a_downgrade_put_back() {
    let d = tempfile::Builder::new().prefix("armillary-remove-").tempdir_in("/tmp").unwrap();
    let path = d.path().join("archive.db");
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    let b = batch(3, 1, "p");
    let id = b.sessions[0].session.id.clone();
    a.import_batch(&b).unwrap();
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "CREATE TABLE temp_session_copy AS SELECT * FROM sessions WHERE id=(SELECT id FROM sessions LIMIT 1);
             CREATE TABLE temp_message_copy AS SELECT * FROM messages;",
        ).unwrap();
    }
    a.remove_session(&id).unwrap();
    drop(a);
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO sessions SELECT * FROM temp_session_copy;
             INSERT INTO messages SELECT * FROM temp_message_copy;
             DROP TABLE temp_session_copy;
             DROP TABLE temp_message_copy;",
        ).unwrap();
        let count: i64 = conn.query_row("SELECT count(*) FROM sessions", [], |r| r.get(0)).unwrap();
        assert_eq!(count, 1, "the downgrade simulation really put the chat back");
    }

    let a = Archive::open(&path).unwrap();

    assert!(a.get_session(&id).unwrap().is_none(), "the upgrade removes what the downgrade imported again");
    assert!(a.session_messages(&id).unwrap().is_empty());
}

#[test]
fn removal_takes_only_aside_copies_that_still_name_it() {
    let d = tempfile::Builder::new().prefix("armillary-remove-").tempdir_in("/tmp").unwrap();
    let path = d.path().join("archive.db");
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    let b = batch(3, 1, "p");
    let id = b.sessions[0].session.id.clone();
    a.import_batch(&b).unwrap();
    let hit = d.path().join("archive.db.bak-1");
    let miss = d.path().join("archive.db.bak-2");
    std::fs::write(&hit, format!("old copy {id}")).unwrap();
    std::fs::write(&miss, "old copy without the id").unwrap();

    assert!(a.remove_session(&id).unwrap());

    assert!(!hit.exists());
    assert!(miss.exists());
}

#[test]
fn removal_and_a_concurrent_import_commit_wholes_in_either_order() {
    let d = tempfile::Builder::new().prefix("armillary-remove-").tempdir_in("/tmp").unwrap();
    let path = d.path().join("archive.db");
    let setup = Archive::open(&path).unwrap();
    setup.register_agent(&agent("test")).unwrap();
    let mut b = batch(3, 1, "p");
    let id = b.sessions[0].session.id.clone();
    setup.import_batch(&b).unwrap();
    drop(setup);

    let importer_archive = Archive::open(&path).unwrap();
    let remover_archive = Archive::open(&path).unwrap();
    grow(&mut b, 6, 2);
    let importer = std::thread::spawn(move || importer_archive.import_batch(&b).unwrap());
    let removed = remover_archive.remove_session(&id).unwrap();
    importer.join().unwrap();

    assert!(removed);
    assert!(remover_archive.get_session(&id).unwrap().is_none());
    assert_eq!(remover_archive.stats().unwrap().sessions, 0);
}

#[test]
fn removal_deletes_a_pin_when_the_pins_table_is_there() {
    let b = batch(3, 1, "p");
    let id = b.sessions[0].session.id.clone();
    // This direct setup mirrors the additive shape of the approved pins change.
    let d = tempfile::Builder::new().prefix("armillary-remove-").tempdir_in("/tmp").unwrap();
    let path = d.path().join("archive.db");
    let a = Archive::open(&path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    a.import_batch(&b).unwrap();
    {
        let conn = rusqlite::Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE IF NOT EXISTS session_pins (session_id TEXT PRIMARY KEY)").unwrap();
        conn.execute("INSERT INTO session_pins(session_id) VALUES (?1)", [id.as_str()]).unwrap();
    }

    assert!(a.remove_session(&id).unwrap());

    let conn = rusqlite::Connection::open(&path).unwrap();
    let pins: i64 = conn.query_row("SELECT count(*) FROM session_pins", [], |r| r.get(0)).unwrap();
    assert_eq!(pins, 0);
}
