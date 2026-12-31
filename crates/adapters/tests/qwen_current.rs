//! Invented chats as packages/core/src/services/chatRecordingService.ts of QwenLM/qwen-code v0.32.0 (7d4842bec5)
//! writes them.
use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_adapters::model::{taken_back_id, ContentBlock, NormalizedSession};
use serde_json::{json, Value};

/// createBaseRecord: `after` is the record before this one in the conversation.
fn record(id: &str, after: Option<&str>, kind: &str) -> Value {
    json!({"uuid": id, "parentUuid": after, "sessionId": "s", "timestamp": "2026-12-01T12:00:00.000Z", "type": kind,
           "cwd": "/work", "version": "0.32.0", "gitBranch": "main"})
}
fn user(id: &str, after: Option<&str>, text: &str) -> Value {
    let mut r = record(id, after, "user");
    r["message"] = json!({"role": "user", "parts": [{"text": text}]});
    r
}
fn reply(id: &str, after: &str, text: &str) -> Value {
    let mut r = record(id, Some(after), "assistant");
    r["model"] = json!("qwen3-coder");
    r["message"] = json!({"role": "model", "parts": [{"text": text}]});
    r["usageMetadata"] = json!({"promptTokenCount": 10, "candidatesTokenCount": 1, "totalTokenCount": 11});
    r
}
fn system(id: &str, after: Option<&str>, subtype: &str) -> Value {
    let mut r = record(id, after, "system");
    r["subtype"] = json!(subtype);
    r["systemPayload"] = json!({});
    r
}
fn read(lines: &[Value]) -> Vec<NormalizedSession> {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("tmp/work/chats");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.jsonl"), lines.iter().map(|l| format!("{l}\n")).collect::<String>()).unwrap();
    AdapterEngine::process_fixture_dir(&get_builtin_adapter("qwen-code").unwrap(), home.path()).unwrap()
}
/// The words of the conversation, and of what was taken back in it.
fn words(lines: &[Value]) -> (Vec<String>, Vec<String>) {
    let sessions = read(lines);
    let of = |id: &str| -> Vec<String> {
        sessions.iter().filter(|s| s.session.native_id.as_deref() == Some(id)).flat_map(|s| &s.messages)
            .flat_map(|m| &m.blocks)
            .filter_map(|b| match b { ContentBlock::Text { text } => Some(text.clone()), _ => None })
            .collect()
    };
    (of("s"), of(&taken_back_id("s")))
}
fn told(now: &[&str], back: &[&str]) -> (Vec<String>, Vec<String>) {
    let own = |words: &[&str]| words.iter().map(|w| w.to_string()).collect();
    (own(now), own(back))
}

#[test]
fn a_rewind_takes_the_turns_out_of_the_conversation() {
    let sessions = read(&[
        user("u1", None, "Paint it"), reply("a1", "u1", "Which colour?"),
        user("u2", Some("a1"), "Blue"), reply("a2", "u2", "It is blue."),
        system("r", Some("a1"), "rewind"), system("m", Some("r"), "session_model"),
        user("u3", Some("m"), "Green"), reply("a3", "u3", "It is green."),
    ]);
    assert_eq!(sessions.len(), 2);
    let back = sessions.iter().find(|s| s.session.native_parent_id.is_some()).unwrap();
    let now = sessions.iter().find(|s| s.session.native_parent_id.is_none()).unwrap();
    assert_eq!(now.messages.iter().map(|m| m.seq).collect::<Vec<_>>(), [1, 2, 7, 8]);
    assert_eq!(back.messages.iter().map(|m| m.seq).collect::<Vec<_>>(), [3, 4]);
    assert_eq!(back.session.native_id, Some(taken_back_id("s")));
    assert_eq!(back.session.parent_id.as_ref(), Some(&now.session.id));
    assert_eq!(back.session.title.as_deref(), Some("Taken back: Blue"));
    assert_eq!((now.session.usage.input_tokens, back.session.usage.input_tokens), (Some(20), Some(10)));
}

#[test]
fn a_rewind_to_the_start_and_another_one_take_back_all_they_left() {
    let start = [user("u1", None, "One"), reply("a1", "u1", "First"), system("r1", None, "rewind")];
    assert_eq!(words(&start), told(&[], &["One", "First"]));
    let on = [user("u2", Some("r1"), "Two"), reply("a2", "u2", "Second"), system("r2", Some("r1"), "rewind"), user("u3", Some("r2"), "Three")];
    assert_eq!(words(&[&start[..], &on].concat()), told(&["Three"], &["One", "First", "Two", "Second"]));
}

#[test]
fn a_compressed_chat_and_records_beside_it_stay_whole() {
    // A summary is for the model only, and the title is written again beside the conversation.
    let lines = [
        user("u1", None, "One"), system("t", Some("u1"), "custom_title"), reply("a1", "u1", "First"),
        system("c", Some("a1"), "chat_compression"), user("u2", Some("c"), "Two"),
        system("x", Some("a1"), "session_artifact_event"),
    ];
    assert_eq!(words(&lines), told(&["One", "First", "Two"], &[]));
    assert_eq!(read(&lines).len(), 1);
}

#[test]
fn records_that_do_not_lead_to_the_start_take_nothing_back() {
    // An early version named no record before a record.
    let mut early = [user("u1", None, "One"), reply("a1", "u1", "First"), user("u2", None, "Two")];
    for r in &mut early {
        r.as_object_mut().unwrap().remove("parentUuid");
    }
    assert_eq!(words(&early), told(&["One", "First", "Two"], &[]));
    // A record is missing. What was left after it is still known.
    let gap = [user("u1", None, "One"), user("u2", Some("lost"), "Two"), reply("a2", "u2", "Second"), system("r", Some("u2"), "rewind")];
    assert_eq!(words(&gap), told(&["One", "Two"], &["Second"]));
    // They name each other.
    let round = [user("u1", Some("a1"), "One"), reply("a1", "u1", "First"), user("u0", None, "Zero"), system("e", Some("a1"), "rewind")];
    assert_eq!(words(&round), told(&["One", "First", "Zero"], &[]));
}

/// archiveSessions in packages/core/src/services/sessionService.ts of v0.34.0 moves the file of a chat.
#[test]
fn an_archived_chat_is_read() {
    let home = tempfile::tempdir().unwrap();
    for (dir, id) in [("projects/work/chats", "s"), ("projects/work/chats/archive", "t")] {
        let dir = home.path().join(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut line = user("u1", None, "Blue");
        line["sessionId"] = json!(id);
        std::fs::write(dir.join(format!("4d0e6b1c-1111-4222-8333-44445555666{id}.jsonl")), format!("{line}\n")).unwrap();
    }
    // The list of what was archived when, beside the chats (session-archive-metadata.ts), is not a chat.
    let list = json!({"v": 1, "op": "archive", "sessionId": "t", "archivedAt": "2026-12-02T12:00:00.000Z"});
    std::fs::write(home.path().join("projects/work/chats/archive/archive-meta.jsonl"), format!("{list}\n")).unwrap();
    let sessions = AdapterEngine::process_fixture_dir(&get_builtin_adapter("qwen-code").unwrap(), home.path()).unwrap();
    let mut ids: Vec<_> = sessions.iter().map(|s| s.session.native_id.as_deref().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, ["s", "t"]);
}

/// Qwen writes the shown title and the request log beside a chat. A request error belongs to the
/// prompt it could not answer, unless a retry of the same prompt later succeeded.
#[test]
fn qwen_title_and_failed_request_sidecars_are_read() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("projects/proj/chats");
    std::fs::create_dir_all(&dir).unwrap();
    let mut prompt = user("u1", None, "U-err1 will fail");
    prompt["promptId"] = json!("s########0");
    let mut retry = user("u2", Some("u1"), "U-retry1 busy");
    retry["promptId"] = json!("s########2");
    let answer = reply("a2", "u2", "R-145 answer");
    std::fs::write(
        dir.join("s.jsonl"),
        [&prompt, &retry, &answer].iter().map(|line| format!("{line}\n")).collect::<String>(),
    )
    .unwrap();
    std::fs::write(dir.join("s.title.json"), r#"{"displayName":"T-140 A real title"}"#).unwrap();
    let lifecycle = |execution: &str, prompt: &str, phase: &str, outcome: Option<&str>| {
        let mut event = json!({"event.name":"request_lifecycle","executionId":execution,"promptId":prompt,"phase":phase});
        if let Some(outcome) = outcome {
            event["outcome"] = json!(outcome);
        }
        json!({"type":"system","systemPayload":{"uiEvent":event}})
    };
    let error = |execution: &str, prompt: &str, message: &str| json!({"type":"system","systemPayload":{"uiEvent":{
        "event.name":"qwen-code.api_error","execution_id":execution,"prompt_id":prompt,"error_type":"ApiError","error_message":message}}});
    let telemetry = [
        lifecycle("e1", "s########0", "started", None),
        lifecycle("e1", "s########0", "ended", Some("error")),
        error("e1", "s########0", "X-132 scripted error"),
        lifecycle("e2", "s########2", "started", None),
        lifecycle("e2", "s########2", "ended", Some("error")),
        error("e2", "s########2", "busy once"),
        lifecycle("e3", "s########2", "started", None),
        lifecycle("e3", "s########2", "ended", Some("success")),
    ];
    std::fs::write(
        dir.join("s.telemetry.json"),
        telemetry.iter().map(|line| format!("{line}\n")).collect::<String>(),
    )
    .unwrap();

    let sessions = AdapterEngine::process_fixture_dir(&get_builtin_adapter("qwen-code").unwrap(), home.path()).unwrap();
    assert_eq!(sessions.len(), 1);
    let session = &sessions[0];
    assert_eq!(session.session.title.as_deref(), Some("T-140 A real title"));
    let errors: Vec<_> = session.messages.iter().flat_map(|m| &m.blocks).filter_map(|b| match b {
        ContentBlock::Error { message, code } => Some((message.as_str(), code.as_deref())),
        _ => None,
    }).collect();
    assert_eq!(errors, [("X-132 scripted error", Some("ApiError"))], "a retry that succeeded is not a failed turn");
    assert!(session.messages.iter().any(|m| m.role == "user" && m.blocks.iter().any(|b| matches!(b, ContentBlock::Error { .. }))));
}

/// A changed title or telemetry sidecar is part of the source checkpoint, so it is read again.
#[test]
fn qwen_sidecars_are_part_of_the_checkpoint() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("projects/proj/chats");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.jsonl"), format!("{}\n", user("u1", None, "hello"))).unwrap();
    let adapter = get_builtin_adapter("qwen-code").unwrap();
    let first = AdapterEngine::fixture_batches(&adapter, home.path()).unwrap().remove(0);
    std::fs::write(dir.join("s.title.json"), r#"{"displayName":"New title"}"#).unwrap();
    let second = AdapterEngine::fixture_batches(&adapter, home.path()).unwrap().remove(0);
    assert_ne!(first.sessions[0].session.provenance.checkpoint.digest, second.sessions[0].session.provenance.checkpoint.digest);
    assert_eq!(second.sessions[0].session.title.as_deref(), Some("New title"));
}


/// A half-written sidecar is left out with a diagnostic; the chat itself still comes in, and the
/// sidecar's bytes remain part of the checkpoint so fixing or changing it causes another read.
#[test]
fn damaged_qwen_sidecars_do_not_stop_the_chat() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("projects/proj/chats");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.jsonl"), format!("{}\n", user("u1", None, "hello"))).unwrap();
    std::fs::write(dir.join("s.title.json"), "{ not json").unwrap();
    std::fs::write(dir.join("s.telemetry.json"), "{\"type\":\"system\"\n").unwrap();
    let adapter = get_builtin_adapter("qwen-code").unwrap();
    let batch = AdapterEngine::fixture_batches(&adapter, home.path()).unwrap().remove(0);
    assert_eq!(batch.sessions.len(), 1);
    assert_eq!(batch.sessions[0].messages.len(), 1);
    let codes: Vec<_> = batch.diagnostics.iter().map(|d| d.code.as_str()).collect();
    assert_eq!(codes.iter().filter(|code| **code == "damaged_sidecar").count(), 2, "{:?}", batch.diagnostics);
    let first_digest = batch.sessions[0].session.provenance.checkpoint.digest.clone();

    std::fs::write(dir.join("s.telemetry.json"), "{\"type\":\"system\"}\n").unwrap();
    let second = AdapterEngine::fixture_batches(&adapter, home.path()).unwrap().remove(0);
    assert_ne!(first_digest, second.sessions[0].session.provenance.checkpoint.digest);
}


/// An unreadable sidecar is damage in the same way as half-written JSON: the chat still comes in,
/// one note says the sidecar was left out, and fixing it is picked up on the next read.
#[test]
fn an_unreadable_qwen_sidecar_does_not_stop_the_chat() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("projects/proj/chats");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("s.jsonl"), format!("{}\n", user("u1", None, "hello"))).unwrap();
    // A directory in the sidecar's place cannot be read as the sidecar file on any platform.
    std::fs::create_dir(dir.join("s.title.json")).unwrap();
    let adapter = get_builtin_adapter("qwen-code").unwrap();
    let batch = AdapterEngine::fixture_batches(&adapter, home.path()).unwrap().remove(0);
    assert_eq!(batch.sessions.len(), 1, "{:?}", batch.diagnostics);
    assert_eq!(batch.sessions[0].messages.len(), 1);
    assert_eq!(batch.diagnostics.iter().filter(|d| d.code == "damaged_sidecar").count(), 1, "{:?}", batch.diagnostics);

    std::fs::remove_dir(dir.join("s.title.json")).unwrap();
    std::fs::write(dir.join("s.title.json"), r#"{"displayName":"Fixed title"}"#).unwrap();
    let second = AdapterEngine::fixture_batches(&adapter, home.path()).unwrap().remove(0);
    assert_eq!(second.sessions[0].session.title.as_deref(), Some("Fixed title"));
}

/// A fork copies the parent's records and marks each copy with `forkedFrom.sessionId`.
/// That field, not timing or a title, names the parent for certain.
#[test]
fn qwen_forked_from_marks_the_parent() {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("projects/proj/chats");
    std::fs::create_dir_all(&dir).unwrap();
    let mut parent_prompt = user("u1", None, "before the fork");
    parent_prompt["sessionId"] = json!("parent");
    let mut child_prompt = parent_prompt.clone();
    child_prompt["sessionId"] = json!("child");
    child_prompt["forkedFrom"] = json!({"sessionId":"parent","messageUuid":"u1"});
    let mut child_new = user("u2", Some("u1"), "after the fork");
    child_new["sessionId"] = json!("child");
    std::fs::write(dir.join("parent.jsonl"), format!("{parent_prompt}\n")).unwrap();
    std::fs::write(dir.join("child.jsonl"), format!("{child_prompt}\n{child_new}\n")).unwrap();
    let sessions = AdapterEngine::process_fixture_dir(&get_builtin_adapter("qwen-code").unwrap(), home.path()).unwrap();
    let parent = sessions.iter().find(|s| s.session.native_id.as_deref() == Some("parent")).unwrap();
    let child = sessions.iter().find(|s| s.session.native_id.as_deref() == Some("child")).unwrap();
    assert_eq!(child.session.native_parent_id.as_deref(), Some("parent"));
    assert_eq!(child.session.parent_id.as_ref(), Some(&parent.session.id));
}
