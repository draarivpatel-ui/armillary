use orrery_adapters::engine::{AdapterEngine, SourceContext};
use orrery_adapters::{get_builtin_adapter, MockEnvironment, TargetOs};
use armillary_model::StoreIdentity;
use std::path::{Path, PathBuf};

fn line(uuid: &str, session: &str, text: &str) -> String {
    serde_json::json!({
        "type": "user",
        "uuid": uuid,
        "sessionId": session,
        "timestamp": "2026-12-24T15:00:01.000Z",
        "cwd": "/work/app",
        "message": {"role": "user", "content": text}
    })
    .to_string()
}

fn fixture() -> (tempfile::TempDir, PathBuf, orrery_adapters::AdapterDef, SourceContext, MockEnvironment) {
    let home = tempfile::tempdir().unwrap();
    let root = home.path().join(".claude/projects");
    std::fs::create_dir_all(root.join("app")).unwrap();
    let adapter = get_builtin_adapter("claude-code").unwrap();
    let canonical = root.canonicalize().unwrap();
    let context = SourceContext {
        store: StoreIdentity::new("claude-history", &canonical.to_string_lossy(), "default"),
        approved_roots: vec![canonical],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    let env = MockEnvironment::new(TargetOs::Linux, &home.path().to_string_lossy());
    (home, root, adapter, context, env)
}

fn write_chat(root: &Path, name: &str, session: &str) -> PathBuf {
    let file = root.join("app").join(name);
    std::fs::write(&file, line("u1", session, "invented") + "\n").unwrap();
    file
}

#[test]
fn an_unchanged_source_is_not_normalized_again() {
    let (_home, root, adapter, context, env) = fixture();
    write_chat(&root, "one.jsonl", "s1");
    let source = &adapter.history_sources[0];

    let mut first = Vec::new();
    AdapterEngine::source_batches_in_parts(&adapter, source, &context, &env, &|_| None, &mut |batches| {
        first.extend(batches);
        true
    })
    .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].sessions.len(), 1);
    let accepted = first[0].source.clone();
    let known_key = accepted.key();
    let known = |key: &str| (key == known_key).then(|| accepted.clone());

    let mut second = Vec::new();
    AdapterEngine::source_batches_in_parts(&adapter, source, &context, &env, &known, &mut |batches| {
        second.extend(batches);
        true
    })
    .unwrap();
    assert_eq!(second.len(), 1);
    assert!(second[0].sessions.is_empty(), "an unchanged file was normalized again");
    assert_eq!(second[0].source.checkpoint, first[0].source.checkpoint);
}

#[test]
fn file_histories_are_delivered_in_parts() {
    let (_home, root, adapter, context, env) = fixture();
    for index in 0..70 {
        write_chat(&root, &format!("chat-{index}.jsonl"), &format!("s{index}"));
    }
    let source = &adapter.history_sources[0];
    let mut parts = Vec::new();
    AdapterEngine::source_batches_in_parts(&adapter, source, &context, &env, &|_| None, &mut |batches| {
        parts.push(batches.len());
        true
    })
    .unwrap();
    assert_eq!(parts.iter().sum::<usize>(), 70);
    assert!(parts.len() > 1, "the whole history arrived in one part: {parts:?}");
    assert!(parts.iter().all(|part| *part <= 64), "a part held the history whole: {parts:?}");
}
