//! Regressions for the first 0.1.13 join: copied Codex rollouts, rewind matching,
//! damaged Claude rows and Claude fork model attribution.

mod common;

use orrery_adapters::{engine::AdapterEngine, get_builtin_adapter};
use orrery_archive::*;
use serde_json::{json, Value};
use std::{fs, io::Read, path::Path};

fn write(root: &Path, file: &str, rows: &[Value]) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, rows.iter().map(|r| format!("{r}\n")).collect::<String>()).unwrap();
}

fn write_text(root: &Path, file: &str, text: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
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
    read_with_notes(a, id, root, rev);
}

fn read_with_notes(a: &Archive, id: &str, root: &Path, rev: u64) -> Vec<ImportDiagnostic> {
    a.register_agent(&common::agent(id)).unwrap();
    let adapter = get_builtin_adapter(id).unwrap();
    let mut notes = Vec::new();
    for mut b in AdapterEngine::fixture_batches(&adapter, root).unwrap() {
        b.source.checkpoint.revision = rev;
        // The importer treats a shorter reading as a new generation.
        if let Some(old) = a.source_checkpoint(&b.source.key()).unwrap() {
            if b.source.checkpoint.offset < old.checkpoint.offset || b.source.checkpoint.records < old.checkpoint.records {
                b.source.generation = old.generation + 1;
                b.source.checkpoint.revision = 1;
            }
        }
        for n in &mut b.sessions {
            n.session.provenance = b.source.clone();
        }
        a.import_batch(&b).unwrap();
        notes.extend(b.diagnostics);
    }
    notes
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

fn all_display(a: &Archive) -> Vec<String> {
    let mut out = vec![];
    for s in a.sessions_query(&Default::default()).unwrap().items {
        out.extend(a
            .session_messages(&s.id)
            .unwrap()
            .iter()
            .flat_map(|m| &m.blocks)
            .filter_map(|b| if let ContentBlock::Text { text } = b { Some(text.clone()) } else { None }));
    }
    out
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

const LIVE: &str = "sessions/2026/12/01";

fn second_file() -> String {
    format!("{LIVE}/rollout-2026-12-01T12-01-00-{THREAD}_{SECOND}.jsonl")
}

#[test]
fn damaged_continuation_keeps_the_readable_prefix_and_names_the_file() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let h = first(p);
    let next = visible(5, "new", "next");
    let after = reply(6, "new", "after damage");
    write_text(p, &second_file(), &format!("{h}\n{next}\n{{broken\n{after}\n"));
    let a = Archive::in_memory().unwrap();
    let notes = read_with_notes(&a, "codex-cli", p, 1);
    assert_eq!(display(&a), ["start", "ready", "next"], "{notes:?}");
    assert!(notes.iter().any(|n| n.code == "damaged_line" && n.message.contains(SECOND)), "{notes:?}");
    assert!(all_display(&a).iter().any(|s| s == "oldanswer"));
}

#[test]
fn rewind_past_a_damaged_line_keeps_the_readable_prefix() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let h = first(p);
    let next = visible(5, "new", "next");
    let after = reply(6, "new", "after damage");
    let part = format!("{h}\n{next}\n{{broken\n{after}\n");
    write_text(p, &second_file(), &format!("{part}{}\n", visible(7, "later", "discard")));
    let mut base = header();
    base["ordinal"] = json!(7);
    base["payload"]["history_base"] = json!({"thread_id":SECOND,"end_ordinal_exclusive":7,"end_byte_offset":part.len()});
    let third = "01a2ccd3-0000-7000-8000-000000000003";
    let file = format!("{LIVE}/rollout-2026-12-01T12-02-00-{THREAD}_{third}.jsonl");
    write(p, &file, &[base, visible(8, "last", "continue")]);
    let a = Archive::in_memory().unwrap();
    let notes = read_with_notes(&a, "codex-cli", p, 1);
    assert_eq!(display(&a), ["start", "ready", "next", "continue"], "{notes:?}");
    assert_eq!(a.stats().unwrap().messages, 6);
    assert!(all_display(&a).iter().any(|s| s == "oldanswer"));
    assert!(notes.iter().any(|n| n.code == "damaged_line" && n.message.contains(SECOND)), "{notes:?}");
}

#[test]
fn unreadable_continuation_does_not_undo_a_previous_rewind() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    continuation(p, LIVE, &[first(p), visible(5, "new", "next"), reply(6, "new", "newanswer")]);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    let expected = ["start", "ready", "next", "newanswer"];
    assert_eq!(display(&a), expected);
    let third = "01a2ccd3-0000-7000-8000-000000000003";
    let file = format!("{LIVE}/rollout-2026-12-01T12-02-00-{THREAD}_{third}.jsonl");
    write_text(p, &file, "");
    write_text(p, &format!("{file}.zst"), "invalid compressed data");
    let notes = read_with_notes(&a, "codex-cli", p, 2);
    assert_eq!(display(&a), expected, "{notes:?}");
    assert_eq!(a.stats().unwrap().messages, 6);
    assert!(all_display(&a).iter().any(|s| s == "oldanswer"));
    assert!(notes.iter().any(|n| n.message.ends_with(&file)), "{notes:?}");
    assert!(notes.iter().any(|n| n.message.ends_with(&format!("{file}.zst"))), "{notes:?}");
}

#[test]
fn oversized_join_does_not_replace_the_stored_conversation() {
    check_oversized_history(0);
}

#[test]
fn oversized_continuation_does_not_restore_undone_turns() {
    check_oversized_history(1);
}

fn check_oversized_history(extra: u64) {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    continuation(p, LIVE, &[first(p), visible(5, "new", "next")]);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    let path = p.join(second_file());
    let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
    let remaining = orrery_adapters::boundary::MAX_SOURCE_BYTES - file.metadata().unwrap().len();
    std::io::copy(&mut std::io::repeat(b' ').take(remaining + extra), &mut file).unwrap();
    let notes = read_with_notes(&a, "codex-cli", p, 2);
    assert!(notes.iter().any(|n| n.code == "limit" && n.message.contains("too large")), "{notes:?}");
    assert_eq!(display(&a), ["start", "ready", "next"]);
    assert_eq!(a.stats().unwrap().messages, 5);
    let name = format!("rollout-2026-12-01T12-01-00-{THREAD}_{SECOND}.jsonl");
    assert!(notes.iter().all(|n| n.code != "limit" || n.message.ends_with(&name)), "{notes:?}");
    if extra > 0 {
        // The unreadable continuation must also be delivered under its own source path.
        assert!(notes.iter().any(|n| n.code == "limit" && n.message.ends_with(&second_file())), "{notes:?}");
    }
    let fresh = Archive::in_memory().unwrap();
    read(&fresh, "codex-cli", p, 1);
    assert_eq!(fresh.stats().unwrap().messages, 0);
}

#[test]
fn identical_compressed_continuation_is_not_a_conflict() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    continuation(p, LIVE, &[first(p), visible(5, "new", "next")]);
    let bytes = fs::read(p.join(second_file())).unwrap();
    fs::write(p.join(format!("{}.zst", second_file())), zstd::encode_all(&bytes[..], 3).unwrap()).unwrap();
    let batches = AdapterEngine::fixture_batches(&get_builtin_adapter("codex-cli").unwrap(), p).unwrap();
    assert_eq!(batches.len(), 1);
    assert!(batches[0].diagnostics.is_empty());
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    assert_eq!(display(&a), ["start", "ready", "next"]);
    assert!(a.recent_diagnostics(10).unwrap().is_empty());
}

fn codex_words(rows: &[Value]) -> Vec<String> {
    let tmp = tempfile::tempdir().unwrap();
    let file = format!("{LIVE}/rollout-2026-12-01T12-00-00-{THREAD}.jsonl");
    write(tmp.path(), &file, &[&[header()][..], rows].concat());
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", tmp.path(), 1);
    display(&a)
}

fn provider(role: &str, text: &str) -> Value {
    let kind = if role == "user" { "input_text" } else { "output_text" };
    line(2, "response_item", json!({"type":"message","role":role,"content":[{"type":kind,"text":text}]}))
}

const PLAN: &str = "<proposed_plan>\n- step\n</proposed_plan>";

#[test]
fn default_mode_shows_a_literal_plan_once() {
    let text = format!("Here is the block\n{PLAN}");
    let event = line(1, "event_msg", json!({"type":"agent_message","message":text}));
    assert_eq!(codex_words(&[event, provider("assistant", &text)]), [text]);
}

#[test]
fn default_mode_shows_a_plan_with_a_memory_citation_once() {
    let text = format!("Here is the block\n{PLAN}");
    let raw = format!("{text}\n<oai-mem-citation>source</oai-mem-citation>");
    let event = line(1, "event_msg", json!({"type":"agent_message","message":text}));
    assert_eq!(codex_words(&[event, provider("assistant", &raw)]), [text]);
}

#[test]
fn a_pasted_plan_is_one_prompt() {
    let text = format!("Do this\n{PLAN}");
    let event = line(1, "event_msg", json!({"type":"user_message","message":text}));
    assert_eq!(codex_words(&[event, provider("user", &text)]), [text]);
}

#[test]
fn a_question_about_a_citation_is_one_prompt() {
    let text = "What is <oai-mem-citation> for?";
    let event = line(1, "event_msg", json!({"type":"user_message","message":text}));
    assert_eq!(codex_words(&[event, provider("user", text)]), [text]);
}

#[test]
fn plan_mode_keeps_the_visible_answer_and_plan_once() {
    let event = line(1, "event_msg", json!({"type":"agent_message","message":"Ready"}));
    let plan = line(3, "event_msg", json!({"type":"item_completed","item":{"type":"Plan","text":"- step"}}));
    assert_eq!(codex_words(&[event, provider("assistant", &format!("Ready\n{PLAN}")), plan.clone()]), ["Ready", "- step"]);
    assert_eq!(codex_words(&[provider("assistant", PLAN), plan]), ["- step"]);
}

#[test]
fn a_plan_only_answer_survives_without_a_plan_row() {
    assert_eq!(codex_words(&[provider("assistant", PLAN)]), [PLAN]);
}

#[test]
fn interrupted_rollout_read_by_1_3_0_then_moved_to_archived_sessions() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let name = format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl");
    let live = format!("{LIVE}/{name}");
    let warning = "<turn_aborted>\nThe user interrupted the previous turn on purpose.\n</turn_aborted>";
    write(p, &live, &[header(), visible(1, "first", "start"), meter(2, 1), provider("user", warning)]);
    let a = Archive::in_memory().unwrap();
    a.register_agent(&common::agent("codex-cli")).unwrap();
    let mut adapter = get_builtin_adapter("codex-cli").unwrap();
    adapter.adapter_version = "1.3.0".into();
    let mut old = AdapterEngine::fixture_batches(&adapter, p).unwrap().remove(0);
    // 1.3.0 did not project the provider's interruption warning as a system message.
    old.sessions[0].messages.retain(|m| m.role != "system");
    assert!(a.import_batch(&old).unwrap().applied);
    assert_eq!(display(&a), ["start"]);
    fs::create_dir(p.join("archived_sessions")).unwrap();
    fs::rename(p.join(live), p.join("archived_sessions").join(name)).unwrap();
    read(&a, "codex-cli", p, 2);
    let sessions = a.sessions_query(&Default::default()).unwrap().items;
    assert_eq!(sessions.len(), 1);
    assert_eq!(sessions[0].id, old.sessions[0].session.id);
    assert_eq!(sessions[0].usage.input_tokens, Some(100));
    let words = display(&a);
    assert!(words == ["start"] || words == ["start", warning], "{words:?}");
}


#[test]
fn a_compressed_true_extension_is_delivered() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    first(p);
    let plain = p.join(format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
    let short = fs::read_to_string(&plain).unwrap();
    let long = format!("{}{}\n", short, visible(7, "later", "laterwords"));
    fs::write(p.join(format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl.zst")), zstd::encode_all(long.as_bytes(), 3).unwrap()).unwrap();
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    let all = all_display(&a);
    assert!(all.iter().any(|s| s == "oldanswer"), "{all:?}");
    assert!(all.iter().any(|s| s == "laterwords"), "{all:?}");
}

#[test]
fn a_shorter_active_copy_does_not_hide_archived_growth() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let h = first(p);
    let rows = [h, visible(5, "new", "next"), reply(6, "new", "newanswer"), meter(7, 2)];
    let active = rows[..2].iter().map(|r| format!("{r}\n")).collect::<String>();
    let archived = rows.iter().map(|r| format!("{r}\n")).collect::<String>();
    write_text(p, "sessions/2026/12/01/rollout-2026-12-01T12-01-00-01a2ccd1-0000-7000-8000-000000000001_01a2ccd2-0000-7000-8000-000000000002.jsonl", &active);
    write_text(p, "archived_sessions/rollout-2026-12-01T12-01-00-01a2ccd1-0000-7000-8000-000000000001_01a2ccd2-0000-7000-8000-000000000002.jsonl", &archived);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    assert!(all_display(&a).iter().any(|s| s == "newanswer"), "{:?}", all_display(&a));

    let grown = format!("{archived}{}\n", visible(8, "later", "laterwords"));
    write_text(p, "archived_sessions/rollout-2026-12-01T12-01-00-01a2ccd1-0000-7000-8000-000000000001_01a2ccd2-0000-7000-8000-000000000002.jsonl", &grown);
    read(&a, "codex-cli", p, 2);
    let shown = all_display(&a);
    assert!(shown.iter().any(|s| s == "newanswer"), "{shown:?}");
    assert!(shown.iter().any(|s| s == "laterwords"), "{shown:?}");
}

#[test]
fn a_damaged_longer_copy_does_not_suppress_the_intact_one() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let h = first(p);
    let rows = [h, visible(5, "new", "next")];
    fs::remove_file(p.join(format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl"))).unwrap();
    let good = rows.iter().map(|r| format!("{r}\n")).collect::<String>();
    write_text(p, "sessions/2026/12/01/rollout-2026-12-01T12-01-00-01a2ccd1-0000-7000-8000-000000000001_01a2ccd2-0000-7000-8000-000000000002.jsonl", &good);
    write_text(p, "archived_sessions/rollout-2026-12-01T12-01-00-01a2ccd1-0000-7000-8000-000000000001_01a2ccd2-0000-7000-8000-000000000002.jsonl", &format!("{good}{{not json}}\n"));
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    assert!(all_display(&a).iter().any(|s| s == "next"), "{:?}", all_display(&a));
}

#[test]
fn provider_progress_survives_a_later_visible_answer_in_the_same_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let progress = line(1, "response_item", json!({"type":"message","role":"assistant","id":"answer-a","turn_id":"turn","content":[{"type":"output_text","text":"working on it"}]}));
    let final_answer = line(2, "event_msg", json!({"type":"item_completed","thread_id":THREAD,"turn_id":"turn",
      "item":{"type":"AgentMessage","id":"answer-b","content":[{"type":"Text","text":"finished"}]}}));
    let file = format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl");
    write(p, &file, &[header(), progress.clone()]);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    write(p, &file, &[header(), progress, final_answer]);
    read(&a, "codex-cli", p, 2);
    let shown = all_display(&a);
    assert!(shown.iter().any(|s| s == "working on it"), "{shown:?}");
    assert!(shown.iter().any(|s| s == "finished"), "{shown:?}");
}

#[test]
fn equal_words_in_known_different_turns_are_not_paired() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let inherited = line(1, "event_msg", json!({"type":"item_completed","thread_id":THREAD,"turn_id":"old",
      "item":{"type":"UserMessage","id":"old-yes","content":[{"type":"text","text":"yes"}]}}));
    let provider = line(2, "response_item", json!({"type":"message","role":"user","id":"new-yes","turn_id":"new","content":[{"type":"input_text","text":"yes"}],
      "internal_chat_message_metadata_passthrough":{"content_item_metadata":[{"provenance":{"type":"user"}}]}}));
    write(p, &format!("sessions/2026/12/01/rollout-2026-12-01T12-00-00-{THREAD}.jsonl"), &[header(), inherited, provider]);
    let a = Archive::in_memory().unwrap();
    read(&a, "codex-cli", p, 1);
    assert_eq!(all_display(&a).iter().filter(|s| s.as_str() == "yes").count(), 2, "{:?}", all_display(&a));
}


#[test]
fn a_rewound_rollout_moves_undone_turns_out_of_the_conversation() {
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
    let all = all_display(&a);
    assert!(all.iter().any(|s| s == "oldanswer"), "the undone answer stays in taken back: {all:?}");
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

#[test]
fn unmarked_resume_does_not_credit_its_own_tokens_to_the_copied_model() {
    let tmp = tempfile::tempdir().unwrap();
    let p = tmp.path();
    let mut q = ask("parent");
    let mut c = answer("parent", "original", "sonnet", counts(100, 12));
    write(p, "projects/app/parent.jsonl", &[q.clone(), c.clone()]);
    q["sessionId"] = json!("resume");
    c["sessionId"] = json!("resume");
    let mut own = answer("resume", "own", "opus", counts(40, 6));
    own["timestamp"] = json!("2027-01-01T00:00:05.000Z");
    write(p, "projects/app/resume.jsonl", &[q, c, own]);
    let a = Archive::in_memory().unwrap();
    read(&a, "claude-code", p, 1);
    let usage = report(&a, "claude-code");
    assert_eq!(usage.sessions_with_usage, 2);
    let totals = |model| usage.rows.iter().find(|r| r.model.as_deref() == model)
        .map(|r| (r.input_tokens, r.output_tokens));
    assert_eq!(totals(Some("sonnet")), Some((Some(100), Some(12))), "{usage:?}");
    assert_eq!(totals(None), Some((Some(40), Some(6))));
}
