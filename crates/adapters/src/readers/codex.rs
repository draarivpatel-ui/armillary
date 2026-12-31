//! A rollout has a plain and a cold representation. Only the plain one is
//! authoritative if both exist (codex-rs/rollout/src/compression.rs).
use crate::boundary::{ReadBoundary, MAX_SOURCE_BYTES};
use crate::readers::jsonl::{parse_jsonl, ReaderError};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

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


#[derive(Clone)]
struct RolloutPlan {
    first_path: PathBuf,
    first_digest: String,
    fingerprints: Vec<(PathBuf, u64, Option<SystemTime>)>,
    complete_fingerprints: bool,
    joined: Option<(Vec<u8>, Vec<bool>, bool)>,
}

thread_local! {
    // One import first decides which rollouts are continuations, then reads the first rollout of
    // each thread. Keep that decision and its joined bytes for exactly this import: a long thread
    // is joined once, and the reading cannot reach a different answer from a second evaluation.
    static ROLLOUT_PLANS: RefCell<HashMap<String, RolloutPlan>> = RefCell::new(HashMap::new());
}

/// Start a new import decision. The caller discovers a manifest, decides it, and reads it without
/// interleaving another manifest; plans must never leak from one such pass into the next.
pub(crate) fn begin_import() {
    ROLLOUT_PLANS.with(|plans| plans.borrow_mut().clear());
}

fn fingerprint(file: &Path, boundary: &ReadBoundary) -> Result<(u64, Option<SystemTime>), ReaderError> {
    let opened = boundary.open(file)?;
    Ok((opened.metadata.len(), opened.metadata.modified().ok()))
}

fn fingerprints(thread: &str, files: &[PathBuf], boundary: &ReadBoundary) -> (Vec<(PathBuf, u64, Option<SystemTime>)>, bool) {
    let mut complete = true;
    let prints = files
        .iter()
        // Only continuations are inputs to the join. Copies of the first rollout itself are
        // alternative sources of the same thread, not part of its bytes.
        .filter(|file| rollout(file).is_some_and(|(found, id)| found == thread && found != id))
        .map(|file| match fingerprint(file, boundary) {
            Ok((len, modified)) => (file.clone(), len, modified),
            Err(_) => {
                complete = false;
                (file.clone(), u64::MAX, None)
            }
        })
        .collect();
    (prints, complete)
}

fn fingerprints_still_hold(plan: &RolloutPlan, boundary: &ReadBoundary) -> bool {
    plan.complete_fingerprints
        && plan.fingerprints.iter().all(|(file, len, modified)| {
            fingerprint(file, boundary).is_ok_and(|now| now == (*len, *modified))
        })
}

fn first_copies<'a>(thread: &str, files: &'a [PathBuf]) -> Vec<&'a PathBuf> {
    let mut copies: Vec<_> = files
        .iter()
        .filter(|file| rollout(file) == Some((thread, thread)))
        .collect();
    copies.sort_by_key(|file| (file.to_string_lossy().contains("archived_sessions"), file.extension().is_some_and(|e| e == "zst")));
    copies
}

fn plan_for(thread: &str, files: &[PathBuf], boundary: &ReadBoundary) -> Option<RolloutPlan> {
    if let Some(plan) = ROLLOUT_PLANS.with(|plans| plans.borrow().get(thread).cloned()) {
        return Some(plan);
    }
    let (prints, complete_fingerprints) = fingerprints(thread, files, boundary);
    let mut plan: Option<RolloutPlan> = None;
    for first in first_copies(thread, files) {
        let Ok(raw) = boundary.read(first) else { continue };
        let plain = if first.extension().is_some_and(|e| e == "zst") { decompress(&raw.bytes) } else { Ok(raw.bytes) };
        let Ok(bytes) = plain else { continue };
        let joined = with_reverts(first, &bytes, files, boundary);
        // A copy that cannot make the join may be damaged; try the next copy before deciding.
        if joined.is_some() || plan.is_none() {
            plan = Some(RolloutPlan {
                first_path: first.clone(),
                first_digest: crate::boundary::digest(&bytes),
                fingerprints: prints.clone(),
                complete_fingerprints,
                joined,
            });
        }
        if plan.as_ref().is_some_and(|plan| plan.joined.is_some()) {
            break;
        }
    }
    let plan = plan?;
    ROLLOUT_PLANS.with(|plans| plans.borrow_mut().insert(thread.to_string(), plan.clone()));
    Some(plan)
}

/// The joined rollout decided for this import. A change in any file of the thread since the
/// decision is an import error, not a silent one-scan skip; the next import decides again.
pub(crate) fn planned_with_reverts(
    file: &Path,
    bytes: &[u8],
    files: &[PathBuf],
    boundary: &ReadBoundary,
) -> Result<Option<(Vec<u8>, Vec<bool>, bool)>, ReaderError> {
    let Some((thread, _)) = rollout(file).filter(|(thread, id)| thread == id) else { return Ok(None) };
    let Some(plan) = plan_for(thread, files, boundary) else { return Ok(None) };
    if plan.first_path != file {
        // A second copy of the first rollout is a source of its own. Never let the joined bytes of
        // the better copy make a damaged copy look readable.
        return Ok(with_reverts(file, bytes, files, boundary));
    }
    if plan.first_digest != crate::boundary::digest(bytes) || !fingerprints_still_hold(&plan, boundary) {
        return Err(ReaderError::Changed(format!(
            "Codex rollout thread {thread} changed while its import was being planned"
        )));
    }
    Ok(plan.joined)
}

/// Whether this rollout is read with the first one of its thread. The answer comes from the
/// thread's one plan for this import, never from a second independent read of changing files.
pub(crate) fn read_with_the_first(agent: &str, file: &Path, files: &[PathBuf], boundary: &ReadBoundary) -> bool {
    if !keeps_rollouts(agent) {
        return false;
    }
    let Some((thread, _)) = rollout(file).filter(|(thread, id)| thread != id) else { return false };
    !first_copies(thread, files).is_empty()
        && plan_for(thread, files, boundary).is_some_and(|plan| plan.joined.is_some())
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
fn task_failure(row: &mut Value) {
    if row["type"] != "event_msg" || row.pointer("/payload/type").and_then(Value::as_str) != Some("task_complete") {
        return;
    }
    let payload = &mut row["payload"];
    let Some(raw) = payload.pointer("/error/message").and_then(Value::as_str) else { return };
    let parsed = serde_json::from_str::<Value>(raw).ok();
    let message = parsed
        .as_ref()
        .and_then(|error| error.pointer("/error/message").or_else(|| error.get("message")))
        .and_then(Value::as_str)
        .unwrap_or(raw)
        .to_string();
    let id = payload["turn_id"].as_str().unwrap_or("unknown").to_string();
    *payload = serde_json::json!({
        "type": "item_completed",
        "turn_id": id,
        "item": {
            "type": "SystemMessage",
            "id": format!("task-complete-{id}"),
            "content": [{"type": "text", "text": message}]
        }
    });
}

pub(crate) fn project(rows: &mut [Value]) {
    for row in rows.iter_mut() {
        task_failure(row);
    }
    // A turn item and the response item of the provider both hold a visible message. The turn item
    // is the one Codex shows; use a response item only when no turn item carries the same words.
    // This fills histories in which compaction leaves the provider's `input_text`/`output_text`
    // rows but not their copies, without showing harness context as the person's prompt.
    let text_of = |content: &Value| -> String {
        content
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|part| part["text"].as_str())
            .collect::<Vec<_>>()
            .join("
")
    };
    for row in rows.iter_mut() {
        if row["type"] == "session_meta" && row["payload"]["forked_from_id"].is_null() {
            let parent = row["payload"]["parent_thread_id"].as_str().map(str::to_owned).or_else(|| {
                row.pointer("/payload/source/subagent/thread_spawn/parent_thread_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            });
            if let Some(parent) = parent {
                row["payload"]["forked_from_id"] = parent.into();
            }
        }
    }
    let mut visible_in_turn = HashSet::new();
    let mut visible_without_turn: HashMap<(String, String), usize> = HashMap::new();
    for row in rows.iter().filter(|row| row["type"] == "event_msg") {
        let payload = &row["payload"];
        let (role, text) = match payload["type"].as_str() {
            Some("user_message") => ("user", payload["message"].as_str().unwrap_or_default().to_string()),
            Some("agent_message") => ("assistant", payload["message"].as_str().unwrap_or_default().to_string()),
            Some("item_completed") => {
                let item = &payload["item"];
                match item["type"].as_str() {
                    Some("UserMessage") => ("user", text_of(&item["content"])),
                    Some("AgentMessage") => ("assistant", text_of(&item["content"])),
                    _ => continue,
                }
            }
            _ => continue,
        };
        if text.is_empty() {
            continue;
        }
        if let Some(turn) = payload["turn_id"].as_str() {
            visible_in_turn.insert((role.to_string(), text, turn.to_string()));
        } else {
            *visible_without_turn.entry((role.to_string(), text)).or_insert(0) += 1;
        }
    }
    for row in rows.iter_mut() {
        if row["type"] != "response_item" || row["payload"]["type"] != "message" {
            continue;
        }
        let payload = row["payload"].clone();
        let role = payload["role"].as_str().unwrap_or_default();
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = text_of(&payload["content"]);
        if text.is_empty() {
            continue;
        }
        let turn = payload
            .pointer("/internal_chat_message_metadata_passthrough/turn_id")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if visible_in_turn.contains(&(role.to_string(), text.clone(), turn.to_string())) {
            continue;
        }
        if turn.is_empty() {
            let key = (role.to_string(), text.clone());
            if let Some(count) = visible_without_turn.get_mut(&key) {
                *count -= 1;
                if *count == 0 {
                    visible_without_turn.remove(&key);
                }
                continue;
            }
        }
        let turn_aborted = role == "user" && text.starts_with("<turn_aborted>");
        if role == "user" && !turn_aborted {
            let metadata = payload.pointer("/internal_chat_message_metadata_passthrough/content_item_metadata");
            let provenance = metadata.and_then(Value::as_array).map(|items| {
                items.iter().any(|item| item.pointer("/provenance/type").and_then(Value::as_str) == Some("user"))
            });
            // New files say which input is the person's. In an old file without that provenance,
            // XML harness blocks are still not a prompt. Other user input is kept.
            if provenance == Some(false)
                || (provenance.is_none() && (text.starts_with('<') || text.contains("<environment_context>")))
            {
                continue;
            }
        }
        let kind = if turn_aborted { "SystemMessage" } else if role == "user" { "UserMessage" } else { "AgentMessage" };
        let part_type = if role == "user" { "text" } else { "Text" };
        let id = payload["id"].as_str().unwrap_or_default().to_string();
        row["payload"] = serde_json::json!({"type":"item_completed","item":{"type":kind,"id":id,
            "content":[{"type":part_type,"text":text}]}});
        row["type"] = "event_msg".into();
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    const THREAD: &str = "01a2ccd1-0000-7000-8000-000000000001";
    const SECOND: &str = "01a2ccd2-0000-7000-8000-000000000002";

    fn first_rollout() -> String {
        format!(
            "{}\n{}\n",
            serde_json::json!({"type":"session_meta","payload":{"id":THREAD,"session_id":THREAD,"history_mode":"paginated"}}),
            serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"first"}}),
        )
    }

    fn second_rollout(first: &str) -> String {
        format!(
            "{}\n{}\n",
            serde_json::json!({"type":"session_meta","payload":{"id":THREAD,"session_id":THREAD,"history_mode":"paginated",
                "history_base":{"thread_id":THREAD,"end_ordinal_exclusive":2,"end_byte_offset":first.len()}}}),
            serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"second"}}),
        )
    }

    #[test]
    fn a_rollout_changed_since_the_import_decision_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let second = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}_{SECOND}.jsonl"));
        let first_text = first_rollout();
        std::fs::write(&first, &first_text).unwrap();
        std::fs::write(&second, second_rollout(&first_text)).unwrap();
        let files = vec![first.clone(), second.clone()];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        begin_import();
        assert!(read_with_the_first("codex-cli", &second, &files, &boundary));
        // Codex appends to the continuation after the manifest decision but before the first
        // rollout is read. The import must say so, never skip the continuation silently.
        std::fs::write(&second, second_rollout(&first_text) + "\n").unwrap();
        let err = planned_with_reverts(&first, first_text.as_bytes(), &files, &boundary).unwrap_err();
        assert!(matches!(err, ReaderError::Changed(_)), "{err}");
    }
}
