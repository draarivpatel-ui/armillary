//! Cross-session token use, checked against an independent Python implementation on invented
//! transcripts, plus concurrency, exact-filter, fork and scale regressions.

mod common;

use common::agent;
use orrery_archive::*;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;
use std::process::Command;
use std::time::Instant;

fn run_checker(dir: &Path, args: &[&str]) {
    let checker = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tools/usage_check.py")
        .canonicalize()
        .unwrap();
    let out = Command::new("python3")
        .arg(checker)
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
        adapter_id: s
            .get("adapter_id")
            .and_then(Value::as_str)
            .unwrap_or("test")
            .into(),
        adapter_version: s
            .get("adapter_version")
            .and_then(Value::as_str)
            .unwrap_or("1")
            .into(),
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

fn stored_claude_session(native: &str, model: &str, version: &str, observations: Value, messages: Value) -> Value {
    serde_json::json!({
        "native_id": native,
        "agent_id": "claude-code",
        "adapter_id": "claude-code",
        "adapter_version": version,
        "status": "done",
        "ended_at": 9,
        "model": model,
        "observations": observations,
        "messages": messages
    })
}

fn strict_fork_sessions(version: &str, fork_model: &str) -> (Value, Value) {
    let parent_messages = serde_json::json!([
        {"id":"q1","role":"user","text":"question","at":1},
        {"id":"a1","role":"assistant","text":"answer","at":2}
    ]);
    let fork_messages = serde_json::json!([
        {"id":"q1","role":"user","text":"question","at":1},
        {"id":"a1","role":"assistant","text":"answer","at":2},
        {"id":"q2","role":"user","text":"own question","at":3},
        {"id":"a2","role":"assistant","text":"own answer","at":4}
    ]);
    let parent = stored_claude_session(
        "parent",
        "sonnet",
        version,
        serde_json::json!([{"id":"p-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2}]),
        parent_messages,
    );
    let fork = stored_claude_session(
        "fork",
        fork_model,
        version,
        serde_json::json!([
            {"id":"f-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
            {"id":"f-a2","semantics":"delta","input_tokens":40,"output_tokens":6,"at":4}
        ]),
        fork_messages,
    );
    (parent, fork)
}

fn case_session_id(native: &str) -> String {
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "case");
    normalized_session_id(&store.id, Some(native), &format!("{native}.jsonl"))
}

fn import_case(archive: &Archive, case: &Value) {
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "case");
    let mut parents = HashMap::new();
    for s in case["sessions"].as_array().unwrap() {
        let native = s["native_id"].as_str().unwrap();
        parents.insert(
            native.to_string(),
            opt_string(s, "parent_native")
                .map(|p| normalized_session_id(&store.id, Some(&p), &format!("{p}.jsonl"))),
        );
    }
    for s in case["sessions"].as_array().unwrap() {
        let native = s["native_id"].as_str().unwrap();
        let parent = parents.get(native).cloned().unwrap_or(None);
        let prefix = s["rewrite_prefix"].as_u64().unwrap_or(0) as usize;
        if prefix > 0 {
            assert!(
                archive
                    .import_batch(&batch_for(s, &store, parent.clone(), Some(prefix), 1))
                    .unwrap()
                    .applied
            );
        }
        let revision = if prefix > 0 { 2 } else { 1 };
        assert!(
            archive
                .import_batch(&batch_for(s, &store, parent, None, revision))
                .unwrap()
                .applied
        );
    }
    for removed in case["removed"].as_array().unwrap() {
        assert!(archive
            .remove_session(&case_session_id(removed.as_str().unwrap()))
            .unwrap());
    }
    for pinned in case["pins"].as_array().unwrap() {
        archive
            .pin_session(&case_session_id(pinned.as_str().unwrap()))
            .unwrap();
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
        statuses: f.get("statuses").and_then(Value::as_array).map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        }),
        model: opt_string(f, "model"),
        pinned: f.get("pinned").and_then(Value::as_bool),
        ..UsageFilter::default()
    }
}

fn register_agents(archive: &Archive) {
    for id in ["test-a", "test-b", "amp", "aider", "claude-code"] {
        archive.register_agent(&agent(id)).unwrap();
    }
    archive
        .register_adapter_usage_rule("test", "1", true)
        .unwrap();
    archive
        .register_adapter_usage_rule("claude-code", "1.9.2", true)
        .unwrap();
}

#[test]
fn the_amp_version_guard_uses_the_provenance_adapter_id() {
    let archive = Archive::in_memory().unwrap();
    register_agents(&archive);
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "amp-guard");
    let session = |native: &str, version: &str| {
        serde_json::json!({
            "native_id": native,
            "agent_id": "test-a",
            "adapter_id": "amp",
            "adapter_version": version,
            "status": "done",
            "ended_at": 3,
            "model": "amp-model",
            "observations": [
                {"id": format!("{native}-a"), "semantics": "cumulative", "input_tokens": 100, "output_tokens": 10, "at": 1},
                {"id": format!("{native}-b"), "semantics": "cumulative", "input_tokens": 200, "output_tokens": 20, "at": 2}
            ],
            "messages": []
        })
    };
    for (native, version) in [("old-amp", "1.1.0"), ("before-deltas", "1.1.1"), ("new-amp", "1.2.0")] {
        let s = session(native, version);
        assert!(
            archive
                .import_batch(&batch_for(&s, &store, None, None, 1))
                .unwrap()
                .applied
        );
    }

    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!(
        (report.sessions_total, report.sessions_with_usage),
        (3, 1),
        "the old adapter is unknown even when the shown agent is not amp"
    );
    assert_eq!(report.rows.len(), 1);
    assert_eq!(
        (report.rows[0].input_tokens, report.rows[0].output_tokens),
        (Some(200), Some(20))
    );
}

#[test]
fn three_hundred_invented_archives_match_the_independent_checker() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("usage-corpus");
    run_checker(&root, &["--generate", "300"]);
    run_checker(&root, &["--check"]);
    let expected: BTreeMap<String, UsageReport> =
        serde_json::from_str(&std::fs::read_to_string(root.join("expected.json")).unwrap())
            .unwrap();
    let mut failures = Vec::new();
    for (name, want) in expected {
        let case: Value = serde_json::from_str(
            &std::fs::read_to_string(root.join(format!("{name}.json"))).unwrap(),
        )
        .unwrap();
        let archive = Archive::in_memory().unwrap();
        register_agents(&archive);
        import_case(&archive, &case);
        let got = archive.usage_report(&filter_from(&case)).unwrap();
        let json = serde_json::to_value(&got).unwrap();
        assert!(
            json.get("input_tokens").is_none(),
            "no exact total across agents"
        );
        assert!(
            json["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|row| row.get("day").is_none() && row.get("project_root").is_none()),
            "rows are only agent/model rows"
        );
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

fn large_usage_batch(store: &StoreIdentity, path: &str, first: usize, count: usize) -> ImportBatch {
    let source = SourceProvenance {
        store: store.clone(),
        source_id: "large".into(),
        adapter_id: "test".into(),
        adapter_version: "1".into(),
        source_path: path.into(),
        file_identity: format!("synthetic:{path}"),
        generation: 1,
        checkpoint: Checkpoint {
            revision: 1,
            offset: (count * 8 * 100) as u64,
            records: (count * 8) as u64,
            digest: stable_id("checkpoint", &[path]),
        },
    };
    let mut sessions = Vec::with_capacity(count);
    for n in first..first + count {
        let native = format!("s{n}");
        let id = normalized_session_id(&store.id, Some(&native), &source.source_path);
        let at = 1_791_504_000_000_i64 + (n % 72) as i64 * 3_600_000;
        let usage = Usage::from_observations(
            (0..8_u64)
                .map(|j| UsageObservation {
                    event_id: format!("u{n}-{j}"),
                    semantics: UsageSemantics::Delta,
                    input_tokens: Some(10 + n as u64 % 7 + j),
                    output_tokens: Some(2),
                    at: Some(at + j as i64 * 1000),
                })
                .collect(),
        )
        .unwrap();
        sessions.push(NormalizedSession {
            session: Session {
                id: id.clone(),
                agent_id: "test-a".into(),
                installation_id: None,
                native_id: Some(native.clone()),
                provenance: source.clone(),
                project_root: Some(if path.starts_with("large-extra") {
                    "/p/extra".into()
                } else {
                    format!("/p/large-{:02}", n % 50)
                }),
                title: Some("large".into()),
                started_at: Some(at),
                ended_at: None,
                model: Some("model-x".into()),
                status: "working".into(),
                completion: None,
                turns: 0,
                usage,
                parent_id: None,
                native_parent_id: None,
            },
            messages: vec![],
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

#[test]
fn must1_file_scan_leaves_import_and_live_list_free_and_scales() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.sqlite");
    let archive = std::sync::Arc::new(Archive::open(&path).unwrap());
    archive.register_agent(&agent("test-a")).unwrap();
    archive
        .register_adapter_usage_rule("test", "1", true)
        .unwrap();
    archive
        .register_adapter_usage_rule("claude-code", "1.9.2", true)
        .unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "locking");
    for first in (0..50_000).step_by(5_000) {
        let source_path = format!("large-main-{first}.jsonl");
        assert!(
            archive
                .import_batch(&large_usage_batch(&store, &source_path, first, 5_000))
                .unwrap()
                .applied
        );
    }

    // A selective report reads the filter's own rows. Each payload keeps all eight observations,
    // so this is the real scan shape rather than a stripped-down usage row.
    let selective_filter = UsageFilter {
        project: Some("/p/large-00".into()),
        ..UsageFilter::default()
    };
    let mut measurements = Vec::new();
    let mut selective_report = None;
    for _ in 0..5 {
        let started = Instant::now();
        let report = archive.usage_report(&selective_filter).unwrap();
        measurements.push(started.elapsed());
        selective_report = Some(report);
    }
    let mut ordered = measurements.clone();
    ordered.sort();
    let median = ordered[2];
    println!("selective 50k-archive scan measurements: {measurements:?}; median {median:?}");
    assert!(
        median < std::time::Duration::from_millis(300),
        "median selective 50k-archive scan {median:?}, measurements {measurements:?}"
    );
    let report = selective_report.unwrap();
    assert_eq!(
        (report.sessions_total, report.sessions_with_usage),
        (1_000, 1_000)
    );
    assert_eq!(report.rows.len(), 1);
    assert_eq!(
        (report.rows[0].input_tokens, report.rows[0].output_tokens),
        (Some(131_976), Some(16_000))
    );

    let start = Instant::now();
    let scanning = archive.clone();
    let scan_clock = start;
    let (scan_started, scan_is_running) = std::sync::mpsc::channel();
    let scan = std::thread::spawn(move || {
        let mut intervals = Vec::new();
        let mut last = None;
        for round in 0..2 {
            let scan_start = scan_clock.elapsed();
            if round == 0 {
                scan_started.send(scan_start).unwrap();
            }
            last = Some(scanning.usage_report(&UsageFilter::default()).unwrap());
            intervals.push((scan_start, scan_clock.elapsed()));
        }
        (intervals, last.unwrap())
    });
    scan_is_running.recv().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(10));
    archive
        .import_batch(&large_usage_batch(&store, "large-extra.jsonl", 50_000, 1))
        .unwrap();
    archive.live_list().unwrap();
    let archive_work_end = start.elapsed();
    let (scan_intervals, report) = scan.join().unwrap();
    assert!(
        scan_intervals
            .iter()
            .any(|(before, after)| *before < archive_work_end && archive_work_end < *after),
        "import and live_list did not overlap a scan: archive work ended at {archive_work_end:?}, scan intervals {scan_intervals:?}"
    );
    println!("unfiltered 50k-archive scan intervals while writing: {scan_intervals:?}");
    assert!(
        (50_000..=50_001).contains(&report.sessions_total),
        "the scan snapshot is before or after the one extra import: {}",
        report.sessions_total
    );
}

#[test]
fn usage_scan_yields_to_the_archive_rewrite_and_survives_it() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.sqlite");
    let archive = std::sync::Arc::new(Archive::open(&path).unwrap());
    archive.register_agent(&agent("test-a")).unwrap();
    archive
        .register_adapter_usage_rule("test", "1", true)
        .unwrap();
    archive
        .register_adapter_usage_rule("claude-code", "1.9.2", true)
        .unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "sweep-scan");
    for first in (0..20_000).step_by(5_000) {
        let source_path = format!("large-sweep-{first}.jsonl");
        assert!(
            archive
                .import_batch(&large_usage_batch(&store, &source_path, first, 5_000))
                .unwrap()
                .applied
        );
    }
    let first = normalized_session_id(&store.id, Some("s0"), "large-sweep-0.jsonl");
    assert!(archive.remove_session(&first).unwrap());

    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let scanner_stop = stop.clone();
    let scanner_archive = archive.clone();
    let (started, scanner_started) = std::sync::mpsc::channel();
    let scan = std::thread::spawn(move || {
        let mut scans = 0_u32;
        started.send(()).unwrap();
        while !scanner_stop.load(std::sync::atomic::Ordering::SeqCst) {
            scanner_archive
                .usage_report(&UsageFilter::default())
                .unwrap();
            scans += 1;
        }
        scans
    });
    scanner_started.recv().unwrap();
    let sweep_started = Instant::now();
    archive.sweep_removed(|| false).unwrap();
    let sweep_time = sweep_started.elapsed();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    let scans = scan.join().unwrap();
    assert!(scans > 0, "the scan thread never ran");

    let mut wal_name = path.as_os_str().to_os_string();
    wal_name.push("-wal");
    let wal_size = std::fs::metadata(std::path::PathBuf::from(wal_name))
        .map(|m| m.len())
        .unwrap_or(0);
    println!(
        "usage scans during archive rewrite: {scans}; sweep {sweep_time:?}; wal afterwards {wal_size} bytes"
    );
    assert!(
        wal_size < 1_000_000,
        "the scan pinned the archive rewrite log: {wal_size} bytes"
    );
}

#[test]
fn missing_one_usage_side_is_unknown_but_zero_stays_zero() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "partial-usage");
    let make = |native: &str, observations: Value| {
        serde_json::json!({
            "native_id": native,
            "agent_id": "claude-code",
            "adapter_id": "claude-code",
            "adapter_version": "1.4.0",
            "status": "done",
            "ended_at": 4,
            "model": "sonnet",
            "observations": observations,
            "messages": []
        })
    };
    let partial = make("partial", serde_json::json!([
        {"id":"p1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":1},
        {"id":"p2","semantics":"delta","input_tokens":40,"at":2}
    ]));
    let zero = make("zero", serde_json::json!([
        {"id":"z1","semantics":"delta","input_tokens":7,"output_tokens":0,"at":1}
    ]));
    for session in [partial, zero] {
        assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
    }
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!((report.sessions_total, report.sessions_with_usage), (2, 1));
    assert_eq!(
        report.rows.iter().map(|r| (r.input_tokens, r.output_tokens)).collect::<Vec<_>>(),
        vec![(Some(7), Some(0))]
    );
}

#[test]
fn stored_falling_cumulative_series_is_unknown() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.sqlite");
    let archive = Archive::open(&path).unwrap();
    archive.register_agent(&agent("kimi-code-cli")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "falling-series");
    let session = serde_json::json!({
        "native_id": "kimi",
        "agent_id": "kimi-code-cli",
        "adapter_id": "kimi-code-cli",
        "adapter_version": "1.2.0",
        "status": "done",
        "ended_at": 3,
        "model": "kimi",
        "observations": [
            {"id":"k1","semantics":"cumulative","input_tokens":18234,"output_tokens":742,"at":1},
            {"id":"k2","semantics":"cumulative","input_tokens":19105,"output_tokens":311,"at":2}
        ],
        "messages": []
    });
    let batch = batch_for(&session, &store, None, None, 1);
    let session_id = batch.sessions[0].session.id.clone();
    assert!(archive.import_batch(&batch).unwrap().applied);
    drop(archive);
    // Writers before the falling-series rule stored this falling last value as known. The import
    // path now refuses such a contradiction, so put the old bytes into the file directly.
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute(
            "UPDATE sessions SET payload=json_set(payload,'$.usage.input_tokens',19105,'$.usage.output_tokens',311) WHERE id=?1",
            [session_id],
        )
        .unwrap();
    let archive = Archive::open(&path).unwrap();
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!((report.sessions_total, report.sessions_with_usage), (1, 0));
}

#[test]
fn stored_claude_fork_counts_a_copied_answer_once() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "stored-fork");
    let make = |native: &str, model: &str, observations: Value, messages: Value| {
        serde_json::json!({
            "native_id": native,
            "agent_id": "claude-code",
            "adapter_id": "claude-code",
            "adapter_version": "1.4.0",
            "status": "done",
            "ended_at": 4,
            "model": model,
            "observations": observations,
            "messages": messages
        })
    };
    let parent_messages = serde_json::json!([
        {"id":"q1","role":"user","text":"question","at":1},
        {"id":"a1","role":"assistant","text":"answer","at":2}
    ]);
    let fork_messages = serde_json::json!([
        {"id":"q1","role":"user","text":"question","at":1},
        {"id":"a1","role":"assistant","text":"answer","at":2},
        {"id":"q2","role":"user","text":"own question","at":3},
        {"id":"a2","role":"assistant","text":"own answer","at":4}
    ]);
    let parent = make(
        "parent",
        "sonnet",
        serde_json::json!([{"id":"p-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2}]),
        parent_messages,
    );
    let fork = make(
        "fork",
        "opus",
        serde_json::json!([
            {"id":"f-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
            {"id":"f-a2","semantics":"delta","input_tokens":40,"output_tokens":6,"at":4}
        ]),
        fork_messages,
    );
    // Import the copy first too: the rule must come from the stored conversation, not file order.
    for session in [fork, parent] {
        assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
    }
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!((report.sessions_total, report.sessions_with_usage), (2, 2));
    assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 140);
    assert_eq!(report.rows.iter().map(|r| r.output_tokens.unwrap()).sum::<u64>(), 18);
    assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("opus")).and_then(|r| r.input_tokens), Some(40));
}


#[test]
fn copied_answer_ownership_is_the_same_before_report_filters() {
    for reverse in [false, true] {
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("claude-code")).unwrap();
        let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "filtered-copy");
        let (parent, fork) = strict_fork_sessions("1.4.0", "opus");
        let mut batches = [
            batch_for(&fork, &store, None, None, 1),
            batch_for(&parent, &store, None, None, 1),
        ];
        if reverse {
            batches.reverse();
        }
        let fork_id = batches.iter().find(|b| b.sessions[0].session.native_id.as_deref() == Some("fork")).unwrap().sessions[0].session.id.clone();
        for batch in batches {
            assert!(archive.import_batch(&batch).unwrap().applied);
        }
        archive.pin_session(&fork_id).unwrap();

        let both = archive.usage_report(&UsageFilter::default()).unwrap();
        assert_eq!(both.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 140, "reverse={reverse}");
        let pinned = archive
            .usage_report(&UsageFilter { pinned: Some(true), ..UsageFilter::default() })
            .unwrap();
        assert_eq!((pinned.sessions_total, pinned.sessions_with_usage), (1, 1), "reverse={reverse}");
        assert_eq!((pinned.rows[0].input_tokens, pinned.rows[0].output_tokens), (Some(40), Some(6)), "reverse={reverse}");
        let opus = archive
            .usage_report(&UsageFilter { model: Some("opus".into()), ..UsageFilter::default() })
            .unwrap();
        assert_eq!((opus.rows[0].input_tokens, opus.rows[0].output_tokens), (Some(40), Some(6)), "reverse={reverse}");
    }
}

#[test]
fn current_versions_still_compare_an_unmarked_copied_answer() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "unmarked-copy");
    let (parent, fork) = strict_fork_sessions("1.9.2", "opus");
    for session in [parent, fork] {
        assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
    }
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!((report.sessions_total, report.sessions_with_usage), (2, 2));
    assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 140);
    assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("opus")).and_then(|r| r.input_tokens), Some(40));
}

#[test]
fn a_continuing_parent_keeps_independent_usage_in_either_import_order() {
    for reverse in [false, true] {
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("claude-code")).unwrap();
        let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "continuing-parent");
        let parent_messages = serde_json::json!([
            {"id":"q1","role":"user","text":"question","at":1},
            {"id":"a1","role":"assistant","text":"answer","at":2},
            {"id":"qp","role":"user","text":"parent continues","at":4},
            {"id":"ap","role":"assistant","text":"parent answer","at":5}
        ]);
        let fork_messages = serde_json::json!([
            {"id":"q1","role":"user","text":"question","at":1},
            {"id":"a1","role":"assistant","text":"answer","at":2},
            {"id":"qf","role":"user","text":"fork continues","at":3},
            {"id":"af","role":"assistant","text":"fork answer","at":4}
        ]);
        let mut parent = stored_claude_session(
            "parent",
            "sonnet",
            "1.9.2",
            serde_json::json!([
                {"id":"p-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
                {"id":"p-ap","semantics":"delta","input_tokens":20,"output_tokens":2,"at":5}
            ]),
            parent_messages,
        );
        parent["started_at"] = serde_json::json!(1);
        let mut fork = stored_claude_session(
            "fork",
            "opus",
            "1.9.2",
            serde_json::json!([{"id":"f-af","semantics":"delta","input_tokens":40,"output_tokens":6,"at":4}]),
            fork_messages,
        );
        fork["started_at"] = serde_json::json!(2);
        let fork_id = normalized_session_id(&store.id, Some("fork"), "fork.jsonl");
        let mut sessions = [fork, parent];
        if reverse {
            sessions.reverse();
        }
        for session in sessions {
            assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
        }
        archive.pin_session(&fork_id).unwrap();
        let report = archive.usage_report(&UsageFilter::default()).unwrap();
        assert_eq!((report.sessions_total, report.sessions_with_usage), (2, 2), "reverse={reverse}");
        assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 160, "reverse={reverse}: {:?}", report.rows);
        assert_eq!(report.rows.iter().map(|r| r.output_tokens.unwrap()).sum::<u64>(), 20, "reverse={reverse}: {:?}", report.rows);
        assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("sonnet")).and_then(|r| r.input_tokens), Some(120), "reverse={reverse}");
        assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("opus")).and_then(|r| r.input_tokens), Some(40), "reverse={reverse}");
        let pinned = archive.usage_report(&UsageFilter { pinned: Some(true), ..UsageFilter::default() }).unwrap();
        assert_eq!((pinned.rows[0].input_tokens, pinned.rows[0].output_tokens), (Some(40), Some(6)), "reverse={reverse}");
        let opus = archive.usage_report(&UsageFilter { model: Some("opus".into()), ..UsageFilter::default() }).unwrap();
        assert_eq!((opus.rows[0].input_tokens, opus.rows[0].output_tokens), (Some(40), Some(6)), "reverse={reverse}");
    }
}

#[test]
fn an_old_fork_with_only_the_parents_model_is_unknown_model() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "inherited-model");
    let (parent, fork) = strict_fork_sessions("1.4.0", "sonnet");
    for session in [parent, fork] {
        assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
    }
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("sonnet")).and_then(|r| r.input_tokens), Some(100));
    assert_eq!(report.rows.iter().find(|r| r.model.is_none()).and_then(|r| r.input_tokens), Some(40));
}

#[test]
fn equal_claude_histories_count_their_shared_answer_once() {
    for reverse in [false, true] {
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("claude-code")).unwrap();
        let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "equal-histories");
        let messages = serde_json::json!([
            {"id":"q1","role":"user","text":"question","at":1},
            {"id":"a1","role":"assistant","text":"answer","at":2}
        ]);
        let counts = serde_json::json!([{"id":"u-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2}]);
        let mut one = stored_claude_session("one", "sonnet", "1.4.0", counts.clone(), messages.clone());
        let mut two = stored_claude_session("two", "sonnet", "1.4.0", counts, messages);
        one["started_at"] = serde_json::json!(1);
        two["started_at"] = serde_json::json!(2);
        let mut sessions = [one, two];
        if reverse {
            sessions.reverse();
        }
        for session in sessions {
            assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
        }
        let report = archive.usage_report(&UsageFilter::default()).unwrap();
        assert_eq!((report.sessions_total, report.sessions_with_usage), (2, 2), "reverse={reverse}");
        assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 100, "reverse={reverse}");
        assert_eq!(report.rows.iter().map(|r| r.output_tokens.unwrap()).sum::<u64>(), 12, "reverse={reverse}");
    }
}

#[test]
fn a_helper_copy_counts_in_the_parent_in_either_import_order() {
    for reverse in [false, true] {
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("claude-code")).unwrap();
        archive.register_adapter_usage_rule("claude-code", "1.9.2", true).unwrap();
        let shared = serde_json::json!([
            {"id":"q1","role":"user","text":"question","at":1},
            {"id":"a1","role":"assistant","text":"answer","at":2}
        ]);
        let mut parent_messages = shared.as_array().unwrap().clone();
        parent_messages.extend(serde_json::json!([
            {"id":"qp","role":"user","text":"parent question","at":3},
            {"id":"ap","role":"assistant","text":"parent answer","at":4}
        ]).as_array().unwrap().clone());
        let mut helper_messages = shared.as_array().unwrap().clone();
        helper_messages.extend(serde_json::json!([
            {"id":"qh","role":"user","text":"helper question","at":5},
            {"id":"ah","role":"assistant","text":"helper answer","at":6}
        ]).as_array().unwrap().clone());
        let mut parent = stored_claude_session(
            "parent",
            "sonnet",
            "1.9.2",
            serde_json::json!([
                {"id":"p-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
                {"id":"p-ap","semantics":"delta","input_tokens":20,"output_tokens":2,"at":4}
            ]),
            serde_json::json!(parent_messages),
        );
        parent["started_at"] = serde_json::json!(1);
        let mut helper = stored_claude_session(
            "helper",
            "sonnet",
            "1.9.2",
            serde_json::json!([
                {"id":"h-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
                {"id":"h-ah","semantics":"delta","input_tokens":10,"output_tokens":1,"at":6}
            ]),
            serde_json::json!(helper_messages),
        );
        helper["started_at"] = serde_json::json!(2);
        helper["parent_native"] = serde_json::json!("parent");
        let mut sessions = [helper, parent];
        if !reverse {
            sessions.reverse();
        }
        let case = serde_json::json!({"sessions": sessions, "removed": [], "pins": [], "filter": {}});
        import_case(&archive, &case);
        let report = archive.usage_report(&UsageFilter::default()).unwrap();
        assert_eq!((report.sessions_total, report.sessions_with_usage), (2, 2), "reverse={reverse}");
        assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 130, "reverse={reverse}: {:?}", report.rows);
        assert_eq!(report.rows.iter().map(|r| r.output_tokens.unwrap()).sum::<u64>(), 15, "reverse={reverse}: {:?}", report.rows);
    }
}

#[test]
fn an_old_disjoint_fork_counts_once_and_forgets_the_inherited_model() {
    for reverse in [false, true] {
        let archive = Archive::in_memory().unwrap();
        archive.register_agent(&agent("claude-code")).unwrap();
        let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "old-disjoint-fork");
        let parent_messages = serde_json::json!([
            {"id":"q1","role":"user","text":"question","at":1},
            {"id":"a1","role":"assistant","text":"answer","at":2},
            {"id":"qp","role":"user","text":"parent continues","at":4},
            {"id":"ap","role":"assistant","text":"parent answer","at":5}
        ]);
        let fork_messages = serde_json::json!([
            {"id":"q1","role":"user","text":"question","at":1},
            {"id":"a1","role":"assistant","text":"answer","at":2},
            {"id":"qf","role":"user","text":"fork continues","at":3},
            {"id":"af","role":"assistant","text":"fork answer","at":4}
        ]);
        let mut parent = stored_claude_session(
            "parent",
            "sonnet",
            "1.4.0",
            serde_json::json!([
                {"id":"p-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
                {"id":"p-ap","semantics":"delta","input_tokens":20,"output_tokens":2,"at":5}
            ]),
            parent_messages,
        );
        parent["started_at"] = serde_json::json!(1);
        let mut fork = stored_claude_session(
            "fork",
            "sonnet",
            "1.4.0",
            serde_json::json!([
                {"id":"f-a1","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
                {"id":"f-af","semantics":"delta","input_tokens":40,"output_tokens":6,"at":4}
            ]),
            fork_messages,
        );
        fork["started_at"] = serde_json::json!(2);
        let mut sessions = [fork, parent];
        if reverse {
            sessions.reverse();
        }
        for session in sessions {
            assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
        }
        let report = archive.usage_report(&UsageFilter::default()).unwrap();
        assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 160, "reverse={reverse}: {:?}", report.rows);
        assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("sonnet")).and_then(|r| r.input_tokens), Some(120), "reverse={reverse}");
        assert_eq!(report.rows.iter().find(|r| r.model.is_none()).and_then(|r| r.input_tokens), Some(40), "reverse={reverse}");
    }
}

#[test]
fn duplicate_counts_in_one_millisecond_are_not_all_taken_for_one_answer() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "same-millisecond");
    let (parent, mut fork) = strict_fork_sessions("1.9.2", "opus");
    fork["observations"] = serde_json::json!([
        {"id":"f-a1a","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
        {"id":"f-a1b","semantics":"delta","input_tokens":100,"output_tokens":12,"at":2},
        {"id":"f-a2","semantics":"delta","input_tokens":40,"output_tokens":6,"at":4}
    ]);
    for session in [parent, fork] {
        assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
    }
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 240);
    assert_eq!(report.rows.iter().find(|r| r.model.as_deref() == Some("opus")).and_then(|r| r.input_tokens), Some(140));
}

#[test]
fn a_fresh_fork_that_names_the_same_model_keeps_it() {
    let archive = Archive::in_memory().unwrap();
    archive.register_agent(&agent("claude-code")).unwrap();
    let store = StoreIdentity::new("usage-oracle", "fixture://usage-oracle", "fresh-same-model");
    let (parent, mut fork) = strict_fork_sessions("1.9.2", "sonnet");
    // The reader keeps a forkedFrom answer's text but not its count.
    fork["observations"].as_array_mut().unwrap().remove(0);
    for session in [parent, fork] {
        assert!(archive.import_batch(&batch_for(&session, &store, None, None, 1)).unwrap().applied);
    }
    let report = archive.usage_report(&UsageFilter::default()).unwrap();
    assert!(report.rows.iter().all(|r| r.model.is_some()), "{:?}", report.rows);
    assert_eq!(report.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 140);
}
