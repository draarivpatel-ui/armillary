//! Independent comparison of this head's Hermes display partition with Hermes v1.1.2's own
//! _dedupe_display_generations, running the upstream Python function on invented histories.

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::process::Command;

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
INSERT INTO sessions VALUES ('s1', 1000.0, 2000.0, 'model-x', '/work', 'Display', 0, 0, 'completed');
"#;

#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        self.0 >> 11
    }
    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

#[derive(Clone)]
struct Row {
    id: i64,
    role: &'static str,
    content: String,
    timestamp: f64,
    active: i64,
    compacted: i64,
    identity: Option<Vec<u8>>,
    display_order: i64,
    uid: Option<String>,
    compressed_summary: i64,
}

impl Row {
    fn json(&self) -> serde_json::Value {
        json!({
            "id": self.id,
            "session_id": "s1",
            "role": self.role,
            "content": self.content.clone(),
            "api_content": serde_json::Value::Null,
            "tool_call_id": serde_json::Value::Null,
            "tool_calls": serde_json::Value::Null,
            "tool_name": serde_json::Value::Null,
            "timestamp": self.timestamp,
            "active": self.active,
            "compacted": self.compacted,
            "display_identity": self.identity.as_ref().map(|v| v.iter().map(|b| format!("{b:02x}")).collect::<String>()),
            "display_order": self.display_order,
            "display_kind": serde_json::Value::Null,
            "display_metadata": serde_json::Value::Null,
            "message_uid": self.uid.clone(),
            "absorbed_message_uids": serde_json::Value::Null,
            "_compressed_summary": self.compressed_summary,
        })
    }
}

fn insert_rows(conn: &rusqlite::Connection, rows: &[Row]) {
    for row in rows {
        conn.execute(
            "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary)
             VALUES ('s1', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            rusqlite::params![
                row.role,
                row.content.clone(),
                row.timestamp,
                row.active,
                row.compacted,
                row.identity.clone(),
                row.display_order,
                row.uid.clone(),
                row.compressed_summary,
            ],
        ).unwrap();
    }
}

/// Invented but realistic histories of live rows, compaction clones, summary carriers and rewinds.
/// Copies share a display slot; when the durable uid is absent (a legacy row before or during the
/// incremental backfill), the display identity may be present, shared, or still NULL.
fn history(seed: u64) -> Vec<Row> {
    let mut rng = Rng(seed.wrapping_mul(0x9e3779b97f4a7c15).wrapping_add(17));
    let mut rows = Vec::new();
    let mut next_id = 1i64;
    let groups = 2 + rng.below(6) as usize;
    for logical in 0..groups {
        let role = if rng.below(2) == 0 { "user" } else { "assistant" };
        let ts = 1000.0 + logical as f64 * 7.0 + (rng.below(10) as f64 / 100.0);
        let text = format!("{role} history {seed} logical {logical}");
        let uid = if rng.below(10) < 7 {
            Some(format!("uid-{seed}-{logical}"))
        } else {
            None
        };
        let identity_byte = ((seed + logical as u64) % 250 + 1) as u8;
        let shared_identity = if rng.below(10) < 6 { Some(vec![identity_byte]) } else { None };
        let kind = rng.below(6);
        let first_order = next_id;
        let mut add = |rows: &mut Vec<Row>, content: String, active: i64, compacted: i64, summary: i64, same_identity: bool| {
            let id = next_id;
            next_id += 1;
            rows.push(Row {
                id,
                role,
                content,
                timestamp: ts,
                active,
                compacted,
                identity: if same_identity { shared_identity.clone() } else { None },
                display_order: first_order,
                uid: uid.clone(),
                compressed_summary: summary,
            });
        };
        match kind {
            0 => add(&mut rows, text, 1, 0, 0, true),
            // A verbatim in-place compaction copy: the original is hidden, the clone is live.
            1 => {
                add(&mut rows, text.clone(), 0, 0, 0, true);
                add(&mut rows, text, 1, 0, 0, true);
            }
            // An archived original plus a live compressed carrier with different words.
            2 => {
                add(&mut rows, text.clone(), 0, 1, 0, true);
                add(&mut rows, format!("compressed carrier of {text}"), 1, 0, 1, false);
            }
            // A user undo/rewind.
            3 => add(&mut rows, text, 0, 0, 0, true),
            // A rewind after a verbatim compaction copy.
            4 => {
                add(&mut rows, text.clone(), 0, 0, 0, true);
                add(&mut rows, text, 0, 0, 0, true);
            }
            // A rewind after compression: the archived original remains compacted, the carrier is removed.
            _ => {
                add(&mut rows, text.clone(), 0, 1, 0, true);
                add(&mut rows, format!("compressed carrier of {text}"), 0, 0, 1, false);
            }
        }
    }
    rows
}

fn reference_ids(rows: &[Row], work: &Path) -> Vec<i64> {
    let input = work.join("rows.json");
    std::fs::write(&input, serde_json::to_string(&rows.iter().map(Row::json).collect::<Vec<_>>()).unwrap()).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../review/display_reference.py");
    let output = Command::new("python3")
        .arg(script)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "the upstream reference failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values: Vec<serde_json::Value> = serde_json::from_slice(&output.stdout).unwrap();
    values.iter().map(|v| v["id"].as_i64().unwrap()).collect()
}

fn actual_conversation_ids(rows: &[Row], work: &Path) -> Vec<i64> {
    let fixture = work.join("fixture");
    std::fs::create_dir_all(&fixture).unwrap();
    let conn = rusqlite::Connection::open(fixture.join("state.db")).unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    insert_rows(&conn, rows);
    drop(conn);
    let adapter = get_builtin_adapter("hermes-agent-cli").unwrap();
    let sessions = AdapterEngine::process_fixture_dir(&adapter, &fixture).unwrap();
    let conversation = sessions
        .iter()
        .find(|s| s.session.native_parent_id.is_none())
        .expect("the conversation session is always emitted");
    conversation
        .messages
        .iter()
        .map(|m| m.native_id.as_deref().unwrap().parse::<i64>().unwrap())
        .collect()
}

fn conversation_ids(fixture: &Path) -> Vec<i64> {
    let adapter = get_builtin_adapter("hermes-agent-cli").unwrap();
    let sessions = AdapterEngine::process_fixture_dir(&adapter, fixture).unwrap();
    let conversation = sessions
        .iter()
        .find(|s| s.session.native_parent_id.is_none())
        .expect("the conversation session is always emitted");
    conversation
        .messages
        .iter()
        .map(|m| m.native_id.as_deref().unwrap().parse::<i64>().unwrap())
        .collect()
}

fn upstream_ids(db: &Path) -> Vec<i64> {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../review/display_reference_db.py");
    let output = Command::new("python3").arg(script).arg(db).output().unwrap();
    assert!(
        output.status.success(),
        "the pinned upstream reference failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    value["ids"].as_array().unwrap().iter().map(|v| v.as_i64().unwrap()).collect()
}

fn archive_fixture(case: &str) -> PathBuf {
    Path::new("/tmp/arm110-review/inputs").join(case)
}

fn assert_same_as_upstream(case: &str) {
    let fixture = archive_fixture(case);
    let upstream = upstream_ids(&fixture.join("state.db"));
    let actual = conversation_ids(&fixture);
    assert_eq!(actual, upstream, "{case}: Armillary differs from Hermes' own display projection");
}

#[test]
fn upstream_display_projection_matches_outside_the_disclosed_archive_exceptions() {
    if std::env::var_os("HERMES_UPSTREAM").is_none() {
        panic!("HERMES_UPSTREAM must name the pinned Hermes v1.1.2 checkout");
    }
    for case in [
        "live-copy-equal",
        "undo-once",
        "undo-twice",
        "undo-after-compaction",
        "repeated-tool-ids",
        "growing-chat",
        "null-uid-copy",
        "distinct-uid-copy",
        // Hermes intentionally keeps every live row of a reused uid visible. This is not one of
        // the pull request's disclosed differences.
        "uid-reuse-live",
        "archived-two-live",
    ] {
        assert_same_as_upstream(case);
    }
}

#[test]
fn the_only_projection_differences_are_the_disclosed_summary_and_full_argument_choices() {
    let summary = archive_fixture("summary-carrier");
    assert_eq!(upstream_ids(&summary.join("state.db")), vec![2, 3], "upstream folds the summary carrier onto its original");
    assert_eq!(
        conversation_ids(&summary),
        vec![1, 2, 3],
        "the disclosed archive-preserving difference keeps the original beside the carrier"
    );

    let pruned = archive_fixture("pruned-tool-copy");
    assert_eq!(upstream_ids(&pruned.join("state.db")), vec![1], "upstream shows the live shortened copy");
    assert_eq!(
        conversation_ids(&pruned),
        vec![2],
        "the archive-preserving choice must keep the archived full copy, wherever it physically sits"
    );
    let adapter = get_builtin_adapter("hermes-agent-cli").unwrap();
    let sessions = AdapterEngine::process_fixture_dir(&adapter, &pruned).unwrap();
    let input = sessions[0].messages[0].blocks.iter().find_map(|b| match b {
        orrery_adapters::model::ContentBlock::ToolCall { input, .. } => Some(input.clone()),
        _ => None,
    }).expect("one tool call");
    assert_eq!(input["text"], "the whole letter canary");
}

#[test]
fn archived_copies_behind_two_live_rows_match_upstream_exactly() {
    let fixture = archive_fixture("archived-two-live");
    assert_eq!(upstream_ids(&fixture.join("state.db")), vec![2, 3], "pinned upstream keeps both live occurrences and not the archived copy");
    assert_eq!(conversation_ids(&fixture), vec![2, 3]);
}

#[test]
fn a_pruned_tool_result_is_one_uid_upstream_not_two_messages_here() {
    let pruned_result = archive_fixture("pruned-tool-result");
    assert_eq!(
        upstream_ids(&pruned_result.join("state.db")),
        vec![1],
        "upstream folds the in-place prune stub and its archived original as one uid"
    );
    assert_eq!(
        conversation_ids(&pruned_result),
        vec![2],
        "the archive-preserving choice must show that logical result once, with the full output"
    );
}

fn write_direct_fixture(insert: &str) -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let conn = rusqlite::Connection::open(home.path().join("state.db")).unwrap();
    conn.execute_batch(&format!("{SCHEMA}{insert}")).unwrap();
    drop(conn);
    home
}

#[test]
fn close_but_distinct_equal_texts_and_uid_reuse_with_different_words_are_not_joined() {
    let same_second = write_direct_fixture(
        "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, message_uid) VALUES
         ('s1', 'user', 'same second canary', 1001.001, 1, 0, 'ss-a'),
         ('s1', 'user', 'same second canary', 1001.002, 1, 0, 'ss-b');",
    );
    assert_eq!(upstream_ids(&same_second.path().join("state.db")), vec![1, 2]);
    assert_eq!(conversation_ids(same_second.path()), vec![1, 2], "equal words in one second but at distinct times stay separate");

    let reused_different = write_direct_fixture(
        "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, message_uid) VALUES
         ('s1', 'user', 'uid reuse first canary', 1001.0, 1, 0, 'reuse'),
         ('s1', 'user', 'uid reuse second canary', 1002.0, 1, 0, 'reuse');",
    );
    assert_eq!(upstream_ids(&reused_different.path().join("state.db")), vec![1, 2]);
    assert_eq!(conversation_ids(reused_different.path()), vec![1, 2], "different words never join merely because a uid was reused");
}

#[test]
fn equal_texts_without_a_time_stay_separate_messages() {
    let sql = "CREATE TABLE sessions (id TEXT PRIMARY KEY, started_at REAL);
               CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT, timestamp REAL);
               INSERT INTO sessions VALUES ('s1', 1000.0);
               INSERT INTO messages (session_id, role, content, timestamp) VALUES
               ('s1', 'user', 'timeless repeat canary', NULL),
               ('s1', 'assistant', 'timeless answer canary', NULL),
               ('s1', 'user', 'timeless repeat canary', NULL);";
    let sessions = read_sql(sql);
    let conversation = sessions.iter().find(|s| s.session.native_parent_id.is_none()).unwrap();
    let texts: Vec<_> = conversation.messages.iter().map(|m| format!("{:?}", m.blocks)).collect();
    assert_eq!(texts.len(), 3, "rows without a time are never joined by their words: {texts:?}");
}

fn words_of(sessions: &[orrery_adapters::model::NormalizedSession]) -> String {
    sessions
        .iter()
        .flat_map(|s| &s.messages)
        .flat_map(|m| &m.blocks)
        .map(|b| format!("{b:?}"))
        .collect::<Vec<_>>()
        .join("\n")
}

fn read_sql(sql: &str) -> Vec<orrery_adapters::model::NormalizedSession> {
    let home = tempfile::tempdir().unwrap();
    rusqlite::Connection::open(home.path().join("state.db")).unwrap().execute_batch(sql).unwrap();
    AdapterEngine::process_fixture_dir(&get_builtin_adapter("hermes-agent-cli").unwrap(), home.path()).unwrap()
}

fn schema_with_messages(message_columns: &str, insert: &str) -> String {
    format!(
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, started_at REAL NOT NULL, ended_at REAL, model TEXT, cwd TEXT, title TEXT, input_tokens INTEGER, output_tokens INTEGER, status TEXT);\
         INSERT INTO sessions VALUES ('s1', 1000.0, NULL, 'm', '/w', 't', 0, 0, 'completed');\
         CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL, content TEXT, tool_call_id TEXT, tool_calls TEXT, tool_name TEXT, timestamp REAL NOT NULL{message_columns});\
         {insert}"
    )
}

#[test]
fn partial_schema_and_null_column_matrix_keeps_rows_readable() {
    let old_insert = "INSERT INTO messages (session_id, role, content, timestamp) VALUES
        ('s1', 'user', 'schema old user canary', 1001.0),
        ('s1', 'assistant', 'schema old assistant canary', 1002.0)";
    for (name, sql) in [
        ("without active or compacted", schema_with_messages("", old_insert)),
        ("with compacted but without active", schema_with_messages(", compacted INTEGER DEFAULT 0",
            "INSERT INTO messages (session_id, role, content, timestamp, compacted) VALUES
             ('s1', 'user', 'schema compacted only user canary', 1001.0, 0),
             ('s1', 'assistant', 'schema compacted only assistant canary', 1002.0, 1)")),
    ] {
        let sessions = read_sql(&sql);
        let words = words_of(&sessions);
        assert!(words.contains("schema"), "{name}: rows are readable");
        assert!(words.contains("user canary"), "{name}: user words are present");
        assert!(words.contains("assistant canary"), "{name}: assistant words are present");
    }

    // Active without compacted, and the display columns only partly present. The exact layouts are
    // invented around the columns the reader names; every row must remain readable somewhere.
    for (name, columns, insert) in [
        ("active without compacted", ", active INTEGER DEFAULT 1",
         "INSERT INTO messages (session_id, role, content, timestamp, active) VALUES
          ('s1', 'user', 'schema active gone canary', 1001.0, 0),
          ('s1', 'user', 'schema active live canary', 1002.0, 1)"),
        ("active and only message_uid", ", active INTEGER DEFAULT 1, compacted INTEGER DEFAULT 0, message_uid TEXT",
         "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, message_uid) VALUES
          ('s1', 'user', 'schema partial uid gone canary', 1001.0, 0, 0, 'p1'),
          ('s1', 'user', 'schema partial uid live canary', 1002.0, 1, 0, 'p2')"),
        ("active with display_order but no identity", ", active INTEGER DEFAULT 1, compacted INTEGER DEFAULT 0, display_order INTEGER, message_uid TEXT",
         "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_order, message_uid) VALUES
          ('s1', 'user', 'schema partial order gone canary', 1001.0, 0, 0, 1, 'p1'),
          ('s1', 'user', 'schema partial order live canary', 1002.0, 1, 0, 2, 'p2')"),
        ("new columns present but NULL", ", active INTEGER DEFAULT 1, compacted INTEGER DEFAULT 0, display_identity BLOB, display_order INTEGER, message_uid TEXT, tool_call_uids TEXT, tool_call_uid TEXT",
         "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, tool_call_uids, tool_call_uid) VALUES
          ('s1', 'user', 'schema null gone canary', 1001.0, 0, 0, NULL, NULL, NULL, NULL, NULL),
          ('s1', 'user', 'schema null live canary', 1002.0, 1, 0, NULL, NULL, NULL, NULL, NULL)"),
    ] {
        let sessions = read_sql(&schema_with_messages(columns, insert));
        let words = words_of(&sessions);
        assert!(words.contains("gone canary"), "{name}: removed or inactive words remain readable");
        assert!(words.contains("live canary"), "{name}: live words remain readable");
    }
}

#[test]
fn multiple_live_copies_keep_their_physical_positions_upstream() {
    let normal = write_direct_fixture(
        "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_order, message_uid) VALUES
         ('s1', 'user', 'repeated carried words', 1001.0, 0, 1, 1, 'multi'),
         ('s1', 'user', 'unrelated middle words', 1002.0, 1, 0, 2, 'other'),
         ('s1', 'user', 'repeated carried words', 1001.0, 1, 0, 3, 'multi'),
         ('s1', 'user', 'repeated carried words', 1001.0, 1, 0, 4, 'multi');",
    );
    let shared = write_direct_fixture(
        "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_order, message_uid) VALUES
         ('s1', 'user', 'repeated carried words', 1001.0, 0, 1, 1, 'multi'),
         ('s1', 'user', 'unrelated middle words', 1002.0, 1, 0, 2, 'other'),
         ('s1', 'user', 'repeated carried words', 1001.0, 1, 0, 1, 'multi'),
         ('s1', 'user', 'repeated carried words', 1001.0, 1, 0, 1, 'multi');",
    );
    let upstream_normal = upstream_ids(&normal.path().join("state.db"));
    let actual_normal = conversation_ids(normal.path());
    let upstream_shared = upstream_ids(&shared.path().join("state.db"));
    let actual_shared = conversation_ids(shared.path());
    assert_eq!(
        (upstream_normal, actual_normal, upstream_shared, actual_shared),
        (vec![2, 3, 4], vec![2, 3, 4], vec![2, 3, 4], vec![2, 3, 4]),
        "pinned upstream puts each live reused-uid row at its physical position, whether or not every copy shares display_order"
    );
}
