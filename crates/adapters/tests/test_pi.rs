use orrery_adapters::adapter_spec::AdapterDef;
use orrery_adapters::boundary::{with_read_stop, ReadBoundary};
use orrery_adapters::engine::{AdapterEngine, SourceContext};
use orrery_adapters::model::{ReadStatus, StoreIdentity};
use orrery_adapters::modules::dispatch_module_batches;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use tempfile::tempdir;

fn pi_adapter() -> AdapterDef {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let toml =
        std::fs::read_to_string(repo_root.join("crates/adapters/src/builtins/pi.toml")).unwrap();
    AdapterDef::from_toml(&toml).unwrap()
}

#[test]
fn a_panic_reading_one_pi_parent_keeps_the_chats_before_and_after_it() {
    let dir = tempdir().unwrap();
    for name in ["a", "b", "c"] {
        let mut header = serde_json::json!({"type":"session","version":3,"id":name});
        if name == "b" {
            header["parentSession"] = "c.jsonl".into();
        }
        let row = serde_json::json!({
            "type":"message","id":"u1","parentId":null,
            "message":{"role":"user","content":name}
        });
        std::fs::write(dir.path().join(format!("{name}.jsonl")), format!("{header}\n{row}\n")).unwrap();
    }
    let adapter = pi_adapter();
    let context = SourceContext {
        store: StoreIdentity::new("pi-history", "fixture://pi-history", "synthetic"),
        approved_roots: vec![dir.path().to_path_buf()],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    let boundary = ReadBoundary::new(&context.approved_roots).unwrap();
    // Files are sorted. After opening a and b, the third read is b's parent
    // lookup inside parse_pi_file. Let c's own read succeed.
    let reads = Cell::new(0);
    let fault = Rc::new(move || {
        reads.set(reads.get() + 1);
        assert_ne!(reads.get(), 3, "synthetic failure reading a Pi parent");
        false
    });
    let batches = with_read_stop(fault, || {
        dispatch_module_batches("pi", &adapter, &adapter.history_sources[0], &context, &boundary, dir.path())
    }).unwrap();
    assert_eq!(batches.len(), 3);
    assert_eq!(batches[1].read_status, ReadStatus::Failed);
    assert_eq!(batches[1].source.source_path, "b.jsonl");
    assert_eq!(batches[1].diagnostics[0].code, "reader_panic");
    assert!(batches[1].sessions.is_empty());
    for (index, name) in [(0, "a"), (2, "c")] {
        assert_eq!(batches[index].read_status, ReadStatus::Complete);
        assert_eq!(batches[index].sessions[0].session.native_id.as_deref(), Some(name));
    }
}

#[test]
fn test_pi_fixture_tree_usage_and_completion() {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let adapter = pi_adapter();
    let sessions =
        AdapterEngine::process_fixture_dir(&adapter, &repo_root.join("fixtures/pi")).unwrap();
    assert_eq!(sessions.len(), 4);

    let main = sessions
        .iter()
        .find(|s| s.session.native_id.as_deref() == Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb"))
        .expect("main pi session");
    let branch = sessions
        .iter()
        .find(|s| {
            s.session.native_id.as_deref()
                == Some("bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb#branch-s2000001")
        })
        .expect("branch pi session");
    let legacy = sessions
        .iter()
        .find(|s| s.session.native_id.as_deref() == Some("cccccccccccccccccccccccccccccccc"))
        .expect("legacy pi session");
    let parent = sessions
        .iter()
        .find(|s| s.session.native_id.as_deref() == Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"))
        .expect("parent pi session");

    assert_eq!(
        branch.session.parent_id.as_deref(),
        Some(main.session.id.as_str())
    );
    assert_eq!(branch.session.native_parent_id, main.session.native_id);
    assert_eq!(
        main.session.parent_id.as_deref(),
        Some(parent.session.id.as_str())
    );
    assert_eq!(
        legacy.session.parent_id.as_deref(),
        Some(parent.session.id.as_str())
    );
    assert_eq!(
        main.messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![2, 3, 4, 7, 8, 9, 10, 11, 12]
    );
    assert!(legacy.messages.iter().all(|m| m.native_id.is_none()));

    for session in &sessions {
        assert_eq!(session.session.status, "unknown");
        assert_eq!(session.session.ended_at, None);
        assert_eq!(session.session.completion, None);
    }
    assert_eq!(main.session.usage.input_tokens, Some(320));
    assert_eq!(main.session.usage.output_tokens, Some(70));
    assert_eq!(branch.session.usage.input_tokens, Some(500));
    assert_eq!(branch.session.usage.output_tokens, Some(105));

    let serialized = serde_json::to_string(&sessions).unwrap();
    assert!(!serialized.contains("private reasoning"));
    assert!(!serialized.contains("aW1hZ2U"));
}

#[test]
fn test_pi_current_system_usage_and_context_edit_entries() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("current.jsonl");
    let rows = [
        serde_json::json!({"type":"session","version":3,"id":"current-session","timestamp":"2026-12-30T00:00:00.000Z","cwd":"/tmp/current"}),
        serde_json::json!({"type":"model_change","id":"m1000001","parentId":null,"timestamp":"2026-12-30T00:00:01.000Z","provider":"mock","modelId":"mock-large"}),
        serde_json::json!({"type":"message","id":"sys00001","parentId":"m1000001","timestamp":"2026-12-30T00:00:02.000Z","message":{"role":"system","content":"","sections":{"preamble":"Be careful."},"toolsAdded":[{"name":"read","description":"Read files","parameters":{"type":"object"}}],"timestamp":1798642802000i64}}),
        serde_json::json!({"type":"message","id":"u1000001","parentId":"sys00001","timestamp":"2026-12-30T00:00:03.000Z","message":{"role":"user","content":"hello","timestamp":1798642803000i64}}),
        serde_json::json!({"type":"usage","id":"use00001","parentId":"u1000001","timestamp":"2026-12-30T00:00:04.000Z","kind":"cache_warm","provider":"mock","model":"mock-large","usage":{"input":0,"output":0,"cacheRead":500,"cacheWrite":0,"totalTokens":500}}),
        serde_json::json!({"type":"message","id":"a1000001","parentId":"use00001","timestamp":"2026-12-30T00:00:05.000Z","message":{"role":"assistant","content":[{"type":"text","text":"answer"},{"type":"toolCall","id":"call-nested-1","name":"lookup","arguments":{"path":"src/lib.rs"}}],"api":"mock","provider":"mock","model":"mock-large","usage":{"input":10,"output":5,"cacheRead":0,"cacheWrite":0,"totalTokens":15},"stopReason":"toolUse","timestamp":1798642805000i64}}),
        serde_json::json!({"type":"message","id":"t1000001","parentId":"a1000001","timestamp":"2026-12-30T00:00:05.500Z","message":{"role":"toolResult","toolCallId":"call-nested-1","toolName":"lookup","content":[{"type":"text","text":"nested answer"}],"details":{"answerBytes":13},"nestedCalls":{"calls":[{"id":"inner-1","name":"read","arguments":{"path":"src/lib.rs"},"status":"ok"}],"complete":true},"durationMs":42,"usage":{"input":4,"output":1,"cacheRead":0,"cacheWrite":0,"totalTokens":5},"isError":false,"timestamp":1798642805500i64}}),
        serde_json::json!({"type":"compaction","id":"c1000001","parentId":"t1000001","timestamp":"2026-12-30T00:00:06.000Z","summary":"so far","firstKeptEntryId":"u1000001","tokensBefore":100,"systemMessage":{"role":"system","content":"Checkpoint prompt","toolsAdded":[],"timestamp":1798642806000i64},"usage":{"input":3,"output":2,"cacheRead":0,"cacheWrite":0,"totalTokens":5}}),
        serde_json::json!({"type":"context_edit","id":"x1000001","parentId":"c1000001","timestamp":"2026-12-30T00:00:07.000Z","targetId":"u1000001","replacement":null}),
    ];
    let text = rows
        .iter()
        .map(|row| serde_json::to_string(row).unwrap())
        .collect::<Vec<_>>()
        .join("\n")
        + "\n";
    std::fs::write(&file, text).unwrap();

    let adapter = pi_adapter();
    let source = adapter.history_sources[0].clone();
    let context = SourceContext {
        store: StoreIdentity::new("pi-history", "fixture://pi-history", "synthetic"),
        approved_roots: vec![dir.path().to_path_buf()],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    let boundary = ReadBoundary::new(&context.approved_roots).unwrap();
    let batches =
        dispatch_module_batches("pi", &adapter, &source, &context, &boundary, dir.path()).unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].read_status, ReadStatus::Complete);
    assert_eq!(batches[0].sessions.len(), 1);
    let session = &batches[0].sessions[0];
    assert_eq!(
        session.messages.iter().map(|m| m.seq).collect::<Vec<_>>(),
        vec![3, 4, 6, 7, 8]
    );
    assert_eq!(session.messages[0].role, "system");
    let system_text = serde_json::to_string(&session.messages[0].blocks).unwrap();
    assert!(system_text.contains("Be careful."));
    assert!(system_text.contains("toolsAdded"));
    let compaction_text = serde_json::to_string(&session.messages[4].blocks).unwrap();
    assert!(compaction_text.contains("Checkpoint prompt"));
    let tool_text = serde_json::to_string(&session.messages[3].blocks).unwrap();
    assert!(tool_text.contains("answerBytes"));
    assert!(tool_text.contains("inner-1"));
    assert!(tool_text.contains("durationMs"));
    assert_eq!(session.session.usage.input_tokens, Some(17));
    assert_eq!(session.session.usage.output_tokens, Some(8));
    assert_eq!(session.session.usage.observations.len(), 4);
    assert_eq!(session.session.model.as_deref(), Some("mock-large"));
    assert_eq!(session.session.completion, None);
}

#[test]
fn test_pi_orphan_entry_is_a_root_like_pis_own_tree() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("orphan.jsonl");
    std::fs::write(
        &file,
        r#"{"type":"session","version":3,"id":"s","timestamp":"2026-12-30T00:00:00.000Z","cwd":"/tmp"}
{"type":"message","id":"m1000001","parentId":"gone0001","timestamp":"2026-12-30T00:00:01.000Z","message":{"role":"user","content":"orphaned but shown","timestamp":1798642801000}}
"#,
    )
    .unwrap();
    let adapter = pi_adapter();
    let source = adapter.history_sources[0].clone();
    let context = SourceContext {
        store: StoreIdentity::new("pi-history", "fixture://pi-history", "synthetic"),
        approved_roots: vec![dir.path().to_path_buf()],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    let boundary = ReadBoundary::new(&context.approved_roots).unwrap();
    let batches =
        dispatch_module_batches("pi", &adapter, &source, &context, &boundary, dir.path()).unwrap();
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].read_status, ReadStatus::Complete);
    let sessions = batches
        .into_iter()
        .flat_map(|batch| batch.sessions)
        .collect::<Vec<_>>();
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].messages.len(), 1);
    assert!(serde_json::to_string(&sessions[0].messages[0].blocks)
        .unwrap()
        .contains("orphaned but shown"));
}

fn dispatch_pi_dir(dir: &std::path::Path) -> Vec<orrery_adapters::model::ImportBatch> {
    let adapter = pi_adapter();
    let source = adapter.history_sources[0].clone();
    let context = SourceContext {
        store: StoreIdentity::new("pi-history", "fixture://pi-history", "synthetic"),
        approved_roots: vec![dir.to_path_buf()],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    let boundary = ReadBoundary::new(&context.approved_roots).unwrap();
    dispatch_module_batches("pi", &adapter, &source, &context, &boundary, dir).unwrap()
}

#[test]
fn pi_tool_images_are_removed_without_a_limit_on_ordinary_details() {
    let dir = tempdir().unwrap();
    let text = "ordinary text ".repeat(40_000);
    let image = serde_json::json!({"type":"image","mimeType":"image/png","data":"PICTURE_BYTES"});
    let row = serde_json::json!({
        "type":"message","id":"t1","parentId":null,
        "message":{"role":"toolResult","toolCallId":"preview","toolName":"preview","isError":false,
            "content":[image], "details":{"preview":[image],"data":text,
                "size":{"mimeType":"image/png","data":{"width":10,"note":"words"}},
                "rows":{"type":"image","data":["kept",image]}},
            "nestedCalls":{"calls":[{"result":{"content":[image]}}]}, "durationMs":42}
    });
    let header = r#"{"type":"session","version":3,"id":"tool"}"#;
    std::fs::write(dir.path().join("tool.jsonl"), format!("{header}\n{row}\n")).unwrap();
    let batches = dispatch_pi_dir(dir.path());
    let blocks = &batches[0].sessions[0].messages[0].blocks;
    let orrery_adapters::model::ContentBlock::ToolResult { output, .. } = &blocks[0] else {
        panic!("missing result");
    };
    assert!(!output.to_string().contains("PICTURE_BYTES"));
    assert_eq!(output["details"]["data"], text);
    assert_eq!(output["details"]["size"]["data"], serde_json::json!({"width":10,"note":"words"}));
    assert_eq!(output["details"]["rows"]["data"][0], "kept");
    assert_eq!(output["details"]["rows"]["data"][1]["type"], "image");
    assert_eq!(output["nestedCalls"]["calls"][0]["result"]["content"][0]["mimeType"], "image/png");
    assert_eq!(output["durationMs"], 42);
}

#[test]
fn pi_branch_skips_unstored_settings_on_the_way_to_its_parent() {
    let dir = tempdir().unwrap();
    std::fs::write(dir.path().join("tree.jsonl"), r#"{"type":"session","id":"tree","version":3}
{"type":"message","id":"root","parentId":null,"message":{"role":"user","content":"first"}}
{"type":"message","id":"main","parentId":"root","message":{"role":"user","content":"main"}}
{"type":"message","id":"side","parentId":"root","message":{"role":"user","content":"side"}}
{"type":"message","id":"end","parentId":"side","message":{"role":"user","content":"end"}}
{"type":"model_change","id":"model","parentId":"side","provider":"mock","modelId":"new"}
{"type":"label","id":"label","parentId":"model","targetId":"side","label":"mark"}
{"type":"message","id":"child","parentId":"model","message":{"role":"user","content":"later"}}
"#).unwrap();
    let batches = dispatch_pi_dir(dir.path());
    let sessions = &batches[0].sessions;
    assert_eq!(sessions.len(), 3);
    let child = &sessions[2].session;
    assert_eq!(child.native_id.as_deref(), Some("tree#branch-side+model+child"));
    assert_eq!(child.native_parent_id.as_deref(), Some("tree#branch-side"));
    assert_eq!(child.parent_id.as_ref(), Some(&sessions[1].session.id));
}

#[test]
fn test_pi_metadata_only_branch_is_not_a_chat() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("metadata-branch.jsonl");
    std::fs::write(
        &file,
        r#"{"type":"session","version":3,"id":"metadata-session","timestamp":"2026-12-30T00:00:00.000Z","cwd":"/tmp"}
{"type":"message","id":"u1000001","parentId":null,"timestamp":"2026-12-30T00:00:01.000Z","message":{"role":"user","content":"start","timestamp":1798642801000}}
{"type":"message","id":"u2000001","parentId":"u1000001","timestamp":"2026-12-30T00:00:02.000Z","message":{"role":"user","content":"main continuation","timestamp":1798642802000}}
{"type":"model_change","id":"m1000001","parentId":"u1000001","timestamp":"2026-12-30T00:00:03.000Z","provider":"mock","modelId":"other"}
{"type":"context_edit","id":"c1000001","parentId":"m1000001","timestamp":"2026-12-30T00:00:03.500Z","edits":[]}
{"type":"label","id":"l1000001","parentId":"c1000001","timestamp":"2026-12-30T00:00:04.000Z","label":"branch label"}
"#,
    )
    .unwrap();
    let batches = dispatch_pi_dir(dir.path());
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].read_status, ReadStatus::Complete);
    assert_eq!(
        batches[0].sessions.len(),
        1,
        "a branch whose own entries have no chat content must not duplicate the prefix"
    );
    assert_eq!(batches[0].sessions[0].session.native_id.as_deref(), Some("metadata-session"));
}

#[test]
fn test_pi_metadata_branch_with_later_words_is_a_chat() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("metadata-then-message.jsonl");
    std::fs::write(
        &file,
        r#"{"type":"session","version":3,"id":"metadata-growth","timestamp":"2026-12-30T00:00:00.000Z","cwd":"/tmp"}
{"type":"message","id":"u1000001","parentId":null,"timestamp":"2026-12-30T00:00:01.000Z","message":{"role":"user","content":"start","timestamp":1798642801000}}
{"type":"message","id":"u2000001","parentId":"u1000001","timestamp":"2026-12-30T00:00:02.000Z","message":{"role":"user","content":"main continuation","timestamp":1798642802000}}
{"type":"model_change","id":"m1000001","parentId":"u1000001","timestamp":"2026-12-30T00:00:03.000Z","provider":"mock","modelId":"other"}
{"type":"message","id":"u3000001","parentId":"m1000001","timestamp":"2026-12-30T00:00:04.000Z","message":{"role":"user","content":"real branch words","timestamp":1798642804000}}
"#,
    )
    .unwrap();
    let batches = dispatch_pi_dir(dir.path());
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].read_status, ReadStatus::Complete);
    assert_eq!(batches[0].sessions.len(), 2, "real words after the metadata fork are a branch chat");
    assert!(batches[0]
        .sessions
        .iter()
        .any(|s| s.session.native_id.as_deref() == Some("metadata-growth#branch-m1000001")));
}

#[test]
fn test_pi_malformed_files_fail_loudly() {
    let cases = [
        ("not-a-session", "{\"type\":\"message\"}\n"),
        (
            "unsupported-version",
            "{\"type\":\"session\",\"version\":4,\"id\":\"s\",\"timestamp\":\"2026-12-30T00:00:00.000Z\",\"cwd\":\"/tmp\"}\n",
        ),
        (
            "missing-tree-id",
            "{\"type\":\"session\",\"version\":3,\"id\":\"s\",\"timestamp\":\"2026-12-30T00:00:00.000Z\",\"cwd\":\"/tmp\"}\n{\"type\":\"message\",\"parentId\":null,\"timestamp\":\"2026-12-30T00:00:01.000Z\",\"message\":{\"role\":\"user\",\"content\":\"hi\",\"timestamp\":1798642801000}}\n",
        ),
        (
            "disconnected-cycle",
            "{\"type\":\"session\",\"version\":3,\"id\":\"s\",\"timestamp\":\"2026-12-30T00:00:00.000Z\",\"cwd\":\"/tmp\"}\n{\"type\":\"custom\",\"id\":\"a1000001\",\"parentId\":\"b1000001\",\"timestamp\":\"2026-12-30T00:00:01.000Z\",\"customType\":\"x\"}\n{\"type\":\"custom\",\"id\":\"b1000001\",\"parentId\":\"a1000001\",\"timestamp\":\"2026-12-30T00:00:02.000Z\",\"customType\":\"x\"}\n",
        ),
    ];
    for (name, content) in cases {
        let dir = tempdir().unwrap();
        let file = dir.path().join("bad.jsonl");
        std::fs::write(&file, content).unwrap();
        let adapter = pi_adapter();
        let source = adapter.history_sources[0].clone();
        let context = SourceContext {
            store: StoreIdentity::new("pi-history", "fixture://pi-history", "synthetic"),
            approved_roots: vec![dir.path().to_path_buf()],
            installation_id: None,
            generation: 1,
            revision: 1,
        };
        let boundary = ReadBoundary::new(&context.approved_roots).unwrap();
        let batches =
            dispatch_module_batches("pi", &adapter, &source, &context, &boundary, dir.path())
                .unwrap_or_else(|e| panic!("{name}: dispatch failed: {e}"));
        assert_eq!(batches.len(), 1, "{name}");
        assert_eq!(batches[0].read_status, ReadStatus::Failed, "{name}");
        assert!(batches[0].sessions.is_empty(), "{name}");
        assert!(!batches[0].diagnostics.is_empty(), "{name}");
    }
}

#[test]
fn pi_late_parent_changes_the_forks_checkpoint_once() {
    let dir = tempdir().unwrap();
    let child = r#"{"type":"session","version":3,"id":"fork","parentSession":"renamed.jsonl"}
{"type":"message","id":"u1","parentId":null,"message":{"role":"user","content":"child"}}
"#;
    std::fs::write(dir.path().join("child.jsonl"), child).unwrap();
    let read = || dispatch_pi_dir(dir.path()).remove(0);
    let before = read();
    assert!(before.sessions[0].session.parent_id.is_none());
    let parent = r#"{"type":"session","version":3,"id":"origin"}
{"type":"message","id":"p1","parentId":null,"message":{"role":"user","content":"parent"}}
"#;
    let path = dir.path().join("renamed.jsonl");
    std::fs::write(&path, parent).unwrap();
    let after = read();
    assert_eq!(after.sessions[0].session.native_parent_id.as_deref(), Some("origin"));
    assert_ne!(before.source.checkpoint.digest, after.source.checkpoint.digest);
    assert_eq!(after.source, after.sessions[0].session.provenance);
    std::fs::write(path, parent.replace("parent\"", "edited\"")).unwrap();
    assert_eq!(read().source, after.source);
}

#[test]
fn test_pi_fork_parent_comes_from_a_renamed_parent_files_own_header() {
    let dir = tempdir().unwrap();
    let parent_path = dir.path().join("notes.jsonl");
    let child_path = dir.path().join("2026-12-30T01-00-00-000Z_child-session.jsonl");
    let parent_rows = [
        serde_json::json!({"type":"session","version":3,"id":"real-parent-id","timestamp":"2026-12-30T00:00:00.000Z","cwd":"/tmp"}),
        serde_json::json!({"type":"message","id":"p1000001","parentId":null,"timestamp":"2026-12-30T00:00:01.000Z","message":{"role":"user","content":"parent","timestamp":1798642801000i64}}),
    ];
    let child_rows = [
        serde_json::json!({"type":"session","version":3,"id":"child-session","parentSession":parent_path.to_string_lossy(),"timestamp":"2026-12-30T01:00:00.000Z","cwd":"/tmp"}),
        serde_json::json!({"type":"message","id":"c1000001","parentId":null,"timestamp":"2026-12-30T01:00:01.000Z","message":{"role":"user","content":"child","timestamp":1798646401000i64}}),
    ];
    for (path, rows) in [(&parent_path, &parent_rows), (&child_path, &child_rows)] {
        let text = rows
            .iter()
            .map(|row| serde_json::to_string(row).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(path, text).unwrap();
    }

    let batches = dispatch_pi_dir(dir.path());
    assert_eq!(batches.len(), 2);
    assert!(batches.iter().all(|b| b.read_status == ReadStatus::Complete));
    let sessions: Vec<_> = batches.iter().flat_map(|b| b.sessions.iter()).collect();
    let parent = sessions
        .iter()
        .find(|s| s.session.native_id.as_deref() == Some("real-parent-id"))
        .expect("parent session");
    let child = sessions
        .iter()
        .find(|s| s.session.native_id.as_deref() == Some("child-session"))
        .expect("child session");
    assert_eq!(child.session.native_parent_id.as_deref(), Some("real-parent-id"));
    assert_eq!(child.session.parent_id.as_deref(), Some(parent.session.id.as_str()));
}

#[test]
fn test_pi_fork_parent_name_fallback_requires_the_real_file_name_shape() {
    let dir = tempdir().unwrap();
    let cases = [
        (
            "valid-fallback-child",
            "2026-12-29T10-00-00-000Z_fallback-parent.jsonl",
            Some("fallback-parent"),
        ),
        ("unshaped-child", "notes-missing.jsonl", None),
    ];
    for (id, parent_name, _) in cases {
        let parent_path = dir.path().join(parent_name);
        let rows = [
            serde_json::json!({"type":"session","version":3,"id":id,"parentSession":parent_path.to_string_lossy(),"timestamp":"2026-12-30T01:00:00.000Z","cwd":"/tmp"}),
            serde_json::json!({"type":"message","id":"m1000001","parentId":null,"timestamp":"2026-12-30T01:00:01.000Z","message":{"role":"user","content":"child","timestamp":1798646401000i64}}),
        ];
        let text = rows
            .iter()
            .map(|row| serde_json::to_string(row).unwrap())
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(dir.path().join(format!("2026-12-30T01-00-00-000Z_{id}.jsonl")), text).unwrap();
    }

    let batches = dispatch_pi_dir(dir.path());
    let sessions: Vec<_> = batches.iter().flat_map(|b| b.sessions.iter()).collect();
    for (id, _, expected) in cases {
        let child = sessions
            .iter()
            .find(|s| s.session.native_id.as_deref() == Some(id))
            .expect("child session");
        assert_eq!(child.session.native_parent_id.as_deref(), expected, "{id}");
        assert_eq!(child.session.parent_id.is_some(), expected.is_some(), "{id}");
    }
}
