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
        completion: None,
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
fn import_five_thousand_chats_measurement() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("test")).unwrap();
    let start = Instant::now();
    for i in 0..5_000 {
        assert!(archive.import_batch(&batch(&format!("chat-{i}"), 2)).unwrap().applied);
    }
    println!("round2-import-5000-ms={}", start.elapsed().as_millis());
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
        println!("round2-fork-report-n{size}-ms={} rows={}", start.elapsed().as_millis(), report.rows.len());
    }
}
