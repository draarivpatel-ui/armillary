//! Whatever happens to the files of a session, the archive keeps every message and every token it accepted.

mod common;

use common::*;
use orrery_archive::*;
use std::collections::BTreeSet;

fn read_from(mut b: ImportBatch, path: &str, generation: u64, revision: u64) -> ImportBatch {
    b.source.source_path = path.into();
    b.source.file_identity = format!("synthetic:{path}:{generation}");
    b.source.generation = generation;
    b.source.checkpoint.revision = revision;
    b.sessions[0].session.provenance = b.source.clone();
    b
}

fn counts(b: &mut ImportBatch, tokens: &[u64], named: bool) {
    let source = b.source.clone();
    let session = &mut b.sessions[0].session;
    let observations = tokens.iter().enumerate().map(|(i, n)| UsageObservation {
        event_id: normalized_usage_id(&session.id, named.then(|| format!("u{i}")).as_deref(), &source.key(), source.generation, i as u32 + 1),
        semantics: UsageSemantics::Delta,
        input_tokens: Some(*n),
        output_tokens: Some(1),
        at: Some(1_700_000_000_000 + i as i64),
    });
    session.usage = Usage::from_observations(observations.collect()).unwrap();
}

fn cumulative(b: &mut ImportBatch, tokens: &[u64], named: bool) {
    counts(b, tokens, named);
    let session = &mut b.sessions[0].session;
    let mut observations = session.usage.observations.clone();
    for o in &mut observations {
        o.semantics = UsageSemantics::Cumulative;
    }
    session.usage = Usage::from_observations(observations).unwrap();
}

fn newer_importer(mut b: ImportBatch) -> ImportBatch {
    b.source.adapter_version = "2".into();
    b.sessions[0].session.provenance = b.source.clone();
    b
}

fn input_tokens(archive: &Archive) -> u64 {
    let page = archive.sessions_query(&SessionFilter::default()).unwrap();
    page.items.iter().map(|s| s.usage.input_tokens.unwrap_or(0)).sum()
}


fn delete(archive: &Archive, b: &ImportBatch) {
    archive
        .confirm_source_deleted(&ConfirmedSourceDeletion {
            source: b.source.clone(),
            evidence: evidence("confirmed_source_deletion"),
        })
        .unwrap();
}

fn canary(archive: &Archive, n: u32) -> usize {
    archive.search(&format!("canary{n}"), &Default::default()).unwrap().len()
}

fn usage_at(b: &mut ImportBatch, tokens: &[(u64, Option<i64>)]) {
    let source = b.source.clone();
    let session = &mut b.sessions[0].session;
    let observations = tokens.iter().enumerate().map(|(i, (n, at))| UsageObservation {
        event_id: normalized_usage_id(&session.id, Some(&format!("u{i}")), &source.key(), source.generation, i as u32 + 1),
        semantics: UsageSemantics::Cumulative,
        input_tokens: Some(*n),
        output_tokens: None,
        at: *at,
    });
    session.usage = Usage::from_observations(observations.collect()).unwrap();
}

#[test]
fn a_copy_with_more_messages_and_fewer_tokens_keeps_the_tokens() {
    for named in [true, false] {
        let archive = archive();
        let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
        counts(&mut a, &[60, 40, 50], named);
        archive.import_batch(&a).unwrap();
        let mut b = read_from(batch(4, 1, "p"), "b.jsonl", 1, 1);
        counts(&mut b, &[60], named);
        assert!(archive.import_batch(&b).unwrap().applied);
        assert_eq!(input_tokens(&archive), 150, "each count once, named {named}");
        assert!(!archive.import_batch(&b).unwrap().applied, "the same read again changes nothing");
        // The copy grows, and with it the total.
        let mut b = read_from(batch(5, 1, "p"), "b.jsonl", 1, 2);
        counts(&mut b, &[60, 40, 50, 7], named);
        archive.import_batch(&b).unwrap();
        assert!(input_tokens(&archive) >= 157, "named {named}: {}", input_tokens(&archive));
        assert_eq!(archive.search("canary5", &Default::default()).unwrap().len(), 1);
    }
}

/// Three files hold one session. The file that owns the rows is deleted, then the file the rows
/// would have been given to is read again. A message only the other live file holds must stay.
#[test]
fn a_deleted_owner_is_not_moved_into_a_survivor() {
    let archive = archive();
    let pa = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
    let pb = read_from(batch(4, 1, "p"), "b.jsonl", 1, 1);
    let (low_path, high_path, low_n, high_n) = if pa.source.key() < pb.source.key() {
        ("a.jsonl", "b.jsonl", 3u32, 4u32)
    } else {
        ("b.jsonl", "a.jsonl", 3u32, 4u32)
    };
    let low = read_from(batch(low_n, 1, "p"), low_path, 1, 1);
    let high = read_from(batch(high_n, 1, "p"), high_path, 1, 1);
    let c = read_from(batch(5, 1, "p"), "c.jsonl", 1, 1);
    archive.import_batch(&low).unwrap();
    assert!(archive.import_batch(&high).unwrap().applied);
    assert!(archive.import_batch(&c).unwrap().applied);
    delete(&archive, &c);
    assert_eq!(archive.stats().unwrap().messages, 5);

    let low2 = read_from(batch(low_n, 2, "p"), low_path, 1, 2);
    assert!(archive.import_batch(&low2).unwrap().applied);
    assert_eq!(canary(&archive, 4), 1, "the other live file still holds canary4");
    assert_eq!(canary(&archive, 1), 1);
}

/// The counts accepted from a deleted copy follow the session when the surviving file is read again.
#[test]
fn a_deleted_copy_counts_follow_the_session() {
    let archive = archive();
    let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
    counts(&mut a, &[10, 20, 30], true);
    archive.import_batch(&a).unwrap();
    let mut b = read_from(batch(4, 1, "p"), "b.jsonl", 1, 1);
    counts(&mut b, &[10, 20, 30, 40], true);
    assert!(archive.import_batch(&b).unwrap().applied);
    assert_eq!(input_tokens(&archive), 100);
    delete(&archive, &b);
    assert_eq!(input_tokens(&archive), 100);

    let mut a2 = read_from(batch(4, 2, "p"), "a.jsonl", 1, 2);
    counts(&mut a2, &[10, 20, 30], true);
    assert!(archive.import_batch(&a2).unwrap().applied);
    assert!(input_tokens(&archive) >= 100, "the file grew; the total must not shrink");
}

/// A running total without a time cannot be ordered. It must not hide a later timed total.
#[test]
fn an_untimed_running_total_does_not_hide_a_later_one() {
    const T0: i64 = 1_700_000_000_000;
    const T1: i64 = 1_700_000_001_000;
    let archive = archive();
    let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
    usage_at(&mut a, &[(100, Some(T0)), (200, Some(T1))]);
    archive.import_batch(&a).unwrap();
    assert_eq!(input_tokens(&archive), 200);
    let mut b = read_from(batch(4, 1, "p"), "b.jsonl", 1, 1);
    usage_at(&mut b, &[(100, None)]);
    assert!(archive.import_batch(&b).unwrap().applied);
    assert_eq!(input_tokens(&archive), 200);
}

/// Random histories of one session in two files: they grow, are rewritten, are copied and are read by newer importers.
#[test]
fn no_accepted_message_is_lost_in_random_histories() {
    let mut seed = 20_261_224_u64;
    let mut random = move |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    for history in 0..120 {
        let archive = archive();
        let mut accepted = BTreeSet::new();
        // What each file holds now: the words of its messages, its generation, revision and importer.
        let mut files = [(Vec::<String>::new(), 1_u64, 0_u64, 1_u64), (Vec::new(), 1, 0, 1)];
        let mut log = Vec::new();
        for step in 0..10 {
            let f = random(2) as usize;
            let what = random(6);
            match what {
                0 if step > 0 => files[f].0 = files[1 - f].0.clone(),
                1 => {
                    let n = files[f].0.len() as u64 + random(2);
                    files[f].0 = (0..n).map(|i| format!("new{history}x{step}x{i}")).collect();
                }
                2 => files[f].3 += 1,
                _ => {}
            }
            if what != 2 || files[f].0.is_empty() {
                let word = format!("word{history}x{step}");
                files[f].0.push(word);
            }
            // A file with other content is a new generation; a longer one with the same start goes on.
            if what < 2 {
                files[f].1 += 1;
            }
            files[f].2 += 1;
            let (words, generation, revision, importer) = files[f].clone();
            let has_name = random(3) > 0;
            log.push(format!("{step}: file {f} {words:?} generation {generation} importer {importer} named {has_name}"));
            let mut b = batch(words.len() as u32, 1, "p");
            b.source.adapter_version = importer.to_string();
            b.source.checkpoint.digest = stable_id("digest", &[&words.join(" ")]);
            let mut b = read_from(b, if f == 0 { "a.jsonl" } else { "b.jsonl" }, generation, revision);
            let key = b.source.key();
            let path = b.source.source_path.clone();
            let session = &mut b.sessions[0];
            session.session.native_id = has_name.then(|| "1".into());
            session.session.id = normalized_session_id(&b.source.store.id, session.session.native_id.as_deref(), &path);
            for (m, word) in session.messages.iter_mut().zip(&words) {
                m.session_id = session.session.id.clone();
                m.native_id = None;
                m.id = normalized_message_id(&m.session_id, None, &key, generation, m.seq);
                m.blocks = vec![ContentBlock::Text { text: word.clone() }];
            }
            // A refused import changes nothing; the words of an accepted one are in the archive from now on.
            if archive.import_batch(&b).is_ok_and(|o| o.applied) {
                accepted.extend(words);
            }
            let page = archive.sessions_query(&SessionFilter::default()).unwrap();
            let stored: BTreeSet<_> = page.items.iter()
                .flat_map(|s| archive.session_messages(&s.id).unwrap())
                .map(|m| m.blocks[0].search_text())
                .collect();
            let lost: Vec<_> = accepted.difference(&stored).collect();
            assert!(lost.is_empty(), "lost {lost:?}\n{}", log.join("\n"));
        }
    }
}

#[derive(Clone)]
struct RandomFile {
    words: Vec<(String, u64)>,
    generation: u64,
    revision: u64,
    alive: bool,
    accepted: Option<ImportBatch>,
}

fn random_file_batch(words: &[(String, u64)], path: &str, generation: u64, revision: u64) -> ImportBatch {
    let mut b = batch(words.len() as u32, 1, "p");
    let key = words.iter().map(|(_, n)| n.to_string()).collect::<Vec<_>>().join("-");
    b.source.checkpoint.digest = stable_id("digest", &[&key]);
    let mut b = read_from(b, path, generation, revision);
    let source_key = b.source.key();
    let session = &mut b.sessions[0];
    for (m, (word, serial)) in session.messages.iter_mut().zip(words) {
        let native = format!("event{serial}");
        m.session_id = session.session.id.clone();
        m.native_id = Some(native.clone());
        m.id = stable_message_id(&m.session_id, &native);
        m.blocks = vec![ContentBlock::Text { text: word.clone() }];
    }
    let observations = words.iter().enumerate().map(|(i, (_, serial))| UsageObservation {
        event_id: normalized_usage_id(&session.session.id, Some(&format!("usage{serial}")), &source_key, generation, i as u32 + 1),
        semantics: UsageSemantics::Delta,
        input_tokens: Some(1),
        output_tokens: None,
        at: Some(1_700_000_000_000 + *serial as i64 * 1_000),
    });
    session.session.usage = Usage::from_observations(observations.collect()).unwrap();
    b
}

/// Two live copies grow, are rewritten, copied, deleted and read again in random order. The simple model
/// is the archive itself reduced to two rules: an accepted event stays while one live file has the session,
/// and everything goes when the last live file is confirmed deleted.
#[test]
fn no_accepted_message_or_token_is_lost_in_random_histories_with_deletions() {
    let mut seed = 20_261_225_u64;
    let mut random = move |n: u64| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % n
    };
    for _history in 0..200 {
        let archive = archive();
        let mut expected = BTreeSet::new();
        let mut files = [
            RandomFile { words: Vec::new(), generation: 1, revision: 0, alive: true, accepted: None },
            RandomFile { words: Vec::new(), generation: 1, revision: 0, alive: true, accepted: None },
        ];
        let mut serial = 0_u64;
        let mut log = Vec::new();
        for step in 0..14 {
            let f = random(2) as usize;
            let other_words = files[1 - f].words.clone();
            let other_live = files[1 - f].alive && files[1 - f].accepted.is_some();
            let action = random(12);
            let mut deleted = false;
            let mut what = "read";
            if !files[f].alive {
                files[f].alive = true;
                files[f].generation += 1;
                files[f].revision = 0;
                files[f].words = if random(2) == 0 { other_words.clone() } else { Vec::new() };
                what = "recreate";
            } else {
                match action {
                    0..=3 => {
                        for _ in 0..=random(1) {
                            serial += 1;
                            files[f].words.push((format!("w{serial}"), serial));
                        }
                        what = "grow";
                    }
                    4 => {
                        files[f].words = other_words.clone();
                        if files[f].words.is_empty() {
                            serial += 1;
                            files[f].words.push((format!("w{serial}"), serial));
                        }
                        files[f].generation += 1;
                        files[f].revision = 0;
                        what = "copy";
                    }
                    5 => {
                        let keep = (random(files[f].words.len() as u64 + 1) as usize).min(files[f].words.len());
                        let mut words = files[f].words[..keep].to_vec();
                        serial += 1;
                        words.push((format!("w{serial}"), serial));
                        files[f].words = words;
                        files[f].generation += 1;
                        files[f].revision = 0;
                        what = "rewrite";
                    }
                    6 if files[f].accepted.is_some() => {
                        let accepted = files[f].accepted.clone().unwrap();
                        archive
                            .confirm_source_deleted(&ConfirmedSourceDeletion {
                                source: accepted.source.clone(),
                                evidence: evidence("confirmed_source_deletion"),
                            })
                            .unwrap();
                        files[f].alive = false;
                        files[f].accepted = None;
                        deleted = true;
                        if !other_live {
                            expected.clear();
                        }
                        what = "delete";
                    }
                    7 if files[f].words.len() > 1 => {
                        files[f].words.pop();
                        files[f].generation += 1;
                        files[f].revision = 0;
                        what = "shorten";
                    }
                    _ => {}
                }
            }
            if !deleted {
                files[f].revision += 1;
                let file = files[f].clone();
                let path = if f == 0 { "random-a.jsonl" } else { "random-b.jsonl" };
                let b = random_file_batch(&file.words, path, file.generation, file.revision);
                let outcome = archive.import_batch(&b);
                if outcome.as_ref().is_ok_and(|o| o.applied) {
                    expected.extend(file.words.iter().map(|(word, _)| word.clone()));
                    files[f].accepted = Some(b);
                }
                log.push(format!("{step}: file {f} {what} action {action} outcome {outcome:?} words {:?}", file.words));
            } else {
                log.push(format!("{step}: file {f} delete other_live {other_live}"));
            }
            let page = archive.sessions_query(&SessionFilter::default()).unwrap();
            let stored: BTreeSet<_> = page.items.iter()
                .flat_map(|s| archive.session_messages(&s.id).unwrap())
                .map(|m| m.blocks[0].search_text())
                .collect();
            assert_eq!(stored, expected, "messages differ\n{}", log.join("\n"));
            assert_eq!(input_tokens(&archive), expected.len() as u64, "tokens differ\n{}", log.join("\n"));
        }
    }
}

#[test]
fn a_copy_that_is_deleted_leaves_the_session_to_the_other_file() {
    let archive = archive();
    let a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
    let b = read_from(batch(4, 1, "p"), "b.jsonl", 1, 1);
    archive.import_batch(&a).unwrap();
    archive.import_batch(&b).unwrap();
    let delete = |b: &ImportBatch| {
        archive
            .confirm_source_deleted(&ConfirmedSourceDeletion {
                source: b.source.clone(),
                evidence: evidence("confirmed_source_deletion"),
            })
            .unwrap();
    };
    delete(&b);
    for n in 1..=3 {
        assert_eq!(archive.search(&format!("canary{n}"), &Default::default()).unwrap().len(), 1, "canary{n}");
    }
    // The file that is left grows, and is read as before.
    let grown = read_from(batch(5, 1, "p"), "a.jsonl", 1, 2);
    assert!(archive.import_batch(&grown).unwrap().applied);
    assert_eq!(archive.search("canary5", &Default::default()).unwrap().len(), 1);
    assert_eq!(archive.search("canary1", &Default::default()).unwrap().len(), 1);
    // With the last file the session goes too.
    delete(&grown);
    assert_eq!(archive.sessions_query(&SessionFilter::default()).unwrap().total, 0);
    assert_eq!(archive.search("canary1", &Default::default()).unwrap().len(), 0);
}

#[test]
fn a_copy_with_an_older_running_total_keeps_the_latest() {
    for named in [true, false] {
        for upgraded in [false, true] {
            let archive = archive();
            let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
            cumulative(&mut a, &[100, 200], named);
            archive.import_batch(&a).unwrap();
            let mut b = read_from(batch(4, 1, "p"), "b.jsonl", 1, 1);
            if upgraded {
                b = newer_importer(b);
            }
            cumulative(&mut b, &[100], named);
            assert!(archive.import_batch(&b).unwrap().applied);
            assert_eq!(input_tokens(&archive), 200, "named {named}, upgraded {upgraded}");
            assert!(!archive.import_batch(&b).unwrap().applied, "the same read again changes nothing");
        }
    }
}

/// An older importer counted a reply three times, at one time. The newer one is right, also for a copy.
#[test]
fn a_newer_importer_still_corrects_what_was_counted_twice() {
    let archive = archive();
    let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
    counts(&mut a, &[50, 50, 50], false);
    let session = &mut a.sessions[0].session;
    let mut observations = session.usage.observations.clone();
    for o in &mut observations {
        o.at = Some(1_700_000_000_000);
    }
    session.usage = Usage::from_observations(observations).unwrap();
    archive.import_batch(&a).unwrap();
    let mut b = newer_importer(read_from(batch(4, 1, "p"), "b.jsonl", 1, 1));
    counts(&mut b, &[50], false);
    archive.import_batch(&b).unwrap();
    assert_eq!(input_tokens(&archive), 50);
}

#[test]
fn the_session_that_was_taken_for_another_leaves_its_tokens() {
    let archive = archive();
    let mut old = read_from(batch(2, 1, "p"), "a.jsonl", 1, 1);
    let session = &mut old.sessions[0];
    session.session.native_id = None;
    session.session.id = normalized_session_id(&old.source.store.id, None, "a.jsonl");
    for m in &mut session.messages {
        m.session_id = session.session.id.clone();
        m.id = stable_message_id(&m.session_id, m.native_id.as_deref().unwrap());
    }
    counts(&mut old, &[100], true);
    archive.import_batch(&old).unwrap();
    let new = newer_importer(read_from(batch(2, 1, "p"), "a.jsonl", 1, 2));
    assert!(archive.import_batch(&new).unwrap().applied);
    assert_eq!(archive.sessions_query(&SessionFilter::default()).unwrap().total, 1);
    assert_eq!(input_tokens(&archive), 100);
    assert!(!archive.import_batch(&new).unwrap().applied, "the same read again changes nothing");
    // The next read of the file keeps them as well.
    let next = newer_importer(read_from(batch(3, 1, "p"), "a.jsonl", 1, 3));
    archive.import_batch(&next).unwrap();
    assert_eq!(input_tokens(&archive), 100);
}

/// Counts without ids of their own: (tokens, milliseconds after the start).
fn counts_at(b: &mut ImportBatch, semantics: UsageSemantics, list: &[(u64, i64)]) {
    let source = b.source.clone();
    let session = &mut b.sessions[0].session;
    let observations = list.iter().enumerate().map(|(i, (n, at))| UsageObservation {
        event_id: normalized_usage_id(&session.id, None, &source.key(), source.generation, i as u32 + 1),
        semantics,
        input_tokens: Some(*n),
        output_tokens: Some(1),
        at: Some(1_700_000_000_000 + at),
    });
    session.usage = Usage::from_observations(observations.collect()).unwrap();
}

fn without_message_ids(b: &mut ImportBatch) {
    let source = b.source.clone();
    for m in &mut b.sessions[0].messages {
        m.native_id = None;
        m.id = normalized_message_id(&m.session_id, None, &source.key(), source.generation, m.seq);
    }
}

/// The older importer counted each reply three times. Its file was replaced once, so its counts were kept
/// apart. They must not come back when the session goes on in another folder.
#[test]
fn counts_of_an_older_importer_do_not_come_back_with_a_moved_file() {
    use UsageSemantics::Delta;
    let archive = archive();
    for (n, generation) in [(3, 1), (4, 2)] {
        let mut old = read_from(batch(n, 1, "p"), "a.jsonl", generation, 1);
        counts_at(&mut old, Delta, &[(50, 1), (50, 1), (50, 1)]);
        archive.import_batch(&old).unwrap();
    }
    let mut new = newer_importer(read_from(batch(4, 1, "p"), "a.jsonl", 2, 2));
    counts_at(&mut new, Delta, &[(50, 1)]);
    archive.import_batch(&new).unwrap();
    assert_eq!(input_tokens(&archive), 50);
    for (n, revision) in [(5, 1), (6, 2)] {
        let mut moved = newer_importer(read_from(batch(n, 1, "p"), "b.jsonl", 1, revision));
        counts_at(&mut moved, Delta, &[(50, 1)]);
        assert!(archive.import_batch(&moved).unwrap().applied);
        assert_eq!(input_tokens(&archive), 50, "revision {revision}");
        assert!(!archive.import_batch(&moved).unwrap().applied, "the same read again changes nothing");
    }
}

/// The clock is set back between two running totals. The order in the file says which one is the last.
#[test]
fn a_clock_that_was_set_back_does_not_bring_back_an_older_total() {
    use UsageSemantics::Cumulative;
    for path in ["a.jsonl", "b.jsonl"] {
        let archive = archive();
        let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
        counts_at(&mut a, Cumulative, &[(100, 9_000), (250, 10)]);
        archive.import_batch(&a).unwrap();
        // The file is replaced or moved, first without its last total, then with a newer one.
        let generation = if path == "a.jsonl" { 2 } else { 1 };
        let mut b = read_from(batch(4, 1, "p"), path, generation, 1);
        counts_at(&mut b, Cumulative, &[(100, 9_000)]);
        assert!(archive.import_batch(&b).unwrap().applied);
        assert_eq!(input_tokens(&archive), 250, "{path}");
        let mut b = read_from(batch(5, 1, "p"), path, generation, 2);
        counts_at(&mut b, Cumulative, &[(100, 9_000), (250, 10), (400, 20)]);
        assert!(archive.import_batch(&b).unwrap().applied);
        assert_eq!(input_tokens(&archive), 400, "{path}");
        assert!(!archive.import_batch(&b).unwrap().applied, "the same read again changes nothing");
    }
}

/// Codex writes a count as a record of its own. A backup can have every message and not the last count.
#[test]
fn a_replaced_file_with_the_same_messages_and_fewer_counts_keeps_the_tokens() {
    use UsageSemantics::{Cumulative, Delta};
    for (semantics, total) in [(Delta, 160), (Cumulative, 100)] {
        let archive = archive();
        let mut a = read_from(batch(3, 1, "p"), "a.jsonl", 1, 1);
        without_message_ids(&mut a);
        counts_at(&mut a, semantics, &[(60, 1), (100, 2)]);
        archive.import_batch(&a).unwrap();
        let mut b = read_from(batch(3, 1, "p"), "a.jsonl", 2, 1);
        without_message_ids(&mut b);
        counts_at(&mut b, semantics, &[(60, 1)]);
        assert!(archive.import_batch(&b).unwrap().applied);
        assert_eq!(input_tokens(&archive), total, "{semantics:?}");
        assert!(!archive.import_batch(&b).unwrap().applied, "the same read again changes nothing");
        // The session goes on in the file that was brought back.
        let mut b = read_from(batch(4, 1, "p"), "a.jsonl", 2, 2);
        without_message_ids(&mut b);
        counts_at(&mut b, semantics, &[(60, 1), (200, 3)]);
        assert!(archive.import_batch(&b).unwrap().applied);
        assert_eq!(input_tokens(&archive), if semantics == Delta { 360 } else { 200 });
    }
}

/// A count without an id is named after its file. Two copies that are deleted one after the other name the
/// same count twice.
#[test]
fn two_deleted_copies_do_not_count_an_event_twice() {
    use UsageSemantics::Delta;
    for paths in [["a", "b", "c"], ["a", "c", "b"], ["b", "a", "c"], ["b", "c", "a"], ["c", "a", "b"], ["c", "b", "a"]] {
        let archive = archive();
        let read = |path: &str, n: u32, revision: u64, list: &[(u64, i64)]| {
            let mut b = read_from(batch(n, 1, "p"), path, 1, revision);
            counts_at(&mut b, Delta, list);
            assert!(archive.import_batch(&b).unwrap().applied);
            b
        };
        let first = read(paths[0], 3, 1, &[(10, 1), (20, 2)]);
        let second = read(paths[1], 3, 1, &[(10, 1), (20, 2)]);
        delete(&archive, &second);
        read(paths[2], 4, 1, &[(10, 1), (20, 2), (5, 3)]);
        delete(&archive, &first);
        assert_eq!(input_tokens(&archive), 35, "{paths:?}");
        read(paths[2], 5, 2, &[(10, 1), (20, 2), (5, 3), (1, 4)]);
        assert_eq!(input_tokens(&archive), 36, "{paths:?}");
    }
}

/// Two files have different messages of one session, and no two of them at one place.
#[test]
fn a_file_with_other_messages_of_a_session_does_not_take_its_tokens() {
    use UsageSemantics::Delta;
    let archive = archive();
    let mut a = read_from(batch(4, 1, "p"), "a.jsonl", 1, 1);
    without_message_ids(&mut a);
    a.sessions[0].messages.remove(0);
    counts_at(&mut a, Delta, &[(60, 1), (100, 2)]);
    archive.import_batch(&a).unwrap();
    let mut b = read_from(batch(1, 1, "p"), "b.jsonl", 1, 1);
    without_message_ids(&mut b);
    counts_at(&mut b, Delta, &[(5, 9)]);
    assert!(archive.import_batch(&b).unwrap().applied);
    assert_eq!((canary(&archive, 1), canary(&archive, 4)), (1, 1));
    assert_eq!(input_tokens(&archive), 165);
    assert!(!archive.import_batch(&b).unwrap().applied, "the same read again changes nothing");
}

/// A backup ends with a token count. The resumed file has more messages but lacks that count.
#[test]
fn a_shorter_copy_read_last_still_contributes_its_token_counts() {
    for named in [true, false] {
        for usage in [counts, cumulative] {
            let archive = archive();
            let mut long = read_from(batch(4, 1, "p"), "long.jsonl", 1, 1);
            usage(&mut long, &[60], named);
            let mut short = read_from(batch(3, 1, "p"), "short.jsonl", 1, 1);
            usage(&mut short, &[60, 100], named);
            let expected = &short.sessions[0].session.usage;
            assert!(archive.import_batch(&long).unwrap().applied);
            assert!(archive.import_batch(&short).unwrap().applied);

            let id = &long.sessions[0].session.id;
            let saved = archive.get_session(id).unwrap().unwrap();
            assert_eq!(saved.usage.input_tokens, expected.input_tokens);
            assert_eq!(saved.usage.output_tokens, expected.output_tokens);
            assert_eq!(saved.usage.observations.len(), 2);
            assert_eq!(saved.provenance, long.source);
            assert_eq!(archive.source_totals(&long.source.key()).unwrap(), (1, 4));
            assert_eq!(archive.source_totals(&short.source.key()).unwrap(), (1, 0));
            assert_eq!(canary(&archive, 4), 1);
            for copy in [&long, &short] {
                assert_eq!(archive.import_batch(copy).unwrap().reason.as_deref(), Some("replay"));
            }

            // The owner grows, first without the count, then with it.
            for (n, tokens) in [(5, vec![60]), (6, vec![60, 100])] {
                let mut grown = read_from(batch(n, 1, "p"), "long.jsonl", 1, u64::from(n - 3));
                usage(&mut grown, &tokens, named);
                assert!(archive.import_batch(&grown).unwrap().applied);
                let got = archive.get_session(id).unwrap().unwrap().usage;
                assert_eq!(got.input_tokens, expected.input_tokens);
                assert_eq!(got.observations.len(), 2);
                assert_eq!(canary(&archive, n), 1);
            }
        }
    }
}

#[test]
fn a_shorter_copy_keeps_the_counts_of_an_earlier_file_too() {
    use UsageSemantics::Delta;
    let archive = archive();
    let mut first = read_from(batch(2, 1, "p"), "first.jsonl", 1, 1);
    counts_at(&mut first, Delta, &[(10, 1), (20, 2)]);
    let mut owner = read_from(batch(4, 1, "p"), "owner.jsonl", 1, 1);
    counts_at(&mut owner, Delta, &[(10, 1), (30, 3)]);
    let mut copy = read_from(batch(3, 1, "p"), "copy.jsonl", 1, 1);
    counts_at(&mut copy, Delta, &[(10, 1), (20, 2), (40, 4)]);
    for file in [&first, &owner, &copy] {
        assert!(archive.import_batch(file).unwrap().applied);
    }
    assert_eq!(input_tokens(&archive), 100);
    assert_eq!(archive.import_batch(&owner).unwrap().reason.as_deref(), Some("replay"));
    let mut grown = read_from(batch(5, 1, "p"), "owner.jsonl", 1, 2);
    counts_at(&mut grown, Delta, &[(10, 1), (30, 3), (40, 4), (50, 5)]);
    assert!(archive.import_batch(&grown).unwrap().applied);
    assert_eq!(input_tokens(&archive), 150);
}

/// Codex writes counts as records of their own, so a copy can add to a session whose messages another file owns.
/// Those counts say nothing about the size of that other file.
#[test]
fn counts_of_a_copy_do_not_make_a_newer_reading_of_the_owner_look_truncated() {
    use UsageSemantics::Delta;
    for owner_first in [true, false] {
        let archive = archive();
        // The older importer also counts the records between the messages.
        let read = |n: u32, path: &str, revision: u64, list: &[(u64, i64)]| {
            let mut b = read_from(batch(n, 1, "p"), path, 1, revision);
            counts_at(&mut b, Delta, list);
            b
        };
        let mut owner = read(4, "owner.jsonl", 1, &[(60, 1), (70, 2)]);
        owner.source.checkpoint.records = 100;
        owner.sessions[0].session.provenance = owner.source.clone();
        for m in &mut owner.sessions[0].messages {
            m.seq *= 2;
        }
        let mut copy = read(3, "copy.jsonl", 1, &[(60, 1), (100, 3)]);
        for m in &mut copy.sessions[0].messages {
            m.seq *= 2;
        }
        let files = if owner_first { [&owner, &copy] } else { [&copy, &owner] };
        for file in files {
            assert!(archive.import_batch(file).unwrap().applied);
        }
        assert_eq!(input_tokens(&archive), 230);

        let key = owner.source.key();
        let holds = |b: &ImportBatch| archive.reading_holds_accepted(&key, 1, &b.sessions).unwrap();
        assert!(!holds(&newer_importer(read(5, "owner.jsonl", 2, &[(60, 1)]))), "a count of its own is gone");
        let newer = newer_importer(read(5, "owner.jsonl", 2, &[(60, 1), (70, 2)]));
        assert!(holds(&newer), "owner first {owner_first}");
        assert!(archive.import_batch(&newer).unwrap().applied);
        assert_eq!(canary(&archive, 5), 1);
        // The newer importer reads the copy as well, and its count is back.
        assert!(archive.import_batch(&newer_importer(read(3, "copy.jsonl", 2, &[(60, 1), (100, 3)]))).unwrap().applied);
        assert_eq!(input_tokens(&archive), 230);
        assert_eq!(archive.import_batch(&newer).unwrap().reason.as_deref(), Some("replay"));
    }
}

/// Two files with the same messages: the one that counted more itself owns them.
#[test]
fn counts_of_a_copy_do_not_decide_which_file_owns_the_messages() {
    use UsageSemantics::Delta;
    let archive = archive();
    let mut files = vec![];
    for (path, n, list) in [("a", 3, &[(60, 1)][..]), ("b", 2, &[(100, 2)]), ("c", 3, &[(60, 1), (30, 3)])] {
        let mut b = read_from(batch(n, 1, "p"), path, 1, 1);
        counts_at(&mut b, Delta, list);
        assert!(archive.import_batch(&b).unwrap().applied);
        files.push(b);
    }
    assert_eq!(input_tokens(&archive), 190);
    let id = &files[0].sessions[0].session.id;
    assert_eq!(archive.get_session(id).unwrap().unwrap().provenance, files[2].source);
}

#[test]
fn a_copy_that_is_read_often_keeps_each_count_once() {
    for named in [true, false] {
        for (usage, total) in [(counts as fn(&mut ImportBatch, &[u64], bool), 210), (cumulative, 20)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("archive.db");
            let archive = Archive::open(&path).unwrap();
            archive.register_agent(&agent("test")).unwrap();
            let mut owner = read_from(batch(4, 1, "p"), "owner.jsonl", 1, 1);
            usage(&mut owner, &[1], named);
            archive.import_batch(&owner).unwrap();
            let tokens: Vec<u64> = (1..=20).collect();
            for n in 1..=tokens.len() {
                let mut copy = read_from(batch(3, 1, "p"), "copy.jsonl", 1, n as u64);
                usage(&mut copy, &tokens[..n], named);
                assert!(archive.import_batch(&copy).unwrap().applied);
                assert_eq!(archive.import_batch(&owner).unwrap().reason.as_deref(), Some("replay"));
            }
            assert_eq!(input_tokens(&archive), total);
            let kept: String = rusqlite::Connection::open(&path)
                .unwrap()
                .query_row("SELECT group_concat(payload) FROM earlier_usage", [], |r| r.get(0))
                .unwrap();
            assert_eq!(kept.matches("\"event_id\"").count(), 20, "named {named}");
        }
    }
}

/// Both files have a count, and then the owner is written again without it. The copy did not change.
#[test]
fn a_count_that_the_copy_still_has_stays_when_the_owner_loses_it() {
    use UsageSemantics::{Cumulative, Delta};
    for (semantics, total) in [(Delta, 160), (Cumulative, 100)] {
        let archive = archive();
        let read = |n: u32, path: &str, revision: u64, list: &[(u64, i64)]| {
            let mut b = read_from(batch(n, 1, "p"), path, 1, revision);
            counts_at(&mut b, semantics, list);
            assert!(archive.import_batch(&b).unwrap().applied);
            b
        };
        read(3, "owner.jsonl", 1, &[(60, 1), (100, 2)]);
        let copy = read(2, "copy.jsonl", 1, &[(60, 1), (100, 2)]);
        assert_eq!(input_tokens(&archive), total);
        let owner = read(4, "owner.jsonl", 2, &[(60, 1)]);
        assert_eq!(input_tokens(&archive), total, "{semantics:?}");
        for file in [&owner, &copy] {
            assert_eq!(archive.import_batch(file).unwrap().reason.as_deref(), Some("replay"));
        }
    }
}

/// Schema 3 and older did not keep the counts of a replaced file apart. A copy does not change what the
/// owner is compared with when it is read again.
#[test]
fn a_copy_joins_a_session_of_an_archive_that_kept_no_counts_apart() {
    use UsageSemantics::Delta;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let archive = Archive::open(&path).unwrap();
    archive.register_agent(&agent("test")).unwrap();
    let read = |n: u32, path: &str, generation: u64, list: &[(u64, i64)]| {
        let mut b = read_from(batch(n, 1, "p"), path, generation, 1);
        counts_at(&mut b, Delta, list);
        assert!(archive.import_batch(&b).unwrap().applied);
        b
    };
    read(3, "owner.jsonl", 1, &[(60, 1), (70, 2)]);
    let owner = read(4, "owner.jsonl", 2, &[(60, 1), (80, 4)]);
    rusqlite::Connection::open(&path).unwrap().execute("DELETE FROM earlier_usage", []).unwrap();
    read(3, "copy.jsonl", 1, &[(60, 1), (100, 3)]);
    assert_eq!(input_tokens(&archive), 310);
    assert_eq!(archive.import_batch(&owner).unwrap().reason.as_deref(), Some("replay"));
}

fn upgraded(b: ImportBatch, newer: bool) -> ImportBatch {
    if newer { newer_importer(b) } else { b }
}

/// Everything the table of kept counts holds, as text.
fn kept_rows(path: &std::path::Path) -> Vec<String> {
    let conn = rusqlite::Connection::open(path).unwrap();
    let mut rows = conn.prepare("SELECT payload FROM earlier_usage ORDER BY source_key").unwrap();
    let rows = rows.query_map([], |r| r.get(0)).unwrap();
    rows.map(|row| row.unwrap()).collect()
}

/// An archive of schema 4 can have a row for each file of a session, from importers of different versions.
#[test]
fn kept_counts_of_another_importer_version_stay_when_the_session_is_read_again() {
    use UsageSemantics::Delta;
    for owner_newer in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("archive.db");
        let archive = Archive::open(&path).unwrap();
        archive.register_agent(&agent("test")).unwrap();
        let read = |n: u32, revision: u64| {
            let mut b = upgraded(read_from(batch(n, 1, "p"), "a.jsonl", 1, revision), owner_newer);
            counts_at(&mut b, Delta, &[(60, 1)]);
            b
        };
        let owner = read(3, 1);
        archive.import_batch(&owner).unwrap();
        let row = |file: &str, version: &str, tokens: u64| {
            let id = &owner.sessions[0].session.id;
            let payload = format!(
                r#"{{"adapter_version":"{version}","observations":[{{"event_id":"{file}","semantics":"delta","input_tokens":{tokens},"output_tokens":1,"at":{tokens}}}]}}"#
            );
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute("INSERT INTO earlier_usage VALUES(?1,?2,?3)", [file, id, &payload]).unwrap();
        };
        row(&owner.source.key(), "1", 700);
        row("another file", "2", 800);
        drop(archive);
        let archive = Archive::open(&path).unwrap();
        for file in [read(4, 2), read(5, 3)] {
            assert!(archive.import_batch(&file).unwrap().applied);
            assert_eq!(archive.import_batch(&file).unwrap().reason.as_deref(), Some("replay"));
            assert_eq!(input_tokens(&archive), if owner_newer { 860 } else { 760 });
        }
        let kept = kept_rows(&path).concat();
        assert!(kept.contains(":700,") && kept.contains(":800,"), "{kept}");
    }
}

/// A copy lost a count that only the older importer had read from it.
#[test]
fn a_count_only_an_older_importer_read_from_a_copy_stays_in_the_archive() {
    use UsageSemantics::Delta;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let archive = Archive::open(&path).unwrap();
    archive.register_agent(&agent("test")).unwrap();
    let read = |n: u32, path: &str, generation: u64, revision: u64, newer: bool, list: &[(u64, i64)]| {
        let mut b = upgraded(read_from(batch(n, 1, "p"), path, generation, revision), newer);
        counts_at(&mut b, Delta, list);
        assert!(archive.import_batch(&b).unwrap().applied);
    };
    read(4, "owner.jsonl", 1, 1, false, &[(60, 1)]);
    read(3, "copy.jsonl", 1, 1, false, &[(60, 1), (70, 2), (100, 3)]);
    read(3, "copy.jsonl", 2, 1, false, &[(60, 1), (70, 2)]);
    assert_eq!(input_tokens(&archive), 230);
    read(4, "owner.jsonl", 1, 2, true, &[(60, 1)]);
    read(3, "copy.jsonl", 2, 2, true, &[(60, 1), (70, 2)]);
    assert_eq!(input_tokens(&archive), 130);
    assert!(kept_rows(&path).concat().contains(":100,"));
}

/// The next version of an importer can count in another way, and it can read the copy first.
#[test]
fn a_copy_with_another_kind_of_counter_leaves_the_total_of_the_owner() {
    use UsageSemantics::{Cumulative, Delta};
    for (owner_kind, copy_kind) in [(Delta, Cumulative), (Cumulative, Delta)] {
        let archive = archive();
        let read = |n: u32, path: &str, revision: u64, newer: bool, kind, list: &[(u64, i64)]| {
            let mut b = upgraded(read_from(batch(n, 1, "p"), path, 1, revision), newer);
            counts_at(&mut b, kind, list);
            assert!(archive.import_batch(&b).unwrap().applied);
        };
        read(4, "owner.jsonl", 1, false, owner_kind, &[(60, 1)]);
        read(3, "copy.jsonl", 1, true, copy_kind, &[(60, 1), (100, 2)]);
        assert_eq!(input_tokens(&archive), 60);
        // Now the owner is read by the same version, and the count of the copy joins it.
        read(4, "owner.jsonl", 2, true, copy_kind, &[(60, 1)]);
        assert_eq!(input_tokens(&archive), if copy_kind == Delta { 160 } else { 100 });
    }
}

/// Each import looks for the kept counts of its session, and most have none or the same as before.
#[test]
fn kept_counts_are_found_by_session_and_written_only_when_they_change() {
    use UsageSemantics::Delta;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("archive.db");
    let archive = Archive::open(&path).unwrap();
    assert_eq!(archive.schema_version().unwrap(), 5, "released versions still open the archive");
    archive.register_agent(&agent("test")).unwrap();
    let read = |n: u32, path: &str, revision: u64, list: &[(u64, i64)]| {
        let mut b = read_from(batch(n, 1, "p"), path, 1, revision);
        counts_at(&mut b, Delta, list);
        assert!(archive.import_batch(&b).unwrap().applied);
    };
    let conn = rusqlite::Connection::open(&path).unwrap();
    let row = || conn.query_row("SELECT rowid FROM earlier_usage", [], |r| r.get::<_, i64>(0)).unwrap();
    read(4, "owner.jsonl", 1, &[(60, 1)]);
    read(3, "copy.jsonl", 1, &[(100, 2)]);
    // A row that is written again gets another number.
    conn.execute("UPDATE earlier_usage SET rowid=7", []).unwrap();
    read(5, "owner.jsonl", 2, &[(60, 1), (70, 3)]);
    read(3, "copy.jsonl", 2, &[(100, 2)]);
    assert_eq!((row(), input_tokens(&archive)), (7, 230));
    let plan: String = conn
        .query_row("EXPLAIN QUERY PLAN SELECT payload FROM earlier_usage WHERE session_id=''", [], |r| r.get(3))
        .unwrap();
    assert!(plan.starts_with("SEARCH"), "{plan}");
}

/// The file that owned the messages is the copy now, and nobody read it again.
#[test]
fn a_count_of_the_former_owner_stays_when_the_new_one_loses_it() {
    use UsageSemantics::Delta;
    let archive = archive();
    for (n, path, revision, list) in
        [(3, "a", 1, &[(60, 1), (100, 2)][..]), (4, "b", 1, &[(60, 1), (100, 2)]), (5, "b", 2, &[(60, 1)])]
    {
        let mut b = read_from(batch(n, 1, "p"), path, 1, revision);
        counts_at(&mut b, Delta, list);
        assert!(archive.import_batch(&b).unwrap().applied);
        assert_eq!(input_tokens(&archive), 160);
    }
}
