//! A rollout has a plain and a cold representation. Only the plain one is
//! authoritative if both exist (codex-rs/rollout/src/compression.rs).
use crate::boundary::{ReadBoundary, MAX_SOURCE_BYTES};
use crate::readers::jsonl::{parse_jsonl, ReaderError};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};

/// The agents that keep Codex rollouts. Open Interpreter is a fork with a home folder of its own.
pub fn keeps_rollouts(agent: &str) -> bool {
    matches!(agent, "codex-cli" | "open-interpreter")
}

pub(crate) fn shadowed(agent: &str, file: &Path) -> bool {
    keeps_rollouts(agent) && file.extension().is_some_and(|e| e == "zst")
        && file.with_extension("").is_file()
}

/// Called only on bytes already obtained through ReadBoundary. Bound both the
/// decoder's working window and the output, including concatenated frames.
pub(crate) fn decompress(bytes: &[u8]) -> Result<Vec<u8>, ReaderError> {
    let mut decoder = zstd::stream::read::Decoder::new(bytes)?;
    decoder.window_log_max(MAX_SOURCE_BYTES.ilog2())?;
    let mut plain = Vec::new();
    decoder.take(MAX_SOURCE_BYTES + 1).read_to_end(&mut plain)?;
    if plain.len() as u64 > MAX_SOURCE_BYTES {
        return Err(ReaderError::Limit("decoded Codex rollout exceeds the source size limit".into()));
    }
    Ok(plain)
}

/// Codex paginated forks name a rollout, not a path. A revert adds a second
/// UUID after the thread ID. Resolve only names in this store's checked manifest.
fn rollout(path: &Path) -> Option<(&str, &str)> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let tail = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?.get(19..)?.strip_prefix('-')?;
    let (thread, id) = tail.split_once('_').unwrap_or((tail, tail));
    (thread.len() == 36 && id.len() == 36).then_some((thread, id))
}

/// When turns are taken back, Codex goes on in another rollout of the same thread, whose header says up to which
/// record of an earlier one the conversation still counts. Puts these rollouts behind the first one of the thread,
/// in the order they were started, so that no record changes its place. The flags say which records were taken back.
/// `None`: this is not the first rollout, there is no other one, or they do not fit together.
pub(crate) fn with_reverts(
    file: &Path,
    bytes: &[u8],
    files: &[PathBuf],
    boundary: &ReadBoundary,
) -> Option<(Vec<u8>, Vec<bool>, bool)> {
    let (thread, _) = rollout(file).filter(|(thread, id)| thread == id)?;
    // The ids are UUIDs that start with the time. Of several copies the best one counts, as for a fork.
    let mut later: BTreeMap<&str, Vec<&PathBuf>> = BTreeMap::new();
    for (path, id) in files.iter().filter_map(|f| rollout(f).filter(|(t, id)| *t == thread && t != id).map(|r| (f, r.1))) {
        later.entry(id).or_default().push(path);
    }
    if later.is_empty() {
        return None;
    }
    let header = |bytes: &[u8]| -> Option<Value> {
        let line = bytes.split_inclusive(|b| *b == b'\n').next()?;
        let first: Value = serde_json::from_slice(line).ok()?;
        (first["type"] == "session_meta" && first["payload"]["id"] == *thread).then_some(first)
    };
    let mut parts = vec![(thread, bytes.to_vec(), header(bytes)?)];
    for (id, mut copies) in later {
        copies.sort_by_key(|file| (file.to_string_lossy().contains("archived_sessions"), file.extension().is_some_and(|e| e == "zst")));
        parts.push(copies.iter().find_map(|file| {
            let raw = boundary.read(file).ok()?.bytes;
            let plain = if file.extension().is_some_and(|e| e == "zst") { decompress(&raw).ok()? } else { raw };
            let first = header(&plain)?;
            Some((id, plain, first))
        })?);
    }
    // The last one is the conversation. Follow it back to see how much of the others is still in it.
    let last = parts.len() - 1;
    let mut counts = vec![0; parts.len()];
    counts[last] = parts[last].1.len();
    let mut at = last;
    while let Some(base) = parts[at].2.pointer("/payload/history_base").filter(|b| !b.is_null()) {
        let Some(before) = parts[..at].iter().position(|(id, ..)| base["thread_id"] == *id) else {
            // The first rollout can be a fork of another thread. That is read below.
            if at == 0 { break } else { return None }
        };
        let end = usize::try_from(base["end_byte_offset"].as_u64()?).ok()?;
        if end == 0 || parts[before].1.get(end - 1) != Some(&b'\n') {
            return None;
        }
        counts[before] = end;
        at = before;
    }
    let (mut joined, mut taken_back, mut shortened) = (Vec::new(), Vec::new(), false);
    for (i, (_, mut part, _)) in parts.into_iter().enumerate() {
        let mut counts = counts[i];
        if i < last {
            // Nothing is written there any more, so half a line stays one.
            part.truncate(part.iter().rposition(|b| *b == b'\n')? + 1);
        }
        if i == 0 {
            let own = part.len();
            (part, shortened) = with_history(part, files, boundary).ok()?;
            if counts > 0 {
                counts += part.len() - own;
            }
        }
        if i < last {
            let (kept, all) = (parse_jsonl(&part[..counts]).ok()?.len(), parse_jsonl(&part[..]).ok()?.len());
            taken_back.extend((0..all).map(|record| record >= kept));
        }
        joined.append(&mut part);
        if joined.len() > MAX_SOURCE_BYTES as usize {
            return None;
        }
    }
    Some((joined, taken_back, shortened))
}

/// Whether this rollout is read with the first one of its thread.
pub(crate) fn read_with_the_first(agent: &str, file: &Path, files: &[PathBuf], boundary: &ReadBoundary) -> bool {
    if !keeps_rollouts(agent) {
        return false;
    }
    let Some((thread, _)) = rollout(file).filter(|(thread, id)| thread != id) else { return false };
    files.iter().filter(|f| rollout(f) == Some((thread, thread))).any(|first| {
        let Ok(raw) = boundary.read(first) else { return false };
        let plain = if first.extension().is_some_and(|e| e == "zst") { decompress(&raw.bytes) } else { Ok(raw.bytes) };
        plain.is_ok_and(|bytes| with_reverts(first, &bytes, files, boundary).is_some())
    })
}

/// Only a visible fork inherits messages. An attached worker's prefix is
/// model context. Never use later parent records, even on a subsequent scan.
/// When several copies of a parent rollout exist, try them in the order Codex
/// itself searches: sessions before archived_sessions, plain before compressed.
/// A copy that cannot be read or validate is skipped; if none can be used the
/// child is read alone so its own messages are never lost, and a later scan
/// picks the parent up when it becomes readable.
///
/// The returned flag says that the reading lacks an inherited part: no copy of
/// a parent rollout is there, can be read, and fits the child's frozen
/// boundary. The caller says so with a diagnostic, because the archive must
/// not take a shortened reading for the whole conversation.
pub(crate) fn with_history(
    bytes: Vec<u8>,
    files: &[PathBuf],
    boundary: &ReadBoundary,
) -> Result<(Vec<u8>, bool), ReaderError> {
    let header = bytes.split_inclusive(|b| *b == b'\n').next().unwrap_or_default();
    let mut current = serde_json::from_slice::<Value>(header).unwrap_or_default();
    let mut prefixes = Vec::new();
    let mut seen = HashSet::new();
    let mut size = bytes.len();
    let mut shortened = false;
    let invalid = || ReaderError::Parse("invalid or missing Codex fork history".into());
    while let Some(base) = current.pointer("/payload/history_base").filter(|b| !b.is_null()) {
        if current["type"] != "session_meta" || current["payload"]["history_mode"] != "paginated" {
            break;
        }
        let id = base["thread_id"].as_str().ok_or_else(invalid)?;
        let end = base["end_ordinal_exclusive"].as_u64().ok_or_else(invalid)?;
        let offset = base["end_byte_offset"].as_u64().ok_or_else(invalid)?;
        let meta = &current["payload"];
        if meta["subagent_history_start_ordinal"].is_u64()
            || (meta["attached_thread"] == true
                && meta["forked_from_ordinal_exclusive"].as_u64().is_none_or(|fork| end <= fork))
        {
            break;
        }
        if !seen.insert(id.to_owned()) || current["ordinal"].as_u64() != Some(end) {
            return Err(invalid());
        }
        // Collect every copy of the parent rollout, best first: the sessions
        // tree before archived_sessions, a plain file before its .zst sibling.
        // Shadowed copies are still candidates here: the plain file may be
        // corrupt while its compressed sibling is readable.
        let mut candidates: Vec<(&PathBuf, &str)> = files
            .iter()
            .filter_map(|file| {
                let (thread, rollout) = rollout(file)?;
                (rollout == id).then_some((file, thread))
            })
            .collect();
        candidates.sort_by_key(|(file, _)| {
            let archived = file.to_string_lossy().contains("archived_sessions");
            let compressed = file.extension().is_some_and(|e| e == "zst");
            (archived, compressed)
        });
        let mut resolved = None;
        for (file, thread) in &candidates {
            let Ok(raw) = boundary.read(file) else { continue };
            let mut parent = raw.bytes;
            if file.extension().is_some_and(|e| e == "zst") {
                let Ok(plain) = decompress(&parent) else { continue };
                parent = plain;
            }
            if offset > parent.len() as u64 || offset == 0 || parent[offset as usize - 1] != b'\n' {
                continue;
            }
            parent.truncate(offset as usize);
            parent.shrink_to_fit();
            if size + parent.len() > MAX_SOURCE_BYTES as usize {
                return Err(ReaderError::Limit(
                    "Codex fork history exceeds the source size limit".into(),
                ));
            }
            let Ok(records) = parse_jsonl(&parent[..]) else { continue };
            let Some(first) = records.first() else { continue };
            if first["type"] != "session_meta"
                || first["payload"]["id"] != *thread
                || first["payload"]["history_mode"] != "paginated"
                || end < records.len() as u64
                || records.iter().rev().enumerate().any(|(i, row)| {
                    row["ordinal"].as_u64() != end.checked_sub(i as u64 + 1)
                })
            {
                continue;
            }
            resolved = Some((parent, first.clone()));
            break;
        }
        let Some((parent, first)) = resolved else {
            // No copy of the parent can be used right now. Read the child
            // alone; a later scan retries and repairs when the parent appears.
            shortened = true;
            break;
        };
        size += parent.len();
        current = first;
        prefixes.push(parent);
    }
    if prefixes.is_empty() {
        return Ok((bytes, shortened));
    }
    // The child's metadata must still be the first header, as for copied forks.
    let mut joined = Vec::with_capacity(size);
    joined.extend_from_slice(header);
    for prefix in prefixes.iter().rev() {
        joined.extend_from_slice(prefix);
    }
    joined.extend_from_slice(&bytes[header.len()..]);
    Ok((joined, shortened))
}

/// Paginated history also stores completed turn items. Prefer the original
/// response halves, which have the provider's name, input and unabridged result.
/// Fill only missing halves, without changing any record positions.
pub(crate) fn project(rows: &mut [Value]) {
    let mut calls = HashSet::new();
    let mut results = HashSet::new();
    for row in rows.iter().filter(|r| r["type"] == "response_item") {
        let payload = &row["payload"];
        let Some(id) = payload["call_id"].as_str() else { continue };
        match payload["type"].as_str() {
            Some("function_call" | "custom_tool_call") => { calls.insert(id.to_owned()); }
            Some("function_call_output" | "custom_tool_call_output") => { results.insert(id.to_owned()); }
            _ => {}
        }
    }
    let owner = rows.first().and_then(|r| r.pointer("/payload/id")).cloned();
    let owner_session = rows.first().and_then(|r| r.pointer("/payload/session_id")).cloned();
    for row in rows {
        if row["type"] == "token_usage_record" {
            let thread_match = owner.is_some() && owner.as_ref() == row.pointer("/payload/thread_id");
            let session_match = owner_session.is_some()
                && owner_session.as_ref() == row.pointer("/payload/session_id");
            if thread_match || session_match {
                if let Some(usage) = row.pointer("/payload/thread_token_usage").cloned() {
                    row["type"] = "event_msg".into();
                    row["payload"] = serde_json::json!({"type":"token_count","info":{"total_token_usage":usage}});
                }
                continue;
            }
        }
        if row["type"] != "event_msg" || row["payload"]["type"] != "item_completed" {
            continue;
        }
        let item = &row["payload"]["item"];
        let Some(id) = item["id"].as_str() else { continue };
        let (name, input, output) = match item["type"].as_str() {
            Some("CommandExecution") => ("command_execution", &item["command"], &item["aggregated_output"]),
            Some("FileChange") => ("apply_patch", &item["changes"], &item["stdout"]),
            Some("DynamicToolCall" | "McpToolCall") => {
                let output = item.get("error").filter(|e| !e.is_null())
                    .or_else(|| item.get("result")).or_else(|| item.get("content_items"));
                (item["tool"].as_str().unwrap_or("tool"), &item["arguments"], output.unwrap_or(&Value::Null))
            }
            _ => continue,
        };
        let result = !output.is_null() && !results.contains(id);
        let mut output = if result { output.clone() } else { Value::Null };
        let parts = if output.is_object() { output.get_mut("content") } else { Some(&mut output) };
        for part in parts.and_then(Value::as_array_mut).into_iter().flatten() {
            if matches!(part["type"].as_str(), Some("image" | "audio" | "input_image")) {
                if let Some(fields) = part.as_object_mut() {
                    fields.remove("data");
                    fields.remove("image_url");
                }
            }
        }
        if !calls.contains(id) {
            let projected = serde_json::json!({"type":"function_call","id":id,
                "command":input,"stdout":output,"name":name});
            row["payload"]["item"] = projected;
        } else if result {
            let payload = serde_json::json!({"type":"function_call_output","call_id":id,"output":output});
            row["type"] = "response_item".into();
            row["payload"] = payload;
        }
    }
}
