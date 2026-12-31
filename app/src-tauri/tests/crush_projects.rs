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
