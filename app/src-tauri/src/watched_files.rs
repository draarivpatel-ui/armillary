use crate::importer::testutil::{append_record, appended_user_record_with_uuid};
use crate::importer::{ImportTarget, Importer};
use orrery_adapters::boundary::take_read_work;
use orrery_archive::Archive;
use std::fs;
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
        if watch {
            importer.run_after_change(&targets, false, &|p| assert_eq!(p.error, None));
        } else {
            full.run_reporting_inferred(&targets, None, &|p| assert_eq!(p.error, None)).unwrap();
        }
        take_read_work()
    };
    assert_eq!(pass(true), (5, initial));
    assert_eq!(pass(false), (5, initial));
    let mut size = initial;
    for n in 0..20 {
        let line = appended_user_record_with_uuid("another turn", &format!("a{n}"));
        append_record(&active, &line);
        size += line.len() + 1;
        // Same files, separate archives. Alternate who gets the first read.
        let (all, changed) = if n % 2 == 0 {
            (pass(false), pass(true))
        } else {
            let warm = pass(true);
            (pass(false), warm)
        };
        assert_eq!(all, (5, size));
        assert_eq!(changed, (1, fs::metadata(&active).unwrap().len() as usize), "full {all:?}");
        assert_eq!(archive.stats().unwrap().messages, 6 + n);
        assert_eq!(control.stats().unwrap().messages, 6 + n);
    }
}

#[test]
fn a_finished_compressed_rollout_is_skipped_but_an_unterminated_one_is_not() {
    let home = tempfile::tempdir().unwrap();
    let (targets, active, _) = history(home.path(), 1, 0);
    let day = targets[1].data_dirs[0].join("2026/10/12");
    let plain = fs::read_dir(day).unwrap().next().unwrap().unwrap().path();
    let compressed = plain.with_extension("jsonl.zst");
    let mut text = fs::read_to_string(&plain).unwrap();
    text.push_str("{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}\n");
    fs::write(&compressed, zstd::encode_all(text.as_bytes(), 1).unwrap()).unwrap();
    fs::remove_file(plain).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    let (archive, importer) = reader();
    let opens = |targets: &[ImportTarget]| {
        take_read_work();
        importer.run_after_change(targets, false, &|p| assert_eq!(p.error, None));
        take_read_work().0
    };
    assert_eq!(opens(&targets), 3);
    for n in 1..=4 {
        append_record(&active, &appended_user_record_with_uuid("more", &format!("a{n}")));
        assert_eq!(opens(&targets), 1);
    }
    assert_eq!(archive.stats().unwrap().messages, 7);

    text.push_str(r#"{"type":"event_msg","payload":{"type":"user_message","message":"again"}}"#);
    fs::write(compressed, zstd::encode_all(text.as_bytes(), 1).unwrap()).unwrap();
    std::thread::sleep(Duration::from_secs(3));
    assert_eq!(opens(&targets[1..]), 1, "the changed rollout");
    assert_eq!(archive.stats().unwrap().messages, 8);
    assert_eq!(opens(&targets[1..]), 1, "a valid last record without a newline is still read");
}

/// A skipped file's key still goes into this pass. When the archive asks for it again after
/// the retry half of that pass, the notice survives the pass and the next pass reads the file.
#[test]
fn a_read_again_notice_for_a_skipped_file_is_honoured_in_the_next_pass() {
    let home = tempfile::tempdir().unwrap();
    let (mut targets, _, _) = history(home.path(), 1, 0);
    targets.truncate(1);
    std::thread::sleep(Duration::from_secs(3));
    let db = home.path().join("archive.sqlite");
    let archive = Arc::new(Archive::open(&db).unwrap());
    let importer = Importer::new(archive.clone());
    let watch = |emit: &dyn Fn(crate::importer::ImportPayload)| {
        take_read_work();
        importer.run_after_change(&targets, false, emit);
        take_read_work()
    };
    assert_eq!(watch(&|_| {}).0, 2);
    assert_eq!(watch(&|_| {}).0, 0, "the quiet file is skipped before the notice");
    let quiet_key: String = rusqlite::Connection::open(&db)
        .unwrap()
        .query_row("SELECT source_key FROM sources WHERE source_path='app/quiet-0.jsonl'", [], |row| row.get(0))
        .unwrap();
    let asked = std::cell::Cell::new(false);
    let first = watch(&|payload| {
        if !asked.get() && payload.phase == "finished" && payload.agent_id == "claude-code" {
            rusqlite::Connection::open(&db)
                .unwrap()
                .execute("INSERT OR IGNORE INTO read_again(source_key) VALUES(?1)", rusqlite::params![quiet_key.as_str()])
                .unwrap();
            asked.set(true);
        }
    });
    assert!(asked.get(), "the notice was written during the pass");
    assert_eq!(first.0, 0, "the file is skipped in the pass the notice comes in");
    assert!(archive.needs_reading(&quiet_key).unwrap(), "the notice survives the end of the pass");
    assert_eq!(watch(&|_| {}).0, 1, "the next pass reads the file asked again");
    assert!(!archive.needs_reading(&quiet_key).unwrap());
    assert_eq!(watch(&|_| {}).0, 0, "the read is spent");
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
