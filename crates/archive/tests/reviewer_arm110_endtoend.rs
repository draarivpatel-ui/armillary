//! Reviewer evidence for PR 110: archives first written by the real released 0.1.8 code,
//! then read and imported again by this head. The input archives are written by
//! reviewer_v018_write.rs in the proof workflow.

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_archive::{Archive, ContentBlock, ImportOutcome, ReadStatus, SessionFilter};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn fixture(case: &str) -> PathBuf {
    Path::new("/tmp/arm110-review/inputs").join(case)
}

fn archive_path(case: &str) -> PathBuf {
    Path::new("/tmp/arm110-review/archives").join(format!("{case}.sqlite3"))
}

/// Align a fixture batch with the checkpoint the archive already accepted, as the app's importer does.
/// Fixture contexts always start at generation/revision 1; a real second scan of unchanged bytes under a
/// newer adapter is the next revision of the same generation, not a replay.
fn import_current_reading(archive: &Archive, fixture_dir: &Path) -> Vec<Result<ImportOutcome, String>> {
    let adapter = get_builtin_adapter("hermes-agent-cli").unwrap();
    let batches = AdapterEngine::fixture_batches(&adapter, fixture_dir).unwrap();
    let mut outcomes = Vec::new();
    for mut batch in batches {
        assert_eq!(batch.read_status, ReadStatus::Complete, "current fixture read failed: {:?}", batch.diagnostics);
        let key = batch.source.key();
        if let Some(old) = archive.source_checkpoint(&key).unwrap() {
            let file_unchanged = batch.source.adapter_version == old.adapter_version
                && batch.source.checkpoint.offset == old.checkpoint.offset
                && batch.source.checkpoint.records == old.checkpoint.records
                && batch.source.checkpoint.digest == old.checkpoint.digest
                && batch.source.file_identity == old.file_identity;
            if file_unchanged {
                batch.source.generation = old.generation;
                batch.source.checkpoint.revision = old.checkpoint.revision;
            } else {
                let shorter = batch.source.checkpoint.offset < old.checkpoint.offset
                    || batch.source.checkpoint.records < old.checkpoint.records;
                let rotated_or_truncated = (batch.source.file_identity != old.file_identity || shorter)
                    && !(batch.source.adapter_version != old.adapter_version
                        && archive.reading_holds_accepted(&key, old.generation, &batch.sessions).unwrap());
                if rotated_or_truncated {
                    batch.source.generation = old.generation + 1;
                    batch.source.checkpoint.revision = 1;
                } else {
                    batch.source.generation = old.generation;
                    batch.source.checkpoint.revision = old.checkpoint.revision + 1;
                }
            }
            let generation = batch.source.generation;
            for s in &mut batch.sessions {
                s.session.provenance = batch.source.clone();
                for m in &mut s.messages {
                    m.id = orrery_archive::normalized_message_id(
                        &s.session.id,
                        m.native_id.as_deref(),
                        &key,
                        generation,
                        m.seq,
                    );
                }
            }
        }
        outcomes.push(archive.import_batch(&batch).map_err(|e| e.to_string()));
    }
    outcomes
}

fn sessions_and_messages(archive: &Archive) -> Vec<(String, bool, Vec<orrery_archive::Message>)> {
    let page = archive.sessions_query(&SessionFilter::default()).unwrap();
    page.items
        .iter()
        .map(|s| {
            (
                s.id.clone(),
                s.native_parent_id.is_some(),
                archive.session_messages(&s.id).unwrap(),
            )
        })
        .collect()
}

fn count_word(archive: &Archive, needle: &str) -> usize {
    sessions_and_messages(archive)
        .iter()
        .flat_map(|(_, _, messages)| messages)
        .flat_map(|m| &m.blocks)
        .map(|block| {
            let text = match block {
                ContentBlock::Text { text } => text.clone(),
                ContentBlock::ToolResult { output, .. } => output.to_string(),
                other => format!("{other:?}"),
            };
            text.matches(needle).count()
        })
        .sum()
}

fn assert_words(archive: &Archive, expected: &[(&str, usize)], when: &str) {
    for (needle, count) in expected {
        assert_eq!(
            count_word(archive, needle),
            *count,
            "{when}: occurrences of {needle:?}"
        );
    }
}

fn apply_current(case: &str) -> Archive {
    let archive = Archive::open(&archive_path(case)).unwrap();
    let outcomes = import_current_reading(&archive, &fixture(case));
    assert_eq!(outcomes.len(), 1, "{case}: one batch");
    let outcome = outcomes.into_iter().next().unwrap().unwrap();
    assert!(outcome.applied, "{case}: the first import with this head did not apply: {outcome:?}");
    let replay = import_current_reading(&archive, &fixture(case));
    let replay = replay.into_iter().next().unwrap().unwrap();
    assert!(!replay.applied, "{case}: a second import of unchanged bytes changed the archive: {replay:?}");
    archive
}

#[test]
fn live_copies_with_equal_words_are_stored_once_not_doubled() {
    let archive = Archive::open(&archive_path("live-copy-equal")).unwrap();
    assert_words(&archive, &[("equal carried canary", 2), ("equal answer canary", 1)], "before migration");
    drop(archive);

    let archive = apply_current("live-copy-equal");
    assert_words(&archive, &[("equal carried canary", 1), ("equal answer canary", 1)], "after migration");
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 1, "the live copy is not taken back");
}

#[test]
fn a_summary_carrier_does_not_cost_the_original_words_the_archive_held() {
    let archive = Archive::open(&archive_path("summary-carrier")).unwrap();
    assert_words(
        &archive,
        &[("full original canary words", 1), ("compact carrier canary words", 1), ("after summary canary", 1)],
        "before migration",
    );
    drop(archive);

    let archive = apply_current("summary-carrier");
    assert_words(
        &archive,
        &[("full original canary words", 1), ("compact carrier canary words", 1), ("after summary canary", 1)],
        "after migration",
    );
}

#[test]
fn undo_once_and_twice_keep_their_words_once_in_the_taken_back_session() {
    for (case, words) in [
        ("undo-once", vec!["undo once question canary", "undo once answer canary", "undo once live canary"]),
        ("undo-twice", vec![
            "first undo question canary", "first undo answer canary", "second undo question canary",
            "second undo answer canary", "twice live canary",
        ]),
    ] {
        let archive = apply_current(case);
        assert_words(&archive, &words.iter().map(|w| (*w, 1usize)).collect::<Vec<_>>(), "after migration");
        let sessions = sessions_and_messages(&archive);
        assert_eq!(sessions.len(), 2, "{case}: conversation plus taken back session");
        assert!(sessions.iter().any(|(_, is_back, _)| *is_back), "{case}: a taken back session");
    }
}

#[test]
fn undo_after_a_compaction_keeps_one_copy_of_the_carried_words() {
    let archive = apply_current("undo-after-compaction");
    assert_words(
        &archive,
        &[("compacted undo carried canary", 1), ("compaction live canary", 1)],
        "after migration",
    );
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 2, "conversation plus taken back session");
}

#[test]
fn repeated_provider_tool_call_ids_keep_pairing_through_migration() {
    let archive = apply_current("repeated-tool-ids");
    assert_words(&archive, &[("alpha output canary", 1), ("beta output canary", 1)], "after migration");
    let messages: Vec<_> = sessions_and_messages(&archive)
        .into_iter()
        .flat_map(|(_, _, messages)| messages)
        .collect();
    let mut calls = BTreeMap::new();
    let mut results = BTreeMap::new();
    for block in messages.iter().flat_map(|m| &m.blocks) {
        match block {
            ContentBlock::ToolCall { call_id, input, .. } => {
                calls.insert(call_id.clone(), input.clone());
            }
            ContentBlock::ToolResult { call_id, output, .. } => {
                results.insert(call_id.clone(), output.clone());
            }
            _ => {}
        }
    }
    assert_eq!(calls.get("uid-a"), Some(&serde_json::json!({"path": "a.txt"})));
    assert_eq!(calls.get("uid-b"), Some(&serde_json::json!({"path": "b.txt"})));
    assert_eq!(results.get("uid-a"), Some(&serde_json::Value::String("alpha output canary".into())));
    assert_eq!(results.get("uid-b"), Some(&serde_json::Value::String("beta output canary".into())));
}


#[test]
fn null_and_distinct_uid_copies_are_not_doubled_or_misfiled() {
    for (case, carried, live) in [
        ("null-uid-copy", "null uid carried canary", "null uid live canary"),
        ("distinct-uid-copy", "distinct uid carried canary", "distinct uid live canary"),
    ] {
        let before = Archive::open(&archive_path(case)).unwrap();
        assert_words(&before, &[(carried, 2), (live, 1)], "before migration");
        drop(before);

        let archive = apply_current(case);
        assert_words(&archive, &[(carried, 1), (live, 1)], "after migration");
        let sessions = sessions_and_messages(&archive);
        assert_eq!(sessions.len(), 1, "{case}: no copy is misfiled as taken back");
    }
}

#[test]
fn a_shortened_tool_call_copy_does_not_replace_the_full_call() {
    let before = Archive::open(&archive_path("pruned-tool-copy")).unwrap();
    assert_eq!(count_word(&before, "the whole letter canary"), 1, "the released archive held the full arguments");
    assert_eq!(count_word(&before, "the..."), 1, "the released archive held the shortened copy");
    drop(before);

    let archive = apply_current("pruned-tool-copy");
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 1);
    assert_eq!((sessions[0]).2.len(), 1, "the two physical copies are one logical call");
    let calls: Vec<_> = (sessions[0]).2[0]
        .blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolCall { input, .. } => Some(input.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0]["text"], serde_json::Value::String("the whole letter canary".into()));
    assert_eq!(count_word(&archive, "the whole letter canary"), 1);
    assert_eq!(count_word(&archive, "the..."), 0, "the shortened copy must not replace the full call");
}


#[test]
fn a_pruned_tool_result_is_not_doubled_and_keeps_the_full_output() {
    let archive = apply_current("pruned-tool-result");
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 1);
    assert_eq!((sessions[0]).2.len(), 1, "the live stub and its archived original are one logical result");
    let results: Vec<_> = (sessions[0]).2[0]
        .blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results, vec![serde_json::Value::String("the complete output canary".into())]);
    assert_eq!(count_word(&archive, "the complete output canary"), 1);
    assert_eq!(count_word(&archive, "the..."), 0, "the stub must not appear beside or instead of the full output");
}

#[test]
fn live_rows_reusing_one_uid_are_not_collapsed_away() {
    let before = Archive::open(&archive_path("uid-reuse-live")).unwrap();
    assert_words(
        &before,
        &[("reused uid same canary", 2), ("reused uid different canary", 1)],
        "before migration",
    );
    drop(before);

    // Hermes' own projection intentionally shows every live row of a reused uid so a writer bug
    // stays visible. An archive migration must not erase one physical message either.
    let archive = apply_current("uid-reuse-live");
    assert_words(
        &archive,
        &[("reused uid same canary", 2), ("reused uid different canary", 1)],
        "after migration",
    );
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 1);
    assert_eq!((sessions[0]).2.len(), 3, "all three physical live rows remain archived");
}

#[test]
fn archived_copies_behind_two_live_rows_are_represented_once_each() {
    let before = Archive::open(&archive_path("archived-two-live")).unwrap();
    assert_eq!(count_word(&before, "archived two live canary"), 3, "the released archive held every physical copy");
    drop(before);

    let archive = apply_current("archived-two-live");
    assert_eq!(count_word(&archive, "archived two live canary"), 2, "the two live occurrences stay; the archived copy does not add a third");
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 1);
    let ids: Vec<i64> = (sessions[0]).2.iter().map(|m| m.native_id.as_deref().unwrap().parse().unwrap()).collect();
    assert_eq!(ids, vec![2, 3], "the live rows themselves remain the visible occurrences");
}

#[test]
fn a_row_pruned_between_two_imports_stays_one_message_and_keeps_the_full_words() {
    let archive = apply_current("prune-between-imports");
    assert_eq!(count_word(&archive, "the complete between import output canary"), 1, "the first current import kept the full row");
    assert_eq!(count_word(&archive, "between stub"), 0);

    // Hermes' in-place prune rewrite keeps the row id of the live row, writes the stub over it,
    // and inserts a later inactive compacted twin that still holds the full pre-prune body
    // (persistence/sqlite/conversation/_store/prune_rewrite.py:233-256).
    let conn = rusqlite::Connection::open(fixture("prune-between-imports").join("state.db")).unwrap();
    conn.execute("UPDATE messages SET content = 'between stub', display_identity = X'02' WHERE id = 1", []).unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, tool_call_id, tool_name, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary)
         VALUES ('s1', 'tool', 'the complete between import output canary', 'c-between', 'write', 1001.0, 0, 1, X'01', 1, 'uid-between', 0)",
        [],
    ).unwrap();
    drop(conn);

    let outcomes = import_current_reading(&archive, &fixture("prune-between-imports"));
    let outcome = outcomes.into_iter().next().unwrap().unwrap();
    assert!(outcome.applied, "the pruned reading applies: {outcome:?}");
    assert_eq!(count_word(&archive, "the complete between import output canary"), 1, "the full words survive exactly once");
    assert_eq!(count_word(&archive, "between stub"), 0, "the shorter live replacement is not archived beside or instead of the full output");
    let sessions = sessions_and_messages(&archive);
    assert_eq!(sessions.len(), 1, "the prune does not create a taken back session");
    assert_eq!((sessions[0]).2.len(), 1, "the live stub and its later archived twin are one logical message");
    let results: Vec<_> = (sessions[0]).2[0]
        .blocks
        .iter()
        .filter_map(|b| match b {
            ContentBlock::ToolResult { output, .. } => Some(output.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results, vec![serde_json::Value::String("the complete between import output canary".into())]);

    let replay = import_current_reading(&archive, &fixture("prune-between-imports"));
    let replay = replay.into_iter().next().unwrap().unwrap();
    assert!(!replay.applied, "an unchanged reimport after the prune is a replay: {replay:?}");
}

#[test]
fn a_growing_chat_imported_many_times_has_no_second_copy_and_no_lost_row() {
    let archive = apply_current("growing-chat");
    assert_words(&archive, &[("growing first canary", 1), ("growing second canary", 1)], "after first current import");

    // Hermes appends a row to the same database. SQLite may reuse the same page length; the digest,
    // not the byte length alone, is what makes this a changed snapshot.
    let conn = rusqlite::Connection::open(fixture("growing-chat").join("state.db")).unwrap();
    conn.execute(
        "INSERT INTO messages (session_id, role, content, timestamp, active, compacted, display_identity, display_order, message_uid, _compressed_summary)
         VALUES ('s1', 'user', 'growing third canary', 1003.0, 1, 0, X'03', 3, 'uid-g3', 0)",
        [],
    ).unwrap();
    drop(conn);

    let outcomes = import_current_reading(&archive, &fixture("growing-chat"));
    assert!(outcomes.into_iter().next().unwrap().unwrap().applied, "the grown reading applies");
    assert_words(
        &archive,
        &[("growing first canary", 1), ("growing second canary", 1), ("growing third canary", 1)],
        "after the grown import",
    );

    // Re-reading unchanged bytes is a replay and changes nothing.
    let outcomes = import_current_reading(&archive, &fixture("growing-chat"));
    let outcome = outcomes.into_iter().next().unwrap().unwrap();
    assert!(!outcome.applied, "an unchanged reimport is a replay, not a second copy");
    assert_words(
        &archive,
        &[("growing first canary", 1), ("growing second canary", 1), ("growing third canary", 1)],
        "after the unchanged reimport",
    );
}
