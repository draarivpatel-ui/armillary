//! Direct upgrade handoff for Aider's legacy home store.
//!
//! The proof workflow copies this test into a v0.1.11 worktree and runs it with
//! `UPGRADE_MODE=write`, then runs the same file in this worktree with `UPGRADE_MODE=verify`.
//! Without those variables there is no released-version handoff archive and the test passes as a
//! compile-only placeholder, like the other direct handoff probes.

use orrery_adapters::boundary::ReadBoundary;
use orrery_adapters::engine::SourceContext;
use orrery_adapters::modules::dispatch_module_batches;
use orrery_adapters::{get_builtin_adapter, StoreIdentity};
use orrery_archive::{Agent, Archive, ContentBlock, SessionFilter};
use serde_json::{json, Value};
use std::fs;
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(std::env::var("AIDER_UPGRADE_ROOT").unwrap_or_else(|_| "/tmp/arm-aider-0111-upgrade".into()))
}

fn aider_home() -> PathBuf {
    root().join("home/.aider")
}

fn archive_path() -> PathBuf {
    root().join("archive.db")
}

fn start(prompt: &str) -> String {
    format!("\n# aider chat started at 2026-12-30 10:00:00\n\n#### {prompt}  \n\nanswer for {prompt}\n\n")
}

fn write_legacy_files() {
    let home = aider_home();
    fs::create_dir_all(home.join("nested")).unwrap();
    fs::write(home.join(".aider.chat.history.md"), start("exact legacy file")).unwrap();
    fs::write(home.join("backup.aider.chat.history.md"), start("prefixed legacy file")).unwrap();
    fs::write(home.join("nested/x.aider.chat.history.md"), start("nested legacy file")).unwrap();
}

fn append_nested_growth() {
    use std::io::Write;
    let mut file = fs::OpenOptions::new()
        .append(true)
        .open(aider_home().join("nested/x.aider.chat.history.md"))
        .unwrap();
    file.write_all(b"\n#### growth after upgrade  \n\ngrowth answer\n\n").unwrap();
}

fn batches() -> Vec<orrery_archive::ImportBatch> {
    let adapter = get_builtin_adapter("aider").unwrap();
    let source = adapter.history_sources[0].clone();
    let root = aider_home().canonicalize().unwrap();
    let root_text = root.to_string_lossy().to_string();
    let context = SourceContext {
        store: StoreIdentity::new(
            adapter.store_namespace.as_deref().unwrap_or("aider"),
            &root_text,
            "default",
        ),
        approved_roots: vec![root.clone()],
        installation_id: None,
        generation: 1,
        revision: 1,
    };
    let boundary = ReadBoundary::new(&context.approved_roots).unwrap().with_aider_legacy_home(true);
    dispatch_module_batches("aider", &adapter, &source, &context, &boundary, &root).unwrap()
}

fn import_current_batches(archive: &Archive) {
    // The application importer advances the checkpoint when the adapter version changes, even when
    // the bytes did not. This direct crate-level handoff must make the same choice: replaying the
    // old revision with new provenance is rightly refused by the archive.
    for mut batch in batches() {
        if let Some(old) = archive.source_checkpoint(&batch.source.key()).unwrap() {
            let same_reading = batch.source.adapter_version == old.adapter_version
                && batch.source.checkpoint.offset == old.checkpoint.offset
                && batch.source.checkpoint.records == old.checkpoint.records
                && batch.source.checkpoint.digest == old.checkpoint.digest
                && batch.source.file_identity == old.file_identity;
            batch.source.generation = old.generation;
            batch.source.checkpoint.revision = if same_reading { old.checkpoint.revision } else { old.checkpoint.revision + 1 };
            for session in &mut batch.sessions {
                session.session.provenance = batch.source.clone();
            }
        }
        archive.import_batch(&batch).unwrap();
    }
}

fn agent() -> Agent {
    Agent {
        id: "aider".into(),
        name: "Aider".into(),
        vendor: "Paul Gauthier (Aider-AI)".into(),
        family: "open-source-clis".into(),
        kind: "cli".into(),
    }
}

fn snapshot(archive: &Archive) -> Value {
    let mut sessions = archive
        .sessions_query(&SessionFilter { agent: Some("aider".into()), ..SessionFilter::default() })
        .unwrap()
        .items;
    sessions.sort_by_key(|session| session.native_id.clone().unwrap_or_default());
    let rows: Vec<Value> = sessions
        .iter()
        .map(|session| {
            let messages = archive.session_messages(&session.id).unwrap();
            let texts: Vec<String> = messages
                .iter()
                .flat_map(|message| message.blocks.iter())
                .filter_map(|block| match block {
                    ContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
                .collect();
            json!({
                "id": session.id.clone(),
                "native_id": session.native_id.clone(),
                "project_root": session.project_root.clone(),
                "message_count": messages.len(),
                "texts": texts,
            })
        })
        .collect();
    json!(rows)
}

fn compare_before_and_upgrade(before: &Value, after: &Value) {
    let old_rows = before.as_array().unwrap();
    let new_rows = after.as_array().unwrap();
    assert_eq!(new_rows.len(), old_rows.len(), "a session was doubled or lost: {after}");
    for old in old_rows {
        let id = old["id"].as_str().unwrap();
        let now = new_rows
            .iter()
            .find(|row| row["id"].as_str() == Some(id))
            .unwrap_or_else(|| panic!("session missing after upgrade: {id}"));
        assert_eq!(now["native_id"], old["native_id"]);
        assert_eq!(now["project_root"], old["project_root"]);
        let old_count = old["message_count"].as_u64().unwrap();
        let new_count = now["message_count"].as_u64().unwrap();
        if old["native_id"].as_str().unwrap().starts_with("nested/x.aider.chat.history.md#") {
            assert_eq!(new_count, old_count + 2, "nested growth did not come in once");
        } else {
            assert_eq!(new_count, old_count, "a legacy session lost or gained messages");
        }
        for text in old["texts"].as_array().unwrap() {
            assert!(
                now["texts"].as_array().unwrap().contains(text),
                "text missing after upgrade in {id}: {text}"
            );
        }
    }
}

#[test]
fn released_0111_archive_keeps_every_legacy_file_and_growth_after_upgrade() {
    let Ok(mode) = std::env::var("AIDER_UPGRADE_MODE") else {
        eprintln!("AIDER_UPGRADE_MODE is not set: the released 0.1.11 handoff runs in the proof workflow");
        return;
    };
    if mode == "write" {
        let _ = fs::remove_dir_all(root());
        fs::create_dir_all(root()).unwrap();
        write_legacy_files();
        let archive = Archive::open(&archive_path()).unwrap();
        archive.register_agent(&agent()).unwrap();
        import_current_batches(&archive);
        let before = snapshot(&archive);
        assert_eq!(before.as_array().unwrap().len(), 3, "the released reader did not write all three shapes");
        fs::write(root().join("before.json"), serde_json::to_string_pretty(&before).unwrap()).unwrap();
        append_nested_growth();
        return;
    }

    assert_eq!(mode, "verify");
    let archive = Archive::open(&archive_path()).unwrap();
    archive.register_agent(&agent()).unwrap();
    import_current_batches(&archive);
    let once = snapshot(&archive);
    import_current_batches(&archive);
    let twice = snapshot(&archive);
    assert_eq!(once, twice, "a second import after the upgrade changed the archive");
    let before: Value = serde_json::from_str(&fs::read_to_string(root().join("before.json")).unwrap()).unwrap();
    compare_before_and_upgrade(&before, &once);
    println!("aider_upgrade_sessions={}", once.as_array().unwrap().len());
}
