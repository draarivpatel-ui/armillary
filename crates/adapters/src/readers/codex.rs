//! A rollout has plain and compressed representations. Both are copies: only a readable
//! true byte extension may hide a shorter one.
use crate::boundary::{ReadBoundary, MAX_SOURCE_BYTES};
use crate::readers::jsonl::{is_cut_off, parse_jsonl, ReaderError};
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::io::Read;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

/// The agents that keep Codex rollouts. Open Interpreter is a fork with a home folder of its own.
pub fn keeps_rollouts(agent: &str) -> bool {
    matches!(agent, "codex-cli" | "open-interpreter")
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
pub(crate) fn rollout(path: &Path) -> Option<(&str, &str)> {
    let name = path.file_name()?.to_str()?;
    let name = name.strip_suffix(".zst").unwrap_or(name);
    let tail = name.strip_prefix("rollout-")?.strip_suffix(".jsonl")?.get(19..)?.strip_prefix('-')?;
    let (thread, id) = tail.split_once('_').unwrap_or((tail, tail));
    (thread.len() == 36 && id.len() == 36).then_some((thread, id))
}

fn header(bytes: &[u8], thread: &str) -> Option<Value> {
    let line = bytes.split_inclusive(|b| *b == b'\n').next()?;
    let first: Value = serde_json::from_slice(line).ok()?;
    (first["type"] == "session_meta" && first["payload"]["id"] == *thread).then_some(first)
}

/// Unselected continuations are delivered on their own. Report an unreadable one under
/// its own path, even when there was no first line for the JSONL reader to reject.
pub(crate) fn rollout_bytes(file: &Path, bytes: Vec<u8>) -> Result<Vec<u8>, ReaderError> {
    let continuation = rollout(file).filter(|(thread, id)| thread != id);
    let plain = if file.extension().is_some_and(|e| e == "zst") {
        decompress(&bytes).map_err(|error| match error {
            ReaderError::Io(_) if continuation.is_some() => ReaderError::DamagedLine("invalid rollout stream".into()),
            other => other,
        })?
    } else {
        bytes
    };
    if continuation.is_some_and(|(thread, _)| header(&plain, thread).is_none()) {
        return Err(ReaderError::DamagedLine("missing or invalid continuation header".into()));
    }
    Ok(plain)
}

type RewindError<'a> = (&'a Path, ReaderError);
/// The preferred readable continuation or the error that prevents a safe join.
type ChosenCopy<'a> = Result<(&'a Path, Vec<u8>, Value), RewindError<'a>>;

/// Copies that can take part in a rewind chain, one chosen copy for each continuation id.
fn continuation_copies<'a>(
    thread: &str,
    files: &'a [PathBuf],
    boundary: &ReadBoundary,
    shadowed: &HashSet<PathBuf>,
) -> Option<BTreeMap<&'a str, ChosenCopy<'a>>> {
    // The ids are UUIDs that start with the time. Of several copies the best one counts, as for a fork.
    let mut later: BTreeMap<&str, Vec<&PathBuf>> = BTreeMap::new();
    for (path, id) in files.iter().filter_map(|f| {
        rollout(f)
            .filter(|(t, id)| *t == thread && t != id && !shadowed.contains(f))
            .map(|r| (f, r.1))
    }) {
        later.entry(id).or_default().push(path);
    }
    if later.is_empty() {
        return None;
    }
    let mut chosen = BTreeMap::new();
    for (id, mut copies) in later {
        copies.sort_by_key(|file| {
            (file.to_string_lossy().contains("archived_sessions"), file.extension().is_some_and(|e| e == "zst"))
        });
        let mut failed = None;
        if let Some(copy) = copies.into_iter().find_map(|file| {
            let plain = match plain_file(file, boundary) {
                Ok(plain) => plain,
                Err(e @ (ReaderError::Limit(_) | ReaderError::Changed(_))) => {
                    failed = Some((file.as_path(), e));
                    return None;
                }
                Err(_) => return None,
            };
            let first = header(&plain, thread)?;
            Some((file.as_path(), plain, first))
        }) {
            chosen.insert(id, Ok(copy));
        } else if let Some(error) = failed {
            // Reading the first rollout alone would put taken-back turns back in the chat.
            chosen.insert(id, Err(error));
        }
    }
    (!chosen.is_empty()).then_some(chosen)
}

pub(crate) struct Joined {
    pub bytes: Vec<u8>,
    pub taken_back: Vec<bool>,
    pub shortened: bool,
    pub damaged: Vec<String>,
}

/// A partial final record can still grow. A broken record followed by more data cannot.
fn damaged_at(bytes: &[u8]) -> Option<usize> {
    let mut offset = 0;
    for line in bytes.split_inclusive(|b| *b == b'\n') {
        if !line.trim_ascii().is_empty() && serde_json::from_slice::<Value>(line).is_err() && !is_cut_off(line) {
            return Some(offset);
        }
        offset += line.len();
    }
    None
}

/// When turns are taken back, Codex goes on in another rollout of the same thread, whose header says up to which
/// record of an earlier one the conversation still counts. Put these rollouts behind the first one of the thread,
/// in the order they were started, so that no record changes its place. The flags say which records were taken back.
/// `None`: this is not the first rollout, there is no other one, or they do not fit together.
pub(crate) fn with_reverts<'a>(
    file: &'a Path,
    bytes: &[u8],
    files: &'a [PathBuf],
    boundary: &ReadBoundary,
    shadowed: &HashSet<PathBuf>,
) -> Option<Result<Joined, RewindError<'a>>> {
    let (thread, _) = rollout(file).filter(|(thread, id)| thread == id)?;
    let continuations = continuation_copies(thread, files, boundary, shadowed)?;
    let mut parts = vec![(thread, bytes.to_vec(), header(bytes, thread)?, file)];
    let mut damaged = BTreeMap::new();
    let mut size = bytes.len();
    for (id, copy) in continuations {
        let (path, mut plain, first) = match copy {
            Ok(copy) => copy,
            Err(error) => return Some(Err(error)),
        };
        size += plain.len();
        if size > MAX_SOURCE_BYTES as usize {
            return Some(Err((path, ReaderError::Limit("Codex rewind exceeds the source size limit".into()))));
        }
        if let Some(end) = damaged_at(&plain) {
            plain.truncate(end);
            damaged.insert(parts.len(), path.file_name()?.to_string_lossy().into_owned());
        }
        parts.push((id, plain, first, path));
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
        // A later rewind can point beyond the readable prefix of a damaged part.
        let end = if damaged.contains_key(&before) { end.min(parts[before].1.len()) } else { end };
        if end == 0 || parts[before].1.get(end - 1) != Some(&b'\n') {
            return None;
        }
        counts[before] = end;
        at = before;
    }
    let (mut joined, mut taken_back, mut shortened) = (Vec::new(), Vec::new(), false);
    for (i, (_, mut part, _, path)) in parts.into_iter().enumerate() {
        let mut counts = counts[i];
        if i < last {
            // Nothing is written there any more, so half a line stays one.
            part.truncate(part.iter().rposition(|b| *b == b'\n')? + 1);
        }
        if i == 0 {
            let own = part.len();
            (part, shortened) = match with_history(part, files, boundary) {
                Ok(history) => history,
                Err(e @ ReaderError::Limit(_)) => return Some(Err((path, e))),
                Err(_) => return None,
            };
            if counts > 0 {
                counts += part.len() - own;
            }
        }
        if i < last {
            let (kept, all) = (parse_jsonl(&part[..counts]).ok()?.len(), parse_jsonl(&part[..]).ok()?.len());
            taken_back.extend((0..all).map(|record| record >= kept));
        }
        if joined.len() + part.len() > MAX_SOURCE_BYTES as usize {
            return Some(Err((path, ReaderError::Limit("Codex rewind exceeds the source size limit".into()))));
        }
        joined.append(&mut part);
    }
    Some(Ok(Joined { bytes: joined, taken_back, shortened, damaged: damaged.into_values().collect() }))
}

/// Whether this rollout is read with the first one of its thread.
pub(crate) fn read_with_the_first(
    agent: &str,
    file: &Path,
    files: &[PathBuf],
    boundary: &ReadBoundary,
    shadowed: &HashSet<PathBuf>,
) -> bool {
    if !keeps_rollouts(agent) {
        return false;
    }
    let Some((thread, id)) = rollout(file).filter(|(thread, id)| thread != id) else { return false };
    files.iter().filter(|f| rollout(f) == Some((thread, thread))).any(|first| {
        let Ok(bytes) = plain_file(first, boundary) else { return false };
        continuation_copies(thread, files, boundary, shadowed)
            .is_some_and(|copies| {
                copies.get(id).and_then(|copy| copy.as_ref().ok()).is_some_and(|chosen| {
                    chosen.0 == file || plain_file(file, boundary).is_ok_and(|plain| plain == chosen.1)
                })
                    && with_reverts(first, &bytes, files, boundary, shadowed).is_some()
            })
    })
}


fn plain_file(file: &Path, boundary: &ReadBoundary) -> Result<Vec<u8>, ReaderError> {
    let raw = boundary.read(file)?.bytes;
    if file.extension().is_some_and(|e| e == "zst") { decompress(&raw) } else { Ok(raw) }
}

/// Copies of one rollout whose whole bytes are the beginning of another readable copy. The
/// comparison happens once for a manifest. Equal continuations are handled by read_with_the_first;
/// divergent copies reach the archive, which compares their messages.
pub(crate) fn prefix_shadowed(agent: &str, files: &[PathBuf], boundary: &ReadBoundary) -> HashSet<PathBuf> {
    let mut out = HashSet::new();
    if !keeps_rollouts(agent) {
        return out;
    }
    let mut groups: HashMap<String, Vec<PathBuf>> = HashMap::new();
    for file in files {
        if let Some((_, id)) = rollout(file) {
            groups.entry(id.to_string()).or_default().push(file.clone());
        }
    }
    for copies in groups.into_values().filter(|copies| copies.len() > 1) {
        let mut readable = Vec::new();
        for file in copies {
            // This scan is itself a file read. A panic in decompression or parsing must not stop
            // the pass; the file simply cannot suppress another copy and is delivered on its own.
            let read = catch_unwind(AssertUnwindSafe(|| {
                plain_file(&file, boundary).and_then(|bytes| {
                    parse_jsonl(&bytes[..])?;
                    Ok(bytes)
                })
            }));
            if let Ok(Ok(bytes)) = read {
                readable.push((file, bytes));
            }
        }
        for (shorter_file, shorter) in &readable {
            let hidden = readable.iter().any(|(longer_file, longer)| {
                longer_file != shorter_file && longer.len() > shorter.len() && longer.starts_with(shorter)
            });
            if hidden {
                out.insert(shorter_file.clone());
            }
        }
    }
    out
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
    let boundary = b"{\"type\":\"armillary_join_boundary\"}\n";
    for prefix in prefixes.iter().rev() {
        joined.extend_from_slice(prefix);
        joined.extend_from_slice(boundary);
    }
    joined.extend_from_slice(&bytes[header.len()..]);
    if joined.len() > MAX_SOURCE_BYTES as usize {
        return Err(ReaderError::Limit("Codex fork history exceeds the source size limit".into()));
    }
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

/// Default mode hides citations, plan mode also hides the plan block. A standalone
/// plan pairs with a Plan item, not with an unrelated answer or an absent row.
fn without_hidden_markup(text: &str) -> [Option<(&'static str, String)>; 2] {
    if !text.contains("<oai-mem-citation>") && !text.contains("<proposed_plan>") {
        return [None, None];
    }
    let mut citations = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("<oai-mem-citation>") {
        citations.push_str(&rest[..open]);
        let after = &rest[open + "<oai-mem-citation>".len()..];
        match after.find("</oai-mem-citation>") {
            Some(close) => rest = &after[close + "</oai-mem-citation>".len()..],
            None => rest = "",
        }
    }
    citations.push_str(rest);

    let mut out = String::with_capacity(citations.len());
    let mut plan = String::new();
    let mut hidden = false;
    for line in citations.split_inclusive('\n') {
        let plain = line.strip_suffix('\n').unwrap_or(line).trim();
        if plain == "<proposed_plan>" {
            hidden = true;
        } else if plain == "</proposed_plan>" && hidden {
            hidden = false;
        } else if hidden {
            plan.push_str(line);
        } else {
            out.push_str(line);
        }
    }
    let default_mode = (citations != text && citations.contains("<proposed_plan>")).then_some(("assistant", citations));
    let plan_mode = if out.trim().is_empty() && !plan.trim().is_empty() {
        Some(("plan", plan))
    } else {
        (out != text).then_some(("assistant", out))
    };
    [default_mode, plan_mode]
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
        if index > 0 && matches!(row["type"].as_str(), Some("session_meta" | "armillary_join_boundary")) {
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
                    Some("Plan") => (
                        "plan",
                        item["text"].as_str().map(str::to_owned).unwrap_or_else(|| text_of(&item["content"])),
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
    struct ResponseMessage {
        index: usize,
        role: String,
        text: String,
        comparisons: [Option<(&'static str, String)>; 2],
        id: String,
        turn: String,
        part: usize,
        provenance: Option<bool>,
        matched: bool,
    }
    impl ResponseMessage {
        fn words(&self, fallback: Option<usize>) -> Option<(&str, &str)> {
            if let Some(index) = fallback {
                self.comparisons[index].as_ref().map(|(role, text)| (*role, text.trim()))
            } else {
                Some((&self.role, self.text.trim()))
            }
        }
    }
    let mut responses = Vec::new();
    for (index, row) in rows.iter().enumerate() {
        if row["type"] != "response_item" || row["payload"]["type"] != "message" {
            continue;
        }
        let payload = &row["payload"];
        let role = payload["role"].as_str().unwrap_or_default();
        if !matches!(role, "user" | "assistant") {
            continue;
        }
        let text = text_of(&payload["content"]);
        if text.trim().is_empty() {
            continue;
        }
        let metadata = payload.pointer("/internal_chat_message_metadata_passthrough/content_item_metadata");
        let provenance = metadata.and_then(Value::as_array).map(|items| {
            items.iter().any(|item| item.pointer("/provenance/type").and_then(Value::as_str) == Some("user"))
        });
        let turn = payload["turn_id"]
            .as_str()
            .or_else(|| payload.pointer("/internal_chat_message_metadata_passthrough/turn_id").and_then(Value::as_str))
            .unwrap_or_default();
        let comparisons = if role == "assistant" { without_hidden_markup(&text) } else { [None, None] };
        let hidden_only = comparisons[1].as_ref().is_some_and(|(_, words)| words.trim().is_empty());
        responses.push(ResponseMessage {
            index,
            role: role.to_string(),
            text,
            comparisons,
            id: payload["id"].as_str().unwrap_or_default().to_string(),
            turn: turn.to_string(),
            part: part_of[index],
            provenance,
            matched: hidden_only,
        });
    }

    // Identity is the only certain copy proof. Every exact id pair is spent before any weaker
    // evidence is considered, so a weak match cannot consume the visible half of a later exact pair.
    let mut by_id: HashMap<(String, String), VecDeque<usize>> = HashMap::new();
    for (index, visible) in visibles.iter().enumerate() {
        if let Some(visible) = visible {
            if !visible.id.is_empty() {
                by_id.entry((visible.role.clone(), visible.id.clone())).or_default().push_back(index);
            }
        }
    }
    for response in &mut responses {
        if response.id.is_empty() {
            continue;
        }
        let key = (response.role.clone(), response.id.clone());
        if let Some(candidates) = by_id.get_mut(&key) {
            while let Some(index) = candidates.pop_front() {
                if let Some(visible) = visibles[index].as_mut().filter(|visible| !visible.matched) {
                    visible.matched = true;
                    response.matched = true;
                    break;
                }
            }
        }
    }

    // A turn is strong evidence only when the words are the same too. Two different messages of
    // one turn never consume one another.
    let mut by_turn_words: HashMap<(String, String, String), VecDeque<usize>> = HashMap::new();
    for (index, visible) in visibles.iter().enumerate() {
        if let Some(visible) = visible {
            if !visible.turn.is_empty() {
                by_turn_words
                    .entry((visible.role.clone(), visible.turn.clone(), visible.text.trim().to_string()))
                    .or_default()
                    .push_back(index);
            }
        }
    }
    // Literal words first, then default mode, then plan mode.
    let spellings = [None, Some(0), Some(1)];
    for fallback in spellings {
        for response in responses.iter_mut().filter(|r| !r.matched && !r.turn.is_empty()) {
            let Some((role, text)) = response.words(fallback) else { continue };
            let key = (role.to_owned(), response.turn.clone(), text.to_owned());
            if let Some(candidates) = by_turn_words.get_mut(&key) {
                while let Some(index) = candidates.pop_front() {
                    if let Some(visible) = visibles[index].as_mut().filter(|visible| !visible.matched) {
                        visible.matched = true;
                        response.matched = true;
                        break;
                    }
                }
            }
        }
    }

    // Words are the last resort. They stay inside one joined-history part, and two known different
    // turns are never collapsed. When a turn is missing on either side there is no contrary evidence.
    let mut by_words: HashMap<(String, usize, String), Vec<usize>> = HashMap::new();
    for (index, visible) in visibles.iter().enumerate() {
        if let Some(visible) = visible {
            by_words
                .entry((visible.role.clone(), visible.part, visible.text.trim().to_string()))
                .or_default()
                .push(index);
        }
    }
    for fallback in spellings {
        let mut pairs = Vec::new();
        for (response_index, response) in responses.iter().enumerate().filter(|(_, r)| !r.matched) {
            let Some((role, text)) = response.words(fallback) else { continue };
            let key = (role.to_owned(), response.part, text.to_owned());
            let Some(candidates) = by_words.get(&key) else { continue };
            for &index in candidates {
                let compatible = visibles[index].as_ref().is_some_and(|visible| {
                    !visible.matched
                        && (response.turn.is_empty() || visible.turn.is_empty() || visible.turn == response.turn)
                });
                if compatible {
                    // Closest pairs first; a provider row after its visible message wins a tie.
                    pairs.push((response.index.abs_diff(index), response.index <= index, response_index, index));
                }
            }
        }
        pairs.sort();
        for (_, _, response_index, visible_index) in pairs {
            if responses[response_index].matched {
                continue;
            }
            if let Some(visible) = visibles[visible_index].as_mut().filter(|visible| !visible.matched) {
                visible.matched = true;
                responses[response_index].matched = true;
            }
        }
    }

    // What found no visible partner is a message of its own. It is never dropped only because the
    // turn or the words looked close.
    for response in responses.iter().filter(|response| !response.matched) {
        let turn_aborted = response.role == "user" && response.text.starts_with("<turn_aborted>");
        if response.role == "user" && !turn_aborted {
            // New files say which input is the person's. In an old file without that provenance,
            // XML harness blocks are still not a prompt. Other user input is kept.
            if response.provenance == Some(false)
                || (response.provenance.is_none()
                    && (response.text.starts_with('<') || response.text.contains("<environment_context>")))
            {
                continue;
            }
        }
        let kind = if turn_aborted { "SystemMessage" } else if response.role == "user" { "UserMessage" } else { "AgentMessage" };
        let part_type = if response.role == "user" { "text" } else { "Text" };
        let row = &mut rows[response.index];
        row["payload"] = serde_json::json!({"type":"item_completed","item":{"type":kind,"id":response.id,
            "content":[{"type":part_type,"text":response.text}]}});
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

    fn rollout_text(words: &[&str]) -> String {
        let mut rows = vec![serde_json::json!({"type":"session_meta","payload":{"id":THREAD,"session_id":THREAD,"history_mode":"paginated"}}).to_string()];
        rows.extend(words.iter().map(|word| serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":word}}).to_string()));
        rows.join("\n") + "\n"
    }

    fn append_rollout_line(bytes: &str, word: &str) -> String {
        format!("{}{}\n", bytes, serde_json::json!({"type":"event_msg","payload":{"type":"user_message","message":word}}))
    }

    fn response_pair(visible: &str, response: &str) -> Vec<Value> {
        vec![
            serde_json::json!({"type":"event_msg","payload":{"type":"agent_message","message":visible}}),
            serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant",
                "content":[{"type":"output_text","text":response}]}}),
        ]
    }

    #[test]
    fn hidden_markup_does_not_make_a_response_a_second_answer() {
        for (visible, response) in [
            ("done", "done<oai-mem-citation>memory source</oai-mem-citation>"),
            ("before\nafter", "before\n<proposed_plan>\n- step\n</proposed_plan>\nafter"),
            ("plain answer", "plain answer"),
        ] {
            let mut rows = response_pair(visible, response);
            project(&mut rows);
            assert_eq!(rows[1]["type"], "response_item", "{visible}: {rows:?}");
        }
        let mut rows = response_pair("visible", "another answer");
        project(&mut rows);
        assert_eq!(rows[1]["type"], "event_msg", "a different answer still stays");
    }

    #[test]
    fn a_response_with_only_a_citation_is_not_a_message_of_its_own() {
        let text = "<oai-mem-citation>memory source</oai-mem-citation>";
        let mut rows = vec![serde_json::json!({"type":"response_item","payload":{"type":"message","role":"assistant",
            "content":[{"type":"output_text","text":text}]}})];
        project(&mut rows);
        assert_eq!(rows[0]["type"], "response_item", "{text}: {rows:?}");
    }

    #[test]
    fn only_a_readable_true_byte_extension_hides_a_copy() {
        let temp = tempfile::tempdir().unwrap();
        let short_path = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let long_path = temp.path().join("archived_sessions").join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        std::fs::create_dir_all(long_path.parent().unwrap()).unwrap();
        let short = rollout_text(&["short"]);
        let long = append_rollout_line(&short, "long");
        std::fs::write(&short_path, &short).unwrap();
        std::fs::write(&long_path, &long).unwrap();
        let files = vec![short_path.clone(), long_path.clone()];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        let hidden = prefix_shadowed("codex-cli", &files, &boundary);
        assert_eq!(hidden, HashSet::from([short_path.clone()]));

        // A compressed copy can be the readable extension, too. The shorter plain copy is the one left out.
        let zst_path = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl.zst"));
        std::fs::write(&zst_path, zstd::encode_all(long.as_bytes(), 3).unwrap()).unwrap();
        let files = vec![short_path.clone(), zst_path.clone()];
        assert_eq!(prefix_shadowed("codex-cli", &files, &boundary), HashSet::from([short_path.clone()]));

        // A damaged extension is not proof: the intact shorter copy is still delivered.
        let files = vec![short_path.clone(), long_path.clone()];
        std::fs::write(&long_path, format!("{short}{{not json}}\n")).unwrap();
        assert!(prefix_shadowed("codex-cli", &files, &boundary).is_empty());

        // Equal bytes are not a true beginning. Both copies reach the archive.
        std::fs::write(&long_path, &short).unwrap();
        assert!(prefix_shadowed("codex-cli", &files, &boundary).is_empty());
    }

    #[test]
    fn divergent_copies_are_both_delivered() {
        let temp = tempfile::tempdir().unwrap();
        let one_path = temp.path().join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        let two_path = temp.path().join("archived_sessions").join(format!("rollout-2026-12-01T12-00-00-{THREAD}.jsonl"));
        std::fs::create_dir_all(two_path.parent().unwrap()).unwrap();
        let one = rollout_text(&["one"]);
        let two = one.replacen("one", "two", 1);
        std::fs::write(&one_path, one).unwrap();
        std::fs::write(&two_path, two).unwrap();
        let files = vec![one_path, two_path];
        let boundary = ReadBoundary::new(&[temp.path().to_path_buf()]).unwrap();
        assert!(prefix_shadowed("codex-cli", &files, &boundary).is_empty());
    }
}
