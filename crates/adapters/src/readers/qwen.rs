//! Every record of a Qwen Code chat names the one before it. A rewind goes on from an earlier record, and what
//! came after that one stays in the file (rewindRecording in packages/core/src/services/chatRecordingService.ts).
use crate::readers::jsonl::{parse_jsonl, ReaderError};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

/// Which records are not on the way from the last one back to the first. This is how Qwen Code itself finds the
/// conversation when it loads a chat (prepareTranscriptRecords in packages/core/src/utils/transcript-records.ts).
pub(crate) fn taken_back(rows: &[Value]) -> Vec<bool> {
    let mut first = HashMap::new();
    for (i, row) in rows.iter().enumerate().filter(|(_, row)| in_conversation(row)) {
        if let Some(id) = row["uuid"].as_str() {
            first.entry(id).or_insert(i);
        }
    }
    let parent = |id: &str| first.get(id).and_then(|i| rows[*i]["parentUuid"].as_str());
    let mut now = HashSet::new();
    let mut next = rows.iter().rfind(|row| in_conversation(row)).and_then(|row| row["uuid"].as_str());
    let mut whole = next.is_some();
    while let Some(id) = next {
        let known = first.get(id).is_some_and(|i| rows[*i].get("parentUuid").is_some());
        if !known || !now.insert(id) {
            // A record is missing or names none before it, or they go round. What was before is not known to
            // be taken back.
            whole = false;
            break;
        }
        next = parent(id);
    }
    // Whether each other record hangs from the conversation. Every one is visited once.
    let mut from_it = HashMap::new();
    let mut hangs = |id| {
        let mut way: Vec<&str> = vec![];
        let mut at = Some(id);
        let found = loop {
            match at {
                Some(id) if now.contains(id) => break true,
                Some(id) => {
                    if let Some(known) = from_it.get(id) {
                        break *known;
                    }
                    from_it.insert(id, false);
                    way.push(id);
                    at = parent(id);
                }
                None => break false,
            }
        };
        way.into_iter().for_each(|id| {
            from_it.insert(id, found);
        });
        found
    };
    rows.iter()
        .map(|row| {
            row["uuid"].as_str().is_some_and(|id| {
                let elsewhere = first.contains_key(id) && !now.contains(id) && row["isSidechain"] != true;
                elsewhere && (whole || hangs(id))
            })
        })
        .collect()
}

/// isTranscriptConversationRecord: notes that Qwen Code hangs beside the conversation do not lead it on.
fn in_conversation(row: &Value) -> bool {
    row["type"] != "system"
        || !matches!(
            row["subtype"].as_str(),
            Some(
                "session_artifact_event" | "session_artifact_snapshot" | "session_sources_snapshot"
                    | "generated_ui_state" | "managed_session_header_v1" | "managed_session_event_v1"
                    | "managed_session_commit_v1" | "managed_session_snapshot_base_v1"
            )
        )
}

/// The files Qwen Code writes beside one chat and uses for its own list and request log.
pub(crate) struct Sidecars {
    title: Option<String>,
    telemetry: Vec<Value>,
    /// Digests in a fixed order. They belong in the source checkpoint: a new title or error must be read again.
    pub(crate) digests: Vec<String>,
    /// Damaged sidecars that were left out without failing the chat itself.
    pub(crate) problems: Vec<String>,
}

/// Read `<chat>.title.json` and `<chat>.telemetry.json` when they exist. Missing sidecars are normal
/// for older versions and for archived chats; unreadable or damaged ones are left out with a note.
pub(crate) fn sidecars(
    file: &std::path::Path,
    boundary: &crate::boundary::ReadBoundary,
) -> Result<Sidecars, ReaderError> {
    let mut digests = Vec::new();
    let mut problems = Vec::new();
    let read = |suffix: &str, problems: &mut Vec<String>| -> Result<Option<crate::boundary::SourceBytes>, ReaderError> {
        let path = file.with_extension(suffix);
        match boundary.read(&path) {
            Ok(bytes) => Ok(Some(bytes)),
            Err(ReaderError::Io(e)) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(err) => {
                let kind = suffix.strip_suffix(".json").unwrap_or(suffix);
                problems.push(format!("Qwen {kind} sidecar could not be read and was left out: {err}"));
                Ok(None)
            }
        }
    };
    let title = if let Some(bytes) = read("title.json", &mut problems)? {
        digests.push(crate::boundary::digest(&bytes.bytes));
        match serde_json::from_slice::<Value>(&bytes.bytes) {
            Ok(title) => title
                .get("displayName")
                .and_then(Value::as_str)
                .map(str::to_owned)
                .filter(|title| !title.trim().is_empty()),
            Err(err) => {
                problems.push(format!("Qwen title sidecar is damaged and was left out: {err}"));
                None
            }
        }
    } else {
        None
    };
    let telemetry = if let Some(bytes) = read("telemetry.json", &mut problems)? {
        digests.push(crate::boundary::digest(&bytes.bytes));
        match parse_jsonl(&bytes.bytes[..]) {
            Ok(rows) => rows,
            Err(err) => {
                problems.push(format!("Qwen telemetry sidecar is damaged and was left out: {err}"));
                Vec::new()
            }
        }
    } else {
        Vec::new()
    };
    Ok(Sidecars { title, telemetry, digests, problems })
}

/// Put the sidecar title where the session mapping can read it, and attach a failed request's reason
/// to the prompt it belonged to. Qwen retries a failed request inside the same prompt: an error whose
/// prompt later succeeds is not a failed turn and is not shown as one.
pub(crate) fn apply_sidecars(rows: &mut [Value], sidecars: &Sidecars) {
    if let Some(title) = &sidecars.title {
        if let Some(first) = rows.iter_mut().find(|row| row["sessionId"].is_string()) {
            first["title"] = title.clone().into();
        }
    }

    use std::collections::{HashMap, HashSet};
    let mut execution_prompt: HashMap<String, String> = HashMap::new();
    let mut outcomes: HashMap<String, (String, String)> = HashMap::new();
    let mut errors = Vec::new();
    for row in &sidecars.telemetry {
        let Some(event) = row.pointer("/systemPayload/uiEvent") else { continue };
        match event.get("event.name").and_then(Value::as_str) {
            Some("request_lifecycle") => {
                let execution = event.get("executionId").and_then(Value::as_str).unwrap_or_default().to_string();
                let prompt = event.get("promptId").and_then(Value::as_str).unwrap_or_default().to_string();
                if execution.is_empty() || prompt.is_empty() {
                    continue;
                }
                execution_prompt.insert(execution.clone(), prompt.clone());
                if event.get("phase").and_then(Value::as_str) == Some("ended") {
                    if let Some(outcome) = event.get("outcome").and_then(Value::as_str) {
                        outcomes.insert(execution, (outcome.to_string(), prompt));
                    }
                }
            }
            Some("qwen-code.api_error") => {
                let execution = event.get("execution_id").and_then(Value::as_str).unwrap_or_default().to_string();
                let prompt = event.get("prompt_id").and_then(Value::as_str).unwrap_or_default().to_string();
                let message = event.get("error_message").and_then(Value::as_str).unwrap_or_default().to_string();
                if !execution.is_empty() && !prompt.is_empty() && !message.is_empty() {
                    errors.push((execution, prompt, message, event.get("error_type").and_then(Value::as_str).map(str::to_owned)));
                }
            }
            _ => {}
        }
    }
    let mut successful_prompts = HashSet::new();
    for (outcome, prompt) in outcomes.values() {
        if outcome == "success" {
            successful_prompts.insert(prompt.clone());
        }
    }
    let mut reported = HashSet::new();
    for (execution, prompt, message, code) in errors {
        if reported.contains(&execution) || successful_prompts.contains(&prompt) {
            continue;
        }
        reported.insert(execution.clone());
        let failed = outcomes.get(&execution).is_some_and(|(outcome, _)| outcome == "error");
        if !failed {
            continue;
        }
        for row in rows.iter_mut() {
            if row["type"] == "user" && row["promptId"] == prompt {
                if let Some(parts) = row.pointer_mut("/message/parts").and_then(Value::as_array_mut) {
                    let mut error = serde_json::json!({"type": "error", "message": message});
                    error["code"] = code.clone().into();
                    parts.push(error);
                }
                break;
            }
        }
    }
}

