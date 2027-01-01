// Pi history module.
//
// Verification sources:
// - Session format: https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/docs/session-format.md
// - SessionManager implementation: https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/src/core/session-manager.ts
// - Message types: https://github.com/earendil-works/pi/blob/v1.12.0/packages/coding-agent/src/core/messages.ts
// - Base message types: https://github.com/earendil-works/pi/blob/v1.12.0/packages/ai/src/types.ts
// Versions 1 to 3 are read. Version 1 is a linear sequence. Versions 2 and 3 form a tree with
// id/parentId. Every leaf path is kept as a conversation. Branch identity follows the first child
// that left its parent path, so it stays stable as either side of the branch grows. Thinking blocks
// are not part of the reply and are not stored.

use super::shared::{failed_file_batch, guarded, make_provenance, parse_timestamp_val};
use crate::adapter_spec::{AdapterDef, HistorySourceDef};
use crate::boundary::{ReadBoundary, digest};
use crate::credentials::is_credential_file;
use crate::engine::SourceContext;
use crate::model::{
    ContentBlock, ImportBatch, ImportMode, Message, NormalizedSession, ReadStatus, Session,
    SourceProvenance, Usage, UsageObservation, UsageSemantics, normalized_message_id,
    normalized_session_id, normalized_usage_id, stable_id, stable_session_id,
};
use crate::readers::jsonl::{ReaderError, parse_jsonl};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use walkdir::WalkDir;

const COMPACTION_SUMMARY_PREFIX: &str = "The conversation history before this point was compacted into the following summary:\n\n<summary>\n";
const COMPACTION_SUMMARY_SUFFIX: &str = "\n</summary>";
const BRANCH_SUMMARY_PREFIX: &str =
    "The following is a summary of a branch that this conversation came back from:\n\n<summary>\n";
const BRANCH_SUMMARY_SUFFIX: &str = "\n</summary>";

pub fn parse_batches(
    adapter: &AdapterDef,
    source: &HistorySourceDef,
    context: &SourceContext,
    boundary: &ReadBoundary,
    root: &Path,
) -> Result<Vec<ImportBatch>, Box<dyn std::error::Error>> {
    let mut batches = Vec::new();
    let mut files = Vec::new();
    for entry in WalkDir::new(root).follow_links(false) {
        let entry = match entry {
            Ok(e) => e,
            Err(err) => {
                let relative = err
                    .path()
                    .and_then(|p| p.strip_prefix(root).ok())
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| "sessions".into());
                let io = ReaderError::Io(std::io::Error::other(err.to_string()));
                batches.push(failed_file_batch(adapter, source, context, &relative, &io));
                continue;
            }
        };
        let path = entry.path();
        if entry.file_type().is_dir() || is_credential_file(path) {
            continue;
        }
        if path.extension().and_then(|s| s.to_str()) != Some("jsonl") {
            continue;
        }
        let relative = path
            .strip_prefix(root)?
            .to_string_lossy()
            .replace('\\', "/");
        files.push((relative, path.to_path_buf()));
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));

    // Several forks can name the same large transcript. Keep only the header answer for this pass.
    let mut parent_ids = HashMap::new();
    for (relative, path) in files {
        let batch = guarded(|| {
            let bytes = boundary.read(&path)?;
            let rows = parse_jsonl(&bytes.bytes[..])?;
            let mut provenance = make_provenance(
                context,
                adapter,
                source,
                &relative,
                bytes.bytes.len() as u64,
                rows.len() as u64,
                &digest(&bytes.bytes),
            );
            if let Some(header) = rows.first() {
                parent_ids.entry(path).or_insert_with(|| header_id(header));
            }
            let parsed = parse_pi_file(adapter, &mut provenance, &rows, root, boundary, &mut parent_ids)?;
            let diagnostics = parsed.omissions.diagnostics(&provenance);
            Ok(ImportBatch {
                source: provenance,
                mode: ImportMode::Snapshot,
                read_status: ReadStatus::Complete,
                sessions: parsed.sessions,
                diagnostics,
                live_updates: vec![],
            })
        })
        .and_then(|read| read)
        .unwrap_or_else(|error| failed_file_batch(adapter, source, context, &relative, &error));
        batches.push(batch);
    }
    Ok(batches)
}

#[derive(Default)]
struct Omissions {
    entries: BTreeMap<String, usize>,
    content_blocks: BTreeMap<String, usize>,
    seen_entries: HashSet<(u32, String)>,
    seen_content_blocks: HashSet<(u32, String, usize)>,
}

impl Omissions {
    fn entry(&mut self, line: u32, kind: &str) {
        if self.seen_entries.insert((line, kind.to_string())) {
            *self.entries.entry(kind.to_string()).or_insert(0) += 1;
        }
    }

    fn content_block(&mut self, line: u32, kind: &str, position: usize) {
        if self.seen_content_blocks.insert((line, kind.to_string(), position)) {
            *self.content_blocks.entry(kind.to_string()).or_insert(0) += 1;
        }
    }

    fn diagnostics(&self, source: &SourceProvenance) -> Vec<armillary_model::ImportDiagnostic> {
        let mut out = Vec::new();
        for (kind, count) in &self.entries {
            let noun = if *count == 1 { "entry" } else { "entries" };
            out.push(armillary_model::ImportDiagnostic {
                source_key: source.key(),
                code: "left_out".into(),
                message: format!("Left out {count} pi {noun} of type {kind} in {}", source.source_path),
                retryable: false,
            });
        }
        for (kind, count) in &self.content_blocks {
            let noun = if *count == 1 { "content block" } else { "content blocks" };
            out.push(armillary_model::ImportDiagnostic {
                source_key: source.key(),
                code: "left_out".into(),
                message: format!("Left out {count} pi {noun} of type {kind} in {}", source.source_path),
                retryable: false,
            });
        }
        out
    }
}

struct ParsedPiFile {
    sessions: Vec<NormalizedSession>,
    omissions: Omissions,
}

struct PiEntry<'a> {
    line: u32,
    value: &'a Value,
    id: Option<String>,
    parent_id: Option<String>,
    kind: &'a str,
    timestamp: Option<i64>,
}

struct PendingUsage {
    native_event_id: Option<String>,
    record: u32,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    at: Option<i64>,
}

fn parse_pi_file(
    adapter: &AdapterDef,
    provenance: &mut SourceProvenance,
    rows: &[Value],
    root: &Path,
    boundary: &ReadBoundary,
    parent_ids: &mut HashMap<PathBuf, Option<String>>,
) -> Result<ParsedPiFile, ReaderError> {
    let Some(header) = rows.first() else {
        return Err(ReaderError::Parse("pi session file is empty".into()));
    };
    if header.get("type").and_then(Value::as_str) != Some("session") {
        return Err(ReaderError::Parse(
            "first JSONL record is not a pi session header".into(),
        ));
    }
    let version = match header.get("version") {
        None => 1,
        Some(value) => value.as_u64().ok_or_else(|| {
            ReaderError::Parse("pi session version is not a positive integer".into())
        })?,
    };
    if !(1..=3).contains(&version) {
        return Err(ReaderError::Parse(format!(
            "unsupported pi session version {version}"
        )));
    }
    let session_native_id = required_string(header, "id", 1)?.to_string();
    let started_at = header.get("timestamp").and_then(parse_timestamp_val);
    let project_root = header.get("cwd").and_then(Value::as_str).map(str::to_owned);
    let title = session_title(rows);

    let entries = parse_entries(rows, version)?;
    if entries.is_empty() {
        return Ok(ParsedPiFile { sessions: vec![], omissions: Omissions::default() });
    }

    let mut by_id = HashMap::new();
    if version >= 2 {
        for (index, entry) in entries.iter().enumerate() {
            let id = entry.id.as_deref().expect("version 2 entries have ids");
            if by_id.insert(id, index).is_some() {
                return Err(ReaderError::Parse(format!("duplicate pi entry id {id}")));
            }
        }
    }

    let mut children = vec![Vec::<usize>::new(); entries.len()];
    for (index, entry) in entries.iter().enumerate() {
        if version == 1 {
            if index > 0 {
                children[index - 1].push(index);
            }
            continue;
        }
        if let Some(parent) = entry.parent_id.as_deref() {
            if let Some(&parent_index) = by_id.get(parent) {
                if parent_index != index {
                    children[parent_index].push(index);
                }
            }
        }
    }

    if version >= 2 {
        // Pi itself treats an entry with a missing or self parent as a root. A disconnected
        // cycle is different: pi's own tree silently drops it, so the archive fails loudly
        // instead of accepting a partial history as complete.
        let roots = entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| {
                let orphan = entry
                    .parent_id
                    .as_deref()
                    .is_none_or(|parent| entry.id.as_deref() == Some(parent) || !by_id.contains_key(parent));
                orphan.then_some(index)
            })
            .collect::<Vec<_>>();
        let mut reachable = vec![false; entries.len()];
        let mut stack = roots;
        let mut reached = 0usize;
        while let Some(index) = stack.pop() {
            if reachable[index] {
                continue;
            }
            reachable[index] = true;
            reached += 1;
            stack.extend(children[index].iter().copied());
        }
        if reached != entries.len() {
            return Err(ReaderError::Parse(
                "pi entry tree has an unreachable entry or parent cycle".into(),
            ));
        }
    }

    let main_root = first_root(&entries, &by_id, version);
    let main_leaf = canonical_leaf(&entries, &children, main_root, version)?;
    let mut leaves: Vec<usize> = (0..entries.len())
        .filter(|&index| children[index].is_empty() && index != main_leaf)
        .collect();
    leaves.sort_unstable();
    let mut leaf_order = vec![main_leaf];
    leaf_order.extend(leaves);

    let file_parent = header
        .get("parentSession")
        .or_else(|| header.get("branchedFrom"))
        .and_then(Value::as_str)
        .and_then(|path| parent_native_id(path, root, boundary, parent_ids));
    // The parent header can arrive without a single byte changing in the fork.
    // Only its resolved id matters, not later edits to the parent's messages.
    if let Some(parent) = &file_parent {
        super::shared::fold_digest(&mut provenance.checkpoint.digest, &digest(parent.as_bytes()));
    }

    let mut omissions = Omissions::default();
    let mut sessions = Vec::new();
    let mut branches = Vec::new();
    for leaf in leaf_order {
        let path = entry_path(&entries, leaf, &by_id, version)?;
        let branch_key = branch_key(&entries, &children, &path, main_root, version);
        let is_main = branch_key.is_empty();
        if !is_main && !branch_adds_content(&entries, &path, &branch_key) {
            continue;
        }
        let native_id = branch_native_id(&session_native_id, &branch_key);
        let built = build_path_session(
            adapter,
            provenance,
            &entries,
            &path,
            native_id,
            project_root.clone(),
            title.clone(),
            started_at,
            &mut omissions,
        )?;
        let Some(mut session) = built else {
            continue;
        };
        if is_main {
            if let Some(native_parent) = &file_parent {
                session.session.native_parent_id = Some(native_parent.clone());
                session.session.parent_id =
                    Some(stable_session_id(&provenance.store.id, native_parent));
            }
        } else {
            branches.push((sessions.len(), branch_key));
        }
        sessions.push(session);
    }
    // A leaf can precede its parent's leaf in the file, and a settings-only
    // path has no chat. Resolve to the closest path we actually emitted.
    let emitted: HashSet<_> = sessions.iter().filter_map(|s| s.session.native_id.clone()).collect();
    for (index, key) in branches {
        let parent = (0..key.len()).rev()
            .map(|end| branch_native_id(&session_native_id, &key[..end]))
            .find(|id| emitted.contains(id));
        if let Some(native) = parent {
            let child = &mut sessions[index].session;
            child.parent_id = Some(stable_session_id(&provenance.store.id, &native));
            child.native_parent_id = Some(native);
        }
    }
    Ok(ParsedPiFile { sessions, omissions })
}

fn parse_entries(rows: &[Value], version: u64) -> Result<Vec<PiEntry<'_>>, ReaderError> {
    let mut entries = Vec::new();
    for (row_index, value) in rows.iter().enumerate().skip(1) {
        let line = row_index + 1;
        let kind = required_string(value, "type", line as u32)?;
        let id = match value.get("id") {
            Some(Value::String(id)) if !id.is_empty() => Some(id.clone()),
            Some(Value::String(_)) => {
                return Err(ReaderError::Parse(format!(
                    "line {line}: pi entry id is empty"
                )));
            }
            Some(_) => {
                return Err(ReaderError::Parse(format!(
                    "line {line}: pi entry id is not a string"
                )));
            }
            None => None,
        };
        if version >= 2 && id.is_none() {
            return Err(ReaderError::Parse(format!(
                "line {line}: pi tree entry has no id"
            )));
        }
        let parent_id = match value.get("parentId") {
            Some(Value::String(parent)) => Some(parent.clone()),
            None | Some(Value::Null) => None,
            Some(_) => {
                return Err(ReaderError::Parse(format!(
                    "line {line}: pi parentId is not a string or null"
                )));
            }
        };
        let timestamp = value.get("timestamp").and_then(parse_timestamp_val);
        entries.push(PiEntry {
            line: line as u32,
            value,
            id: if version >= 2 { id } else { None },
            parent_id: if version >= 2 { parent_id } else { None },
            kind,
            timestamp,
        });
    }
    Ok(entries)
}

fn first_root(entries: &[PiEntry<'_>], by_id: &HashMap<&str, usize>, version: u64) -> usize {
    if version == 1 {
        return 0;
    }
    entries
        .iter()
        .enumerate()
        .find(|(index, entry)| {
            entry.parent_id.as_deref().is_none_or(|parent| {
                by_id
                    .get(parent)
                    .is_none_or(|&parent_index| parent_index == *index)
            })
        })
        .map(|(index, _)| index)
        .unwrap_or(0)
}

fn canonical_leaf(
    entries: &[PiEntry<'_>],
    children: &[Vec<usize>],
    root: usize,
    version: u64,
) -> Result<usize, ReaderError> {
    if version == 1 {
        return Ok(entries.len() - 1);
    }
    let mut index = root;
    let mut seen = Vec::new();
    while let Some(&next) = children[index].first() {
        if seen.contains(&index) {
            return Err(ReaderError::Parse(
                "pi entry tree has a parent cycle".into(),
            ));
        }
        seen.push(index);
        index = next;
    }
    Ok(index)
}

fn branch_key(
    entries: &[PiEntry<'_>],
    children: &[Vec<usize>],
    path: &[usize],
    main_root: usize,
    version: u64,
) -> Vec<String> {
    if version == 1 || path.is_empty() {
        return Vec::new();
    }
    let mut key = Vec::new();
    if path[0] != main_root {
        if let Some(id) = &entries[path[0]].id {
            key.push(id.clone());
        }
    }
    for position in 1..path.len() {
        let parent = path[position - 1];
        let child = path[position];
        if children[parent].len() > 1 && children[parent].first() != Some(&child) {
            if let Some(id) = &entries[child].id {
                key.push(id.clone());
            }
        }
    }
    key
}

fn branch_native_id(session_native_id: &str, branch_key: &[String]) -> String {
    if branch_key.is_empty() {
        session_native_id.to_string()
    } else {
        format!("{session_native_id}#branch-{}", branch_key.join("+"))
    }
}

fn entry_path(
    entries: &[PiEntry<'_>],
    leaf: usize,
    by_id: &HashMap<&str, usize>,
    version: u64,
) -> Result<Vec<usize>, ReaderError> {
    let mut path = Vec::new();
    let mut current = Some(leaf);
    while let Some(index) = current {
        if path.contains(&index) {
            return Err(ReaderError::Parse(
                "pi entry tree has a parent cycle".into(),
            ));
        }
        path.push(index);
        if version == 1 {
            current = index.checked_sub(1);
        } else {
            current = entries[index]
                .parent_id
                .as_deref()
                .and_then(|parent| by_id.get(parent).copied());
        }
    }
    path.reverse();
    Ok(path)
}

fn contentless_entry(kind: &str) -> bool {
    matches!(
        kind,
        "usage" | "model_change" | "thinking_level_change" | "custom" | "label" | "session_info" | "context_edit"
    )
}

/// Whether the part of a branch path after its last fork contributes anything that can be chat
/// content. A branch made only of titles, labels, model or thinking-level changes, custom extension
/// state and usage records is not a conversation of its own. Unknown entries count as content:
/// leaving them out is already reported, and treating them as empty could hide a real chat.
fn branch_adds_content(entries: &[PiEntry<'_>], path: &[usize], branch_key: &[String]) -> bool {
    let Some(last_fork) = branch_key.last() else { return true };
    let start = path
        .iter()
        .position(|&index| entries[index].id.as_deref() == Some(last_fork.as_str()))
        .expect("a branch key comes from a fork on this path");
    path[start..].iter().any(|&index| !contentless_entry(entries[index].kind))
}

fn build_path_session(
    adapter: &AdapterDef,
    provenance: &SourceProvenance,
    entries: &[PiEntry<'_>],
    path: &[usize],
    native_id: String,
    project_root: Option<String>,
    title: Option<String>,
    started_at: Option<i64>,
    omissions: &mut Omissions,
) -> Result<Option<NormalizedSession>, ReaderError> {
    let session_id = normalized_session_id(
        &provenance.store.id,
        Some(&native_id),
        &provenance.source_path,
    );
    let source_key = provenance.key();
    let mut messages = Vec::new();
    let mut pending_usage = Vec::new();
    let mut model = None;

    for &index in path {
        let entry = &entries[index];
        match entry.kind {
            "message" => {
                let parsed = parse_agent_message(entry, provenance, omissions)?;
                let (message, usage, message_model) = parsed;
                if let Some(usage) = usage {
                    pending_usage.push(usage);
                }
                if message_model.is_some() {
                    model = message_model;
                }
                messages.push(message);
            }
            "custom_message" => {
                messages.push(parse_custom_message_entry(entry, omissions)?);
            }
            "compaction" => {
                let summary = required_string(entry.value, "summary", entry.line)?;
                if let Some(usage) = entry_usage(entry) {
                    pending_usage.push(usage);
                }
                let mut blocks = Vec::new();
                if let Some(system_message) = entry.value.get("systemMessage") {
                    blocks.extend(system_message_blocks(system_message, entry.line, omissions)?);
                }
                blocks.push(ContentBlock::Text {
                    text: format!("{COMPACTION_SUMMARY_PREFIX}{summary}{COMPACTION_SUMMARY_SUFFIX}"),
                });
                let mut message = metadata_message(entry, String::new());
                message.blocks = blocks;
                messages.push(message);
            }
            "branch_summary" => {
                let summary = required_string(entry.value, "summary", entry.line)?;
                let text = format!("{BRANCH_SUMMARY_PREFIX}{summary}{BRANCH_SUMMARY_SUFFIX}");
                if let Some(usage) = entry_usage(entry) {
                    pending_usage.push(usage);
                }
                messages.push(metadata_message(entry, text));
            }
            "usage" => {
                if let Some(usage) = entry_usage(entry) {
                    pending_usage.push(usage);
                }
            }
            "model_change" => {
                if let Some(model_id) = entry.value.get("modelId").and_then(Value::as_str) {
                    model = Some(model_id.to_string());
                }
            }
            "thinking_level_change" | "custom" | "context_edit" | "label" | "session_info" => {}
            other => omissions.entry(entry.line, other),
        }
    }

    if messages.is_empty() {
        return Ok(None);
    }

    let mut usage_observations = Vec::new();
    for usage in pending_usage {
        usage_observations.push(UsageObservation {
            event_id: normalized_usage_id(
                &session_id,
                usage.native_event_id.as_deref(),
                &source_key,
                provenance.generation,
                usage.record,
            ),
            semantics: UsageSemantics::Delta,
            input_tokens: usage.input_tokens,
            output_tokens: usage.output_tokens,
            at: usage.at,
        });
    }
    let usage = Usage::from_observations(usage_observations).map_err(ReaderError::Parse)?;

    let mut fixed_messages = Vec::with_capacity(messages.len());
    for mut message in messages {
        message.session_id = session_id.clone();
        message.id = normalized_message_id(
            &session_id,
            message.native_id.as_deref(),
            &source_key,
            provenance.generation,
            message.seq,
        );
        fixed_messages.push(message);
    }
    let turns = fixed_messages
        .iter()
        .filter(|message| {
            message.role == "user"
                && message.blocks.iter().any(|block| {
                    matches!(block, ContentBlock::Text { .. } | ContentBlock::Code { .. })
                })
        })
        .count() as u32;

    Ok(Some(NormalizedSession {
        session: Session {
            id: session_id,
            agent_id: adapter.id.clone(),
            installation_id: None,
            native_id: Some(native_id),
            provenance: provenance.clone(),
            project_root,
            title,
            started_at,
            ended_at: None,
            model,
            status: "unknown".into(),
            completion: None,
            turns,
            usage,
            parent_id: None,
            native_parent_id: None,
        },
        messages: fixed_messages,
    }))
}

fn parse_agent_message(
    entry: &PiEntry<'_>,
    provenance: &SourceProvenance,
    omissions: &mut Omissions,
) -> Result<(Message, Option<PendingUsage>, Option<String>), ReaderError> {
    let message_value = entry.value.get("message").ok_or_else(|| {
        ReaderError::Parse(format!(
            "line {}: pi message entry has no message",
            entry.line
        ))
    })?;
    let role = required_string(message_value, "role", entry.line)?;
    let at = message_value
        .get("timestamp")
        .and_then(parse_timestamp_val)
        .or(entry.timestamp);
    let mut usage = None;
    let mut model = None;

    let (role, blocks) = match role {
        "system" => ("system", system_message_blocks(message_value, entry.line, omissions)?),
        "user" => {
            let blocks = match message_value.get("content") {
                None | Some(Value::Null) => Vec::new(),
                Some(content) => text_and_image_blocks(content, entry.line, omissions)?,
            };
            ("user", blocks)
        },
        "assistant" => {
            let empty_content = Vec::new();
            let content = match message_value.get("content") {
                None | Some(Value::Null) => &empty_content,
                Some(Value::Array(items)) => items,
                Some(_) => {
                    return Err(ReaderError::Parse(format!(
                        "line {}: pi assistant content is not an array",
                        entry.line
                    )));
                }
            };
            let mut blocks = Vec::new();
            for (position, block) in content.iter().enumerate() {
                match block.get("type").and_then(Value::as_str) {
                    Some("text") => {
                        let text = required_string(block, "text", entry.line)?;
                        blocks.push(ContentBlock::Text {
                            text: text.to_string(),
                        });
                    }
                    Some("thinking") => {}
                    Some("toolCall") => {
                        let call_id = required_string(block, "id", entry.line)?.to_string();
                        let name = required_string(block, "name", entry.line)?.to_string();
                        let input = block.get("arguments").cloned().ok_or_else(|| {
                            ReaderError::Parse(format!(
                                "line {}: pi tool call has no arguments",
                                entry.line
                            ))
                        })?;
                        let mut files = Vec::new();
                        super::extract_files_from_value(&input, &mut files);
                        blocks.push(ContentBlock::ToolCall {
                            native_id: Some(call_id.clone()),
                            call_id,
                            name,
                            input,
                            files,
                        });
                    }
                    Some(other) => omissions.content_block(entry.line, other, position),
                    None => omissions.content_block(entry.line, "<missing>", position),
                }
            }
            let stop_reason = required_string(message_value, "stopReason", entry.line)?;
            if !matches!(
                stop_reason,
                "pending" | "stop" | "length" | "toolUse" | "error" | "aborted" | "deferred"
            ) {
                return Err(ReaderError::Parse(format!(
                    "line {}: unsupported pi assistant stopReason {stop_reason}",
                    entry.line
                )));
            }
            if matches!(stop_reason, "error" | "aborted") {
                let message = message_value
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .unwrap_or(stop_reason)
                    .to_string();
                blocks.push(ContentBlock::Error {
                    message,
                    code: Some(stop_reason.to_string()),
                });
            }
            if let Some(usage_value) = message_value.get("usage") {
                let input_tokens = usage_value.get("input").and_then(Value::as_u64);
                let output_tokens = usage_value.get("output").and_then(Value::as_u64);
                if input_tokens.is_some() || output_tokens.is_some() {
                    usage = Some(PendingUsage {
                        native_event_id: entry.id.clone(),
                        record: entry.line,
                        input_tokens,
                        output_tokens,
                        at,
                    });
                }
            }
            model = message_value
                .get("responseModel")
                .and_then(Value::as_str)
                .or_else(|| message_value.get("model").and_then(Value::as_str))
                .map(str::to_owned);
            ("assistant", blocks)
        }
        "toolResult" => {
            let call_id = required_string(message_value, "toolCallId", entry.line)?.to_string();
            let empty_content = Value::Array(Vec::new());
            let content = match message_value.get("content") {
                None | Some(Value::Null) => &empty_content,
                Some(content) => content,
            };
            let content_output = without_image_data(content);
            let mut output_parts = Map::new();
            for key in ["details", "nestedCalls", "durationMs"] {
                if let Some(value) = message_value.get(key) {
                    if !value.is_null() {
                        output_parts.insert(key.into(), without_image_data(value));
                    }
                }
            }
            // The model-visible result is the content array. Tool details and nested-tool records
            // are session data outside that array; when present, keep them beside it explicitly.
            let output = if output_parts.is_empty() {
                content_output
            } else {
                output_parts.insert("content".into(), content_output);
                Value::Object(output_parts)
            };
            let is_error = message_value
                .get("isError")
                .and_then(Value::as_bool)
                .ok_or_else(|| {
                    ReaderError::Parse(format!(
                        "line {}: pi tool result isError is not a boolean",
                        entry.line
                    ))
                })?;
            if let Some(usage_value) = message_value.get("usage") {
                // A tool that did nested model work reports it here. Pi counts it in the
                // session totals beside assistant and summary usage.
                let input_tokens = usage_value.get("input").and_then(Value::as_u64);
                let output_tokens = usage_value.get("output").and_then(Value::as_u64);
                if input_tokens.is_some() || output_tokens.is_some() {
                    usage = Some(PendingUsage {
                        native_event_id: entry.id.clone(),
                        record: entry.line,
                        input_tokens,
                        output_tokens,
                        at,
                    });
                }
            }
            (
                "tool",
                vec![ContentBlock::ToolResult {
                    call_id,
                    output,
                    is_error: Some(is_error),
                }],
            )
        }
        "bashExecution" => {
            let command = required_string(message_value, "command", entry.line)?.to_string();
            let mut input = Map::new();
            input.insert("command".into(), Value::String(command.clone()));
            let event_key = entry.id.clone().unwrap_or_else(|| {
                format!(
                    "{}:{}:{}",
                    provenance.key(),
                    provenance.generation,
                    entry.line
                )
            });
            let call_id = stable_id("tool", &[&format!("{event_key}:bash")]);
            let exit_code = message_value.get("exitCode").and_then(Value::as_i64);
            let cancelled = message_value
                .get("cancelled")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let truncated = message_value
                .get("truncated")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut output = Map::new();
            output.insert(
                "output".into(),
                message_value
                    .get("output")
                    .cloned()
                    .unwrap_or(Value::String(String::new())),
            );
            if let Some(exit_code) = exit_code {
                output.insert("exitCode".into(), exit_code.into());
            }
            output.insert("cancelled".into(), cancelled.into());
            output.insert("truncated".into(), truncated.into());
            if let Some(path) = message_value.get("fullOutputPath").and_then(Value::as_str) {
                output.insert("fullOutputPath".into(), path.into());
            }
            if let Some(error) = message_value.get("fullOutputError").and_then(Value::as_str) {
                output.insert("fullOutputError".into(), error.into());
            }
            let is_error = cancelled || exit_code.is_some_and(|code| code != 0);
            (
                "tool",
                vec![
                    ContentBlock::ToolCall {
                        call_id: call_id.clone(),
                        native_id: None,
                        name: "bash".into(),
                        input: Value::Object(input),
                        files: vec![],
                    },
                    ContentBlock::ToolResult {
                        call_id,
                        output: Value::Object(output),
                        is_error: Some(is_error),
                    },
                ],
            )
        }
        "custom" | "hookMessage" => {
            let content = message_value.get("content").ok_or_else(|| {
                ReaderError::Parse(format!(
                    "line {}: pi custom message has no content",
                    entry.line
                ))
            })?;
            ("system", text_and_image_blocks(content, entry.line, omissions)?)
        }
        "branchSummary" => {
            let summary = required_string(message_value, "summary", entry.line)?;
            (
                "system",
                vec![ContentBlock::Text {
                    text: format!("{BRANCH_SUMMARY_PREFIX}{summary}{BRANCH_SUMMARY_SUFFIX}"),
                }],
            )
        }
        "compactionSummary" => {
            let summary = required_string(message_value, "summary", entry.line)?;
            (
                "system",
                vec![ContentBlock::Text {
                    text: format!(
                        "{COMPACTION_SUMMARY_PREFIX}{summary}{COMPACTION_SUMMARY_SUFFIX}"
                    ),
                }],
            )
        }
        other => {
            return Err(ReaderError::Parse(format!(
                "line {}: unsupported pi message role {other}",
                entry.line
            )));
        }
    };

    Ok((
        Message {
            id: String::new(),
            session_id: String::new(),
            native_id: entry.id.clone(),
            seq: entry.line,
            role: role.into(),
            at,
            blocks,
        },
        usage,
        model,
    ))
}

fn entry_usage(entry: &PiEntry<'_>) -> Option<PendingUsage> {
    let usage_value = entry.value.get("usage")?;
    let input_tokens = usage_value.get("input").and_then(Value::as_u64);
    let output_tokens = usage_value.get("output").and_then(Value::as_u64);
    if input_tokens.is_none() && output_tokens.is_none() {
        return None;
    }
    Some(PendingUsage {
        native_event_id: entry.id.clone(),
        record: entry.line,
        input_tokens,
        output_tokens,
        at: entry.timestamp,
    })
}

fn system_message_blocks(message: &Value, line: u32, omissions: &mut Omissions) -> Result<Vec<ContentBlock>, ReaderError> {
    let mut blocks = Vec::new();
    if let Some(content) = message.get("content") {
        // Pi writes an empty string here when the prompt is carried by `sections`.
        if !content.is_null() && content.as_str() != Some("") {
            blocks.extend(text_and_image_blocks(content, line, omissions)?);
        }
    }
    if let Some(sections) = message.get("sections").and_then(Value::as_object) {
        for section in sections.values() {
            if let Some(text) = section.as_str() {
                blocks.push(ContentBlock::Text {
                    text: text.to_string(),
                });
            }
        }
    }
    let mut tools = Map::new();
    for key in ["toolsAdded", "toolsRemoved"] {
        if let Some(value) = message.get(key) {
            if !value.is_null() {
                tools.insert(key.into(), value.clone());
            }
        }
    }
    if !tools.is_empty() {
        blocks.push(ContentBlock::Code {
            code: serde_json::to_string_pretty(&Value::Object(tools))
                .unwrap_or_else(|_| "{}".into()),
            language: Some("json".into()),
        });
    }
    Ok(blocks)
}

fn parse_custom_message_entry(entry: &PiEntry<'_>, omissions: &mut Omissions) -> Result<Message, ReaderError> {
    let content = entry.value.get("content").ok_or_else(|| {
        ReaderError::Parse(format!(
            "line {}: pi custom_message has no content",
            entry.line
        ))
    })?;
    Ok(Message {
        id: String::new(),
        session_id: String::new(),
        native_id: entry.id.clone(),
        seq: entry.line,
        role: "system".into(),
        at: entry.timestamp,
        blocks: text_and_image_blocks(content, entry.line, omissions)?,
    })
}

fn metadata_message(entry: &PiEntry<'_>, text: String) -> Message {
    Message {
        id: String::new(),
        session_id: String::new(),
        native_id: entry.id.clone(),
        seq: entry.line,
        role: "system".into(),
        at: entry.timestamp,
        blocks: vec![ContentBlock::Text { text }],
    }
}

fn text_and_image_blocks(content: &Value, line: u32, omissions: &mut Omissions) -> Result<Vec<ContentBlock>, ReaderError> {
    if let Some(text) = content.as_str() {
        return Ok(vec![ContentBlock::Text {
            text: text.to_string(),
        }]);
    }
    let Some(items) = content.as_array() else {
        return Err(ReaderError::Parse(format!(
            "line {line}: pi message content is neither a string nor an array"
        )));
    };
    let mut blocks = Vec::new();
    for (position, item) in items.iter().enumerate() {
        match item.get("type").and_then(Value::as_str) {
            Some("text") => {
                blocks.push(ContentBlock::Text {
                    text: required_string(item, "text", line)?.to_string(),
                });
            }
            Some("image") => {
                blocks.push(ContentBlock::Attachment {
                    reference: "inline image".into(),
                    mime_type: item
                        .get("mimeType")
                        .and_then(Value::as_str)
                        .map(str::to_owned),
                    label: Some("image".into()),
                });
            }
            Some(other) => omissions.content_block(line, other, position),
            None => omissions.content_block(line, "<missing>", position),
        }
    }
    Ok(blocks)
}

fn without_image_data(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(without_image_data).collect()),
        Value::Object(fields) => {
            let mut out = Map::new();
            let is_image = fields.get("type").and_then(Value::as_str) == Some("image")
                || ["mimeType", "media_type"].iter().any(|key| {
                    fields.get(*key).and_then(Value::as_str).is_some_and(|mime| mime.starts_with("image/"))
                });
            for (key, inner) in fields {
                if is_image && key == "data" && inner.is_string() {
                    continue;
                }
                out.insert(key.clone(), without_image_data(inner));
            }
            Value::Object(out)
        }
        other => other.clone(),
    }
}

fn required_string<'a>(value: &'a Value, field: &str, line: u32) -> Result<&'a str, ReaderError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .ok_or_else(|| ReaderError::Parse(format!("line {line}: pi field {field} is not a string")))
}

fn session_title(rows: &[Value]) -> Option<String> {
    for row in rows.iter().skip(1).rev() {
        if row.get("type").and_then(Value::as_str) != Some("session_info") {
            continue;
        }
        return row
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_owned);
    }
    None
}

fn parent_native_id(
    parent_session: &str,
    root: &Path,
    boundary: &ReadBoundary,
    parent_ids: &mut HashMap<PathBuf, Option<String>>,
) -> Option<String> {
    let raw = Path::new(parent_session);
    let full = if raw.is_absolute() {
        raw.to_path_buf()
    } else {
        root.join(raw)
    };
    let root = lexical_normal(root)?;
    let full = lexical_normal(&full)?;
    if !full.starts_with(&root) {
        return None;
    }
    if let Some(id) = parent_ids.entry(full.clone()).or_insert_with(|| parent_id_from_header(&full, boundary)) {
        return Some(id.clone());
    }
    let stem = full.file_stem()?.to_str()?;
    pi_filename_parent_id(stem)
}

fn lexical_normal(path: &Path) -> Option<PathBuf> {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => out.push(prefix.as_os_str()),
            Component::RootDir => out.push(component.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return None;
                }
            }
            Component::Normal(part) => out.push(part),
        }
    }
    Some(out)
}

fn parent_id_from_header(path: &Path, boundary: &ReadBoundary) -> Option<String> {
    let bytes = match boundary.read(path) {
        Ok(bytes) => bytes,
        Err(_) => {
            // The parent path is optional evidence: when it cannot be read, the file name fallback
            // decides and this extra lookup is not a refusal of the session source itself.
            boundary.forget_refusal(path);
            return None;
        }
    };
    let first = bytes.bytes.split(|byte| *byte == b'\n').next()?;
    let first = if first.last() == Some(&b'\r') { &first[..first.len() - 1] } else { first };
    let row: Value = serde_json::from_slice(first).ok()?;
    header_id(&row)
}

fn header_id(row: &Value) -> Option<String> {
    if row.get("type").and_then(Value::as_str) != Some("session") {
        return None;
    }
    row.get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
}

fn pi_filename_parent_id(stem: &str) -> Option<String> {
    let (stamp, id) = stem.split_once('_')?;
    let bytes = stamp.as_bytes();
    let digit = |index: usize| bytes[index].is_ascii_digit();
    let valid_stamp = bytes.len() == 24
        && (0..24).all(|index| match index {
            4 | 7 | 13 | 16 | 19 => bytes[index] == b'-',
            10 => bytes[index] == b'T',
            23 => bytes[index] == b'Z',
            _ => digit(index),
        });
    (valid_stamp && !id.is_empty()).then(|| id.to_string())
}
