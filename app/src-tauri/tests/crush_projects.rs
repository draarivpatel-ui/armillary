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


/// Entries outside the detection scope are skipped without probing them. Discovery says only how
/// many there were, never where they point.
#[test]
fn projects_outside_the_scope_leave_one_count_note_without_paths() {
    let lab = Lab::new("crush-scope");
    let outside = tempfile::tempdir().unwrap();
    let data = outside.path().join("work/away/.crush");
    fs::create_dir_all(&data).unwrap();
    fs::write(data.join("crush.db"), b"sqlite").unwrap();
    let data = data.canonicalize().unwrap();
    lab.write(".local/share/crush/projects.json", &[json!({"projects":[{"data_dir": data}]})]);

    let scoped = archive_api::scope::HomeScopedFileSystem::new(
        lab.home.clone(),
        Vec::new(),
        orrery_adapters::env::SystemFileSystem,
    );
    let targets = importer::discover_targets(&lab.env(), &scoped);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").expect("crush is installed");
    let notes: Vec<_> = crush.notes.iter().filter(|note| note.contains("outside the allowed folders")).collect();
    assert_eq!(notes.len(), 1, "{:?}", crush.notes);
    assert!(notes[0].contains('1'), "{:?}", notes);
    assert!(!notes[0].contains(data.to_str().unwrap()), "{:?}", notes);
    assert!(!crush.data_dirs.contains(&data), "{:?}", crush.data_dirs);
}

/// A damaged or hostile project list cannot make discovery unbounded.
#[test]
fn the_project_list_is_capped() {
    use orrery_adapters::env::{MockEnvironment, MockFileSystem, TargetOs};
    use std::path::PathBuf;

    let env = MockEnvironment::new(TargetOs::Macos, "/fakehome");
    let mut fs = MockFileSystem::new();
    fs.add_dir("/fakehome/.local/share/crush");
    let mut projects = Vec::new();
    for n in 0..501 {
        let data = format!("/fakehome/work/p{n}/.crush");
        fs.add_file(format!("{data}/crush.db"), b"sqlite");
        let entry = json!({"path":format!("/fakehome/work/p{n}"),"data_dir":data});
        // Every project is listed twice. Those repeats must not consume the cap before deduplication.
        projects.push(entry.clone());
        projects.push(entry);
    }
    // A nested entry is removed before the cap too.
    let nested = "/fakehome/work/p0/.crush/nested/.crush";
    fs.add_file(format!("{nested}/crush.db"), b"sqlite");
    projects.insert(0, json!({"path":"/fakehome/work/p0/.crush/nested","data_dir":nested}));
    fs.add_file("/fakehome/.local/share/crush/projects.json", json!({"projects":projects}).to_string().as_bytes());

    let targets = importer::discover_targets(&env, &fs);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").expect("crush is installed");
    assert_eq!(crush.data_dirs.iter().filter(|d| d.starts_with("/fakehome/work")).count(), 500, "{:?}", crush.data_dirs);
    assert!(crush.notes.iter().any(|note| note.contains("left out")), "{:?}", crush.notes);
}

/// A list over the metadata byte limit is not read into memory or parsed; the import keeps a note.
#[test]
fn an_oversized_project_list_leaves_a_note() {
    use orrery_adapters::env::{MockEnvironment, MockFileSystem, TargetOs};

    let env = MockEnvironment::new(TargetOs::Macos, "/fakehome");
    let mut fs = MockFileSystem::new();
    fs.add_dir("/fakehome/.local/share/crush");
    let too_large = vec![b' '; 4 * 1024 * 1024 + 1];
    fs.add_file("/fakehome/.local/share/crush/projects.json", &too_large);

    let targets = importer::discover_targets(&env, &fs);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").expect("crush is installed");
    assert!(crush.notes.iter().any(|note| note.contains("larger than 4 MiB")), "{:?}", crush.notes);
}

/// A malformed list does not stop the import and is shown in its diagnostics.
#[test]
fn a_damaged_project_list_leaves_an_import_diagnostic() {
    let lab = Lab::new("crush-damaged");
    let list = lab.home.join(".local/share/crush/projects.json");
    fs::create_dir_all(list.parent().unwrap()).unwrap();
    fs::write(list, "{ not json").unwrap();
    let targets = importer::discover_targets(&lab.env(), &orrery_adapters::env::SystemFileSystem);
    let crush = targets.iter().find(|t| t.adapter.id == "crush").expect("crush is installed");
    assert!(crush.notes.iter().any(|note| note.contains("could not be understood")), "{:?}", crush.notes);

    let importer = importer::Importer::new(lab.archive.clone());
    importer.run_with_env(&targets, Some("crush"), &lab.env(), &|_| {}).unwrap();
    let diagnostics = lab.archive.recent_diagnostics(100).unwrap();
    assert!(diagnostics.iter().any(|d| d.code == "discovery" && d.message.contains("could not be understood")), "{diagnostics:?}");
}
