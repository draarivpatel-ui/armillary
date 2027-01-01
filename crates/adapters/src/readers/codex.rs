//! A rollout has a plain and a cold representation. Only the plain one is
//! authoritative if both exist (codex-rs/rollout/src/compression.rs).
use crate::boundary::{ReadBoundary, MAX_SOURCE_BYTES};
use crate::readers::jsonl::{parse_jsonl, ReaderError};
use serde_json::Value;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::rc::Rc;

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


/// Every rollout in the manifest, indexed once for an import. Planning must never scan the whole
/// list again for each file of a large store.
struct RolloutIndex {
    /// Copies by rollout id, best first: active before archived, plain before compressed.
    by_rollout: HashMap<String, Vec<PathBuf>>,
    /// Rollout ids by thread id, in rollout-id (and therefore start-time) order.
    threads: HashMap<String, BTreeMap<String, Vec<PathBuf>>>,
}

thread_local! {
    static ROLLOUT_INDEX: RefCell<Option<(usize, usize, Rc<RolloutIndex>)>> = const { RefCell::new(None) };
}

fn copy_rank(file: &Path) -> (bool, bool) {
    (
        file.to_string_lossy().contains("archived_sessions"),
        file.extension().is_some_and(|e| e == "zst"),
    )
}

fn index_for(files: &[PathBuf]) -> Rc<RolloutIndex> {
    let key = (files.as_ptr() as usize, files.len());
    if let Some(found) = ROLLOUT_INDEX.with(|cell| {
        cell.borrow().as_ref().filter(|(ptr, len, _)| (*ptr, *len) == key).map(|(_, _, index)| index.clone())
    }) {
        return found;
    }
    let mut by_rollout: HashMap<String, Vec<PathBuf>> = HashMap::new();
    let mut threads: HashMap<String, BTreeMap<String, Vec<PathBuf>>> = HashMap::new();
    for file in files {
        let Some((thread, id)) = rollout(file) else { continue };
        by_rollout.entry(id.to_string()).or_default().push(file.clone());
        threads
            .entry(thread.to_string())
            .or_default()
            .entry(id.to_string())
            .or_default()
            .push(file.clone());
    }
    for copies in by_rollout.values_mut() {
        copies.sort_by_key(|file| copy_rank(file));
    }
    for rollouts in threads.values_mut() {
        for copies in rollouts.values_mut() {
            copies.sort_by_key(|file| copy_rank(file));
        }
    }
    let index = Rc::new(RolloutIndex { by_rollout, threads });
    ROLLOUT_INDEX.with(|cell| *cell.borrow_mut() = Some((key.0, key.1, index.clone())));
    index
}

fn first_copies<'a>(thread: &str, index: &'a RolloutIndex) -> &'a [PathBuf] {
    index.by_rollout.get(thread).map(Vec::as_slice).unwrap_or(&[])
}

fn has_continuations(thread: &str, index: &RolloutIndex) -> bool {
    index.threads.get(thread).is_some_and(|rollouts| rollouts.keys().any(|id| id.as_str() != thread))
}

fn plain_file(file: &Path, boundary: &ReadBoundary) -> Result<Vec<u8>, ReaderError> {
    let raw = boundary.read(file)?.bytes;
    if file.extension().is_some_and(|e| e == "zst") { decompress(&raw) } else { Ok(raw) }
}

/// Choose between readable copies of one rollout. A copy that is only the beginning of another
/// is never the reading when the fuller one is there. Copies that go different ways keep the
/// search order Codex itself uses: the first readable one wins. The answer is every copy that is
/// not shadowed by a fuller byte extension, still in search order; callers that can try another
/// divergent copy take them in that order.
fn fullest_prefix_copies(copies: Vec<(PathBuf, Vec<u8>, Value)>) -> Vec<(PathBuf, Vec<u8>, Value)> {
    let mut keep = vec![true; copies.len()];
    for i in 0..copies.len() {
        for j in 0..copies.len() {
            if i == j {
                continue;
            }
            let shorter = &copies[i].1;
            let longer = &copies[j].1;
            let byte_extension = longer.len() > shorter.len() && longer.starts_with(shorter);
            let same_bytes_later = longer.len() == shorter.len() && longer == shorter && j < i;
            if byte_extension || same_bytes_later {
                keep[i] = false;
                break;
            }
        }
    }
    copies
        .into_iter()
        .zip(keep)
        .filter_map(|(copy, keep)| keep.then_some(copy))
        .collect()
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
    let index = index_for(files);
    with_reverts_indexed(file, bytes, &index, boundary).map(|joined| (joined.bytes, joined.taken_back, joined.shortened))
}

struct JoinedRollout {
    bytes: Vec<u8>,
    taken_back: Vec<bool>,
    shortened: bool,
    /// The continuation copies whose plaintext became part of `bytes`, with the length and digest
    /// of exactly the bytes that were used. Rollouts grow only at the end; later bytes belong to
    /// the next import.
    continuation_reads: Vec<(PathBuf, usize, String)>,
    /// The parent-history prefixes that became part of the first rollout, in the same form.
    history_reads: Vec<(PathBuf, usize, String)>,
}

fn with_reverts_indexed(
    file: &Path,
    bytes: &[u8],
    index: &RolloutIndex,
    boundary: &ReadBoundary,
) -> Option<JoinedRollout> {
    let (thread, _) = rollout(file).filter(|(thread, id)| thread == id)?;
    let rollouts = index.threads.get(thread)?;
    if !rollouts.keys().any(|id| id.as_str() != thread) {
        return None;
    }
    let header = |bytes: &[u8]| -> Option<Value> {
        let line = bytes.split_inclusive(|b| *b == b'\n').next()?;
        let first: Value = serde_json::from_slice(line).ok()?;
        (first["type"] == "session_meta" && first["payload"]["id"] == *thread).then_some(first)
    };
    let mut parts = vec![(thread, bytes.to_vec(), header(bytes)?)];
    let mut continuation_reads = Vec::new();
    for (id, copies) in rollouts.iter().filter(|(id, _)| id.as_str() != thread) {
        let mut readable = Vec::new();
        for file in copies {
            let Ok(plain) = plain_file(file, boundary) else { continue };
            let Some(first) = header(&plain) else { continue };
            readable.push((file.clone(), plain, first));
        }
        let (file, plain, first) = fullest_prefix_copies(readable).into_iter().next()?;
        continuation_reads.push((file.clone(), plain.len(), crate::boundary::digest(&plain)));
        parts.push((id.as_str(), plain, first));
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
    let mut history_reads = Vec::new();
    for (i, (_, mut part, _)) in parts.into_iter().enumerate() {
        let mut counts = counts[i];
        if i < last {
            // Nothing is written there any more, so half a line stays one.
            part.truncate(part.iter().rposition(|b| *b == b'\n')? + 1);
        }
        if i == 0 {
            let own = part.len();
            let history = with_history_indexed(part, index, boundary).ok()?;
            part = history.0;
            shortened = history.1;
            history_reads = history.2;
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
    Some(JoinedRollout { bytes: joined, taken_back, shortened, continuation_reads, history_reads })
}

struct RolloutPlan {
    first_len: usize,
    first_digest: String,
    continuation_reads: Vec<(PathBuf, usize, String)>,
    history_reads: Vec<(PathBuf, usize, String)>,
    joined: Option<Rc<JoinedRollout>>,
}

thread_local! {
    // One import first decides which rollouts are continuations, then reads the first rollout of
    // each thread. Keep that decision and its joined bytes for exactly this import: a long thread
    // is joined once, and the reading cannot reach a different answer from a second evaluation.
    static ROLLOUT_PLANS: RefCell<HashMap<String, Rc<RolloutPlan>>> = RefCell::new(HashMap::new());
}

/// Start a new import decision. The caller discovers a manifest, decides it, and reads it without
/// interleaving another manifest; plans must never leak from one such pass into the next.
pub(crate) fn begin_import() {
    ROLLOUT_PLANS.with(|plans| plans.borrow_mut().clear());
    ROLLOUT_INDEX.with(|index| *index.borrow_mut() = None);
}

fn plan_for(thread: &str, files: &[PathBuf], boundary: &ReadBoundary) -> Option<Rc<RolloutPlan>> {
    if let Some(plan) = ROLLOUT_PLANS.with(|plans| plans.borrow().get(thread).cloned()) {
        return Some(plan);
    }
    let index = index_for(files);
    let mut plan: Option<RolloutPlan> = None;
    let mut readable = Vec::new();
    for first in first_copies(thread, &index) {
        if let Ok(bytes) = plain_file(first, boundary) {
            readable.push((first.clone(), bytes, Value::Null));
        }
    }
    for (first, bytes, _) in fullest_prefix_copies(readable) {
        let first_len = bytes.len();
        let first_digest = crate::boundary::digest(&bytes);
        let joined = with_reverts_indexed(&first, &bytes, &index, boundary);
        // A copy that cannot make the join may be damaged; try the next copy before deciding.
        if joined.is_some() || plan.is_none() {
            plan = Some(RolloutPlan {
                first_len,
                first_digest,
                continuation_reads: joined.as_ref().map_or_else(Vec::new, |j| j.continuation_reads.clone()),
                history_reads: joined.as_ref().map_or_else(Vec::new, |j| j.history_reads.clone()),
                joined: joined.map(Rc::new),
            });
        }
        if plan.as_ref().is_some_and(|plan| plan.joined.is_some()) {
            break;
        }
    }
    let plan = Rc::new(plan?);
    ROLLOUT_PLANS.with(|plans| plans.borrow_mut().insert(thread.to_string(), plan.clone()));
    Some(plan)
}

/// Whether the bytes that went into the plan are still the beginning of the file now. Anything
/// behind them is newer writing and belongs to the next import, never to this checkpoint.
fn planned_prefix(file: &Path, len: usize, digest: &str, boundary: &ReadBoundary) -> Result<bool, ReaderError> {
    let bytes = plain_file(file, boundary)?;
    Ok(bytes.len() >= len && crate::boundary::digest(&bytes[..len]) == digest)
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
    let index = index_for(files);
    // An ordinary rollout has no join to plan. The bytes the source read just made are the only
    // read it needs; do not open it again or scan the manifest for it.
    if !has_continuations(thread, &index) {
        return Ok(None);
    }
    let Some(plan) = plan_for(thread, files, boundary) else { return Ok(None) };
    let changed = || ReaderError::Changed(format!(
        "Codex rollout thread {thread} changed while its import was being planned"
    ));
    // Copies of one rollout are alternate representations of the same bytes. Whatever copy the
    // source reader opened, compare its plaintext with the one validated plan instead of making a
    // second independent join decision for an active, archived or compressed copy.
    if bytes.len() < plan.first_len || crate::boundary::digest(&bytes[..plan.first_len]) != plan.first_digest {
        return Err(changed());
    }
    // Length and time are not evidence of the same content. Re-read every input of the plan and
    // compare the exact prefix that was used. Appended bytes are fine: the cached join ends before
    // them, and the next import plans again with them.
    for (file, len, digest) in plan.continuation_reads.iter().chain(&plan.history_reads) {
        if !planned_prefix(file, *len, digest, boundary).map_err(|_| changed())? {
            return Err(changed());
        }
    }
    Ok(plan.joined.as_ref().map(|joined| (
        joined.bytes.clone(),
        joined.taken_back.clone(),
        joined.shortened,
    )))
}

/// Whether this rollout is read with the first one of its thread. The answer comes from the
/// thread's one plan for this import, never from a second independent read of changing files.
pub(crate) fn read_with_the_first(agent: &str, file: &Path, files: &[PathBuf], boundary: &ReadBoundary) -> bool {
    if !keeps_rollouts(agent) {
        return false;
    }
    let Some((thread, _)) = rollout(file).filter(|(thread, id)| thread != id) else { return false };
    let index = index_for(files);
    has_continuations(thread, &index)
        && !first_copies(thread, &index).is_empty()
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
    let index = index_for(files);
    with_history_indexed(bytes, &index, boundary).map(|(bytes, shortened, _)| (bytes, shortened))
}

fn with_history_indexed(
    bytes: Vec<u8>,
    index: &RolloutIndex,
    boundary: &ReadBoundary,
) -> Result<(Vec<u8>, bool, Vec<(PathBuf, usize, String)>), ReaderError> {
    let header = bytes.split_inclusive(|b| *b == b'\n').next().unwrap_or_default();
    let mut current = serde_json::from_slice::<Value>(header).unwrap_or_default();
    let mut prefixes = Vec::new();
    let mut reads = Vec::new();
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
        let candidates: Vec<(&PathBuf, &str)> = index
            .by_rollout
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|file| rollout(file).map(|(thread, _)| (file, thread)))
            .collect();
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
            resolved = Some((parent, first.clone(), file.to_path_buf()));
            break;
        }
        let Some((parent, first, file)) = resolved else {
            // No copy of the parent can be used right now. Read the child
            // alone; a later scan retries and repairs when the parent appears.
            shortened = true;
            break;
        };
        size += parent.len();
        current = first;
        reads.push((file, parent.len(), crate::boundary::digest(&parent)));
        prefixes.push(parent);
    }
    if prefixes.is_empty() {
        return Ok((bytes, shortened, reads));
    }
    // The child's metadata must still be the first header, as for copied forks.
    let mut joined = Vec::with_capacity(size);
    joined.extend_from_slice(header);
    for prefix in prefixes.iter().rev() {
        joined.extend_from_slice(prefix);
    }
    joined.extend_from_slice(&bytes[header.len()..]);
    Ok((joined, shortened, reads))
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
                if row.get("payload").is_none_or(Value::is_null) {
                    row["payload"] = serde_json::json!({});
                }
                if let Some(payload) = row.get_mut("payload").and_then(Value::as_object_mut) {
                    payload.insert("forked_from_id".into(), parent.into());
                }
            }
        }
    }
    #[derive(Clone)]
    struct VisibleMessage {
        role: String,
        text: String,
        id: String,
        turn: String,
        part: usize,
        matched: bool,
    }
    // A session_meta row begins another part of a joined history. In a fork whose parent prefix
    // was placed behind the child's header, the return to the child's own thread is a boundary too.
    // Word-only matching never crosses either boundary: an undone or inherited prompt must not
    // suppress a new one after it.
    let mut part_of = vec![0; rows.len()];
    let mut part = 0;
    let mut current_thread: Option<String> = None;
    for (index, row) in rows.iter().enumerate() {
        let row_thread = if row["type"] == "session_meta" {
            row.pointer("/payload/session_id")
                .or_else(|| row.pointer("/payload/id"))
                .and_then(Value::as_str)
        } else {
            row.pointer("/payload/thread_id").and_then(Value::as_str)
        };
        if index > 0 && row["type"] == "session_meta" {
            part += 1;
        } else if let (Some(before), Some(now)) = (current_thread.as_deref(), row_thread) {
            if before != now {
                part += 1;
            }
        }
        if let Some(now) = row_thread {
            current_thread = Some(now.to_string());
        }
        part_of[index] = part;
    }
    let visible_message = |row: &Value, part: usize| -> Option<VisibleMessage> {
        if row["type"] != "event_msg" {
            return None;
        }
        let payload = &row["payload"];
        let (role, text, id) = match payload["type"].as_str() {
            Some("user_message") => (
                "user",
                payload["message"].as_str().unwrap_or_default().to_string(),
                payload["id"].as_str().unwrap_or_default().to_string(),
            ),
            Some("agent_message") => (
                "assistant",
                payload["message"].as_str().unwrap_or_default().to_string(),
                payload["id"].as_str().unwrap_or_default().to_string(),
            ),
            Some("item_completed") => {
                let item = &payload["item"];
                match item["type"].as_str() {
                    Some("UserMessage") => (
                        "user",
                        text_of(&item["content"]),
                        item["id"].as_str().unwrap_or_default().to_string(),
                    ),
                    Some("AgentMessage") => (
                        "assistant",
                        text_of(&item["content"]),
                        item["id"].as_str().unwrap_or_default().to_string(),
                    ),
                    _ => return None,
                }
            }
            _ => return None,
        };
        (!text.trim().is_empty()).then(|| VisibleMessage {
            role: role.to_string(),
            text,
            id,
            turn: payload["turn_id"].as_str().unwrap_or_default().to_string(),
            part,
            matched: false,
        })
    };
    let mut visibles: Vec<Option<VisibleMessage>> = rows
        .iter()
        .enumerate()
        .map(|(index, row)| visible_message(row, part_of[index]))
        .collect();
    // Position decides first: a response item directly behind a visible message is the provider
    // copy of that one. Only the remaining visible messages can match response items elsewhere.
    let mut paired_response = vec![false; rows.len()];
    for i in 1..rows.len() {
        if rows[i]["type"] != "response_item" || rows[i]["payload"]["type"] != "message" {
            continue;
        }
        let payload = &rows[i]["payload"];
        let role = payload["role"].as_str().unwrap_or_default();
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = text_of(&payload["content"]);
        if visibles.get_mut(i - 1).and_then(Option::as_mut).is_some_and(|visible| {
            let same = visible.role == role && visible.text.trim() == text.trim();
            if same {
                visible.matched = true;
            }
            same
        }) {
            paired_response[i] = true;
        }
    }
    for index in 0..rows.len() {
        let row = &mut rows[index];
        if paired_response[index] || row["type"] != "response_item" || row["payload"]["type"] != "message" {
            continue;
        }
        let payload = row["payload"].clone();
        let role = payload["role"].as_str().unwrap_or_default();
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = text_of(&payload["content"]);
        if text.trim().is_empty() {
            continue;
        }
        // Match the provider row by its own identity first, then by its turn. Words are the last
        // resort, and then only inside the same part of a joined history. Each visible message is
        // spent once, so two real equal prompts remain two.
        let id = payload["id"].as_str().unwrap_or_default();
        let turn = payload["turn_id"]
            .as_str()
            .or_else(|| payload.pointer("/internal_chat_message_metadata_passthrough/turn_id").and_then(Value::as_str))
            .unwrap_or_default();
        let mut matched = false;
        if !id.is_empty() {
            for visible in visibles.iter_mut().flatten() {
                if !visible.matched && visible.role == role && visible.id == id {
                    visible.matched = true;
                    matched = true;
                    break;
                }
            }
        }
        if !matched && !turn.is_empty() {
            for visible in visibles.iter_mut().flatten() {
                if !visible.matched && visible.role == role && visible.turn == turn {
                    visible.matched = true;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            for visible in visibles.iter_mut().flatten() {
                if !visible.matched
                    && visible.role == role
                    && visible.part == part_of[index]
                    && visible.text.trim() == text.trim()
                {
                    visible.matched = true;
                    matched = true;
                    break;
                }
            }
        }
        if matched {
            continue;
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
        // A continuation that loses a byte after the manifest decision no longer begins with the
        // bytes that were planned. The import must say so, never skip the difference silently.
        let mut shrunk = second_rollout(&first_text);
        shrunk.pop();
        std::fs::write(&second, shrunk).unwrap();
        let err = planned_with_reverts(&first, first_text.as_bytes(), &files, &boundary).unwrap_err();
        assert!(matches!(err, ReaderError::Changed(_)), "{err}");
    }

    #[test]
    fn every_copy_of_the_first_rollout_uses_the_validated_plan() {
        let temp = tempfile::tempdir().unwrap();
        let archive = temp.path().join("archived_sessions");
        std::fs::create_dir_all(&archive).unwrap();
        let first = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let copy = archive.join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let second = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}_{SECOND}.jsonl"));
        let first_text = first_rollout();
        std::fs::write(&first, &first_text).unwrap();
        std::fs::write(&copy, &first_text).unwrap();
        std::fs::write(&second, second_rollout(&first_text)).unwrap();
        let files = vec![first.clone(), copy.clone(), second.clone()];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        begin_import();
        assert!(read_with_the_first("codex-cli", &second, &files, &boundary));
        // A valid-looking but different archived copy is not allowed to make a second join decision.
        let altered = first_text.replace("first", "other");
        assert_eq!(altered.len(), first_text.len());
        let err = planned_with_reverts(&copy, altered.as_bytes(), &files, &boundary).unwrap_err();
        assert!(matches!(err, ReaderError::Changed(_)), "{err}");
    }

    #[test]
    fn a_same_size_same_time_continuation_change_is_an_error() {
        let temp = tempfile::tempdir().unwrap();
        let first = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let second = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}_{SECOND}.jsonl"));
        let first_text = first_rollout();
        std::fs::write(&first, &first_text).unwrap();
        std::fs::write(&second, second_rollout(&first_text)).unwrap();
        let modified = std::fs::metadata(&second).unwrap().modified().unwrap();
        let files = vec![first.clone(), second.clone()];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        begin_import();
        assert!(read_with_the_first("codex-cli", &second, &files, &boundary));
        let changed = second_rollout(&first_text).replace("second", "sec0nd");
        assert_eq!(changed.len(), second_rollout(&first_text).len());
        std::fs::write(&second, changed).unwrap();
        let file = std::fs::OpenOptions::new().read(true).write(true).open(&second).unwrap();
        file.set_modified(modified).unwrap();
        drop(file);
        let err = planned_with_reverts(&first, first_text.as_bytes(), &files, &boundary).unwrap_err();
        assert!(matches!(err, ReaderError::Changed(_)), "{err}");
    }

    #[test]
    fn a_continuation_that_grows_after_the_import_decision_uses_the_planned_end() {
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
        let extra = format!("{}\n", serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"after the plan"}}));
        std::fs::write(&second, format!("{}{extra}", second_rollout(&first_text))).unwrap();
        let planned = planned_with_reverts(&first, first_text.as_bytes(), &files, &boundary).unwrap().unwrap();
        let joined = String::from_utf8(planned.0).unwrap();
        assert!(!joined.contains("after the plan"), "{joined}");

        begin_import();
        assert!(read_with_the_first("codex-cli", &second, &files, &boundary));
        let next = planned_with_reverts(&first, first_text.as_bytes(), &files, &boundary).unwrap().unwrap();
        let joined = String::from_utf8(next.0).unwrap();
        assert_eq!(joined.matches("after the plan").count(), 1, "{joined}");
    }

    #[test]
    fn the_first_rollout_can_grow_after_the_import_decision() {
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
        let extra = format!("{}\n", serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":"first grew"}}));
        let grown = format!("{first_text}{extra}");
        std::fs::write(&first, &grown).unwrap();
        let planned = planned_with_reverts(&first, grown.as_bytes(), &files, &boundary).unwrap().unwrap();
        let joined = String::from_utf8(planned.0).unwrap();
        assert!(!joined.contains("first grew"), "{joined}");

        begin_import();
        assert!(read_with_the_first("codex-cli", &second, &files, &boundary));
        let next = planned_with_reverts(&first, grown.as_bytes(), &files, &boundary).unwrap().unwrap();
        let joined = String::from_utf8(next.0).unwrap();
        assert_eq!(joined.matches("first grew").count(), 1, "{joined}");
    }

}
