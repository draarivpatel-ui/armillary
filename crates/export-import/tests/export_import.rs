use flate2::write::DeflateEncoder;
use flate2::Compression;
use orrery_export_import::{
    export_store, normalized_sessions, scan_export, ExportService, EXPORT_ADAPTER_VERSION,
};
use armillary_model::{ContentBlock, Checkpoint, SourceProvenance};
use std::io::Write;

fn provenance() -> SourceProvenance {
    SourceProvenance {
        store: export_store(ExportService::ChatGpt),
        source_id: "chatgpt-export".into(),
        adapter_id: "chatgpt-export".into(),
        adapter_version: EXPORT_ADAPTER_VERSION.into(),
        source_path: "chatgpt-export/part-00000".into(),
        file_identity: "invented".into(),
        generation: 1,
        checkpoint: Checkpoint { revision: 1, offset: 10, records: 1, digest: "0".repeat(64) },
    }
}

fn chatgpt_export() -> serde_json::Value {
    serde_json::json!([
        {
            "conversation_id": "conv-1",
            "title": "Invented branch chat",
            "create_time": 1700000000.0,
            "update_time": 1700000100.0,
            "default_model_slug": "gpt-invented",
            "current_node": "n3",
            "mapping": {
                "root": {"id":"root","parent":null,"children":["n1"],"message":null},
                "n1": {"id":"n1","parent":"root","children":["n2","a1"],"message":{
                    "id":"m1","author":{"role":"user"},"create_time":1700000001.0,
                    "content":{"content_type":"text","parts":["Please keep these exact words"]}
                }},
                "n2": {"id":"n2","parent":"n1","children":["n3"],"message":{
                    "id":"m2","author":{"role":"assistant"},"create_time":1700000002.0,
                    "content":{"content_type":"text","parts":["First answer"]}
                }},
                "n3": {"id":"n3","parent":"n2","children":[],"message":{
                    "id":"m3","author":{"role":"user"},"create_time":1700000003.0,
                    "content":{"content_type":"multimodal_text","parts":["Look at ","{"],
                        "attachments":[{"id":"file-invented","name":"invented.txt","mime_type":"text/plain"}]}
                }},
                "a1": {"id":"a1","parent":"n1","children":[],"message":{
                    "id":"alt1","author":{"role":"assistant"},"create_time":1700000004.0,
                    "content":{"content_type":"text","parts":["Edited away answer"]}
                }},
                "sys": {"id":"sys","parent":"root","children":[],"message":{
                    "id":"sys1","author":{"role":"system"},"create_time":1700000005.0,
                    "content":{"content_type":"text","parts":["hidden instruction"]}
                }}
            }
        },
        {"broken": true}
    ])
}

#[test]
fn chatgpt_active_branch_and_attachments_are_normalized() {
    let json = serde_json::to_vec(&chatgpt_export()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("conversations.json");
    std::fs::write(&file, json).unwrap();
    let mut seen = Vec::new();
    let summary = scan_export(&file, &|| false, |item| {
        seen.push(item);
        Ok(())
    }).unwrap();
    assert_eq!(summary.conversations, 1);
    assert_eq!(summary.damaged, 1);
    assert_eq!(seen.len(), 1);
    let parsed = &seen[0].parsed;
    assert_eq!(parsed.messages.len(), 3);
    assert_eq!(parsed.messages[0].blocks[0], ContentBlock::Text { text: "Please keep these exact words".into() });
    assert_eq!(parsed.branch_messages.len(), 1);
    assert!(parsed.branch_messages.iter().all(|m| !m.blocks.iter().any(|b| matches!(b, ContentBlock::Text { text } if text == "hidden instruction"))));

    let sessions = normalized_sessions(parsed, &provenance(), ExportService::ChatGpt);
    assert_eq!(sessions.len(), 2);
    assert_eq!(sessions[1].session.title.as_deref(), Some("Branches not current"));
    assert_eq!(sessions[1].session.native_parent_id.as_deref(), Some("conv-1"));
    assert!(sessions[0].messages[2].blocks.iter().any(|b| matches!(b, ContentBlock::Attachment { label: Some(label), .. } if label == "invented.txt")));
}

#[test]
fn claude_export_prefers_content_and_keeps_file_names_only() {
    let document = serde_json::json!([{
        "uuid":"claude-1","name":"Invented Claude chat","created_at":"2026-03-15T10:00:00.000000Z",
        "updated_at":"2026-03-15T10:05:00.000000Z","model":"claude-invented","current_leaf_message_uuid":"c2",
        "chat_messages":[
            {"uuid":"c1","parent_message_uuid":"00000000-0000-0000-0000-000000000000","sender":"human","created_at":"2026-03-15T10:00:01.000000Z",
             "text":"fallback must not win","content":[{"type":"text","text":"Exact human words"},{"type":"thinking","thinking":"not shown"}],
             "attachments":[{"file_name":"notes.txt","file_size":10,"file_type":"text/plain","extracted_content":"do not copy"}]},
            {"uuid":"c2","parent_message_uuid":"c1","sender":"assistant","created_at":"2026-03-15T10:01:01.000000Z",
             "text":"","content":[{"type":"text","text":"Claude answer"}]},
            {"uuid":"c3","parent_message_uuid":"c1","sender":"assistant","created_at":"2026-03-15T10:02:01.000000Z",
             "text":"Edited away Claude answer","content":[]}
        ]
    }]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("conversations.json");
    std::fs::write(&file, serde_json::to_vec(&document).unwrap()).unwrap();
    let mut seen = Vec::new();
    let summary = scan_export(&file, &|| false, |item| {
        seen.push(item);
        Ok(())
    }).unwrap();
    assert_eq!(summary.conversations, 1);
    let parsed = &seen[0].parsed;
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(parsed.branch_messages.len(), 1);
    assert!(parsed.messages[0].blocks.iter().any(|b| matches!(b, ContentBlock::Text { text } if text == "Exact human words")));
    assert!(!parsed.messages[0].blocks.iter().any(|b| matches!(b, ContentBlock::Text { text } if text == "fallback must not win" || text == "not shown")));
    assert!(parsed.messages[0].blocks.iter().any(|b| matches!(b, ContentBlock::Attachment { reference, .. } if reference == "notes.txt")));
    assert!(!parsed.messages[0].blocks.iter().any(|b| matches!(b, ContentBlock::Text { text } if text == "do not copy")));
}

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xedb88320 } else { crc >> 1 };
        }
    }
    !crc
}

fn zip_with(entries: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, plain) in entries {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::fast());
        encoder.write_all(plain).unwrap();
        let compressed = encoder.finish().unwrap();
        let offset = out.len() as u32;
        let crc = crc32(plain);
        out.extend_from_slice(&0x04034b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&8u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        out.extend_from_slice(&(plain.len() as u32).to_le_bytes());
        out.extend_from_slice(&(name.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(&compressed);

        central.extend_from_slice(&0x02014b50u32.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&20u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&8u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&(compressed.len() as u32).to_le_bytes());
        central.extend_from_slice(&(plain.len() as u32).to_le_bytes());
        central.extend_from_slice(&(name.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0u32.to_le_bytes());
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name.as_bytes());
    }
    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);
    out.extend_from_slice(&0x06054b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out
}

#[test]
fn split_deflated_zip_is_streamed_in_order() {
    let one = serde_json::to_vec(&serde_json::json!([{"uuid":"one","name":"One","created_at":"2026-01-01T00:00:00Z","chat_messages":[]}])).unwrap();
    let two = serde_json::to_vec(&serde_json::json!([{"uuid":"two","name":"Two","created_at":"2026-01-02T00:00:00Z","chat_messages":[]}])).unwrap();
    let zip = zip_with(&[("conversations-001.json", &two), ("conversations-000.json", &one)]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.zip");
    std::fs::write(&file, zip).unwrap();
    let mut ids = Vec::new();
    let summary = scan_export(&file, &|| false, |item| {
        ids.push(item.parsed.native_id);
        Ok(())
    }).unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(summary.conversations, 2);
    assert_eq!(ids, vec!["one", "two"]);
}

#[test]
fn a_nested_privacy_zip_is_read() {
    let json = serde_json::to_vec(&serde_json::json!([{"uuid":"nested","name":"Nested","created_at":"2026-01-03T00:00:00Z","chat_messages":[]}])).unwrap();
    let inner = zip_with(&[("conversations.json", &json)]);
    let outer = zip_with(&[("User Online Activity/invented.zip", &inner)]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("privacy.zip");
    std::fs::write(&file, outer).unwrap();
    let mut ids = Vec::new();
    let summary = scan_export(&file, &|| false, |item| {
        ids.push(item.parsed.native_id);
        Ok(())
    }).unwrap();
    assert_eq!(summary.files, 1);
    assert_eq!(ids, vec!["nested"]);
}

#[test]
fn a_zip_without_conversations_gets_one_plain_sentence() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("other.zip");
    std::fs::write(&file, zip_with(&[("user.json", b"{}")]).as_slice()).unwrap();
    let err = scan_export(&file, &|| false, |_| Ok(())).unwrap_err();
    assert_eq!(err.message, "This zip is not a ChatGPT or Claude export.");
}
