//! What Claude Code 2.1.358 writes into a transcript, with invented words.

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_adapters::model::{ContentBlock, NormalizedSession};
use serde_json::{json, Value};
use tempfile::tempdir;

const CHAT: &str = "11111111-1111-4111-8111-111111111111";

fn sessions(files: &[(&str, &[Value])]) -> Vec<NormalizedSession> {
    let dir = tempdir().unwrap();
    for (name, records) in files {
        let path = dir.path().join("projects/app").join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let lines: Vec<String> = records.iter().map(Value::to_string).collect();
        std::fs::write(path, lines.join("\n") + "\n").unwrap();
    }
    AdapterEngine::process_fixture_dir(&get_builtin_adapter("claude-code").unwrap(), dir.path()).unwrap()
}

fn words(session: &NormalizedSession) -> Vec<(String, String)> {
    let mut all = Vec::new();
    for m in &session.messages {
        for b in &m.blocks {
            let text = match b {
                ContentBlock::Text { text } => text.clone(),
                ContentBlock::ToolCall { name, .. } => format!("(call) {name}"),
                ContentBlock::ToolResult { output, .. } => format!("(result) {}", output.as_str().unwrap_or_default()),
                other => format!("{other:?}"),
            };
            all.push((m.role.clone(), text));
        }
    }
    all
}

fn message(kind: &str, id: &str, at: &str, content: Value) -> Value {
    json!({"type": kind, "uuid": id, "sessionId": CHAT, "timestamp": at, "cwd": "/work/app",
        "message": {"role": kind, "content": content}})
}

/// A request is saved beside the messages it was made of, with the instructions around them.
fn request(hash: &str, role: &str, content: Value) -> Value {
    json!({"type": "api-request-blob", "sessionId": CHAT, "hash": hash, "message": {"role": role, "content": content}})
}

#[test]
fn a_saved_request_is_not_a_message() {
    let text = |t: &str| json!([{"type": "text", "text": t}]);
    let read = sessions(&[("chat.jsonl", &[
        message("user", "u1", "2026-12-31T10:00:00.000Z", json!("Where is the moon?")),
        request("h1", "user", json!([
            {"type": "text", "text": "<system-reminder>\nHidden instructions\n</system-reminder>"},
            {"type": "text", "text": "Where is the moon?"}
        ])),
        request("h2", "system", text("Hidden instructions")),
        message("assistant", "a1", "2026-12-31T10:00:01.000Z", json!([{"type": "thinking", "thinking": "Look up."}])),
        message("assistant", "a2", "2026-12-31T10:00:02.000Z", json!([
            {"type": "text", "text": "Let me look."},
            {"type": "tool_use", "id": "t1", "name": "Bash", "input": {"command": "ls"}}
        ])),
        message("user", "u2", "2026-12-31T10:00:03.000Z", json!([
            {"type": "tool_result", "tool_use_id": "t1", "content": "moon.txt"}
        ])),
        request("h3", "assistant", text("Let me look.")),
        message("assistant", "a3", "2026-12-31T10:00:04.000Z", text("Up there.")),
    ])]);
    assert_eq!(read.len(), 1);
    let expected = [
        ("user", "Where is the moon?"),
        ("assistant", "Let me look."),
        ("assistant", "(call) Bash"),
        ("user", "(result) moon.txt"),
        ("assistant", "Up there."),
    ];
    assert_eq!(words(&read[0]), expected.map(|(r, t)| (r.to_string(), t.to_string())));
    assert_eq!(read[0].session.turns, 1);
}

#[test]
fn the_chat_of_a_subagent_is_read_from_the_folder_of_its_session() {
    let mut asked = message("user", "s1", "2026-12-31T10:00:02.000Z", json!("Count the stars."));
    asked["isSidechain"] = json!(true);
    asked["agentId"] = json!("a6fc1dc769db59fd3");
    let mut answer = message("assistant", "s2", "2026-12-31T10:00:03.000Z", json!([{"type": "text", "text": "Seven."}]));
    answer["isSidechain"] = json!(true);
    answer["agentId"] = json!("a6fc1dc769db59fd3");
    let read = sessions(&[
        ("chat.jsonl", &[message("user", "u1", "2026-12-31T10:00:00.000Z", json!("How many stars?"))]),
        ("chat/subagents/agent-a6fc1dc769db59fd3.jsonl", &[asked, answer]),
        // Records of requests that lie beside it are no chat.
        ("chat/subagents/model-calls/calls.jsonl", &[message("user", "x1", "2026-12-31T10:00:02.000Z", json!("Count the stars."))]),
    ]);
    assert_eq!(read.len(), 2, "{read:?}");
    let main = read.iter().find(|s| s.session.native_id.as_deref() == Some(CHAT)).unwrap();
    let child = read.iter().find(|s| s.session.native_id.as_deref() == Some("a6fc1dc769db59fd3")).unwrap();
    assert_eq!(child.session.parent_id.as_ref(), Some(&main.session.id));
    assert_eq!(main.messages.len(), 1);
    assert_eq!(words(child), [("user", "Count the stars."), ("assistant", "Seven.")].map(|(r, t)| (r.to_string(), t.to_string())));
}

/// Compact summaries, local-command caveats and command output are written by Claude Code itself.
/// A slash command stays a user action, but its XML wrappers come off; neither may become the chat title.
#[test]
fn claude_machine_rows_and_commands_are_separated() {
    let text = |t: &str| json!([{"type": "text", "text": t}]);
    let mut compact = message("user", "u1", "2026-12-31T10:00:00.000Z", text("<system-reminder>\nsummary for the model\n</system-reminder>"));
    compact["isCompactSummary"] = json!(true);
    let mut caveat = message("user", "u2", "2026-12-31T10:00:01.000Z", text("<local-command-caveat>The command below was run directly in Claude Code</local-command-caveat>"));
    caveat["isMeta"] = json!(true);
    let command = message("user", "u3", "2026-12-31T10:00:02.000Z", json!(
        "<command-name>/compact</command-name><command-message>compact</command-message><command-args>focus</command-args>"));
    let stdout = message("user", "u4", "2026-12-31T10:00:03.000Z", json!("<local-command-stdout>Compacted.</local-command-stdout>"));
    let real = message("user", "u5", "2026-12-31T10:00:04.000Z", json!("U-short1 typed"));
    let answer = message("assistant", "a1", "2026-12-31T10:00:05.000Z", text("R-101 answer"));
    let read = sessions(&[("chat.jsonl", &[compact, caveat, command, stdout, real, answer])]);
    assert_eq!(read.len(), 1);
    assert_eq!(words(&read[0]), [
        ("system", "<system-reminder>\nsummary for the model\n</system-reminder>"),
        ("system", "<local-command-caveat>The command below was run directly in Claude Code</local-command-caveat>"),
        ("user", "<command-name>/compact</command-name><command-message>compact</command-message><command-args>focus</command-args>"),
        ("system", "<local-command-stdout>Compacted.</local-command-stdout>"),
        ("user", "U-short1 typed"),
        ("assistant", "R-101 answer"),
    ].map(|(r, t)| (r.to_string(), t.to_string())));
    assert_eq!(read[0].session.title, None);
    assert_eq!(read[0].session.turns, 2);
}


/// Tags inside typed or pasted words are only characters. They are not cut out, the row is not
/// relabelled, and one machine-shaped part never decides for typed text or an image beside it.
#[test]
fn claude_typed_wrapper_text_is_preserved_as_the_persons_words() {
    let text = |t: &str| json!([{"type": "text", "text": t}]);
    let middle = "Please explain <system-reminder>x</system-reminder> carefully";
    let start = "<system-reminder>x</system-reminder> is what I pasted";
    let log = "log: <local-command-stdout>failed</local-command-stdout> and <command-name>/compact</command-name> in one paste";
    let command = "<command-name>/compact</command-name><command-message>compact</command-message><command-args>focus on tests</command-args>";
    let exact_reminder = "<system-reminder>x</system-reminder>";
    let exact_caveat = "<local-command-caveat>careful</local-command-caveat>";
    let rows = [
        message("user", "u1", "2026-12-31T10:00:00.000Z", json!(middle)),
        message("user", "u2", "2026-12-31T10:00:01.000Z", json!(start)),
        message("user", "u_exact_reminder", "2026-12-31T10:00:01.500Z", json!(exact_reminder)),
        message("user", "u_exact_caveat", "2026-12-31T10:00:01.600Z", json!(exact_caveat)),
        message("user", "u3", "2026-12-31T10:00:02.000Z", json!(log)),
        message("user", "u4", "2026-12-31T10:00:03.000Z", json!(command)),
        message("user", "u5", "2026-12-31T10:00:04.000Z", json!([
            {"type": "text", "text": "<system-reminder>context</system-reminder>"},
            {"type": "text", "text": "but these typed words stay mine"},
            {"type": "image", "source": {"type": "base64", "media_type": "image/png", "data": "aa"}}
        ])),
        message("assistant", "a1", "2026-12-31T10:00:05.000Z", text("R-101 answer")),
    ];
    let read = sessions(&[("chat.jsonl", &rows)]);
    let got = words(&read[0]);
    for expected in [middle, start, exact_reminder, exact_caveat, log, command, "but these typed words stay mine"] {
        assert!(got.iter().any(|(role, text)| role == "user" && text == expected), "missing user text {expected:?}: {got:?}");
    }
    assert!(got.iter().all(|(role, text)| role != "system" || !text.contains("typed words")), "{got:?}");
    // A pasted tag never disappears, even when it starts the message or stands in a pasted log.
    for pasted in ["<system-reminder>x</system-reminder>", "<local-command-stdout>failed</local-command-stdout>", "<command-name>/compact</command-name>"] {
        assert!(got.iter().any(|(_, text)| text.contains(pasted)), "pasted text was cut: {pasted}: {got:?}");
    }
}

/// Claude Code writes its generated title as `ai-title`; an explicit `/rename` is a
/// `custom-title` and always wins. Neither title row is a message.
#[test]
fn claude_titles_come_from_title_records_and_a_rename_wins() {
    let prompt = message("user", "u1", "2026-12-31T10:00:00.000Z", json!("U-short1 typed"));
    let answer = message("assistant", "a1", "2026-12-31T10:00:01.000Z", json!([{"type":"text","text":"R-101 answer"}]));
    let ai = json!({"type":"ai-title","aiTitle":"T-101 generated"});
    let custom = json!({"type":"custom-title","customTitle":"T-102 renamed"});
    let read = sessions(&[("chat.jsonl", &[ai.clone(), prompt.clone(), answer.clone(), custom])]);
    assert_eq!(read[0].session.title.as_deref(), Some("T-102 renamed"));
    assert_eq!(read[0].messages.len(), 2);
    let generated = sessions(&[("chat.jsonl", &[ai, prompt, answer])]);
    assert_eq!(generated[0].session.title.as_deref(), Some("T-101 generated"));
}

/// An API failure is written with the placeholder model `<synthetic>`. The transcript's model
/// attachment names the real model, so the placeholder never becomes the session model.
#[test]
fn claude_synthetic_error_model_uses_the_real_model_attachment() {
    let attachment = json!({"type":"attachment","timestamp":"2026-12-31T10:00:00.000Z","cwd":"/work/app","sessionId":CHAT,
        "attachment":{"type":"model","identity":{"modelId":"claude-opus-5-6"}}});
    let prompt = message("user", "u1", "2026-12-31T10:00:01.000Z", json!("U-err1 will fail"));
    let mut error = message("assistant", "a1", "2026-12-31T10:00:02.000Z", json!([{"type":"text","text":"API Error: 400 X-101 scripted error"}]));
    error["message"]["model"] = json!("<synthetic>");
    let read = sessions(&[("chat.jsonl", &[attachment, prompt, error])]);
    assert_eq!(read[0].session.model.as_deref(), Some("claude-opus-5-6"));
}
