//! Claude Code subagents and forked sessions both continue another conversation, but their files
//! are different. A subagent file holds only that subagent's records and names its parent. A fork
//! copies earlier message records under a new session id. A branch copy carries `forkedFrom`, while
//! a resume copy can only be told by its own head and shared record ids. The importer keeps their
//! text but does not count their token records again. The records are invented.

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_adapters::model::NormalizedSession;
use serde_json::json;
use tempfile::tempdir;

fn assistant_at(
    uuid: &str,
    session: &str,
    message_id: &str,
    tokens: (u64, u64),
    timestamp: &str,
    copied: bool,
    subagent: Option<&str>,
) -> String {
    let mut line = json!({
        "type": "assistant",
        "uuid": uuid,
        "sessionId": session,
        "timestamp": timestamp,
        "cwd": "/Users/developer/code/app",
        "message": {
            "id": message_id,
            "role": "assistant",
            "model": "claude-sonnet-5-5",
            "content": [{"type": "text", "text": format!("invented {uuid}")}],
            "usage": {"input_tokens": tokens.0, "output_tokens": tokens.1}
        }
    });
    if copied {
        line["forkedFrom"] = json!({"sessionId": "main", "messageUuid": uuid});
    }
    if let Some(agent) = subagent {
        line["isSidechain"] = json!(true);
        line["agentId"] = json!(agent);
    }
    line.to_string()
}

fn assistant(
    uuid: &str,
    session: &str,
    message_id: &str,
    tokens: (u64, u64),
    second: u64,
    copied: bool,
    subagent: Option<&str>,
) -> String {
    assistant_at(
        uuid,
        session,
        message_id,
        tokens,
        &format!("2026-10-12T14:10:{second:02}.000Z"),
        copied,
        subagent,
    )
}

fn user_at(uuid: &str, session: &str, timestamp: &str) -> String {
    json!({
        "type": "user",
        "uuid": uuid,
        "sessionId": session,
        "timestamp": timestamp,
        "cwd": "/Users/developer/code/app",
        "message": {"role": "user", "content": format!("invented {uuid}")}
    })
    .to_string()
}

fn queue_operation_at(session: &str, timestamp: &str) -> String {
    json!({
        "type": "queue-operation",
        "sessionId": session,
        "timestamp": timestamp,
        "operation": "enqueue"
    })
    .to_string()
}

fn compact_boundary(uuid: &str, session: &str, second: u64) -> String {
    json!({
        "type": "system",
        "subtype": "compact_boundary",
        "uuid": uuid,
        "parentUuid": null,
        "sessionId": session,
        "timestamp": format!("2026-10-12T14:10:{second:02}.000Z")
    })
    .to_string()
}

fn user(uuid: &str, session: &str, second: u64) -> String {
    json!({
        "type": "user",
        "uuid": uuid,
        "sessionId": session,
        "timestamp": format!("2026-10-12T14:10:{second:02}.000Z"),
        "cwd": "/Users/developer/code/app",
        "message": {"role": "user", "content": format!("invented {uuid}")}
    })
    .to_string()
}

fn queue_operation(session: &str, second: u64) -> String {
    json!({
        "type": "queue-operation",
        "sessionId": session,
        "timestamp": format!("2026-10-12T14:10:{second:02}.000Z"),
        "operation": "enqueue"
    })
    .to_string()
}

fn import_files(files: &[(&str, Vec<String>)]) -> Vec<NormalizedSession> {
    let dir = tempdir().unwrap();
    let project = dir.path().join("projects/app");
    std::fs::create_dir_all(&project).unwrap();
    for (name, lines) in files {
        std::fs::write(project.join(name), lines.join("\n") + "\n").unwrap();
    }
    let adapter = get_builtin_adapter("claude-code").unwrap();
    AdapterEngine::process_fixture_dir(&adapter, dir.path()).unwrap()
}

fn native<'a>(sessions: &'a [NormalizedSession], native_id: &str) -> &'a NormalizedSession {
    sessions
        .iter()
        .find(|s| s.session.native_id.as_deref() == Some(native_id))
        .unwrap()
}

#[test]
fn a_subagent_file_names_its_parent_and_holds_only_its_own_usage() {
    let sessions = import_files(&[
        (
            "main.jsonl",
            vec![assistant(
                "m1",
                "main",
                "msg-main",
                (100, 10),
                1,
                false,
                None,
            )],
        ),
        (
            "agent-a1.jsonl",
            vec![
                assistant(
                    "c1",
                    "main",
                    "msg-child-1",
                    (30, 4),
                    2,
                    false,
                    Some("agent-a1"),
                ),
                assistant(
                    "c2",
                    "main",
                    "msg-child-2",
                    (45, 8),
                    3,
                    false,
                    Some("agent-a1"),
                ),
            ],
        ),
    ]);
    let parent = native(&sessions, "main");
    let child = native(&sessions, "agent-a1");
    assert_eq!(child.session.native_parent_id.as_deref(), Some("main"));
    assert_eq!(
        child.session.parent_id.as_deref(),
        Some(parent.session.id.as_str())
    );
    assert_eq!(
        (
            child.session.usage.input_tokens,
            child.session.usage.output_tokens
        ),
        (Some(75), Some(12))
    );
}

#[test]
fn a_fork_copy_has_no_parent_id_and_copied_usage_is_not_counted_again() {
    let sessions = import_files(&[(
        "fork.jsonl",
        vec![
            assistant("f1", "fork", "msg-parent-1", (100, 10), 1, true, None),
            assistant("f2", "fork", "msg-parent-2", (200, 20), 2, true, None),
            assistant("f3", "fork", "msg-own", (40, 6), 3, false, None),
        ],
    )]);
    let fork = native(&sessions, "fork");
    assert_eq!(fork.session.native_parent_id, None);
    assert_eq!(fork.session.parent_id, None);
    assert_eq!(
        (
            fork.session.usage.input_tokens,
            fork.session.usage.output_tokens
        ),
        (Some(40), Some(6)),
        "only the record written after the fork counts there"
    );
}

#[test]
fn a_resume_fork_without_pointers_keeps_copied_usage_out() {
    let copied_user = user("u1", "main", 1);
    let copied_answer = assistant("a1", "main", "msg-parent-1", (100, 10), 2, false, None);
    let fork_user = copied_user.replace("\"main\"", "\"fork\"");
    let fork_answer = copied_answer.replace("\"main\"", "\"fork\"");
    let sessions = import_files(&[
        (
            "main.jsonl",
            vec![queue_operation("main", 0), copied_user, copied_answer],
        ),
        (
            "fork.jsonl",
            vec![
                queue_operation("fork", 50),
                fork_user,
                fork_answer,
                assistant("n1", "fork", "msg-own", (40, 6), 55, false, None),
            ],
        ),
    ]);
    let parent = native(&sessions, "main");
    let fork = native(&sessions, "fork");
    assert_eq!(fork.session.native_parent_id, None);
    assert_eq!(fork.session.parent_id, None);
    assert_eq!(
        (
            parent.session.usage.input_tokens,
            parent.session.usage.output_tokens
        ),
        (Some(100), Some(10))
    );
    assert!(
        fork.session.usage.observations.is_empty(),
        "a copy-looking resume file gives the importer no usage at all"
    );
    assert_eq!(
        (
            fork.session.usage.input_tokens,
            fork.session.usage.output_tokens
        ),
        (None, None),
        "the copied answer has no forkedFrom pointer in a resume fork"
    );
}

#[test]
fn an_ordinary_chat_resumed_after_days_counts_exactly() {
    let sessions = import_files(&[(
        "ordinary.jsonl",
        vec![
            queue_operation("ordinary", 0),
            user("u1", "ordinary", 1),
            assistant("a1", "ordinary", "msg-one", (100, 10), 2, false, None),
            queue_operation_at("ordinary", "2026-10-15T09:00:00.000Z"),
            user_at("u2", "ordinary", "2026-10-15T09:00:01.000Z"),
            assistant_at(
                "a2",
                "ordinary",
                "msg-two",
                (40, 6),
                "2026-10-15T09:00:02.000Z",
                false,
                None,
            ),
        ],
    )]);
    let ordinary = native(&sessions, "ordinary");
    assert_eq!(
        (
            ordinary.session.usage.input_tokens,
            ordinary.session.usage.output_tokens
        ),
        (Some(140), Some(16))
    );
}

#[test]
fn an_ordinary_compact_boundary_in_the_middle_counts_exactly() {
    let sessions = import_files(&[(
        "boundary.jsonl",
        vec![
            queue_operation("boundary", 0),
            user("u1", "boundary", 1),
            assistant("a1", "boundary", "msg-one", (100, 10), 2, false, None),
            compact_boundary("b1", "boundary", 20),
            user("u2", "boundary", 21),
            assistant("a2", "boundary", "msg-two", (40, 6), 22, false, None),
        ],
    )]);
    let boundary = native(&sessions, "boundary");
    assert_eq!(
        (
            boundary.session.usage.input_tokens,
            boundary.session.usage.output_tokens
        ),
        (Some(140), Some(16))
    );
}

#[test]
fn an_ordinary_chat_with_two_queue_records_counts_exactly() {
    let sessions = import_files(&[(
        "two-queue.jsonl",
        vec![
            queue_operation("two-queue", 0),
            user("u1", "two-queue", 1),
            assistant("a1", "two-queue", "msg-one", (100, 10), 2, false, None),
            queue_operation("two-queue", 3),
            user("u2", "two-queue", 4),
            assistant("a2", "two-queue", "msg-two", (40, 6), 5, false, None),
        ],
    )]);
    let ordinary = native(&sessions, "two-queue");
    assert_eq!(
        (
            ordinary.session.usage.input_tokens,
            ordinary.session.usage.output_tokens
        ),
        (Some(140), Some(16))
    );
}
