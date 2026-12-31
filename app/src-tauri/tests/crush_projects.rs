//! Crush 1.2 keeps one database in each project and lists the projects in its own data folder.
#[path = "../src/importer.rs"]
mod importer;
#[path = "../src/archive_api.rs"]
mod archive_api;
mod lab;

use lab::Lab;
use serde_json::json;
use std::{fs, path::Path};

#[test]
fn the_chats_of_every_listed_project_are_read() {
    let lab = Lab::new("crush");
    let made_up = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/crush/.crush/crush.db");
    let mut projects = Vec::new();
    for name in ["moon", "sun", "gone"] {
        let data = lab.home.join("work").join(name).join(".crush");
        if name != "gone" {
            fs::create_dir_all(&data).unwrap();
            fs::copy(&made_up, data.join("crush.db")).unwrap();
        }
        projects.push(json!({"path": data.parent().unwrap(), "data_dir": data, "last_accessed": "2026-12-31T10:00:00Z"}));
    }
    // An entry that is not understood does not hide the others.
    projects.insert(0, json!({"path": "/work/old"}));
    lab.write(".local/share/crush/projects.json", &[json!({"projects": projects})]);

    let targets = importer::discover_targets(&lab.env(), &orrery_adapters::env::SystemFileSystem);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").unwrap();
    let found = |name: &str| crush.data_dirs.contains(&lab.home.join("work").join(name).join(".crush"));
    assert_eq!([found("moon"), found("sun"), found("gone")], [true, true, false], "{:?}", crush.data_dirs);

    let importer = importer::Importer::new(lab.archive.clone());
    for _ in 0..2 {
        importer.run_with_env(&targets, Some("crush"), &lab.env(), &|_| {}).unwrap();
        let page = lab.archive.sessions_query(&Default::default()).unwrap();
        let mut stores: Vec<_> = page.items.iter().map(|s| s.provenance.store.id.clone()).collect();
        stores.sort();
        let each = stores.len() / 2;
        stores.dedup();
        assert!(each > 0 && stores.len() == 2, "both projects are in, each once: {:?}", page.items);
        assert_eq!(page.items.len(), 2 * each);
    }
}

/// The project list itself is discovery input. It must come through the same file system the
/// discovery was given, never directly from disk outside that scope.
#[test]
fn the_project_list_is_read_through_the_discovery_file_system() {
    use orrery_adapters::env::{MockEnvironment, MockFileSystem, TargetOs};
    use std::path::PathBuf;

    let env = MockEnvironment::new(TargetOs::Macos, "/fakehome");
    let mut fs = MockFileSystem::new();
    fs.add_dir("/fakehome/.local/share/crush");
    let data = PathBuf::from("/fakehome/work/moon/.crush");
    let projects = json!({"projects":[{"path":"/fakehome/work/moon","data_dir":data}]});
    fs.add_file("/fakehome/.local/share/crush/projects.json", projects.to_string().as_bytes());
    fs.add_file(data.join("crush.db"), b"sqlite");

    let targets = importer::discover_targets(&env, &fs);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").expect("crush is installed");
    assert!(crush.data_dirs.contains(&data), "the listed project is read from the mock file system: {:?}", crush.data_dirs);
}

/// A damaged or hostile project list cannot make discovery unbounded.
#[test]
fn the_project_list_is_capped() {
    use orrery_adapters::env::{MockEnvironment, MockFileSystem, TargetOs};
    use std::path::PathBuf;

    let env = MockEnvironment::new(TargetOs::Macos, "/fakehome");
    let mut fs = MockFileSystem::new();
    fs.add_dir("/fakehome/.local/share/crush");
    let projects: Vec<_> = (0..501).map(|n| {
        let data = format!("/fakehome/work/p{n}/.crush");
        fs.add_file(format!("{data}/crush.db"), b"sqlite");
        json!({"path":format!("/fakehome/work/p{n}"),"data_dir":data})
    }).collect();
    fs.add_file("/fakehome/.local/share/crush/projects.json", json!({"projects":projects}).to_string().as_bytes());

    let targets = importer::discover_targets(&env, &fs);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").expect("crush is installed");
    assert_eq!(crush.data_dirs.iter().filter(|d| d.starts_with("/fakehome/work")).count(), 500);
}
