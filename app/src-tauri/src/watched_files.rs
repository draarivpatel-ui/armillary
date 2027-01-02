use super::testutil::{append_record, appended_user_record_with_uuid};
use super::*;
use orrery_adapters::boundary::take_read_work;
use std::fs;
use std::io::Write;

fn history(home: &Path, pairs: usize, padding: usize) -> (Vec<ImportTarget>, PathBuf, usize) {
    let projects = home.join(".claude/projects");
    let sessions = home.join(".codex/sessions");
    let app = projects.join("app");
    let day = sessions.join("2026/10/12");
    fs::create_dir_all(&app).unwrap();
    fs::create_dir_all(&day).unwrap();
    let mut total = 0;
    let filler = "x".repeat(padding);
    for n in 0..pairs {
        let line = appended_user_record_with_uuid("before", &format!("u{n}"))
            .replace("claude-sess-alpha-001", &format!("quiet-{n}"));
        let claude = format!("{line}\n{{\"type\":\"progress\",\"padding\":\"{filler}\"}}\n");
        let id = format!("01234567-8901-2345-6789-{n:012}");
        let codex = format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"/project\"}}}}\n\
             {{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"before\"}}}}\n\
             {{\"type\":\"progress\",\"padding\":\"{filler}\"}}\n"
        );
        total += claude.len() + codex.len();
        fs::write(app.join(format!("quiet-{n}.jsonl")), claude).unwrap();
        fs::write(day.join(format!("rollout-2026-10-12T00-00-00-{id}.jsonl")), codex).unwrap();
    }
    let active = app.join("active.jsonl");
    let first = appended_user_record_with_uuid("first", "a");
    fs::write(&active, format!("{first}\n")).unwrap();
    let targets = [("claude-code", projects), ("codex-cli", sessions)]
        .into_iter()
        .map(|(id, root)| ImportTarget {
            adapter: orrery_adapters::get_builtin_adapter(id).unwrap(),
            data_dirs: vec![root],
            notes: vec![],
        })
        .collect();
    (targets, active, total + first.len() + 1)
}

fn thread_seconds() -> f64 {
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // The importer is synchronous. Do not charge it for other tests running in parallel.
    assert_eq!(unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut ts) }, 0);
    ts.tv_sec as f64 + ts.tv_nsec as f64 * 1e-9
}

#[test]
fn one_append_reads_just_the_growing_file() {
    let home = tempfile::tempdir().unwrap();
    let (targets, active, initial) = history(home.path(), 2, 1_000_000);
    // Put the closed histories outside even a two-second filesystem timestamp tick.
    std::thread::sleep(Duration::from_secs(3));
    let importer = Importer::new(Arc::new(Archive::in_memory().unwrap()));
    let full = Importer::new(Arc::new(Archive::in_memory().unwrap()));
    let pass = |reader: &Importer| {
        take_read_work();
        let start = thread_seconds();
        reader.run_after_change(&targets, false, &|p| assert_eq!(p.error, None));
        (take_read_work(), thread_seconds() - start)
    };
    assert_eq!(pass(&importer).0, (5, initial));
    assert_eq!(pass(&full).0, (5, initial));
    let mut before = 0.0;
    let mut after = 0.0;
    let mut size = initial;
    for n in 0..5 {
        let line = appended_user_record_with_uuid("another turn", &format!("a{n}"));
        append_record(&active, &line);
        size += line.len() + 1;
        // A fresh importer has no watcher state, just like the original full pass.
        let (all, cold) = pass(&Importer::new(full.archive.clone()));
        let (changed, warm) = pass(&importer);
        assert_eq!(all, (5, size));
        assert_eq!(changed, (1, fs::metadata(&active).unwrap().len() as usize), "full {all:?}");
        assert_eq!(importer.archive.stats().unwrap().messages, 6 + n);
        before += cold;
        after += warm;
    }
    writeln!(std::io::stdout(), "import work: 5 appends, full {before:.6} CPU s, watched {after:.6} CPU s").unwrap();
}
