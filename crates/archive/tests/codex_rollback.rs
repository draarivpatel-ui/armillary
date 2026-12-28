//! Archive level: a Codex rollout that records a thread rollback (the legacy
//! `thread_rolled_back` event, codex-rs/protocol/src/protocol.rs EventMsg::ThreadRolledBack,
//! serialized by codex-rs/history/src/rollout_payload.rs, seen at openai/codex@8eb11e4).
//! The marker drops the last N user turns from the effective history; the file keeps every
//! record and goes on growing. The archive must keep the taken-back turns next to the
//! conversation, once, and take the new messages in after them.

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_adapters::model::{normalized_message_id, ContentBlock, ImportBatch, Session};
use orrery_archive::{Agent, Archive, ImportOutcome, SessionFilter};
use serde_json::json;
use std::fs;
use std::path::{Path, PathBuf};
use tempfile::tempdir;

const THREAD: &str = "12345678-1234-4123-8123-123456789abc";

fn at(ordinal: u64) -> String {
    format!("2026-12-01T12:{:02}:{:02}.000Z", (ordinal / 60) % 60, ordinal % 60)
}

/// The session_meta header as the real Codex CLI writes it (codex-rs/rollout/src/recorder.rs).
fn header(id: &str, ordinal: u64) -> String {
    json!({
        "timestamp": at(ordinal), "ordinal": ordinal, "type": "session_meta",
        "payload": {
            "id": id, "session_id": id, "timestamp": at(ordinal),
            "cwd": "/work", "originator": "codex_cli_rs", "cli_version": "0.180.0",
            "source": "cli", "model_provider": "openai", "history_mode": "paginated"
        }
    })
    .to_string()
}

/// A user message as the real Codex CLI writes it in paginated history mode
/// (codex-rs/protocol/src/protocol.rs EventMsg::ItemCompleted with TurnItem::UserMessage).
fn said(id: &str, ordinal: u64, text: &str) -> String {
    json!({
        "timestamp": at(ordinal), "ordinal": ordinal, "type": "event_msg",
        "payload": {"type": "item_completed", "thread_id": id, "turn_id": "t",
            "item": {"type": "UserMessage", "id": format!("m{ordinal}"),
                "content": [{"type": "text", "text": text, "text_elements": []}]}}
    })
    .to_string()
}

/// The legacy thread rollback marker, exactly as the real Codex CLI writes it
/// (codex-rs/app-server/tests/suite/v2/thread_read.rs append_thread_rollback,
/// codex-rs/core/tests/suite/compact_program_tests.rs, openai/codex@8eb11e4).
fn rolled_back(ordinal: u64, num_turns: u32) -> String {
    json!({
        "timestamp": at(ordinal), "ordinal": ordinal, "type": "event_msg",
        "payload": {"type": "thread_rolled_back", "num_turns": num_turns}
    })
    .to_string()
}

fn used(ordinal: u64, input: u64) -> String {
    json!({
        "timestamp": at(ordinal), "ordinal": ordinal, "type": "event_msg",
        "payload": {"type": "token_count", "info": {"total_token_usage":
            {"input_tokens": input, "cached_input_tokens": 0, "output_tokens": input / 10,
             "reasoning_output_tokens": 0, "total_tokens": input + input / 10}}}
    })
    .to_string()
}

fn log(lines: &[String]) -> String {
    lines.iter().map(|l| format!("{l}\n")).collect()
}

fn rollout_name(id: &str) -> String {
    format!("rollout-2026-12-01T12-00-00-{id}.jsonl")
}

/// A Codex rollout file on disk that can grow and record rollbacks.
struct RolloutFile {
    _temp: tempfile::TempDir,
    root: PathBuf,
    path: PathBuf,
    records: Vec<String>,
    ordinal: u64,
    tokens: u64,
}

impl RolloutFile {
    fn new(texts: &[&str]) -> Self {
        let temp = tempdir().unwrap();
        let root = temp.path().to_path_buf();
        let dir = root.join("sessions/2026/12/01");
        fs::create_dir_all(&dir).unwrap();
        let mut records = vec![header(THREAD, 0)];
        let mut ordinal = 1u64;
        let mut tokens = 0u64;
        for text in texts {
            records.push(said(THREAD, ordinal, text));
            ordinal += 1;
            tokens += 100;
            records.push(used(ordinal, tokens));
            ordinal += 1;
        }
        let path = dir.join(rollout_name(THREAD));
        let f = Self { _temp: temp, root, path, records, ordinal, tokens };
        f.write();
        f
    }

    fn write(&self) {
        fs::write(&self.path, log(&self.records)).unwrap();
    }

    /// Appends one own message and one usage record, as Codex does.
    fn grow(&mut self, text: &str) {
        self.records.push(said(THREAD, self.ordinal, text));
        self.ordinal += 1;
        self.tokens += 100;
        self.records.push(used(self.ordinal, self.tokens));
        self.ordinal += 1;
        self.write();
    }

    /// Appends a legacy thread rollback marker, as old Codex versions wrote it.
    fn rollback(&mut self, num_turns: u32) {
        self.records.push(rolled_back(self.ordinal, num_turns));
        self.ordinal += 1;
        self.write();
    }
}

fn make_archive() -> Archive {
    let a = Archive::in_memory().unwrap();
    a.register_agent(&Agent {
        id: "codex-cli".into(),
        name: "codex-cli".into(),
        vendor: "Synthetic".into(),
        family: "other".into(),
        kind: "cli".into(),
    })
    .unwrap();
    a
}

/// Reads every batch of the folder and stamps it the way the app importer stamps a scan.
fn scan(archive: &Archive, root: &Path) -> Vec<ImportBatch> {
    let def = get_builtin_adapter("codex-cli").unwrap();
    let mut batches = AdapterEngine::fixture_batches(&def, root).unwrap();
    for b in &mut batches {
        let key = b.source.key();
        if let Some(old) = archive.source_checkpoint(&key).unwrap() {
            let p = &mut b.source;
            let unchanged = p.adapter_version == old.adapter_version
                && p.checkpoint.offset == old.checkpoint.offset
                && p.checkpoint.records == old.checkpoint.records
                && p.checkpoint.digest == old.checkpoint.digest
                && p.file_identity == old.file_identity;
            if unchanged {
                p.generation = old.generation;
                p.checkpoint.revision = old.checkpoint.revision;
            } else if p.checkpoint.offset < old.checkpoint.offset
                || p.checkpoint.records < old.checkpoint.records
                || p.file_identity != old.file_identity
            {
                p.generation = old.generation + 1;
                p.checkpoint.revision = 1;
            } else {
                p.generation = old.generation;
                p.checkpoint.revision = old.checkpoint.revision + 1;
            }
        }
        for s in &mut b.sessions {
            s.session.provenance = b.source.clone();
            for m in &mut s.messages {
                m.id = normalized_message_id(
                    &s.session.id,
                    m.native_id.as_deref(),
                    &key,
                    b.source.generation,
                    m.seq,
                );
            }
        }
    }
    batches
}

fn run_scan(archive: &Archive, root: &Path) -> Vec<(ImportBatch, ImportOutcome)> {
    scan(archive, root)
        .into_iter()
        .map(|b| {
            let outcome = archive.import_batch(&b).unwrap();
            (b, outcome)
        })
        .collect()
}

fn session(archive: &Archive, native: &str) -> Session {
    archive
        .sessions_query(&SessionFilter::default())
        .unwrap()
        .items
        .into_iter()
        .find(|s| s.native_id.as_deref() == Some(native))
        .unwrap_or_else(|| panic!("no session {native}"))
}

/// The stored conversation of a session, in display order, as its text blocks.
fn texts(archive: &Archive, native: &str) -> Vec<String> {
    let s = session(archive, native);
    archive
        .session_messages(&s.id)
        .unwrap()
        .iter()
        .flat_map(|m| &m.blocks)
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// All sessions with their text blocks, to see conversation and taken-back turns together.
fn all_texts(archive: &Archive) -> Vec<(Option<String>, Option<String>, Vec<String>)> {
    archive
        .sessions_query(&SessionFilter::default())
        .unwrap()
        .items
        .into_iter()
        .map(|s| {
            let texts = archive
                .session_messages(&s.id)
                .unwrap()
                .iter()
                .flat_map(|m| &m.blocks)
                .filter_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            (s.native_id.clone(), s.native_parent_id.clone(), texts)
        })
        .collect()
}

#[test]
fn rollback_then_growth_new_messages_reach_the_archive() {
    let mut f = RolloutFile::new(&["one", "two", "three"]);
    let archive = make_archive();
    run_scan(&archive, &f.root);
    assert_eq!(texts(&archive, THREAD), vec!["one", "two", "three"]);

    // The user takes back the last turn; the marker is appended, the file keeps every record.
    f.rollback(1);
    run_scan(&archive, &f.root);

    // The user goes on in the same chat; new messages are appended after the marker.
    f.grow("four");
    let pairs = run_scan(&archive, &f.root);
    let outcome = pairs
        .iter()
        .find(|(b, _)| b.sessions.iter().any(|s| s.session.native_id.as_deref() == Some(THREAD)))
        .map(|(_, o)| o)
        .unwrap_or_else(|| panic!("no batch for {THREAD}"));
    assert!(
        outcome.applied,
        "the grown file after a rollback must be taken in: {outcome:?}"
    );
    // The taken-back turn stays in the archive, next to the conversation, once.
    // The new message appears in the right order.
    let all = all_texts(&archive);
    let conversation = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() == Some(THREAD) && parent.is_none())
        .map(|(_, _, t)| t.clone())
        .unwrap_or_else(|| panic!("no conversation session"));
    assert_eq!(
        conversation,
        vec!["one", "two", "four"],
        "the conversation drops the taken-back turn and takes the new message: {all:?}"
    );
    let taken_back = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() != Some(THREAD) && parent.as_deref() == Some(THREAD))
        .map(|(_, _, t)| t.clone());
    assert_eq!(
        taken_back,
        Some(vec!["three".to_string()]),
        "the taken-back turn is kept once, next to the conversation: {all:?}"
    );
}

#[test]
fn two_rollbacks_keep_both_taken_back_turns() {
    let mut f = RolloutFile::new(&["one", "two", "three", "four"]);
    let archive = make_archive();
    run_scan(&archive, &f.root);
    assert_eq!(texts(&archive, THREAD), vec!["one", "two", "three", "four"]);

    f.rollback(1);
    f.grow("five");
    run_scan(&archive, &f.root);

    f.rollback(1);
    f.grow("six");
    let pairs = run_scan(&archive, &f.root);
    let outcome = pairs
        .iter()
        .find(|(b, _)| b.sessions.iter().any(|s| s.session.native_id.as_deref() == Some(THREAD)))
        .map(|(_, o)| o)
        .unwrap_or_else(|| panic!("no batch"));
    assert!(outcome.applied, "second rollback growth must be taken in: {outcome:?}");

    let all = all_texts(&archive);
    let conversation = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() == Some(THREAD) && parent.is_none())
        .map(|(_, _, t)| t.clone())
        .unwrap_or_else(|| panic!("no conversation"));
    assert_eq!(
        conversation,
        vec!["one", "two", "three", "six"],
        "two taken-back turns leave the conversation: {all:?}"
    );
    let taken_back: Vec<String> = all
        .iter()
        .filter(|(nid, parent, _)| nid.as_deref() != Some(THREAD) && parent.as_deref() == Some(THREAD))
        .flat_map(|(_, _, t)| t.clone())
        .collect();
    assert_eq!(
        taken_back,
        vec!["four".to_string(), "five".to_string()],
        "both taken-back turns are kept once: {all:?}"
    );
}

#[test]
fn reading_the_same_file_again_changes_nothing() {
    let mut f = RolloutFile::new(&["one", "two", "three"]);
    let archive = make_archive();
    run_scan(&archive, &f.root);
    f.rollback(1);
    f.grow("four");
    run_scan(&archive, &f.root);
    let before = all_texts(&archive);
    let count_before = archive.stats().unwrap().messages;

    // An unchanged rescan changes nothing.
    run_scan(&archive, &f.root);
    run_scan(&archive, &f.root);
    let after = all_texts(&archive);
    let count_after = archive.stats().unwrap().messages;
    assert_eq!(before, after, "rescan changes nothing");
    assert_eq!(count_before, count_after, "message count unchanged");
}

#[test]
fn rollback_in_a_compressed_copy() {
    let mut f = RolloutFile::new(&["one", "two", "three"]);
    let archive = make_archive();
    run_scan(&archive, &f.root);
    assert_eq!(texts(&archive, THREAD), vec!["one", "two", "three"]);

    // Codex packs the finished chat away in compressed form.
    let packed = f.path.with_extension("jsonl.zst");
    fs::write(&packed, zstd::stream::encode_all(&fs::read(&f.path).unwrap()[..], 0).unwrap()).unwrap();
    fs::remove_file(&f.path).unwrap();
    run_scan(&archive, &f.root);
    assert_eq!(texts(&archive, THREAD), vec!["one", "two", "three"]);

    // The user takes back a turn and goes on; Codex unpacks the file to append.
    fs::remove_file(&packed).unwrap();
    f.rollback(1);
    f.grow("four");
    let pairs = run_scan(&archive, &f.root);
    let outcome = pairs
        .iter()
        .find(|(b, _)| b.sessions.iter().any(|s| s.session.native_id.as_deref() == Some(THREAD)))
        .map(|(_, o)| o)
        .unwrap_or_else(|| panic!("no batch"));
    assert!(outcome.applied, "growth after rollback in a formerly compressed file: {outcome:?}");

    let all = all_texts(&archive);
    let conversation = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() == Some(THREAD) && parent.is_none())
        .map(|(_, _, t)| t.clone())
        .unwrap_or_else(|| panic!("no conversation"));
    assert_eq!(conversation, vec!["one", "two", "four"], "conversation after rollback: {all:?}");
    let taken_back = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() != Some(THREAD) && parent.as_deref() == Some(THREAD))
        .map(|(_, _, t)| t.clone());
    assert_eq!(taken_back, Some(vec!["three".to_string()]), "taken-back turn kept: {all:?}");
}

#[test]
fn rollback_in_a_forked_chat() {
    const PARENT: &str = "12345678-1234-4123-8123-123456789abc";
    const FORK: &str = "12345678-1234-4123-8123-123456789def";

    let temp = tempdir().unwrap();
    let root = temp.path().to_path_buf();
    let dir = root.join("sessions/2026/12/01");
    fs::create_dir_all(&dir).unwrap();

    // The parent rollout with two messages.
    let mut parent_records = vec![header(PARENT, 0)];
    let mut ordinal = 1u64;
    for text in ["Shared", "parent two"] {
        parent_records.push(said(PARENT, ordinal, text));
        ordinal += 1;
    }
    let parent_prefix = log(&parent_records);
    let parent_path = dir.join(rollout_name(PARENT));
    fs::write(&parent_path, &parent_prefix).unwrap();

    // The fork child starts from the parent's frozen boundary.
    let boundary_end = parent_records.len() as u64;
    let boundary_offset = parent_prefix.len();
    let mut child_records = vec![
        json!({
            "timestamp": at(boundary_end), "ordinal": boundary_end, "type": "session_meta",
            "payload": {
                "id": FORK, "session_id": FORK, "timestamp": at(boundary_end),
                "cwd": "/work", "originator": "codex_cli_rs", "cli_version": "0.180.0",
                "source": "cli", "model_provider": "openai", "history_mode": "paginated",
                "forked_from_id": PARENT,
                "history_base": {"thread_id": PARENT, "end_ordinal_exclusive": boundary_end, "end_byte_offset": boundary_offset}
            }
        })
        .to_string(),
    ];
    let mut child_ordinal = boundary_end + 1;
    child_records.push(said(FORK, child_ordinal, "Only fork"));
    child_ordinal += 1;
    let child_path = dir.join(rollout_name(FORK));
    fs::write(&child_path, log(&child_records)).unwrap();

    let archive = make_archive();
    run_scan(&archive, &root);
    assert_eq!(texts(&archive, FORK), vec!["Shared", "parent two", "Only fork"]);

    // The user takes back the fork's own last turn and goes on.
    child_records.push(rolled_back(child_ordinal, 1));
    child_ordinal += 1;
    child_records.push(said(FORK, child_ordinal, "Fork continues"));
    child_ordinal += 1;
    fs::write(&child_path, log(&child_records)).unwrap();

    let pairs = run_scan(&archive, &root);
    let outcome = pairs
        .iter()
        .find(|(b, _)| b.sessions.iter().any(|s| s.session.native_id.as_deref() == Some(FORK)))
        .map(|(_, o)| o)
        .unwrap_or_else(|| panic!("no batch for fork"));
    assert!(outcome.applied, "fork growth after rollback must be taken in: {outcome:?}");

    let all = all_texts(&archive);
    let conversation = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() == Some(FORK) && parent.is_none())
        .map(|(_, _, t)| t.clone())
        .unwrap_or_else(|| panic!("no fork conversation"));
    assert_eq!(
        conversation,
        vec!["Shared", "parent two", "Fork continues"],
        "fork conversation drops the taken-back turn: {all:?}"
    );
    let taken_back = all
        .iter()
        .find(|(nid, parent, _)| nid.as_deref() != Some(FORK) && parent.as_deref() == Some(FORK))
        .map(|(_, _, t)| t.clone());
    assert_eq!(taken_back, Some(vec!["Only fork".to_string()]), "fork taken-back turn kept: {all:?}");
}

/// A small deterministic generator, so every history can be replayed by its seed.
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E3779B97F4A7C15)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545F4914F6CDD1D)
    }
    fn range(&mut self, lo: u64, hi: u64) -> u64 {
        lo + self.next() % (hi - lo + 1)
    }
    fn chance(&mut self, n: u64, d: u64) -> bool {
        self.range(1, d) <= n
    }
}

/// The independent model: the conversation is every user turn that no rollback
/// marker dropped, in the order they were written, plus the messages after the
/// last marker. The taken-back turns are kept next to it, once each.
#[test]
fn rollback_histories_match_an_independent_model() {
    const HISTORIES: u64 = 500;
    const WORDS: [&str; 4] = ["alpha", "beta", "gamma", "delta"];
    for seed in 0..HISTORIES {
        let mut rng = Rng::new(seed);
        let mut f = RolloutFile::new(&[]);
        let archive = make_archive();

        // Build a random history of messages and rollbacks.
        let steps = rng.range(3, 10);
        // The model: effective user turns (texts), and taken-back turns (texts).
        let mut effective: Vec<String> = Vec::new();
        let mut taken: Vec<String> = Vec::new();
        for _ in 0..steps {
            match rng.range(0, 3) {
                0 | 1 => {
                    // Add a message.
                    let text = WORDS[rng.range(0, 3) as usize].to_string();
                    f.grow(&text);
                    effective.push(text);
                }
                _ => {
                    // Roll back 1 or 2 turns.
                    let n = rng.range(1, 2);
                    f.rollback(n as u32);
                    for _ in 0..n {
                        if let Some(text) = effective.pop() {
                            taken.push(text);
                        }
                    }
                }
            }
            run_scan(&archive, &f.root);

            let all = all_texts(&archive);
            let conversation = all
                .iter()
                .find(|(nid, parent, _)| nid.as_deref() == Some(THREAD) && parent.is_none())
                .map(|(_, _, t)| t.clone())
                .unwrap_or_else(|| panic!("seed {seed}: no conversation"));
            assert_eq!(
                conversation, effective,
                "seed {seed}: conversation mismatch, all: {all:?}"
            );

            let mut taken_texts: Vec<String> = all
                .iter()
                .filter(|(nid, parent, _)| nid.as_deref() != Some(THREAD) && parent.as_deref() == Some(THREAD))
                .flat_map(|(_, _, t)| t.clone())
                .collect();
            taken_texts.sort();
            let mut expected_taken = taken.clone();
            expected_taken.sort();
            assert_eq!(
                taken_texts, expected_taken,
                "seed {seed}: taken-back mismatch, all: {all:?}"
            );

            // No message is doubled in any session.
            for (nid, _, texts) in &all {
                let mut sorted = texts.clone();
                sorted.sort();
                for w in WORDS {
                    let count = sorted.iter().filter(|t| t.as_str() == w).count();
                    assert!(
                        count <= 1 || effective.iter().filter(|t| t.as_str() == w).count() > 1,
                        "seed {seed}: word {w} doubled in {nid:?}: {texts:?}"
                    );
                }
            }
        }

        // A final rescan changes nothing.
        let before = all_texts(&archive);
        run_scan(&archive, &f.root);
        let after = all_texts(&archive);
        assert_eq!(before, after, "seed {seed}: rescan changed the archive");
    }
}
