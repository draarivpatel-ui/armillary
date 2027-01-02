use armillary_model::{
    normalized_message_id, normalized_session_id, stable_id, stable_session_id, taken_back_id, ContentBlock,
    ImportDiagnostic, Message, NormalizedSession, Session, SourceProvenance, StoreIdentity, Usage,
};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub struct ExportMessage {
    pub native_id: Option<String>,
    pub role: String,
    pub at: Option<i64>,
    pub blocks: Vec<ContentBlock>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedConversation {
    pub native_id: String,
    pub title: Option<String>,
    pub started_at: Option<i64>,
    pub updated_at: Option<i64>,
    pub model: Option<String>,
    pub messages: Vec<ExportMessage>,
    pub branch_messages: Vec<ExportMessage>,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hash = Sha256::new();
    hash.update(bytes);
    format!("{:x}", hash.finalize())
}

pub fn export_store(service: crate::ExportService) -> StoreIdentity {
    StoreIdentity::new(service.store_namespace(), "chosen-export-files", "default")
}

pub fn stable_session_id_for(service: crate::ExportService, native_id: &str) -> String {
    stable_session_id(&export_store(service).id, native_id)
}

fn text(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}
fn seconds(value: Option<&Value>) -> Option<i64> {
    let n = value?.as_f64()?;
    (n.is_finite() && n.abs() < 9_007_199_254_740.0).then_some((n * 1000.0) as i64)
}
fn iso(value: Option<&Value>) -> Option<i64> {
    let s = value?.as_str()?;
    chrono::DateTime::parse_from_rfc3339(s).ok().map(|t| t.timestamp_millis())
}
fn nonempty_blocks(blocks: Vec<ContentBlock>) -> Vec<ContentBlock> {
    blocks
        .into_iter()
        .filter(|b| !matches!(b, ContentBlock::Text { text } if text.is_empty()))
        .collect()
}

fn attachment(name: Option<String>, mime: Option<String>, reference: Option<String>, fallback: &str) -> ContentBlock {
    ContentBlock::Attachment {
        reference: reference.or_else(|| name.clone()).unwrap_or_else(|| fallback.to_string()),
        mime_type: mime,
        label: name.or_else(|| Some(fallback.to_string())),
    }
}

fn object_attachment(part: &Value) -> ContentBlock {
    let name = text(part.get("file_name")).or_else(|| text(part.get("name"))).or_else(|| text(part.get("filename")));
    let mime = text(part.get("mime_type")).or_else(|| text(part.get("mimeType"))).or_else(|| text(part.get("content_type")));
    let reference = text(part.get("asset_pointer"))
        .or_else(|| text(part.get("url")))
        .or_else(|| text(part.get("id")))
        .or_else(|| text(part.get("file_id")));
    let kind = text(part.get("type")).or_else(|| text(part.get("content_type"))).unwrap_or_else(|| "attachment".into());
    attachment(name, mime, reference, &kind)
}

fn chatgpt_parts(parts: Option<&Value>, blocks: &mut Vec<ContentBlock>) {
    for part in parts.and_then(Value::as_array).into_iter().flatten() {
        match part {
            Value::String(s) => blocks.push(ContentBlock::Text { text: s.clone() }),
            Value::Object(_) => {
                if let Some(s) = part.get("text").and_then(Value::as_str) {
                    blocks.push(ContentBlock::Text { text: s.to_string() });
                } else {
                    blocks.push(object_attachment(part));
                }
            }
            _ => {}
        }
    }
}

fn metadata_attachments(message: &Value, blocks: &mut Vec<ContentBlock>) {
    let direct = message.get("attachments").and_then(Value::as_array);
    let nested = message.pointer("/metadata/attachments").and_then(Value::as_array);
    let in_content = message.pointer("/content/attachments").and_then(Value::as_array);
    for item in direct.into_iter().chain(nested).chain(in_content).flatten() {
        let name = text(item.get("file_name")).or_else(|| text(item.get("name")));
        let mime = text(item.get("mime_type")).or_else(|| text(item.get("mimeType"))).or_else(|| text(item.get("file_type")));
        let reference = text(item.get("id")).or_else(|| text(item.get("asset_pointer"))).or_else(|| text(item.get("url")));
        blocks.push(attachment(name, mime, reference, "attachment"));
    }
}

fn chatgpt_blocks(message: &Value) -> Vec<ContentBlock> {
    let Some(content) = message.get("content") else { return vec![] };
    let kind = content.get("content_type").and_then(Value::as_str).unwrap_or("text");
    let mut blocks = Vec::new();
    match kind {
        "text" | "multimodal_text" => chatgpt_parts(content.get("parts"), &mut blocks),
        "code" => {
            if let Some(code) = text(content.get("text")) {
                blocks.push(ContentBlock::Code { code, language: text(content.get("language")) });
            }
        }
        "execution_output" | "tether_browsing_display" => {
            for key in ["text", "summary", "result"] {
                if let Some(s) = text(content.get(key)) {
                    blocks.push(ContentBlock::Text { text: s });
                }
            }
        }
        // Reasoning, memory and custom instructions are not the conversation's visible replies.
        "thoughts" | "reasoning_recap" | "user_editable_context" | "model_editable_context" => {}
        _ => {
            if content.get("parts").is_some() {
                chatgpt_parts(content.get("parts"), &mut blocks);
            } else if let Some(s) = text(content.get("text")) {
                blocks.push(ContentBlock::Text { text: s });
            } else {
                blocks.push(attachment(None, None, None, kind));
            }
        }
    }
    metadata_attachments(message, &mut blocks);
    nonempty_blocks(blocks)
}

fn hidden_chatgpt(message: &Value) -> bool {
    message.get("hidden").and_then(Value::as_bool) == Some(true)
        || message.pointer("/metadata/is_visually_hidden_from_conversation").and_then(Value::as_bool) == Some(true)
}

fn chatgpt_message(node_id: &str, value: &Value) -> Option<ExportMessage> {
    let role = value.pointer("/author/role").and_then(Value::as_str)?.to_string();
    if role == "system" || hidden_chatgpt(value) {
        return None;
    }
    let blocks = chatgpt_blocks(value);
    if blocks.is_empty() {
        return None;
    }
    Some(ExportMessage {
        native_id: text(value.get("id")).or_else(|| Some(node_id.to_string())),
        role,
        at: seconds(value.get("create_time")).or_else(|| seconds(value.get("update_time"))),
        blocks,
    })
}

fn active_chatgpt_nodes(mapping: &serde_json::Map<String, Value>, current: Option<&str>) -> Result<Vec<String>, String> {
    let mut cursor = current.map(str::to_owned);
    if cursor.as_deref().is_none_or(|id| !mapping.contains_key(id)) {
        cursor = mapping
            .iter()
            .filter(|(_, n)| n.get("children").and_then(Value::as_array).is_none_or(|c| c.is_empty()))
            .map(|(id, _)| id.clone())
            .max();
    }
    let Some(mut id) = cursor else { return Err("the conversation has no current message".into()) };
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    loop {
        if !seen.insert(id.clone()) {
            return Err("the conversation tree loops back on itself".into());
        }
        let Some(node) = mapping.get(&id) else { return Err("the conversation tree is missing its current message".into()) };
        ids.push(id.clone());
        let Some(parent) = node.get("parent").and_then(Value::as_str) else { break };
        id = parent.to_string();
    }
    ids.reverse();
    Ok(ids)
}

pub fn parse_chatgpt(value: &Value) -> Result<ParsedConversation, String> {
    let native_id = text(value.get("conversation_id")).or_else(|| text(value.get("id"))).ok_or("the conversation has no id")?;
    let mut messages = Vec::new();
    let mut branch_messages = Vec::new();
    if let Some(mapping) = value.get("mapping").and_then(Value::as_object) {
        let active = active_chatgpt_nodes(mapping, value.get("current_node").and_then(Value::as_str))?;
        let active_set: HashSet<_> = active.iter().cloned().collect();
        for id in &active {
            let node = mapping.get(id).ok_or("the conversation tree is missing a message")?;
            if let Some(message) = node.get("message").filter(|m| !m.is_null()) {
                if let Some(parsed) = chatgpt_message(id, message) {
                    messages.push(parsed);
                }
            }
        }
        for (id, node) in mapping {
            if active_set.contains(id) {
                continue;
            }
            if let Some(message) = node.get("message").filter(|m| !m.is_null()) {
                if let Some(parsed) = chatgpt_message(id, message) {
                    branch_messages.push(parsed);
                }
            }
        }
        branch_messages.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.native_id.cmp(&b.native_id)));
    } else if let Some(list) = value.get("messages").and_then(Value::as_array) {
        for (index, message) in list.iter().enumerate() {
            if let Some(parsed) = chatgpt_message(&format!("message-{index}"), message) {
                messages.push(parsed);
            }
        }
    } else {
        return Err("the conversation has neither a mapping nor a messages list".into());
    }
    Ok(ParsedConversation {
        native_id,
        title: text(value.get("title")).or_else(|| text(value.get("name"))),
        started_at: seconds(value.get("create_time")),
        updated_at: seconds(value.get("update_time")),
        model: text(value.get("default_model_slug")),
        messages,
        branch_messages,
    })
}

fn claude_tool_files(input: &Value) -> Vec<String> {
    ["file_path", "path", "notebook_path"]
        .iter()
        .filter_map(|key| input.get(key).and_then(Value::as_str).map(str::to_owned))
        .collect()
}

fn claude_blocks(message: &Value) -> Vec<ContentBlock> {
    let mut blocks = Vec::new();
    if let Some(parts) = message.get("content").and_then(Value::as_array) {
        for (index, part) in parts.iter().enumerate() {
            let kind = part.get("type").and_then(Value::as_str).unwrap_or("text");
            match kind {
                "text" => {
                    if let Some(s) = part.get("text").and_then(Value::as_str) {
                        blocks.push(ContentBlock::Text { text: s.to_string() });
                    }
                }
                "thinking" | "redacted_thinking" => {}
                "tool_use" => {
                    let native = text(part.get("id"));
                    let message_id = text(message.get("uuid")).unwrap_or_else(|| "message".into());
                    let index_text = index.to_string();
                    let call_id = native.clone().unwrap_or_else(|| stable_id("tool", &[&message_id, &index_text]));
                    let input = part.get("input").cloned().unwrap_or(Value::Null);
                    blocks.push(ContentBlock::ToolCall {
                        call_id,
                        native_id: native,
                        name: text(part.get("name")).unwrap_or_else(|| "tool".into()),
                        files: claude_tool_files(&input),
                        input,
                    });
                }
                "tool_result" => {
                    if let Some(call_id) = text(part.get("tool_use_id")).or_else(|| text(part.get("call_id"))) {
                        let mut output = part.get("content").cloned().unwrap_or(Value::Null);
                        armillary_model::drop_inline_data(&mut output);
                        blocks.push(ContentBlock::ToolResult { call_id, output, is_error: part.get("is_error").and_then(Value::as_bool) });
                    }
                }
                "image" | "document" => blocks.push(object_attachment(part)),
                _ => {
                    if let Some(s) = part.get("text").and_then(Value::as_str) {
                        blocks.push(ContentBlock::Text { text: s.to_string() });
                    }
                }
            }
        }
    }
    if blocks.is_empty() {
        if let Some(s) = text(message.get("text")) {
            blocks.push(ContentBlock::Text { text: s });
        }
    }
    for key in ["attachments", "files"] {
        for item in message.get(key).and_then(Value::as_array).into_iter().flatten() {
            let name = text(item.get("file_name")).or_else(|| text(item.get("name")));
            let mime = text(item.get("file_type")).or_else(|| text(item.get("mime_type")));
            blocks.push(attachment(name, mime, None, "attachment"));
        }
    }
    nonempty_blocks(blocks)
}

fn claude_message(index: usize, value: &Value) -> Option<ExportMessage> {
    let sender = value.get("sender").and_then(Value::as_str)?;
    let role = match sender {
        "human" => "user",
        other => other,
    }
    .to_string();
    let blocks = claude_blocks(value);
    if blocks.is_empty() {
        return None;
    }
    Some(ExportMessage {
        native_id: text(value.get("uuid")).or_else(|| Some(format!("message-{index}"))),
        role,
        at: iso(value.get("created_at")).or_else(|| iso(value.get("updated_at"))),
        blocks,
    })
}

fn claude_active_indexes(list: &[Value], leaf: Option<&str>) -> Result<(Vec<usize>, HashSet<usize>), String> {
    let Some(leaf) = leaf.filter(|leaf| list.iter().any(|m| m.get("uuid").and_then(Value::as_str) == Some(*leaf))) else {
        return Ok(((0..list.len()).collect(), (0..list.len()).collect()));
    };
    let by_id: HashMap<_, _> = list
        .iter()
        .enumerate()
        .filter_map(|(i, m)| m.get("uuid").and_then(Value::as_str).map(|id| (id.to_string(), i)))
        .collect();
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    let mut cursor = Some(leaf.to_string());
    while let Some(id) = cursor {
        if !seen.insert(id.clone()) {
            return Err("the conversation branches loop back on themselves".into());
        }
        let Some(index) = by_id.get(&id).copied() else { break };
        ids.push(index);
        let parent = list[index].get("parent_message_uuid").and_then(Value::as_str).unwrap_or("");
        cursor = (!parent.is_empty() && !parent.starts_with("00000000-0000-0000-0000-")).then_some(parent.to_string());
    }
    ids.reverse();
    let active: HashSet<_> = ids.iter().copied().collect();
    Ok((ids, active))
}

pub fn parse_claude(value: &Value) -> Result<ParsedConversation, String> {
    let native_id = text(value.get("uuid")).ok_or("the conversation has no uuid")?;
    let list = value.get("chat_messages").and_then(Value::as_array).ok_or("the conversation has no chat_messages list")?;
    let (active_ids, active) = claude_active_indexes(list, value.get("current_leaf_message_uuid").and_then(Value::as_str))?;
    let mut messages = Vec::new();
    let mut branches = Vec::new();
    for index in active_ids {
        if let Some(parsed) = claude_message(index, &list[index]) {
            messages.push(parsed);
        }
    }
    for (index, message) in list.iter().enumerate() {
        if active.contains(&index) {
            continue;
        }
        if let Some(parsed) = claude_message(index, message) {
            branches.push(parsed);
        }
    }
    branches.sort_by(|a, b| a.at.cmp(&b.at).then_with(|| a.native_id.cmp(&b.native_id)));
    Ok(ParsedConversation {
        native_id,
        title: text(value.get("name")),
        started_at: iso(value.get("created_at")),
        updated_at: iso(value.get("updated_at")),
        model: text(value.get("model")),
        messages,
        branch_messages: branches,
    })
}

fn convert_messages(messages: &[ExportMessage], session_id: &str, provenance: &SourceProvenance) -> Vec<Message> {
    messages
        .iter()
        .enumerate()
        .map(|(index, m)| {
            let seq = (index + 1) as u32;
            Message {
                id: normalized_message_id(session_id, m.native_id.as_deref(), &provenance.key(), provenance.generation, seq),
                session_id: session_id.to_string(),
                native_id: m.native_id.clone(),
                seq,
                role: m.role.clone(),
                at: m.at,
                blocks: m.blocks.clone(),
            }
        })
        .collect()
}

fn turns(messages: &[ExportMessage]) -> u32 {
    messages
        .iter()
        .filter(|m| m.role == "user" && m.blocks.iter().any(|b| matches!(b, ContentBlock::Text { .. } | ContentBlock::Code { .. })))
        .count() as u32
}

fn session_for(
    parsed: &ParsedConversation,
    provenance: &SourceProvenance,
    native_id: &str,
    parent: Option<(&str, &str)>,
    title: Option<String>,
    started_at: Option<i64>,
    messages: &[ExportMessage],
    service: crate::ExportService,
) -> NormalizedSession {
    let id = normalized_session_id(&provenance.store.id, Some(native_id), &provenance.source_path);
    NormalizedSession {
        session: Session {
            id: id.clone(),
            agent_id: service.agent_id().to_string(),
            installation_id: None,
            native_id: Some(native_id.to_string()),
            provenance: provenance.clone(),
            project_root: None,
            title,
            started_at,
            ended_at: None,
            model: parsed.model.clone(),
            status: "unknown".into(),
            completion: None,
            turns: turns(messages),
            usage: Usage::default(),
            parent_id: parent.map(|(id, _)| id.to_string()),
            native_parent_id: parent.map(|(_, native)| native.to_string()),
        },
        messages: convert_messages(messages, &id, provenance),
    }
}

/// The active conversation, and the branches that are not current as its taken-back session.
pub fn normalized_sessions(
    parsed: &ParsedConversation,
    provenance: &SourceProvenance,
    service: crate::ExportService,
) -> Vec<NormalizedSession> {
    let main = session_for(parsed, provenance, &parsed.native_id, None, parsed.title.clone(), parsed.started_at, &parsed.messages, service);
    if parsed.branch_messages.is_empty() {
        return vec![main];
    }
    let branch_native = taken_back_id(&parsed.native_id);
    let started = parsed.branch_messages.iter().filter_map(|m| m.at).min().or(parsed.started_at);
    let mut branch = session_for(
        parsed,
        provenance,
        &branch_native,
        Some((&main.session.id, &parsed.native_id)),
        Some("Branches not current".into()),
        started,
        &parsed.branch_messages,
        service,
    );
    branch.session.model = branch.session.model.take().or_else(|| parsed.model.clone());
    vec![main, branch]
}

#[allow(dead_code)]
fn _diagnostic(source_key: String, code: &str, message: String) -> ImportDiagnostic {
    ImportDiagnostic { source_key, code: code.into(), message, retryable: false }
}
