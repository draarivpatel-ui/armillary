use armillary_model::{ContentBlock, ImportBatch, ImportMode, NormalizedSession, ReadStatus};
use orrery_archive::{Archive, SearchFilter, SessionFilter};
use orrery_export_import::{import_export, stable_session_id_for, ExportService, ImportResult};
use serde_json::{json, Value};
use std::cell::Cell;
use std::fs;
use std::io::{BufWriter, Write};
use std::path::Path;
use std::process::Command;

fn chat(id: &str, question: &str) -> Value {
    json!({"uuid":id, "name":"Invented", "chat_messages":[
        {"uuid":"q","sender":"human","text":question, "created_at":"2026-01-01T00:00:00.125Z"}
    ]})
}

fn run(db: &Archive, file: &Path, data: Value) -> ImportResult {
    let bytes = serde_json::to_vec(&data).unwrap();
    fs::write(file, &bytes).unwrap();
    let result = import_export(db, file, &|| false, &|_| {}).unwrap();
    assert_eq!(fs::read(file).unwrap(), bytes);
    result
}

#[test]
fn scheduled_reports_remain_separate_when_the_next_run_starts_thinking() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let db = Archive::in_memory().unwrap();
    let mut task = json!({"id":"weather","current_node":"a","mapping":{
        "a":{"parent":null,"message":{"id":"m1","author":{"role":"assistant"},"metadata":{"automation_id":"weekly"},
            "content":{"content_type":"text","parts":["Monday rain"]}}}
    }});
    assert_eq!(run(&db, &file, json!([task])).added, 1);
    task["current_node"] = json!("b");
    task["mapping"]["t"] = json!({"parent":"a","message":{"author":{"role":"assistant"},
        "content":{"content_type":"thoughts","thoughts":[{"summary":"Check","content":"internal"}]}}});
    task["mapping"]["b"] = json!({"parent":"t","message":{"id":"m2","author":{"role":"assistant"},
        "metadata":{"automation_id":"weekly","is_thinking_preamble_message":true},
        "content":{"content_type":"text","parts":["Tuesday sun"]}}});
    let result = run(&db, &file, json!([task]));
    assert_eq!((result.grown, result.changed), (1, 0));
    let messages = db.session_messages(&stable_session_id_for(ExportService::ChatGpt, "weather")).unwrap();
    assert_eq!(messages.len(), 2);
    assert_eq!(messages[0].blocks, [ContentBlock::Text { text: "Monday rain".into() }]);
    assert_eq!(messages[1].blocks, [ContentBlock::Text { text: "Tuesday sun".into() }]);
}

fn older_import(file: &Path, clipped: bool) -> (Archive, String) {
    let seed = Archive::in_memory().unwrap();
    let first = chat("report", "Keep these words");
    let id = stable_session_id_for(ExportService::Claude, "report");
    run(&seed, file, json!([first]));
    let mut session = seed.get_session(&id).unwrap().unwrap();
    session.provenance.adapter_version = "1.0.0".into();
    let mut saved = seed.session_messages(&id).unwrap();
    // Simulate an older reader stopping early inside a text block.
    if clipped {
        saved[0].blocks = vec![ContentBlock::Text { text: "Keep".into() }];
    }
    let db = Archive::in_memory().unwrap();
    db.register_agent(&ExportService::Claude.agent()).unwrap();
    db.import_batch(&ImportBatch {
        source: session.provenance.clone(),
        sessions: vec![NormalizedSession { session, messages: saved }],
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        diagnostics: vec![],
        live_updates: vec![],
    })
    .unwrap();
    (db, id)
}

#[test]
fn only_identical_source_bytes_can_fill_out_an_older_readers_clipped_text() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let (db, id) = older_import(&file, true);
    let saved = db.session_messages(&id).unwrap();
    assert_eq!(run(&db, &file, json!([chat("report", "Keep a different ending")])).changed, 1);
    assert_eq!(db.session_messages(&id).unwrap(), saved);
    let original = json!([chat("report", "Keep these words")]);
    assert_eq!(run(&db, &file, original.clone()).grown, 1);
    assert_eq!(run(&db, &file, original).existing, 1);
    let restored = db.session_messages(&id).unwrap();
    assert_eq!(restored[0].blocks, [ContentBlock::Text { text: "Keep these words".into() }]);
    assert_eq!(db.search("these", &SearchFilter::default()).unwrap().len(), 1);
}

#[test]
fn older_import_can_gain_a_file_and_new_tail_only_with_an_intact_prefix() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let (db, id) = older_import(&file, false);
    let saved = db.session_messages(&id).unwrap();
    let mut fuller = chat("report", "Keep these words");
    fuller["chat_messages"][0]["files"] = json!([{"file_uuid":"photo","file_name":"sketch.png"}]);
    fuller["chat_messages"].as_array_mut().unwrap().push(json!({"uuid":"a","sender":"assistant","text":"New tail"}));
    for (field, value) in [("text", "Different and longer words"), ("uuid", "q2"), ("sender", "assistant")] {
        let mut edited = fuller.clone();
        edited["chat_messages"][0][field] = json!(value);
        assert_eq!(run(&db, &file, json!([edited])).changed, 1);
        assert_eq!(db.session_messages(&id).unwrap(), saved);
    }
    assert_eq!(run(&db, &file, json!([fuller])).grown, 1);
    let upgraded = db.session_messages(&id).unwrap();
    assert_eq!(upgraded.len(), 2);
    assert_eq!(upgraded[0].blocks[0], saved[0].blocks[0]);
    assert_eq!(upgraded[0].blocks.len(), 2);
    assert_eq!(run(&db, &file, json!([fuller])).existing, 1);
    fuller["chat_messages"][0]["files"].as_array_mut().unwrap().push(json!({"file_uuid":"another","file_name":"map.png"}));
    assert_eq!(run(&db, &file, json!([fuller])).changed, 1);
    assert_eq!(db.session_messages(&id).unwrap(), upgraded);
    assert!(db.remove_session(&id).unwrap());
    assert_eq!(run(&db, &file, json!([fuller])).removed, 1);
}

#[test]
fn reordered_exports_grow_only_matching_prefixes_and_never_restore_removed_chats() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let db = Archive::in_memory().unwrap();
    let a = chat("a", "first");
    let b = chat("b", "second");
    let id = stable_session_id_for(ExportService::Claude, "a");
    assert_eq!(run(&db, &file, json!([a, b])).added, 2);
    let before = db.session_messages(&id).unwrap();
    assert_eq!(before[0].at, Some(1767225600125));
    assert_eq!(run(&db, &file, json!([b, a])).existing, 2);
    let mut longer = a.clone();
    longer["chat_messages"]
        .as_array_mut()
        .unwrap()
        .push(json!({"uuid":"r","sender":"assistant","text":"new answer"}));
    longer["name"] = json!("New title");
    let result = run(&db, &file, json!([b, longer]));
    assert_eq!((result.grown, result.existing), (1, 1));
    assert_eq!(db.get_session(&id).unwrap().unwrap().title.as_deref(), Some("Invented"));
    let full = db.session_messages(&id).unwrap();
    assert_eq!(full.len(), 2);
    assert_eq!(full[0], before[0]);
    assert_eq!(run(&db, &file, json!([a])).existing, 1);
    let shorter_edit = run(&db, &file, json!([chat("a", "changed")]));
    assert_eq!((shorter_edit.changed, shorter_edit.existing), (1, 0));
    longer["chat_messages"][0]["text"] = json!("edited");
    assert_eq!(run(&db, &file, json!([longer])).changed, 1);
    longer["chat_messages"].as_array_mut().unwrap().push(json!({"uuid":"c","sender":"human","text":"tail"}));
    assert_eq!(run(&db, &file, json!([longer])).changed, 1);
    assert_eq!(db.session_messages(&id).unwrap(), full);
    assert!(db.remove_session(&id).unwrap());
    assert_eq!(run(&db, &file, json!([a])).removed, 1);
    assert!(db.get_session(&id).unwrap().is_none());
}

#[test]
fn service_namespaces_search_statistics_and_live_are_independent() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let db = Archive::in_memory().unwrap();
    let text = "   invented needle\n\t ```\n";
    let gpt = json!({"id":"same","create_time":null,"current_node":"m","mapping":{
        "m":{"parent":null,"message":{"id":"q","author":{"role":"user"},
            "create_time":1700000000.125,"content":{"content_type":"text","parts":[text]}}}
    }});
    let mut broken = gpt.clone();
    broken["current_node"] = Value::Null;
    let mut duplicate = chat("bad", "x");
    duplicate["chat_messages"].as_array_mut().unwrap().push(json!({"uuid":"q","sender":"human","text":"x"}));
    let summary = run(&db, &file, json!([broken, gpt, duplicate, chat("same", text), null]));
    assert_eq!((summary.added, summary.damaged), (2, 3));
    assert_eq!(db.stats().unwrap().agents, 0, "file sources are not agents");
    assert_eq!(db.stats().unwrap().sessions, 2);
    assert!(db.live_list().unwrap().is_empty());
    for (service, slug, name) in [
        (ExportService::Claude, "claude-export", "Claude export"),
        (ExportService::ChatGpt, "chatgpt-export", "ChatGPT export"),
    ] {
        let id = stable_session_id_for(service, "same");
        let filter = SessionFilter { agent: Some(slug.into()), ..Default::default() };
        assert_eq!(db.sessions_query(&filter).unwrap().total, 1);
        assert_eq!(db.usage_report(&filter).unwrap().sessions_total, 1);
        assert!(db.agents().unwrap().iter().any(|a| a.id == slug && a.name == name));
        let hits = db.search("needle", &SearchFilter { agent: Some(slug.into()), ..Default::default() }).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].session_id, id);
        let message = db.session_messages(&id).unwrap().remove(0);
        assert_eq!(message.blocks[0], ContentBlock::Text { text: text.into() });
        if service == ExportService::ChatGpt {
            assert_eq!(message.at, Some(1700000000125));
        }
    }
}

#[test]
fn paste_and_speech_are_searchable_but_named_file_contents_are_not() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let db = Archive::in_memory().unwrap();
    let data = json!([
        {"uuid":"p","chat_messages":[{"uuid":"q","sender":"human","attachments":[
            {"file_name":"","extracted_content":"  pastedneedle\n"},
            {"file_name":"notes.txt","extracted_content":"documentneedle"}]}]},
        {"id":"v","current_node":"q","mapping":{"q":{"parent":null,"message":{
            "author":{"role":"user"},"content":{"content_type":"multimodal_text",
                "parts":[{"content_type":"audio_transcription","direction":"in","text":"spokenneedle"}]}
        }}}},
        {"uuid":"empty","chat_messages":[]},
        {"uuid":"large","chat_messages":[{"sender":"human","text":"x".repeat(8 * 1024 * 1024)}]}
    ]);
    let first = run(&db, &file, data);
    assert_eq!((first.added, first.damaged, first.too_large), (2, 0, 1));
    let second = import_export(&db, &file, &|| false, &|_| {}).unwrap();
    assert_eq!((second.existing, second.changed, second.added), (2, 0, 0));
    for (query, hits) in [("pastedneedle", 1), ("spokenneedle", 1), ("documentneedle", 0)] {
        assert_eq!(db.search(query, &SearchFilter::default()).unwrap().len(), hits);
    }
}

#[test]
fn another_source_for_the_same_service_does_not_duplicate_the_chat() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let seed = Archive::in_memory().unwrap();
    let data = json!([chat("a", "kept once")]);
    run(&seed, &file, data.clone());
    let id = stable_session_id_for(ExportService::Claude, "a");
    let mut session = seed.get_session(&id).unwrap().unwrap();
    session.provenance.source_path = "earlier.json".into();
    let db = Archive::in_memory().unwrap();
    db.register_agent(&ExportService::Claude.agent()).unwrap();
    db.import_batch(&ImportBatch {
        source: session.provenance.clone(),
        sessions: vec![NormalizedSession { session, messages: seed.session_messages(&id).unwrap() }],
        mode: ImportMode::Snapshot,
        read_status: ReadStatus::Complete,
        diagnostics: vec![],
        live_updates: vec![],
    })
    .unwrap();
    assert_eq!(run(&db, &file, data).existing, 1);
    assert_eq!(db.stats().unwrap().messages, 1);
    assert_eq!(db.get_session(&id).unwrap().unwrap().provenance.source_path, "earlier.json");
}

#[test]
fn interrupted_import_reopens_and_finishes_without_duplicates() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let path = dir.path().join("archive.sqlite");
    let data: Vec<_> = (0..75).map(|i| chat(&i.to_string(), "invented")).collect();
    fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
    let db = Archive::open(&path).unwrap();
    let stop = Cell::new(false);
    let e = import_export(&db, &file, &|| stop.get(), &|n| stop.set(n == 50)).unwrap_err();
    assert_eq!(e.code, "cancelled");
    drop(db);
    let db = Archive::open(&path).unwrap();
    let result = import_export(&db, &file, &|| false, &|_| {}).unwrap();
    assert_eq!((result.added, result.existing), (25, 50));
    assert_eq!(db.stats().unwrap().messages, 75);
}

#[test]
fn abrupt_exit_keeps_only_finished_transactions() {
    if let Some(root) = std::env::var_os("ARMILLARY_TEST_EXIT_DIR") {
        let dir = Path::new(&root);
        let db = Archive::open(&dir.join("archive.sqlite")).unwrap();
        import_export(&db, &dir.join("export.json"), &|| false, &|count| {
            if count == 50 {
                std::process::exit(17);
            }
        })
        .unwrap();
        panic!("never reached interruption");
    }
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let data: Vec<_> = (0..60).map(|i| chat(&i.to_string(), "invented")).collect();
    fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "abrupt_exit_keeps_only_finished_transactions"])
        .env("ARMILLARY_TEST_EXIT_DIR", dir.path())
        .status()
        .unwrap();
    assert_eq!(status.code(), Some(17));
    let db = Archive::open(&dir.path().join("archive.sqlite")).unwrap();
    assert_eq!(db.stats().unwrap().sessions, 50);
    let result = import_export(&db, &file, &|| false, &|_| {}).unwrap();
    assert_eq!((result.added, result.existing), (10, 50));
}

#[test]
fn replacing_the_file_stops_without_reading_the_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let replacement = dir.path().join("other.json");
    let data: Vec<_> = (0..60).map(|i| chat(&i.to_string(), "invented")).collect();
    fs::write(&file, serde_json::to_vec(&data).unwrap()).unwrap();
    fs::write(&replacement, b"[]").unwrap();
    let db = Archive::in_memory().unwrap();
    let e = import_export(&db, &file, &|| false, &|n| {
        if n == 50 {
            fs::rename(&replacement, &file).unwrap();
        }
    })
    .unwrap_err();
    assert!(e.message.contains("changed"));
    assert_eq!(db.stats().unwrap().sessions, 50);
}

#[test]
#[ignore = "disk and peak RSS check for a dedicated runner"]
fn scale() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let mut out = BufWriter::new(fs::File::create(&file).unwrap());
    let text = "invented ".repeat(1112);
    write!(out, "[").unwrap();
    for i in 0..20_000 {
        if i > 0 {
            write!(out, ",").unwrap();
        }
        serde_json::to_writer(&mut out, &chat(&i.to_string(), &text)).unwrap();
    }
    write!(out, "]").unwrap();
    drop(out);
    let bytes = file.metadata().unwrap().len();
    assert!(bytes >= 200_000_000);
    let db = Archive::open(&dir.path().join("archive.sqlite")).unwrap();
    let result = import_export(&db, &file, &|| false, &|count| {
        #[cfg(target_os = "linux")]
        if count % 5000 == 0 {
            let status = fs::read_to_string("/proc/self/status").unwrap();
            println!("{count} {}", status.lines().find(|l| l.starts_with("VmHWM:")).unwrap());
        }
    })
    .unwrap();
    println!("{bytes} bytes, {} added", result.added);
    assert_eq!(result.added, 20_000);
    assert_eq!(db.stats().unwrap().sessions, 20_000);
}
