//! Scale measurements for round two: a 5,000-chat import and reports over long copied forks.
//! The numbers are printed for the runner log; the shapes are intentionally simple and deterministic.

mod common;

use common::agent;
use orrery_archive::*;
use std::time::Instant;

fn batch(native: &str, messages: usize) -> ImportBatch {
    let store = StoreIdentity::new("perf-history", "fixture://perf", "round-two");
    let path = format!("{native}.jsonl");
    let source = SourceProvenance {
        store,
        source_id: "perf".into(),
        adapter_id: "test".into(),
        adapter_version: "1".into(),
        source_path: path,
        file_identity: format!("synthetic:{native}:1"),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: messages as u64 * 100,
            records: messages as u64,
            digest: stable_id("checkpoint", &[native, &messages.to_string()]),
        },
    };
    let session_id = normalized_session_id(&source.store.id, Some(native), &source.source_path);
    let usage = Usage::from_observations(vec![UsageObservation {
        event_id: format!("u-{native}"),
        semantics: UsageSemantics::Delta,
        input_tokens: Some(10),
        output_tokens: Some(2),
        at: Some(1_700_000_000_002),
    }])
    .unwrap();
    let messages: Vec<Message> = (1..=messages)
        .map(|seq| {
            let native_message = format!("{native}-m{seq}");
            Message {
                id: stable_message_id(&session_id, &native_message),
                session_id: session_id.clone(),
                native_id: Some(native_message),
                seq: seq as u32,
                role: if seq % 2 == 0 { "assistant" } else { "user" }.into(),
                at: Some(1_700_000_000_000 + seq as i64),
                blocks: vec![ContentBlock::Text { text: format!("message {seq}") }],
            }
        })
        .collect();
    let session = Session {
        id: session_id,
        agent_id: "test".into(),
        installation_id: None,
        native_id: Some(native.into()),
        provenance: source.clone(),
        project_root: Some("/perf".into()),
        title: Some(native.into()),
        started_at: Some(1_700_000_000_000),
        ended_at: Some(1_700_000_001_000),
        model: Some("perf-model".into()),
        status: "done".into(),
        completion: Some(Evidence {
            kind: "native_completion".into(),
            detail: "performance fixture completion".into(),
            native_event_id: None,
            at: Some(1_700_000_001_000),
        }),
        turns: 1,
        usage,
        parent_id: None,
        native_parent_id: None,
    };
    ImportBatch {
        source,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions: vec![NormalizedSession { session, messages }],
        diagnostics: vec![],
        live_updates: vec![],
    }
}

#[test]
fn import_five_thousand_chat_files_measurement() {
    use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..5_000 {
        let dir = root.join("projects/app");
        std::fs::create_dir_all(&dir).unwrap();
        let ask = serde_json::json!({"sessionId":format!("chat-{i}"),"uuid":format!("q-{i}"),"type":"user","timestamp":"2026-12-31T23:59:59.000Z","cwd":"/perf","message":{"role":"user","content":"ask"}});
        let answer = serde_json::json!({"sessionId":format!("chat-{i}"),"uuid":format!("a-{i}"),"type":"assistant","timestamp":"2027-01-01T00:00:01.000Z","cwd":"/perf","message":{"id":format!("m-{i}"),"role":"assistant","model":"sonnet","content":[{"type":"text","text":"reply"}],"usage":{"input_tokens":10,"output_tokens":2}}});
        std::fs::write(dir.join(format!("chat-{i}.jsonl")), format!("{ask}\n{answer}\n")).unwrap();
    }
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let adapter = get_builtin_adapter("claude-code").unwrap();
    let read_started = Instant::now();
    let batches = AdapterEngine::fixture_batches(&adapter, root).unwrap();
    let read_ms = read_started.elapsed().as_millis();
    assert_eq!(batches.len(), 5_000);
    let import_started = Instant::now();
    for batch in &batches {
        assert!(archive.import_batch(batch).unwrap().applied);
    }
    let import_ms = import_started.elapsed().as_millis();
    println!("file-read-5000-ms={read_ms} import-5000-ms={import_ms}");
}

fn copied_fork_batches(native_a: &str, native_b: &str, shared: usize, extra: usize) -> [ImportBatch; 2] {
    let mut a = batch(native_a, shared);
    let mut b = batch(native_b, shared + extra);
    a.sessions[0].session.agent_id = "claude-code".into();
    b.sessions[0].session.agent_id = "claude-code".into();
    a.sessions[0].session.provenance.adapter_id = "claude-code".into();
    b.sessions[0].session.provenance.adapter_id = "claude-code".into();
    a.source.adapter_id = "claude-code".into();
    b.source.adapter_id = "claude-code".into();
    // Make the fork exactly the same shared beginning, then its own extra answer.
    for i in 0..shared {
        let src = a.sessions[0].messages[i].clone();
        let mut copied = src;
        copied.session_id = b.sessions[0].session.id.clone();
        copied.id = stable_message_id(&copied.session_id, copied.native_id.as_deref().unwrap());
        b.sessions[0].messages[i] = copied;
    }
    [a, b]
}

#[test]
fn copied_fork_report_measurements_stay_linear() {
    for size in [1_000usize, 2_000, 4_000] {
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("claude-code")).unwrap();
        for one in copied_fork_batches("parent", "fork", size, 4) {
            assert!(archive.import_batch(&one).unwrap().applied);
        }
        let start = Instant::now();
        let report = archive.usage_report(&UsageFilter::default()).unwrap();
        println!("fork-report-n{size}-ms={} rows={}", start.elapsed().as_millis(), report.rows.len());
    }
}


#[test]
#[ignore = "a 400 MB scale measurement for the explicit proof run"]
fn report_two_hundred_thousand_two_kb_messages_measurement() {
    let dir = tempfile::tempdir().unwrap();
    let archive = Archive::open(&dir.path().join("archive.sqlite")).unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let text = "x".repeat(2_048);
    let store = StoreIdentity::new("perf-history", "fixture://perf", "large-messages");
    let import_started = Instant::now();
    for first in (0..200usize).step_by(20) {
        let mut sessions = Vec::new();
        for session_index in first..first + 20 {
            let native = format!("large-{session_index}");
            let source = SourceProvenance {
                store: store.clone(),
                source_id: "perf-large".into(),
                adapter_id: "claude-code".into(),
                adapter_version: "1.9.2".into(),
                source_path: "large-share.jsonl".into(),
                file_identity: "synthetic:large-share".into(),
                generation: 1,
                checkpoint: Checkpoint {
                    revision: (first / 20 + 1) as u64,
                    offset: 20_000,
                    records: 20_000,
                    digest: stable_id("checkpoint", &[&first.to_string(), "20000"]),
                },
            };
            let session_id = normalized_session_id(&source.store.id, Some(native.as_str()), &source.source_path);
            let messages: Vec<Message> = (1..=1_000usize)
                .map(|seq| {
                    let pair = session_index / 2;
                    let copied = seq == 2;
                    let native_message = if copied {
                        format!("shared-{pair}")
                    } else {
                        format!("{native}-m{seq}")
                    };
                    Message {
                        id: stable_message_id(&session_id, &native_message),
                        session_id: session_id.clone(),
                        native_id: Some(native_message),
                        seq: seq as u32,
                        role: if seq % 2 == 0 { "assistant" } else { "user" }.into(),
                        at: Some(1_700_000_000_000 + if copied { pair as i64 } else { seq as i64 }),
                        blocks: vec![ContentBlock::Text { text: text.clone() }],
                    }
                })
                .collect();
            let usage = Usage::from_observations(vec![UsageObservation {
                event_id: format!("u-{native}"),
                semantics: UsageSemantics::Delta,
                input_tokens: Some(10),
                output_tokens: Some(2),
                at: Some(1_700_000_000_000 + (session_index / 2) as i64),
            }])
            .unwrap();
            sessions.push(NormalizedSession {
                session: Session {
                    id: session_id,
                    agent_id: "claude-code".into(),
                    installation_id: None,
                    native_id: Some(native.clone()),
                    provenance: source.clone(),
                    project_root: Some("/perf".into()),
                    title: Some(native),
                    started_at: Some(1_700_000_000_000 + session_index as i64),
                    ended_at: Some(1_700_000_001_000),
                    model: Some("perf-model".into()),
                    status: "unknown".into(),
                    completion: None,
                    turns: 500,
                    usage,
                    parent_id: None,
                    native_parent_id: None,
                },
                messages,
            });
        }
        let source = sessions[0].session.provenance.clone();
        let batch = ImportBatch {
            source,
            mode: ImportMode::Snapshot,
            read_status: ReadStatus::Complete,
            sessions,
            diagnostics: vec![],
            live_updates: vec![],
        };
        assert!(archive.import_batch(&batch).unwrap().applied);
    }
    let import_ms = import_started.elapsed().as_millis();
    let started = Instant::now();
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    let report_ms = started.elapsed().as_millis();
    println!("import-200k-2kb-ms={import_ms} report-200k-2kb-ms={report_ms} rows={}", report.rows.len());
    assert_eq!(report.sessions_total, 200);
    assert_eq!(archive.stats().unwrap().messages, 200_000);
}
