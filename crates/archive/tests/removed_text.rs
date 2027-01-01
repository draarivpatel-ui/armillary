//! After a removal no file of the archive holds the words of the removed chat any more, wherever earlier imports
//! had put them, and nothing that happens in the middle of it harms the archive.
mod common;
use common::*;
use orrery_archive::*;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Letters that look random, so that no two words begin alike: search leaves out what a word shares with the one
/// before it, and a whole word would then not be found in the raw bytes.
fn word(chat: &str, n: u32, what: &str) -> String {
    let id = stable_id("word", &[chat, what, &n.to_string()]);
    let letters: String = id.bytes().map(|b| (b'a' + b % 16) as char).collect();
    letters.chars().rev().take(20).collect()
}

/// A chat of `n` messages with words of its own in every text, tool call, the title and the project.
fn chat(name: &str, n: u32, revision: u64) -> ImportBatch {
    let mut b = batch(n, revision, name);
    b.source.source_path = format!("{name}.jsonl");
    let s = &mut b.sessions[0];
    s.session.provenance = b.source.clone();
    s.session.title = Some(format!("{} title", word(name, 0, "title")));
    s.session.project_root = Some(format!("/synthetic/{}", word(name, 0, "project")));
    for m in &mut s.messages {
        let text = format!("{} {}", word(name, m.seq, "text"), "filler words of a long answer ".repeat(1 + m.seq as usize % 60));
        m.blocks = vec![ContentBlock::Text { text }];
    }
    b
}

fn words(name: &str, n: u32) -> Vec<String> {
    let mut all: Vec<_> = (1..=n).map(|i| word(name, i, "text")).collect();
    all.extend([word(name, 0, "title"), word(name, 0, "project")]);
    all
}

/// The words that are in the bytes of any file beside the archive, with the names of the files.
fn found(dir: &Path, words: &[String]) -> Vec<String> {
    let mut hits = Vec::new();
    for file in std::fs::read_dir(dir).unwrap() {
        let file = file.unwrap().path();
        let raw = std::fs::read(&file).unwrap();
        let heads: std::collections::HashMap<&[u8], &String> = words.iter().map(|w| (&w.as_bytes()[4..12], w)).collect();
        for at in raw.windows(8) {
            if let Some(w) = heads.get(at) {
                hits.push(format!("{w} in {}", file.file_name().unwrap().to_string_lossy()));
            }
        }
    }
    hits
}

const OTHERS: [&str; 3] = ["first", "second", "third"];

/// Four chats that grow in turns, as agents write them, so that every table and page is shared.
fn grown(path: &Path, rounds: u32, per: u32) -> String {
    let a = Archive::open(path).unwrap();
    a.register_agent(&agent("test")).unwrap();
    for r in 1..=rounds {
        for name in ["first", "gone", "second", "third"] {
            assert!(a.import_batch(&chat(name, r * per, r as u64)).unwrap().applied);
        }
    }
    chat("gone", 1, 1).sessions[0].session.id.clone()
}

fn others_are_whole(a: &Archive, n: u32) {
    for name in OTHERS {
        let expected = chat(name, n, 1);
        let id = &expected.sessions[0].session.id;
        assert_eq!(a.session_messages(id).unwrap(), expected.sessions[0].messages, "{name}");
        assert_eq!(a.get_session(id).unwrap().unwrap().title, expected.sessions[0].session.title);
        for n in [1, n] {
            let hits = a.search(&word(name, n, "text"), &SearchFilter::default()).unwrap();
            assert!(hits.len() == 1 && hits[0].session_id == *id, "{name} {n}");
        }
    }
}

fn sound(path: &Path) {
    let db = rusqlite::Connection::open(path).unwrap();
    assert_eq!(db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    assert!(!db.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
    db.execute("INSERT INTO search_index(search_index, rank) VALUES('integrity-check', 1)", []).unwrap();
}

#[test]
fn no_file_of_the_archive_holds_a_word_of_a_removed_chat() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("archive.db");
    let gone = grown(&path, 10, 12);
    let words = words("gone", 120);
    let a = Archive::open(&path).unwrap();
    assert!(!found(d.path(), &words).is_empty(), "the words must be in the files first");
    assert!(a.remove_session(&gone).unwrap());
    a.sweep_removed(|| false).unwrap();
    assert_eq!(found(d.path(), &words), Vec::<String>::new());
    others_are_whole(&a, 120);
    // The chat stays away, and so do its words, when the agent goes on writing.
    assert!(a.import_batch(&chat("gone", 130, 11)).is_ok());
    assert!(a.get_session(&gone).unwrap().is_none());
    drop(a);
    assert_eq!(found(d.path(), &self::words("gone", 130)), Vec::<String>::new());
    sound(&path);
}

#[test]
fn an_archive_where_an_earlier_version_removed_a_chat_is_swept_once() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("archive.db");
    let gone = grown(&path, 10, 12);
    let words = words("gone", 120);
    let a = Archive::open(&path).unwrap();
    assert!(a.remove_session(&gone).unwrap());
    // 0.1.11 removes the rows and does not know the table that asks for a sweep.
    rusqlite::Connection::open(&path).unwrap().execute_batch("DROP TABLE removed_sweep").unwrap();
    assert!(!found(d.path(), &words).is_empty());
    a.sweep_removed(|| false).unwrap();
    assert_eq!(found(d.path(), &words), Vec::<String>::new());
    // Done once: the next start leaves the file as it is.
    let before = std::fs::read(&path).unwrap();
    a.sweep_removed(|| false).unwrap();
    assert!(before == std::fs::read(&path).unwrap());
    others_are_whole(&a, 120);
}

#[test]
fn a_stop_leaves_the_sweep_for_the_next_start() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("archive.db");
    let gone = grown(&path, 6, 12);
    let words = words("gone", 72);
    let a = Archive::open(&path).unwrap();
    assert!(a.remove_session(&gone).unwrap());
    a.sweep_removed(|| true).unwrap();
    assert!(!found(d.path(), &words).is_empty(), "stopped before it began");
    // Stopped at every look there is, between the steps and inside the running statements.
    let mut stops = 0;
    loop {
        let looks = Arc::new(AtomicUsize::new(0));
        let seen = looks.clone();
        a.sweep_removed(move || seen.fetch_add(1, Ordering::SeqCst) >= stops).unwrap();
        if looks.load(Ordering::SeqCst) <= stops {
            break;
        }
        stops += 1;
    }
    assert!(stops > 5, "only {stops} looks");
    drop(a);
    sound(&path);
    let a = Archive::open(&path).unwrap();
    others_are_whole(&a, 72);
    a.sweep_removed(|| false).unwrap();
    assert_eq!(found(d.path(), &words), Vec::<String>::new());
}

/// The services can stop and start again while a sweep ends. What the stopped one left is not forgotten.
#[test]
fn a_sweep_waits_for_a_stopped_one_and_goes_on() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("archive.db");
    let gone = grown(&path, 6, 12);
    let words = words("gone", 72);
    let a = Archive::open(&path).unwrap();
    assert!(a.remove_session(&gone).unwrap());
    let (begun, end) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
    let (seen, go) = (begun.clone(), end.clone());
    std::thread::scope(|s| {
        s.spawn(|| {
            a.sweep_removed(move || {
                seen.store(true, Ordering::SeqCst);
                while !go.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1));
                }
                true
            })
            .unwrap();
        });
        while !begun.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let second = s.spawn(|| a.sweep_removed(|| false).unwrap());
        std::thread::sleep(Duration::from_millis(200));
        end.store(true, Ordering::SeqCst);
        second.join().unwrap();
    });
    assert_eq!(found(d.path(), &words), Vec::<String>::new());
}

/// Reads, imports, pins and a second removal go on while the file is swept again and again.
#[test]
fn the_archive_stays_in_use_during_a_sweep() {
    let d = tempfile::tempdir().unwrap();
    let path = d.path().join("archive.db");
    let gone = grown(&path, 6, 12);
    let a = Arc::new(Archive::open(&path).unwrap());
    let first = chat("first", 1, 1).sessions[0].session.id.clone();
    assert!(a.remove_session(&gone).unwrap());
    let end = Arc::new(AtomicBool::new(false));
    std::thread::scope(|s| {
        let sweeper = s.spawn(|| {
            while !end.load(Ordering::SeqCst) {
                rusqlite::Connection::open(&path)
                    .and_then(|c| {
                        c.busy_timeout(Duration::from_secs(5))?;
                        c.execute("UPDATE removed_sweep SET asked=asked+1", [])
                    })
                    .unwrap();
                let end = end.clone();
                a.sweep_removed(move || end.load(Ordering::SeqCst)).unwrap();
            }
        });
        let reader = s.spawn(|| {
            let mut n = 0;
            while !end.load(Ordering::SeqCst) {
                assert!(a.session_messages(&first).unwrap().len() >= 72);
                assert_eq!(a.search(&word("second", 1, "text"), &SearchFilter::default()).unwrap().len(), 1);
                n += 1;
            }
            n
        });
        for r in 7..=16 {
            for name in OTHERS {
                assert!(a.import_batch(&chat(name, r * 12, r as u64)).unwrap().applied);
            }
            a.pin_session(&first).unwrap();
            a.unpin_session(&first).unwrap();
        }
        let extra = chat("extra", 40, 1);
        a.import_batch(&extra).unwrap();
        assert!(a.remove_session(&extra.sessions[0].session.id).unwrap());
        end.store(true, Ordering::SeqCst);
        sweeper.join().unwrap();
        assert!(reader.join().unwrap() > 0);
    });
    a.sweep_removed(|| false).unwrap();
    let mut gone_words = words("gone", 72);
    gone_words.extend(words("extra", 40));
    assert_eq!(found(d.path(), &gone_words), Vec::<String>::new());
    others_are_whole(&a, 192);
    drop(a);
    sound(&path);
}

#[test]
fn delete_and_reset_during_a_sweep_leaves_a_new_empty_archive() {
    for wait in [0, 3, 10, 30] {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("archive.db");
        let gone = grown(&path, 6, 12);
        let a = Archive::open(&path).unwrap();
        assert!(a.remove_session(&gone).unwrap());
        std::thread::scope(|s| {
            let sweep = s.spawn(|| a.sweep_removed(|| false));
            std::thread::sleep(Duration::from_millis(wait));
            a.reset_to_empty(&path).unwrap();
            sweep.join().unwrap().unwrap();
        });
        assert_eq!(a.stats().unwrap().sessions, 0);
        a.register_agent(&agent("test")).unwrap();
        assert!(a.import_batch(&chat("first", 72, 1)).unwrap().applied);
        drop(a);
        let a = Archive::open(&path).unwrap();
        assert_eq!(a.stats().unwrap().messages, 72);
        for name in ["gone", "second", "third"] {
            assert_eq!(found(d.path(), &words(name, 72)), Vec::<String>::new(), "{name} after {wait} ms");
        }
    }
}

/// The other process of the test below. Without the variable it does nothing.
#[test]
fn child_that_removes_and_is_killed() {
    let Ok(path) = std::env::var("ARMILLARY_KILLED_ARCHIVE") else { return };
    let a = Archive::open(Path::new(&path)).unwrap();
    println!("ready");
    a.remove_session(&chat("gone", 1, 1).sessions[0].session.id).unwrap();
    if std::env::var_os("ARMILLARY_WAIT_BEFORE_SWEEP").is_some() {
        println!("removed");
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }
    a.sweep_removed(|| false).unwrap();
}

#[test]
fn a_kill_at_any_moment_of_the_removal_leaves_a_whole_archive() {
    use std::io::{BufRead, BufReader};
    let d = tempfile::tempdir().unwrap();
    let made = d.path().join("made.db");
    let gone = grown(&made, 8, 12);
    rusqlite::Connection::open(&made).unwrap().query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())).unwrap();
    let words = words("gone", 96);
    let run = |n: usize, after: Option<Duration>, between: bool| {
        let dir = d.path().join(format!("run{n}"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("archive.db");
        std::fs::copy(&made, &path).unwrap();
        let mut command = std::process::Command::new(std::env::current_exe().unwrap());
        command
            .args(["--exact", "child_that_removes_and_is_killed", "--nocapture"])
            .env("ARMILLARY_KILLED_ARCHIVE", &path)
            .stdout(std::process::Stdio::piped());
        if between {
            command.env("ARMILLARY_WAIT_BEFORE_SWEEP", "1");
        }
        let mut child = command.spawn().unwrap();
        let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
        assert!(out.any(|l| l.unwrap().contains("ready")));
        let started = Instant::now();
        if between {
            assert!(out.any(|l| l.unwrap().contains("removed")));
        }
        match after {
            Some(after) => {
                std::thread::sleep(after);
                let _ = child.kill();
                child.wait().unwrap();
            }
            None => assert!(child.wait().unwrap().success()),
        }
        (dir, path, started.elapsed())
    };
    let (_, _, whole) = run(0, None, false);
    let (mut kept, mut removed_only, mut swept) = (0, 0, 0);
    for n in 1..=25 {
        // A fast or slow machine can put every timed kill before or after the work.
        // The last one always falls between the removal and the sweep.
        let (dir, path, _) = if n == 25 { run(n, Some(Duration::ZERO), true) } else { run(n, Some(whole * n as u32 / 22), false) };
        let at_once = found(&dir, &words).is_empty();
        let a = Archive::open(&path).unwrap();
        others_are_whole(&a, 96);
        if a.get_session(&gone).unwrap().is_some() {
            assert_eq!(a.session_messages(&gone).unwrap().len(), 96, "a chat is there whole or not at all");
            assert!(!a.session_removed(&gone).unwrap());
            assert!(a.remove_session(&gone).unwrap());
            kept += 1;
        } else if at_once {
            swept += 1;
        } else {
            removed_only += 1;
        }
        // The next start ends the work, wherever it was.
        a.sweep_removed(|| false).unwrap();
        assert_eq!(found(&dir, &words), Vec::<String>::new(), "kill {n}");
        others_are_whole(&a, 96);
        drop(a);
        sound(&path);
        std::fs::remove_dir_all(&dir).unwrap();
    }
    println!("killed before the removal: {kept}, between: {removed_only}, after the sweep: {swept}");
    assert!(removed_only > 0, "no kill came in the middle");
}
