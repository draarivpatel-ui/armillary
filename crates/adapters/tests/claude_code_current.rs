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
