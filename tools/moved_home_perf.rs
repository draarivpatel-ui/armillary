#[path = "../src/importer.rs"]
mod importer;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

use importer::{discover_targets, Importer};
use orrery_adapters::env::{MockEnvironment, SystemFileSystem, TargetOs};
use orrery_archive::Archive;
use tempfile::tempdir;

fn repo_fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures")
}

fn write_copies(home: &Path, count: usize) -> (PathBuf, PathBuf) {
    let default = home.join(".claude/projects/perf");
    let moved = home.join("moved-claude/projects/perf");
    fs::create_dir_all(&default).unwrap();
    fs::create_dir_all(&moved).unwrap();
    let fixture = fs::read_to_string(repo_fixtures().join("claude-code/projects/my-web-app/session-001.jsonl")).unwrap();
    for index in 0..count {
        let text = fixture.replace("claude-sess-alpha-001", &format!("claude-sess-perf-{index}"));
        let name = format!("session-{index}.jsonl");
        fs::write(default.join(&name), &text).unwrap();
        fs::write(moved.join(&name), &text).unwrap();
    }
    (default, moved)
}

fn main() {
    let label = std::env::var("ARMILLARY_PERF_LABEL").unwrap_or_else(|_| "unlabeled".into());
    let count = 2_000;
    let tmp = tempdir().unwrap();
    let home = tmp.path().canonicalize().unwrap();
    let (_default, _moved) = write_copies(&home, count);
    let env = MockEnvironment::new(TargetOs::current(), home.to_str().unwrap())
        .with_var("CLAUDE_CONFIG_DIR", home.join("moved-claude").to_str().unwrap());
    let targets = discover_targets(&env, &SystemFileSystem);
    let claude_dirs = targets
        .iter()
        .find(|target| target.adapter.id == "claude-code")
        .map(|target| target.data_dirs.len())
        .unwrap_or(0);
    let expected_dirs: usize = std::env::var("ARMILLARY_PERF_DIRS")
        .expect("ARMILLARY_PERF_DIRS")
        .parse()
        .unwrap();
    assert_eq!(claude_dirs, expected_dirs, "the copied homes were not discovered");
    let archive = Arc::new(Archive::in_memory().unwrap());
    let importer = Importer::new(archive.clone());

    importer
        .run_reporting(&targets, Some("claude-code"), &env, &|_| {})
        .unwrap();
    assert_eq!(archive.stats().unwrap().sessions as usize, count);

    for round in 1..=3 {
        let started = Instant::now();
        let summary = importer
            .run_reporting(&targets, Some("claude-code"), &env, &|_| {})
            .unwrap();
        let millis = started.elapsed().as_millis();
        println!(
            "PERF {label} round{round} unchanged_ms={millis} dirs={claude_dirs} sessions={} messages={}",
            summary.sessions, summary.messages
        );
    }
}
