//! Reviewer harness run from the v0.1.8 source tree in the proof workflow.
//! It uses the released 0.1.8 reader and archive code to write archives of invented Hermes databases.

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_archive::{Agent, Archive};
use std::path::Path;

const SCHEMA: &str = r#"
CREATE TABLE sessions (
    id TEXT PRIMARY KEY,
    started_at REAL NOT NULL,
    ended_at REAL,
    model TEXT,
    cwd TEXT,
    title TEXT,
    input_tokens INTEGER DEFAULT 0,
    output_tokens INTEGER DEFAULT 0,
    status TEXT
);
CREATE TABLE messages (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(id),
    role TEXT NOT NULL,
    content TEXT,
    tool_call_id TEXT,
    tool_calls TEXT,
    tool_name TEXT,
    timestamp REAL NOT NULL,
    active INTEGER NOT NULL DEFAULT 1,
    compacted INTEGER NOT NULL DEFAULT 0,
    display_identity BLOB,
    display_order INTEGER,
    message_uid TEXT,
    absorbed_message_uids TEXT,
    tool_call_uids TEXT,
    tool_call_uid TEXT,
    _compressed_summary INTEGER NOT NULL DEFAULT 0,
    api_content TEXT,
    display_kind TEXT,
    display_metadata TEXT
);
"#;

const SESSION: &str = "INSERT INTO sessions VALUES ('s1', 1000.0, 2000.0, 'model-x', '/work', 'Review', 100, 50, 'completed');";

fn cases() -> Vec<(&'static str, String, usize)> {
    vec![
        (
            "live-copy-equal",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'equal carried canary', 1001.0, 0, 0, X'01', 1, 'uid-e1', 0),
                ('s1', 'user', 'equal carried canary', 1001.0, 1, 0, X'01', 1, 'uid-e1', 0),
                ('s1', 'assistant', 'equal answer canary', 1002.0, 1, 0, X'02', 3, 'uid-e2', 0);
                "#
            ),
            3,
        ),
        (
            "summary-carrier",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'full original canary words', 1001.0, 0, 1, X'01', 1, 'uid-s1', 0),
                ('s1', 'assistant', 'compact carrier canary words', 1001.0, 1, 0, X'01', 1, 'uid-s1', 1),
                ('s1', 'user', 'after summary canary', 1002.0, 1, 0, X'02', 3, 'uid-s2', 0);
                "#
            ),
            3,
        ),
        (
            "undo-once",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'undo once question canary', 1001.0, 0, 0, X'01', 1, 'uid-u1', 0),
                ('s1', 'assistant', 'undo once answer canary', 1002.0, 0, 0, X'02', 2, 'uid-u2', 0),
                ('s1', 'user', 'undo once live canary', 1003.0, 1, 0, X'03', 3, 'uid-u3', 0);
                "#
            ),
            3,
        ),
        (
            "undo-twice",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'first undo question canary', 1001.0, 0, 0, X'01', 1, 'uid-t1', 0),
                ('s1', 'assistant', 'first undo answer canary', 1002.0, 0, 0, X'02', 2, 'uid-t2', 0),
                ('s1', 'user', 'second undo question canary', 1003.0, 0, 0, X'03', 3, 'uid-t3', 0),
                ('s1', 'assistant', 'second undo answer canary', 1004.0, 0, 0, X'04', 4, 'uid-t4', 0),
                ('s1', 'user', 'twice live canary', 1005.0, 1, 0, X'05', 5, 'uid-t5', 0);
                "#
            ),
            5,
        ),
        (
            "undo-after-compaction",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'compacted undo carried canary', 1001.0, 0, 0, X'01', 1, 'uid-c1', 0),
                ('s1', 'user', 'compacted undo carried canary', 1001.0, 0, 0, X'01', 1, 'uid-c1', 0),
                ('s1', 'assistant', 'compaction live canary', 1002.0, 1, 0, X'02', 3, 'uid-c2', 0);
                "#
            ),
            3,
        ),
        (
            "repeated-tool-ids",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, tool_call_id, tool_calls, tool_name, timestamp, active, compacted, display_identity, display_order, message_uid, tool_call_uids, tool_call_uid, _compressed_summary) VALUES
                ('s1', 'user', 'repeat tool question canary', NULL, NULL, NULL, 1001.0, 1, 0, X'01', 1, 'uid-r1', NULL, NULL, 0),
                ('s1', 'assistant', NULL, NULL, '[{{"id":"c1","type":"function","function":{{"name":"read_file","arguments":"{{\"path\":\"a.txt\"}}"}}}},{{"id":"c1","type":"function","function":{{"name":"read_file","arguments":"{{\"path\":\"b.txt\"}}"}}}}]', NULL, 1002.0, 1, 0, X'02', 2, 'uid-r2', '{{"c1":["uid-a","uid-b"]}}', NULL, 0),
                ('s1', 'tool', 'alpha output canary', 'c1', NULL, 'read_file', 1003.0, 1, 0, X'03', 3, 'uid-r3', NULL, 'uid-a', 0),
                ('s1', 'tool', 'beta output canary', 'c1', NULL, 'read_file', 1004.0, 1, 0, X'04', 4, 'uid-r4', NULL, 'uid-b', 0);
                "#,
            ),
            4,
        ),
        (
            "null-uid-copy",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'null uid carried canary', 1001.0, 0, 0, NULL, 1, NULL, 0),
                ('s1', 'user', 'null uid carried canary', 1001.0, 1, 0, NULL, 1, NULL, 0),
                ('s1', 'assistant', 'null uid live canary', 1002.0, 1, 0, X'03', 3, 'uid-n3', 0);
                "#
            ),
            3,
        ),
        (
            "distinct-uid-copy",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'distinct uid carried canary', 1001.0, 0, 0, NULL, 1, 'uid-da', 0),
                ('s1', 'user', 'distinct uid carried canary', 1001.0, 1, 0, NULL, 1, 'uid-db', 0),
                ('s1', 'assistant', 'distinct uid live canary', 1002.0, 1, 0, X'03', 3, 'uid-d3', 0);
                "#
            ),
            3,
        ),
        (
            "pruned-tool-copy",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, tool_calls, timestamp, active, compacted, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'assistant', '', '[{{"id":"c1","name":"write","args":{{"text":"the..."}}}}]', 1001.0, 1, 0, 1, 'uid-p1', 0),
                ('s1', 'assistant', '', '[{{"id":"c1","name":"write","args":{{"text":"the whole letter canary"}}}}]', 1001.0, 0, 1, 1, 'uid-p1', 0);
                "#
            ),
            2,
        ),
        (
            "pruned-tool-result",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, tool_call_id, tool_name, timestamp, active, compacted, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'tool', 'the...', 'c9', 'write', 1001.0, 1, 0, 1, 'uid-tr1', 0),
                ('s1', 'tool', 'the complete output canary', 'c9', 'write', 1001.0, 0, 1, 1, 'uid-tr1', 0);
                "#
            ),
            2,
        ),
        (
            "uid-reuse-live",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'reused uid same canary', 1001.0, 1, 0, NULL, NULL, 'uid-x', 0),
                ('s1', 'user', 'reused uid same canary', 1002.0, 1, 0, NULL, NULL, 'uid-x', 0),
                ('s1', 'user', 'reused uid different canary', 1003.0, 1, 0, NULL, NULL, 'uid-x', 0);
                "#
            ),
            3,
        ),
        (
            "archived-two-live",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'assistant', 'archived two live canary', 1001.0, 0, 1, NULL, 1, 'uid-atl', 0),
                ('s1', 'assistant', 'archived two live canary', 1011.0, 1, 0, NULL, 2, 'uid-atl', 0),
                ('s1', 'assistant', 'archived two live canary', 1021.0, 1, 0, NULL, 3, 'uid-atl', 0);
                "#
            ),
            3,
        ),
        (
            "prune-between-imports",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, tool_call_id, tool_name, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'tool', 'the complete between import output canary', 'c-between', 'write', 1001.0, 1, 0, X'01', 1, 'uid-between', 0);
                "#
            ),
            1,
        ),
        (
            "growing-chat",
            format!(
                r#"{SESSION}
                INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary) VALUES
                ('s1', 'user', 'growing first canary', 1001.0, 1, 0, X'01', 1, 'uid-g1', 0),
                ('s1', 'assistant', 'growing second canary', 1002.0, 1, 0, X'02', 2, 'uid-g2', 0);
                "#
            ),
            2,
        ),
    ]
}

#[test]
fn released_0_1_8_writes_the_review_archives() {
    let base = Path::new("/tmp/arm110-review");
    let inputs = base.join("inputs");
    let archives = base.join("archives");
    std::fs::create_dir_all(&inputs).unwrap();
    std::fs::create_dir_all(&archives).unwrap();
    let adapter = get_builtin_adapter("hermes-agent-cli").unwrap();

    for (name, inserts, physical_rows) in cases() {
        let fixture = inputs.join(name);
        std::fs::create_dir_all(&fixture).unwrap();
        let db = fixture.join("state.db");
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(&format!("{SCHEMA}{inserts}")).unwrap();
        drop(conn);

        let batches = AdapterEngine::fixture_batches(&adapter, &fixture).unwrap();
        assert_eq!(batches.len(), 1, "{name}: one database batch");
        let batch = &batches[0];
        assert_eq!(batch.read_status, orrery_archive::ReadStatus::Complete, "{name}: complete read");
        let read_rows: usize = batch.sessions.iter().map(|s| s.messages.len()).sum();
        assert_eq!(read_rows, physical_rows, "{name}: released 0.1.8 stored every physical row");

        let archive = Archive::open(&archives.join(format!("{name}.sqlite3"))).unwrap();
        archive.register_agent(&Agent {
            id: "hermes-agent-cli".into(),
            name: "Hermes Agent CLI".into(),
            vendor: "Nous Research".into(),
            family: "open-source-clis".into(),
            kind: "cli".into(),
        }).unwrap();
        let outcome = archive.import_batch(batch).unwrap();
        assert!(outcome.applied, "{name}: released 0.1.8 archive import applied");
        println!("{name}: v0.1.8 stored {read_rows} rows");
    }
}
