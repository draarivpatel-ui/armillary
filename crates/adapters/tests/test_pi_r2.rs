use orrery_adapters::adapter_spec::AdapterDef;
use orrery_adapters::boundary::ReadBoundary;
use orrery_adapters::engine::SourceContext;
use orrery_adapters::model::{ReadStatus, StoreIdentity};
use orrery_adapters::modules::dispatch_module_batches;
use std::path::PathBuf;
use tempfile::tempdir;

fn pi_adapter() -> AdapterDef {
    let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf();
    let toml = std::fs::read_to_string(repo_root.join("crates/adapters/src/builtins/pi.toml")).unwrap();
    AdapterDef::from_toml(&toml).unwrap()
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
fn unknown_entries_and_blocks_are_left_out_with_notes_and_the_chat_comes_in() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("future.jsonl");
    std::fs::write(
        &file,
        r#"{"type":"session","version":3,"id":"future-session","timestamp":"2026-12-30T00:00:00.000Z","cwd":"/tmp"}
{"type":"message","id":"u1000001","parentId":null,"timestamp":"2026-12-30T00:00:01.000Z","message":{"role":"user","content":[{"type":"text","text":"keep me"},{"type":"future_user_block","data":"do not keep"}],"timestamp":1798642801000}}
{"type":"message","id":"a1000001","parentId":"u1000001","timestamp":"2026-12-30T00:00:02.000Z","message":{"role":"assistant","content":[{"type":"text","text":"answer stays"},{"type":"future_assistant_block","data":"do not keep"}],"stopReason":"stop","timestamp":1798642802000}}
{"type":"future_entry","id":"f1000001","parentId":"a1000001","timestamp":"2026-12-30T00:00:03.000Z","future":"data"}
{"type":"message","id":"u2000001","parentId":"f1000001","timestamp":"2026-12-30T00:00:04.000Z","message":{"role":"user","content":"after the unknown entry","timestamp":1798642804000}}
"#,
    )
    .unwrap();
    let batches = dispatch_pi_dir(dir.path());
    assert_eq!(batches.len(), 1);
    assert_eq!(batches[0].read_status, ReadStatus::Complete);
    assert_eq!(batches[0].sessions.len(), 1, "unknown entries and blocks must not keep the chat out");
    let text = serde_json::to_string(&batches[0].sessions[0].messages).unwrap();
    assert!(text.contains("keep me"));
    assert!(text.contains("answer stays"));
    assert!(text.contains("after the unknown entry"));
    assert!(!text.contains("do not keep"));
    let notes = batches[0]
        .diagnostics
        .iter()
        .map(|d| d.message.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(notes.contains("1 pi entry of type future_entry"), "{notes}");
    assert!(notes.contains("1 pi content block of type future_user_block"), "{notes}");
    assert!(notes.contains("1 pi content block of type future_assistant_block"), "{notes}");
}
