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

fn chatgpt_message(m: &Value) -> Option<ExportMessage> {
    let role = m["author"]["role"].as_str()?;
    if !matches!(role, "user" | "assistant")
        || m["hidden"] == true
        || m["metadata"]["is_visually_hidden_from_conversation"] == true
        || m["metadata"]["is_thinking_preamble_message"] == true
        || m["channel"] == "analysis"
        || m["recipient"].as_str().is_some_and(|to| to != "all")
    {
        return None;
    }
    let content = &m["content"];
    let mut blocks = Vec::new();
    match content["content_type"].as_str()? {
        "text" | "multimodal_text" => {
            for part in content["parts"].as_array()? {
                if let Some(text) = text(part) {
                    blocks.push(ContentBlock::Text { text });
                } else if part["asset_pointer"].is_string() || part["content_type"] == "image_asset_pointer" {
                    blocks.push(attachment("Image".into(), None));
                }
            }
        }
        "code" => {
            blocks.push(ContentBlock::Code { code: text(&content["text"])?, language: text(&content["language"]) })
        }
        _ => return None,
    }
    for file in m["metadata"]["attachments"].as_array().into_iter().flatten() {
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
        if part["type"] == "text" {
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
    for key in ["attachments", "files"] {
        for file in m[key].as_array().into_iter().flatten() {
            if let Some(name) = text(&file["file_name"]) {
                blocks.push(attachment(name, text(&file["file_type"])));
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

// Follow parent pointers, not timestamps or the ordering of siblings in the file.
fn branch<'a>(nodes: &HashMap<&'a str, &'a Value>, leaf: &'a str, parent: &str) -> Option<Vec<&'a str>> {
    let mut path = Vec::new();
    let mut id = leaf;
    loop {
        let node = nodes.get(id)?;
        path.push(id);
        if path.len() > nodes.len() {
            return None;
        }
        match &node[parent] {
            Value::Null => break,
            Value::String(p) if parent == "parent_message_uuid" && p == "00000000-0000-0000-0000-000000000000" => {
                break
            }
            Value::String(p) => id = p,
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
    read: impl Fn(&Value) -> Option<ExportMessage>,
) -> Option<(Vec<ExportMessage>, u32)> {
    let path = branch(&nodes, leaf, parent)?;
    let messages = path.iter().filter_map(|id| read(nodes[id])).collect();
    let active: HashSet<_> = path.into_iter().collect();
    let other = nodes
        .into_iter()
        .filter(|(id, node)| !active.contains(id) && read(node).is_some_and(|m| m.role == "assistant"))
        .count();
    Some((messages, other as u32))
}

pub(crate) fn parse(service: ExportService, v: &Value) -> Option<ParsedConversation> {
    let mut chat = match service {
        ExportService::ChatGpt => {
            let nodes = v["mapping"].as_object()?.iter().map(|(id, n)| (id.as_str(), n)).collect();
            let (messages, other_answers) =
                active_messages(nodes, v["current_node"].as_str()?, "parent", |n| chatgpt_message(&n["message"]))?;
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
            let list = v["chat_messages"].as_array()?;
            let (messages, other_answers) = if v.get("current_leaf_message_uuid").is_some() {
                let leaf = v["current_leaf_message_uuid"].as_str()?;
                let mut nodes = HashMap::new();
                for node in list {
                    if nodes.insert(node["uuid"].as_str()?, node).is_some() {
                        return None;
                    }
                }
                active_messages(nodes, leaf, "parent_message_uuid", claude_message)?
            } else {
                // Older flat exports have no leaf. Never merge sibling answers into one chat.
                if list.iter().any(|node| node["parent_message_uuid"].is_string()) {
                    for (i, node) in list.iter().enumerate() {
                        match node["parent_message_uuid"].as_str() {
                            None | Some("00000000-0000-0000-0000-000000000000") if i == 0 => {}
                            Some(p) if i > 0 && list[i - 1]["uuid"] == p => {}
                            _ => return None,
                        }
                    }
                }
                (list.iter().filter_map(claude_message).collect(), 0)
            };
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
    if chat.messages.is_empty()
        || chat.messages.iter().filter_map(|m| m.native_id.as_ref()).any(|id| !ids.insert(id))
    {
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
