use crate::ExportService;
use armillary_model::{
    normalized_message_id, stable_session_id, ContentBlock, Message, NormalizedSession, Session, SourceProvenance,
    StoreIdentity, Usage,
};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub struct ExportMessage {
    pub native_id: Option<String>,
    pub role: String,
    pub at: Option<i64>,
    pub blocks: Vec<ContentBlock>,
}

pub struct ParsedConversation {
    pub native_id: String,
    pub title: Option<String>,
    pub started_at: Option<i64>,
    pub model: Option<String>,
    pub messages: Vec<ExportMessage>,
    pub other_answers: u32,
}

pub fn export_store(service: ExportService) -> StoreIdentity {
    StoreIdentity::new(service.store_namespace(), "chosen-export-files", "default")
}

pub fn stable_session_id_for(service: ExportService, native_id: &str) -> String {
    stable_session_id(&export_store(service).id, native_id)
}

fn text(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

fn seconds(v: &Value) -> Option<i64> {
    let ms = v.as_f64()? * 1000.0;
    (ms.abs() <= 9_007_199_254_740_991.0).then_some(ms as i64)
}

fn iso(v: &Value) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(v.as_str()?).ok().map(|t| t.timestamp_millis())
}

fn attachment(name: String, mime_type: Option<String>) -> ContentBlock {
    ContentBlock::Attachment { reference: name.clone(), label: Some(name), mime_type }
}

fn answer_text(body: &str) -> String {
    if !body.contains('\u{e200}') && !body.contains('\u{e203}') && !body.contains('\u{e204}') {
        return body.to_owned();
    }
    // Only complete spans change. Entities contribute their name, citations nothing.
    let mut answer = String::with_capacity(body.len());
    for span in body.split_inclusive('\u{e201}') {
        if let Some((before, marker)) = span.rsplit_once('\u{e200}') {
            let citation = marker.starts_with("cite\u{e202}") || marker.starts_with("filecite\u{e202}");
            if citation && marker.ends_with('\u{e201}') {
                answer.push_str(before);
                continue;
            }
            if let Some(payload) = marker
                .strip_prefix("entity\u{e202}")
                .and_then(|payload| payload.strip_suffix('\u{e201}'))
            {
                let name = serde_json::from_str::<Value>(payload)
                    .ok()
                    .and_then(|items| items.as_array()?.get(1)?.as_str().map(str::to_owned));
                if let Some(name) = name {
                    answer.push_str(before);
                    answer.push_str(&name);
                    continue;
                }
            }
        }
        answer.push_str(span);
    }
    answer.chars().filter(|c| !matches!(c, '\u{e203}' | '\u{e204}')).collect()
}

fn chatgpt_message(m: &Value, next: Option<&Value>) -> Option<ExportMessage> {
    let role = m["author"]["role"].as_str()?;
    let content = &m["content"];
    let assistant = role == "assistant";
    let markdown = m["metadata"]["model_dil_v2"]["fallbackMarkdown"].as_str().filter(|s| !s.trim().is_empty());
    // Consecutive task reports can start with thinking. Only a tool on this path
    // identifies an unaddressed text request, never reasoning or a sibling branch.
    let to_tool = assistant
        && content["content_type"] == "text"
        && markdown.is_none()
        && m["recipient"].is_null()
        && next.is_some_and(|n| {
            n["message"]["author"]["role"] == "tool"
                || matches!(
                    n["message"]["content"]["content_type"].as_str(),
                    Some("thoughts") | Some("reasoning_recap")
                )
        });
    let preamble = m["metadata"]["is_thinking_preamble_message"] == true;
    if !matches!(role, "user" | "assistant")
        || m["hidden"] == true
        || m["metadata"]["is_visually_hidden_from_conversation"] == true
        || (m["metadata"]["automation_id"].is_null() && (preamble || to_tool))
        || m["channel"] == "analysis"
        || m["recipient"].as_str().is_some_and(|to| to != "all")
    {
        return None;
    }
    let mut blocks = Vec::new();
    let files = m["metadata"]["attachments"].as_array().into_iter().flatten();
    match (content["content_type"].as_str()?, markdown) {
        ("text", Some(markdown)) if assistant => {
            let text = answer_text(markdown).replace("<escape>", "").replace("</escape>", "");
            if !text.is_empty() {
                blocks.push(ContentBlock::Text { text });
            }
        }
        ("text" | "multimodal_text", _) => {
            let mut named = HashSet::new();
            let mut unnamed_ids = 0;
            for file in files.clone().filter(|f| f["name"].as_str().is_some_and(|s| !s.is_empty())) {
                if let Some(id) = file["id"].as_str() {
                    named.insert(id);
                } else if file["mime_type"].as_str().is_some_and(|s| s.starts_with("image/")) {
                    unnamed_ids += 1;
                }
            }
            for part in content["parts"].as_array()? {
                let body = match part["content_type"].as_str() {
                    Some("audio_transcription" | "text") => &part["text"],
                    _ => part,
                };
                if let Some(body) = body.as_str() {
                    let text = if assistant { answer_text(body) } else { body.to_owned() };
                    if !text.is_empty() {
                        blocks.push(ContentBlock::Text { text });
                    }
                } else if part["content_type"] == "image_asset_pointer" {
                    let id = part["asset_pointer"].as_str().and_then(|s| s.rsplit('/').next());
                    if id.is_some_and(|id| named.contains(id)) {
                        continue;
                    }
                    if unnamed_ids > 0 {
                        unnamed_ids -= 1;
                        continue;
                    }
                    blocks.push(attachment("Image".into(), None));
                }
            }
        }
        // Assistant code records are tool requests. Visible Markdown code lives in text parts.
        ("code", _) if role == "user" => {
            blocks.push(ContentBlock::Code { code: text(&content["text"])?, language: text(&content["language"]) })
        }
        _ => return None,
    }
    for file in files {
        if let Some(name) = text(&file["name"]) {
            blocks.push(attachment(name, text(&file["mime_type"])));
        }
    }
    (!blocks.is_empty()).then(|| ExportMessage {
        native_id: text(&m["id"]),
        role: role.into(),
        at: seconds(&m["create_time"]),
        blocks,
    })
}

fn claude_message(m: &Value) -> Option<ExportMessage> {
    let role = match m["sender"].as_str()? {
        "human" => "user",
        "assistant" => "assistant",
        _ => return None,
    };
    let mut blocks = Vec::new();
    for part in m["content"].as_array().into_iter().flatten() {
        if part["type"] == "text" || part["type"] == "voice_note" {
            if let Some(text) = text(&part["text"]) {
                blocks.push(ContentBlock::Text { text });
            }
        }
    }
    if m["content"].as_array().is_none_or(Vec::is_empty) {
        if let Some(text) = text(&m["text"]) {
            blocks.push(ContentBlock::Text { text });
        }
    }
    let mut names = HashSet::new();
    for key in ["attachments", "files"] {
        for file in m[key].as_array().into_iter().flatten() {
            if let Some(name) = file["file_name"].as_str().filter(|s| !s.is_empty()) {
                if names.insert(name) {
                    blocks.push(attachment(name.into(), text(&file["file_type"])));
                }
            } else if role == "user" && key == "attachments" {
                if let Some(text) = text(&file["extracted_content"]) {
                    blocks.push(ContentBlock::Text { text });
                }
            } else if key == "files" && file["file_uuid"].as_str().is_some_and(|s| !s.is_empty()) {
                blocks.push(attachment("File".into(), None));
            }
        }
    }
    (!blocks.is_empty()).then(|| ExportMessage {
        native_id: text(&m["uuid"]),
        role: role.into(),
        at: iso(&m["created_at"]),
        blocks,
    })
}

fn claude_root(parent: &str) -> bool {
    matches!(parent, "00000000-0000-4000-8000-000000000000" | "00000000-0000-0000-0000-000000000000")
}

// Once a leaf is selected, only parent pointers determine the transcript.
fn branch<'a>(nodes: &HashMap<&'a str, &'a Value>, leaf: &'a str, parent: &str) -> Option<Vec<&'a str>> {
    let mut path = Vec::new();
    let mut id = leaf;
    loop {
        let node = nodes.get(id)?;
        path.push(id);
        if path.len() > nodes.len() {
            return None;
        }
        match node.as_object()?.get(parent) {
            None if parent == "parent" => break,
            Some(Value::Null) => break,
            Some(Value::String(p)) if parent == "parent" && p.is_empty() => break,
            Some(Value::String(p)) if parent == "parent_message_uuid" && claude_root(p) => break,
            Some(Value::String(p)) => id = p,
            _ => return None,
        }
    }
    path.reverse();
    Some(path)
}

fn active_messages<'a>(
    nodes: HashMap<&'a str, &'a Value>,
    leaf: &'a str,
    parent: &str,
    read: impl Fn(&Value, Option<&Value>) -> Option<ExportMessage>,
) -> Option<(Vec<ExportMessage>, u32)> {
    let path = branch(&nodes, leaf, parent)?;
    let messages = path
        .iter()
        .enumerate()
        .filter_map(|(i, id)| read(nodes[id], path.get(i + 1).map(|next| nodes[next])))
        .collect();
    let active: HashSet<_> = path.into_iter().collect();
    let mut child_keys = HashMap::new();
    for (&id, &node) in &nodes {
        if let Some(parent_id) = node.get(parent).and_then(Value::as_str) {
            // The map has no order. The smallest id keeps the count the same in every run.
            let child = child_keys.entry(parent_id).or_insert(id);
            *child = (*child).min(id);
        }
    }
    for (&id, &node) in &nodes {
        if let Some(children) = node.get("children").and_then(Value::as_array) {
            if let Some(child) = children.iter().filter_map(Value::as_str).find(|child| nodes.contains_key(*child)) {
                child_keys.insert(id, child);
            }
        }
    }
    let child_nodes: HashMap<_, _> = child_keys
        .into_iter()
        .filter_map(|(id, child)| nodes.get(child).map(|node| (id, *node)))
        .collect();
    let other = nodes
        .into_iter()
        .filter(|(id, node)| {
            !active.contains(id) && read(node, child_nodes.get(id).copied()).is_some_and(|m| m.role == "assistant")
        })
        .count();
    Some((messages, other as u32))
}

fn claude_messages(v: &Value) -> Option<(Vec<ExportMessage>, u32)> {
    let list = v["chat_messages"].as_array()?;
    let selected = v.get("current_leaf_message_uuid").filter(|id| !id.is_null());
    if selected.is_none() && list.iter().all(|m| m.get("parent_message_uuid").is_none()) {
        return Some((list.iter().filter_map(claude_message).collect(), 0));
    }
    let mut nodes = HashMap::new();
    let mut parents = HashSet::new();
    for node in list {
        let id = node["uuid"].as_str()?;
        if id.is_empty() || claude_root(id) || nodes.insert(id, node).is_some() {
            return None;
        }
        if let Some(parent) = node["parent_message_uuid"].as_str() {
            parents.insert(parent);
        }
    }
    let leaf = if let Some(id) = selected {
        id.as_str()?
    } else {
        // Keep full timestamp precision for retries. Later file order breaks ties
        // and decides between leaves when a time is absent.
        let time = |m: &Value| chrono::DateTime::parse_from_rfc3339(m["created_at"].as_str()?).ok();
        let latest = list
            .iter()
            .filter(|m| !parents.contains(m["uuid"].as_str().unwrap_or_default()))
            .reduce(|a, b| match (time(a), time(b)) {
                (Some(x), Some(y)) if x > y => a,
                _ => b,
            })?;
        latest["uuid"].as_str()?
    };
    active_messages(nodes, leaf, "parent_message_uuid", |m, _| claude_message(m))
}

pub(crate) fn parse(service: ExportService, v: &Value) -> Option<ParsedConversation> {
    let mut chat = match service {
        ExportService::ChatGpt => {
            let mapping = v["mapping"].as_object()?;
            let nodes = mapping.iter().map(|(id, n)| (id.as_str(), n)).collect();
            let (messages, other_answers) = active_messages(nodes, v["current_node"].as_str()?, "parent", |n, next| {
                chatgpt_message(&n["message"], next)
            })?;
            ParsedConversation {
                native_id: text(&v["conversation_id"]).or_else(|| text(&v["id"]))?,
                title: text(&v["title"]),
                started_at: seconds(&v["create_time"]),
                model: text(&v["default_model_slug"]),
                messages,
                other_answers,
            }
        }
        ExportService::Claude => {
            let (messages, other_answers) = claude_messages(v)?;
            ParsedConversation {
                native_id: text(&v["uuid"])?,
                title: text(&v["name"]),
                started_at: iso(&v["created_at"]),
                model: text(&v["model"]),
                messages,
                other_answers,
            }
        }
    };
    let mut ids = HashSet::new();
    if chat.messages.iter().filter_map(|m| m.native_id.as_ref()).any(|id| !ids.insert(id)) {
        return None;
    }
    chat.started_at = chat.started_at.or_else(|| chat.messages.iter().find_map(|m| m.at));
    Some(chat)
}

pub(crate) fn normalize(chat: ParsedConversation, provenance: SourceProvenance) -> NormalizedSession {
    let id = stable_session_id(&provenance.store.id, &chat.native_id);
    let key = provenance.key();
    let turns = chat
        .messages
        .iter()
        .filter(|m| {
            m.role == "user"
                && m.blocks.iter().any(|b| matches!(b, ContentBlock::Text { .. } | ContentBlock::Code { .. }))
        })
        .count() as u32;
    let messages = chat
        .messages
        .into_iter()
        .enumerate()
        .map(|(i, m)| {
            let seq = (i + 1) as u32;
            Message {
                id: normalized_message_id(&id, m.native_id.as_deref(), &key, provenance.generation, seq),
                session_id: id.clone(),
                native_id: m.native_id,
                seq,
                role: m.role,
                at: m.at,
                blocks: m.blocks,
            }
        })
        .collect();
    NormalizedSession {
        session: Session {
            id,
            agent_id: provenance.adapter_id.clone(),
            installation_id: None,
            native_id: Some(chat.native_id),
            provenance,
            project_root: None,
            title: chat.title,
            started_at: chat.started_at,
            ended_at: None,
            model: chat.model,
            status: "unknown".into(),
            completion: None,
            turns,
            usage: Usage::default(),
            parent_id: None,
            native_parent_id: None,
        },
        messages,
    }
}
