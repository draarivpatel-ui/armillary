//! Cross-session token use, checked against an independent Python implementation on invented
//! transcripts. The corpus covers delta and cumulative streams, rewrites, continuations, forks,
//! subagents, removals, unknown and partial data, empty archives and a 50,000-chat scan.

mod common;

use common::agent;
use orrery_archive::*;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

fn checker() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/usage_check.py")
        .canonicalize()
        .unwrap()
}

fn run_checker(dir: &Path, args: &[String]) {
    let out = Command::new("python3")
        .arg(checker())
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "usage checker failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn opt_string(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn opt_i64(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

fn opt_u64(v: &Value, key: &str) -> Option<u64> {
    v.get(key).and_then(Value::as_u64)
}

fn usage_observation(o: &Value) -> UsageObservation {
    UsageObservation {
        event_id: o["id"].as_str().unwrap().to_string(),
        semantics: match o["semantics"].as_str().unwrap() {
            "cumulative" => UsageSemantics::Cumulative,
            "delta" => UsageSemantics::Delta,
            _ => UsageSemantics::Unknown,
        },
        input_tokens: opt_u64(o, "input_tokens"),
        output_tokens: opt_u64(o, "output_tokens"),
        at: opt_i64(o, "at"),
    }
}

fn message(session_id: &str, source_key: &str, generation: u64, m: &Value, seq: u32) -> Message {
    let native = m["id"].as_str().map(str::to_owned);
    Message {
        id: normalized_message_id(session_id, native.as_deref(), source_key, generation, seq),
        session_id: session_id.to_string(),
        native_id: native,
        seq,
        role: m["role"].as_str().unwrap_or("user").to_string(),
        at: opt_i64(m, "at"),
        blocks: vec![ContentBlock::Text {
            text: m["text"].as_str().unwrap_or("synthetic").to_string(),
        }],
    }
}

fn batch_for(
    s: &Value,
    store: &StoreIdentity,
    parent_id: Option<String>,
    prefix: Option<usize>,
    revision: u64,
) -> ImportBatch {
    let native = s["native_id"].as_str().unwrap();
    let path = format!("{native}.jsonl");
    let mut observations: Vec<_> = s["observations"].as_array().unwrap().iter().collect();
    let mut message_values: Vec<_> = s["messages"].as_array().unwrap().iter().collect();
    if let Some(prefix) = prefix {
        observations.truncate(prefix);
        message_values.truncate(prefix.max(1));
    }
    let records = observations.len().max(message_values.len()) as u64;
    let source = SourceProvenance {
        store: store.clone(),
        source_id: "invented-usage".into(),
        adapter_id: "test".into(),
        adapter_version: "1".into(),
        source_path: path,
        file_identity: format!("synthetic:{native}:1"),
        generation: 1,
        checkpoint: Checkpoint {
            revision,
            offset: records * 100,
            records,
            digest: stable_id("checkpoint", &[native, &revision.to_string()]),
        },
    };
    let session_id = normalized_session_id(&store.id, Some(native), &source.source_path);
    let usage =
        Usage::from_observations(observations.iter().map(|o| usage_observation(o)).collect())
            .unwrap();
    let ended_at = opt_i64(s, "ended_at");
    let completion = ended_at.map(|at| Evidence {
        kind: "native_completion".into(),
        detail: "invented completion".into(),
        native_event_id: None,
        at: Some(at),
    });
    let session = Session {
        id: session_id.clone(),
        agent_id: s["agent_id"].as_str().unwrap().to_string(),
        installation_id: None,
        native_id: Some(native.to_string()),
        provenance: source.clone(),
        project_root: opt_string(s, "project_root"),
        title: Some(format!("Invented {native}")),
        started_at: opt_i64(s, "started_at"),
        ended_at,
        model: opt_string(s, "model"),
        status: s["status"].as_str().unwrap().to_string(),
        completion,
        turns: message_values.len() as u32,
        usage,
        parent_id,
        native_parent_id: opt_string(s, "parent_native"),
    };
    let messages = message_values
        .iter()
        .enumerate()
        .map(|(index, m)| {
            message(
                &session_id,
                &source.key(),
                source.generation,
                m,
                index as u32 + 1,
            )
        })
        .collect();
    ImportBatch {
        source,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions: vec![NormalizedSession { session, messages }],
        diagnostics: vec![],
        live_updates: vec![],
    }
}

fn import_case(archive: &Archive, case: &Value) {
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "case");
    let mut parents = HashMap::new();
    for s in case["sessions"].as_array().unwrap() {
        let native = s["native_id"].as_str().unwrap();
        let parent = opt_string(s, "parent_native").map(|p| {
            let path = format!("{p}.jsonl");
            normalized_session_id(&store.id, Some(&p), &path)
        });
        parents.insert(native.to_string(), parent);
    }
    for s in case["sessions"].as_array().unwrap() {
        let native = s["native_id"].as_str().unwrap();
        let parent = parents.get(native).cloned().unwrap_or(None);
        let prefix = s["rewrite_prefix"].as_u64().unwrap_or(0) as usize;
        if prefix > 0 {
            let first = batch_for(s, &store, parent.clone(), Some(prefix), 1);
            assert!(
                archive.import_batch(&first).unwrap().applied,
                "prefix import of {native}"
            );
        }
        let revision = if prefix > 0 { 2 } else { 1 };
        let full = batch_for(s, &store, parent, None, revision);
        assert!(
            archive.import_batch(&full).unwrap().applied,
            "full import of {native}"
        );
    }
    for removed in case["removed"].as_array().unwrap() {
        let native = removed.as_str().unwrap();
        let path = format!("{native}.jsonl");
        let id = normalized_session_id(&store.id, Some(native), &path);
        assert!(
            archive.remove_session(&id).unwrap(),
            "removed chat {native}"
        );
    }
}

fn filter_from(case: &Value) -> UsageFilter {
    let f = &case["filter"];
    UsageFilter {
        agent: opt_string(f, "agent"),
        project: opt_string(f, "project"),
        from: opt_i64(f, "from"),
        to: opt_i64(f, "to"),
        status: opt_string(f, "status"),
        model: opt_string(f, "model"),
        pinned: f.get("pinned").and_then(Value::as_bool),
    }
}

#[test]
fn three_hundred_invented_archives_match_the_independent_checker() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("usage-corpus");
    run_checker(&root, &["--generate".into(), "300".into()]);
    run_checker(&root, &["--check".into()]);
    let expected_text = std::fs::read_to_string(root.join("expected.json")).unwrap();
    let expected: BTreeMap<String, UsageReport> = serde_json::from_str(&expected_text).unwrap();

    let mut failures = Vec::new();
    for (name, want) in expected {
        let text = std::fs::read_to_string(root.join(format!("{name}.json"))).unwrap();
        let case: Value = serde_json::from_str(&text).unwrap();
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("test-a")).unwrap();
        archive.register_agent(&agent("test-b")).unwrap();
        import_case(&archive, &case);
        let got = archive.usage_report(&filter_from(&case)).unwrap();
        if got != want {
            failures.push(format!(
                "{name}: got {}\nwant {}",
                serde_json::to_string(&got).unwrap(),
                serde_json::to_string(&want).unwrap()
            ));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn empty_and_one_chat_reports_are_explicit() {
    let archive = Archive::in_memory().unwrap();
    let empty = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!(empty.rows, Vec::new());
    assert_eq!(
        (
            empty.sessions_total,
            empty.sessions_with_usage,
            empty.input_tokens,
            empty.output_tokens
        ),
        (0, 0, None, None)
    );

    archive.register_agent(&agent("test-a")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "one");
    let s = serde_json::json!({
        "native_id": "one", "agent_id": "test-a", "project_root": "/p", "model": "m",
        "status": "working", "started_at": 1_791_504_000_000_i64, "ended_at": null,
        "parent_native": null, "rewrite_prefix": 0,
        "messages": [{"id":"m0","at":1_791_504_000_000_i64,"role":"user","text":"one"}],
        "observations": [{"id":"u0","semantics":"delta","input_tokens":12,"output_tokens":3,"at":1_791_504_000_000_i64}]
    });
    import_case(&archive, &serde_json::json!({"sessions":[s],"removed":[]}));
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!((report.sessions_total, report.sessions_with_usage), (1, 1));
    assert_eq!(
        (report.input_tokens, report.output_tokens),
        (Some(12), Some(3))
    );
    assert_eq!(report.rows.len(), 1);
}

#[test]
fn legacy_amp_cumulative_labels_are_counted_as_steps() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("amp")).unwrap();
    let at = 1_791_504_000_000_i64;
    let s = serde_json::json!({
        "native_id": "amp-legacy", "agent_id": "amp", "project_root": "/p", "model": "amp-model",
        "status": "done", "started_at": at, "ended_at": at + 3_600_000,
        "parent_native": null, "rewrite_prefix": 0,
        "messages": [
            {"id":"m0","at":at,"role":"user","text":"one"},
            {"id":"m1","at":at + 3_600_000,"role":"assistant","text":"two"}
        ],
        "observations": [
            {"id":"u0","semantics":"cumulative","input_tokens":100,"output_tokens":10,"at":at},
            {"id":"u1","semantics":"cumulative","input_tokens":150,"output_tokens":15,"at":at + 3_600_000}
        ]
    });
    import_case(&archive, &serde_json::json!({"sessions":[s],"removed":[]}));
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!(
        (report.input_tokens, report.output_tokens),
        (Some(250), Some(25)),
        "the mislabeled archive values are per-request steps, not a running total"
    );
}

#[test]
fn a_bad_time_range_is_refused() {
    let archive = Archive::in_memory().unwrap();
    let filter = UsageFilter {
        from: Some(2),
        to: Some(1),
        ..UsageFilter::default()
    };
    assert!(archive.usage_report(&filter).is_err());
}

#[test]
fn fifty_thousand_chats_scan_once_without_payload_rows() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("test-a")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "large");
    let source = SourceProvenance {
        store: store.clone(),
        source_id: "large".into(),
        adapter_id: "test".into(),
        adapter_version: "1".into(),
        source_path: "large.jsonl".into(),
        file_identity: "synthetic:large".into(),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: 50_000,
            records: 50_000,
            digest: stable_id("checkpoint", &["large"]),
        },
    };
    let count = 50_000usize;
    let mut sessions = Vec::with_capacity(count);
    for n in 0..count {
        let native = format!("s{n}");
        let id = normalized_session_id(&store.id, Some(&native), &source.source_path);
        let at = 1_791_504_000_000_i64 + (n % 72) as i64 * 3_600_000;
        let o = UsageObservation {
            event_id: format!("u{n}"),
            semantics: UsageSemantics::Delta,
            input_tokens: Some(10 + n as u64 % 7),
            output_tokens: Some(2),
            at: Some(at),
        };
        let usage = Usage::from_observations(vec![o]).unwrap();
        let message = Message {
            id: normalized_message_id(&id, Some(&native), &source.key(), 1, 1),
            session_id: id.clone(),
            native_id: Some(native.clone()),
            seq: 1,
            role: "user".into(),
            at: Some(at),
            blocks: vec![ContentBlock::Text {
                text: "large synthetic".into(),
            }],
        };
        sessions.push(NormalizedSession {
            session: Session {
                id,
                agent_id: "test-a".into(),
                installation_id: None,
                native_id: Some(native),
                provenance: source.clone(),
                project_root: Some("/p/large".into()),
                title: Some("large".into()),
                started_at: Some(at),
                ended_at: None,
                model: Some("model-x".into()),
                status: "working".into(),
                completion: None,
                turns: 1,
                usage,
                parent_id: None,
                native_parent_id: None,
            },
            messages: vec![message],
        });
    }
    let batch = ImportBatch {
        source,
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        sessions,
        diagnostics: vec![],
        live_updates: vec![],
    };
    assert!(archive.import_batch(&batch).unwrap().applied);
    let start = Instant::now();
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    let elapsed = start.elapsed();
    assert_eq!(
        (report.sessions_total, report.sessions_with_usage),
        (50_000, 50_000)
    );
    assert!(
        report.rows.len() <= 4,
        "72 hourly times fall on at most four dates"
    );
    // The Tauri command is asynchronous either way. This guard only catches an accidental scan of
    // payload rows or quadratic grouping; it is loose enough for a shared debug runner.
    assert!(elapsed.as_secs() < 10, "50k usage scan took {elapsed:?}");
}
