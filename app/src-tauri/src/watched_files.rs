use crate::importer::testutil::{append_record, appended_user_record_with_uuid};
use crate::importer::{ImportTarget, Importer};
use orrery_adapters::boundary::take_read_work;
use orrery_archive::Archive;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn reader() -> (Arc<Archive>, Importer) {
    let archive = Arc::new(Archive::in_memory().unwrap());
    (archive.clone(), Importer::new(archive))
}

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
    let (archive, importer) = reader();
    let (control, full) = reader();
    let pass = |watch: bool| {
        take_read_work();
        let start = thread_seconds();
        if watch {
            importer.run_after_change(&targets, false, &|p| assert_eq!(p.error, None));
        } else {
            full.run_reporting_inferred(&targets, None, &|p| assert_eq!(p.error, None)).unwrap();
        }
        (take_read_work(), thread_seconds() - start)
    };
    assert_eq!(pass(true).0, (5, initial));
    assert_eq!(pass(false).0, (5, initial));
    let mut before = 0.0;
    let mut after = 0.0;
    let mut size = initial;
    for n in 0..20 {
        let line = appended_user_record_with_uuid("another turn", &format!("a{n}"));
        append_record(&active, &line);
        size += line.len() + 1;
        // Same files, separate archives. Alternate who gets the first read.
        let ((all, cold), (changed, warm)) = if n % 2 == 0 {
            (pass(false), pass(true))
        } else {
            let warm = pass(true);
            (pass(false), warm)
        };
        assert_eq!(all, (5, size));
        assert_eq!(changed, (1, fs::metadata(&active).unwrap().len() as usize), "full {all:?}");
        assert_eq!(archive.stats().unwrap().messages, 6 + n);
        assert_eq!(control.stats().unwrap().messages, 6 + n);
        before += cold;
        after += warm;
    }
    writeln!(std::io::stdout(), "import work: 20 appends, full {before:.6} CPU s, watched {after:.6} CPU s").unwrap();
}

#[test]
fn copies_failed_reads_and_half_lines_are_not_shortcuts() {
    let home = tempfile::tempdir().unwrap();
    let (mut targets, active, _) = history(home.path(), 0, 0);
    targets.truncate(1);
    let copy = active.with_file_name("copy.jsonl");
    let half = active.with_file_name("half.jsonl");
    let broken = active.with_file_name("broken.jsonl");
    let complete = appended_user_record_with_uuid("kept", "b").replace("claude-sess-alpha-001", "partial");
    fs::write(&half, format!("{complete}\n{{\"type\":")).unwrap();
    fs::write(&broken, "not json\n").unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let (archive, importer) = reader();
    let opens = || {
        take_read_work();
        importer.run_after_change(&targets, false, &|_| {});
        take_read_work().0
    };
    assert_eq!(opens(), 3);
    assert_eq!(opens(), 2);
    fs::copy(&active, &copy).unwrap();
    assert_eq!(opens(), 4, "the new copy also brings back its original");
    append_record(&copy, &appended_user_record_with_uuid("next", "c"));
    assert!(opens() >= 4);
    assert_eq!(archive.stats().unwrap().messages, 3);
    assert!(archive.recent_diagnostics(20).unwrap().iter().any(|d| d.code == "damaged_line"));
}

#[test]
fn a_full_import_always_reads_and_removal_invalidates_the_watcher() {
    let home = tempfile::tempdir().unwrap();
    let (mut targets, active, initial) = history(home.path(), 0, 0);
    targets.truncate(1);
    std::thread::sleep(Duration::from_secs(3));
    let (archive, importer) = reader();
    let watch = |targets: &[ImportTarget]| {
        take_read_work();
        importer.run_after_change(targets, false, &|_| {});
        take_read_work()
    };
    assert_eq!(watch(&targets), (1, initial));
    assert_eq!(watch(&targets), (0, 0));
    importer.run_reporting_inferred(&targets, None, &|_| {}).unwrap();
    assert_eq!(take_read_work(), (1, initial));
    targets[0].adapter.adapter_version = "9.9.9".into();
    assert_eq!(watch(&targets), (1, initial));
    assert_eq!(watch(&targets), (0, 0));
    let stored = archive.sessions_query(&Default::default()).unwrap();
    archive.remove_session(&stored.items[0].id).unwrap();
    assert_eq!(watch(&targets), (1, initial));
    append_record(&active, &appended_user_record_with_uuid("more", "c"));
    assert_eq!(watch(&targets).0, 1);
    assert_eq!(archive.stats().unwrap().messages, 0);
}

#[test]
fn a_replacement_and_a_rewrite_with_restored_mtime_are_both_read() {
    let home = tempfile::tempdir().unwrap();
    let (targets, active, size) = history(home.path(), 0, 0);
    let replacement = home.path().join("other");
    fs::copy(&active, &replacement).unwrap();
    let mtime = fs::metadata(&active).unwrap().modified().unwrap();
    let restore = |file: &Path| fs::File::options().write(true).open(file).unwrap().set_modified(mtime).unwrap();
    restore(&replacement);
    std::thread::sleep(Duration::from_secs(3));
    let (_, importer) = reader();
    let watch = || {
        take_read_work();
        importer.run_after_change(&targets, false, &|_| {});
        take_read_work()
    };
    assert_eq!(watch(), (1, size));
    assert_eq!(watch(), (0, 0));
    fs::write(&active, format!("{}\n", appended_user_record_with_uuid("other", "a"))).unwrap();
    restore(&active);
    assert_eq!(watch(), (1, size));
    fs::rename(&replacement, &active).unwrap();
    assert_eq!(watch(), (1, size));
}

#[test]
fn a_fork_notices_when_only_its_archived_parent_changes() {
    let home = tempfile::tempdir().unwrap();
    let (mut targets, _, _) = history(home.path(), 0, 0);
    let sessions = &targets[1].data_dirs[0];
    let archived = sessions.with_file_name("archived_sessions");
    fs::create_dir_all(&archived).unwrap();
    let parent = "12345678-1234-4123-8123-123456789abc";
    let child = "12345678-1234-4123-8123-123456789def";
    let name = |id: &str| format!("rollout-2026-10-12T00-00-00-{id}.jsonl");
    let path = archived.join(name(parent));
    let prefix = format!(
        "{{\"ordinal\":0,\"type\":\"session_meta\",\"payload\":{{\"id\":\"{parent}\",\"history_mode\":\"paginated\"}}}}\n\
         {{\"ordinal\":1,\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"shared\"}}}}\n"
    );
    fs::write(&path, &prefix).unwrap();
    let header = serde_json::json!({"type":"session_meta", "ordinal":2, "payload":{
        "id":child, "history_mode":"paginated", "forked_from_id":parent,
        "history_base":{"thread_id":parent, "end_ordinal_exclusive":2, "end_byte_offset":prefix.len()}
    }});
    fs::write(sessions.join("2026/10/12").join(name(child)), format!(
        "{header}\n{{\"ordinal\":3,\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"child\"}}}}\n"
    )).unwrap();
    targets[1].data_dirs.push(archived);
    std::thread::sleep(Duration::from_secs(3));
    let (archive, importer) = reader();
    let read = || importer.run_after_change(&targets[1..], false, &|_| {});
    read();
    assert_eq!(archive.stats().unwrap().messages, 3);
    fs::remove_file(&path).unwrap();
    read();
    assert!(archive.recent_diagnostics(20).unwrap().iter().any(|d| d.code == "fork_boundary"));
    assert_eq!(archive.stats().unwrap().messages, 3);
    fs::write(path, prefix).unwrap();
    read();
    assert!(!archive.recent_diagnostics(20).unwrap().iter().any(|d| d.code == "fork_boundary"));
    assert_eq!(archive.stats().unwrap().messages, 3);
}

#[test]
fn an_archived_extension_can_hide_and_then_reveal_the_original() {
    let home = tempfile::tempdir().unwrap();
    let (mut targets, _, _) = history(home.path(), 1, 8);
    let sessions = &targets[1].data_dirs[0];
    let archived = sessions.with_file_name("archived_sessions");
    fs::create_dir_all(&archived).unwrap();
    let original = fs::read_dir(sessions.join("2026/10/12")).unwrap().next().unwrap().unwrap().path();
    let copy = archived.join(original.file_name().unwrap());
    targets[1].data_dirs.push(archived);
    std::thread::sleep(Duration::from_secs(3));
    let (archive, importer) = reader();
    let read = || {
        take_read_work();
        importer.run_after_change(&targets[1..], false, &|_| {});
        take_read_work().0
    };
    assert_eq!(read(), 1);
    assert_eq!(read(), 0);
    fs::copy(original, &copy).unwrap();
    append_record(&copy, r#"{"type":"event_msg","payload":{"type":"user_message","message":"longer"}}"#);
    assert!(read() >= 3);
    assert_eq!(archive.stats().unwrap().messages, 2);
    fs::remove_file(copy).unwrap();
    assert!(read() >= 1);
    assert_eq!(archive.stats().unwrap().messages, 2);
}
