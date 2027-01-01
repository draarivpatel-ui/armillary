//! Regressions for the first 0.1.13 join: copied Codex rollouts, rewind matching,
//! damaged Claude rows and Claude fork model attribution.

mod common;

use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use orrery_archive::*;
use serde_json::{json, Value};
use std::{fs, path::Path};

fn write(root: &Path, file: &str, rows: &[Value]) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
}

fn ask(s: &str) -> Value {
    json!({"sessionId":s,"uuid":format!("q-{s}"),"type":"user","timestamp":"2026-12-31T23:59:59.000Z","cwd":"/work/app","message":{"role":"user","content":format!("ask {s}")}})
}

fn answer(s: &str, id: &str, model: &str, usage: Value) -> Value {
    json!({"sessionId":s,"uuid":id,"type":"assistant","timestamp":"2027-01-01T00:00:01.000Z","cwd":"/work/app","message":{"id":format!("msg-{id}"),"role":"assistant","model":model,"content":[{"type":"text","text":format!("reply {id}")}],"usage":usage}})
}

fn counts(i: u64, o: u64) -> Value {
    json!({"input_tokens":i,"output_tokens":o})
}

fn read(a: &Archive, id: &str, root: &Path, rev: u64) {
    a.register_agent(&common::agent(id)).unwrap();
    let adapter = get_builtin_adapter(id).unwrap();
    for mut b in AdapterEngine::fixture_batches(&adapter, root).unwrap() {
        b.source.checkpoint.revision = rev;
        for n in &mut b.sessions {
            n.session.provenance = b.source.clone();
        }
        a.import_batch(&b).unwrap();
    }
}

const THREAD: &str = "01a2ccd1-0000-7000-8000-000000000001";
const SECOND: &str = "01a2ccd2-0000-7000-8000-000000000002";

fn line(pos: u64, kind: &str, body: Value) -> Value {
    json!({"timestamp":format!("2026-12-01T12:00:{pos:02}.000Z"),"ordinal":pos,"type":kind,"payload":body})
}

fn header() -> Value {
    line(0, "session_meta", json!({"id":THREAD,"session_id":THREAD,"cwd":"/blue","cli_version":"0.180.0","history_mode":"paginated"}))
}

fn visible(pos: u64, turn: &str, text: &str) -> Value {
    line(pos, "event_msg", json!({"type":"item_completed","thread_id":THREAD,"turn_id":turn,
      "item":{"type":"UserMessage","id":format!("q-{turn}"),"content":[{"type":"text","text":text}]}}))
}

fn reply(pos: u64, turn: &str, text: &str) -> Value {
    line(pos, "event_msg", json!({"type":"item_completed","thread_id":THREAD,"turn_id":turn,
      "item":{"type":"AgentMessage","id":format!("a-{turn}"),"content":[{"type":"Text","text":text}]}}))
}

fn meter(pos: u64, n: u64) -> Value {
    line(pos, "event_msg", json!({"type":"token_count","info":{"total_token_usage":{"input_tokens":n*100,"cached_input_tokens":n*60,"output_tokens":n*20,"reasoning_output_tokens":n*8,"total_tokens":n*120}}}))
}

fn first(root: &Path) -> Value {
    let mut rows = vec![header(), visible(1, "first", "start"), reply(2, "first", "ready"), meter(3, 1)];
    let prefix: usize = rows.iter().map(|r| r.to_string().len() + 1).sum();
    rows.extend([visible(4, "old", "retry"), reply(5, "old", "oldanswer"), meter(6, 2)]);
    write(root, &format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl"), &rows);
    let mut h = header();
    h["ordinal"] = json!(4);
    h["payload"]["history_base"] = json!({"thread_id":THREAD,"end_ordinal_exclusive":4,"end_byte_offset":prefix});
    h
}

fn continuation(root: &Path, folder: &str, rows: &[Value]) {
    write(root, &format!("{folder}/rollout-2026-12-01T12-01-00-{THREAD}_{SECOND}.jsonl"), rows);
}

fn display(a: &Archive) -> Vec<String> {
    let mut main = vec![];
    for s in a.sessions_query(&Default::default()).unwrap().items {
        let words: Vec<_> = a
            .session_messages(&s.id)
            .unwrap()
            .iter()
            .flat_map(|m| &m.blocks)
            .filter_map(|b| if let ContentBlock::Text { text } = b { Some(text.clone()) } else { None })
            .collect();
        if s.native_id.as_deref() == Some(THREAD) {
            main = words;
        }
    }
    main
}

#[test]
fn fuller_archived_continuation_copy_is_used() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let h = first(p);
    let rows = [h, visible(5, "new", "next"), reply(6, "new", "newanswer"), meter(7, 2)];
    continuation(p, "sessions/2026/12/01", &rows[..2]);
    continuation(p, "archived_sessions", &rows);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    assert!(display(&a).iter().any(|s| s == "newanswer"));
}

#[test]
fn repeated_prompt_after_rewind_stays_live() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let h = first(p);
    let new_prompt = line(5, "response_item", json!({"type":"message","role":"user","id":"q-new","turn_id":"new","content":[{"type":"input_text","text":"retry"}],
      "internal_chat_message_metadata_passthrough":{"content_item_metadata":[{"provenance":{"type":"user"}}]}}));
    continuation(p, "sessions/2026/12/01", &[h, new_prompt, reply(6, "new", "newanswer"), meter(7, 2)]);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    assert_eq!(display(&a), ["start", "ready", "retry", "newanswer"]);
    assert_eq!(a.stats().unwrap().messages, 6);
}

#[test]
fn unrelated_claude_chat_survives_a_damaged_meta_row() {
    use orrery_adapters::{engine::SourceContext, MockEnvironment, TargetOs};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let root = home.join(".claude/projects");
    let env = MockEnvironment::new(TargetOs::Macos, home.to_str().unwrap());
    let a = Archive::in_memory().unwrap();
    let adapter = get_builtin_adapter("claude-code").unwrap();
    a.register_agent(&common::agent("claude-code")).unwrap();
    let context = SourceContext {
        store: StoreIdentity::new("claude-history", root.to_str().unwrap(), "synthetic"),
        approved_roots: vec![root.clone()],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    write(&root, "app/a.jsonl", &[ask("a"), json!({"type":"user","sessionId":"a","uuid":"bad","isMeta":true,"message":"damaged"})]);
    write(&root, "other/b.jsonl", &[ask("b"), answer("b", "good", "sonnet", counts(100, 12))]);
    let mut saw_reader_panic = false;
    AdapterEngine::source_batches_in_parts(&adapter, &adapter.history_sources[0], &context, &env, &|_| None, &mut |batches| {
        for b in batches {
            saw_reader_panic |= b.diagnostics.iter().any(|d| d.code == "reader_panic");
            if b.read_status == ReadStatus::Complete {
                a.import_batch(&b).unwrap();
            }
        }
        true
    })
    .unwrap();
    let healthy = stable_session_id(&context.store.id, "b");
    assert_eq!(a.session_message_count(&healthy).unwrap(), 2);
    assert!(!saw_reader_panic, "the repaired row is skipped inside the reader, not a panic");
}

fn fork(root: &Path) {
    let p = answer("parent", "original", "sonnet", counts(100, 12));
    write(root, "projects/app/parent.jsonl", &[ask("parent"), p.clone()]);
    let mut q = ask("parent");
    let mut c = p;
    for row in [&mut q, &mut c] {
        row["sessionId"] = json!("fork");
        row["forkedFrom"] = json!({"sessionId":"parent","messageUuid":row["uuid"]});
    }
    write(root, "projects/app/fork.jsonl", &[q, c, ask("fork"), answer("fork", "own", "opus", counts(40, 6))]);
}

fn report(a: &Archive, id: &str) -> UsageReport {
    a.usage_report(&SessionFilter { agent: Some(id.into()), ..Default::default() }).unwrap()
}

#[test]
fn fresh_claude_fork_credits_its_own_model() {
    let a = Archive::in_memory().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    fork(tmp.path());
    read(&a, "claude-code", tmp.path(), 1);
    let c = report(&a, "claude-code");
    assert_eq!(c.rows.iter().map(|r| r.input_tokens.unwrap()).sum::<u64>(), 140);
    assert_eq!(c.rows.iter().find(|r| r.model.as_deref() == Some("opus")).and_then(|r| r.input_tokens), Some(40));
}
