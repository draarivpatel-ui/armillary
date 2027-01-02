use armillary_model::ContentBlock;
use flate2::write::DeflateEncoder;
use flate2::Compression;
use orrery_export_import::scan_export;
use std::io::Write;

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
                    "content":{"content_type":"multimodal_text","parts":["Look at ","{"]},"metadata":{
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
    })
    .unwrap();
    assert_eq!(summary.conversations, 1);
    assert_eq!(summary.damaged, 1);
    assert_eq!(seen.len(), 1);
    let parsed = &seen[0].parsed;
    assert_eq!(parsed.messages.len(), 3);
    assert_eq!(parsed.messages[0].blocks[0], ContentBlock::Text { text: "Please keep these exact words".into() });
    assert_eq!(summary.other_answers, 1);
    assert!(parsed.messages[2]
        .blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::Attachment { label: Some(label), .. } if label == "invented.txt")));
}

#[test]
fn private_steps_are_neither_messages_nor_alternate_answers() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let chats: Vec<_> = [
        serde_json::json!({"hidden":true}),
        serde_json::json!({"channel":"analysis"}),
        serde_json::json!({"recipient":"python"}),
        serde_json::json!({"metadata":{"is_thinking_preamble_message":true}}),
    ]
    .into_iter()
    .map(|flags| {
        let mut chat = chatgpt_export()[0].clone();
        for node in ["n2", "a1"] {
            let message = chat["mapping"][node]["message"].as_object_mut().unwrap();
            message.extend(flags.as_object().unwrap().clone());
        }
        chat
    })
    .collect();
    std::fs::write(&file, serde_json::to_vec(&chats).unwrap()).unwrap();
    let summary = scan_export(&file, &|| false, |item| {
        assert_eq!(item.parsed.messages.len(), 2);
        assert!(item.parsed.messages.iter().all(|m| m.role == "user"));
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.conversations, summary.other_answers), (4, 0));
}

#[test]
fn claude_export_prefers_content_and_keeps_file_names_only() {
    let document = serde_json::json!([{
        "uuid":"claude-1","name":"Invented Claude chat","created_at":"2026-03-15T10:00:00.000000Z",
        "updated_at":"2026-03-15T10:05:00.000000Z","model":"claude-invented","current_leaf_message_uuid":"c2",
        "chat_messages":[
            {"uuid":"c1","parent_message_uuid":"00000000-0000-4000-8000-000000000000","sender":"human","created_at":"2026-03-15T10:00:01.000000Z",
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
    })
    .unwrap();
    assert_eq!(summary.conversations, 1);
    let parsed = &seen[0].parsed;
    assert_eq!(parsed.messages.len(), 2);
    assert_eq!(summary.other_answers, 1);
    assert!(parsed.messages[0]
        .blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::Text { text } if text == "Exact human words")));
    assert!(!parsed.messages[0].blocks.iter().any(
        |b| matches!(b, ContentBlock::Text { text } if text == "fallback must not win" || text == "not shown")
    ));
    assert!(parsed.messages[0]
        .blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::Attachment { reference, .. } if reference == "notes.txt")));
    assert!(!parsed.messages[0]
        .blocks
        .iter()
        .any(|b| matches!(b, ContentBlock::Text { text } if text == "do not copy")));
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
    let one = serde_json::to_vec(&serde_json::json!([{"uuid":"one","name":"One","created_at":"2026-01-01T00:00:00Z","chat_messages":[{"sender":"human","text":"invented"}]}])).unwrap();
    let two = serde_json::to_vec(&serde_json::json!([{"uuid":"two","name":"Two","created_at":"2026-01-02T00:00:00Z","chat_messages":[{"sender":"human","text":"invented"}]}])).unwrap();
    let zip = zip_with(&[("conversations-001.json", &two), ("conversations-000.json", &one)]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.zip");
    std::fs::write(&file, zip).unwrap();
    let mut ids = Vec::new();
    let summary = scan_export(&file, &|| false, |item| {
        ids.push(item.parsed.native_id);
        Ok(())
    })
    .unwrap();
    assert_eq!(summary.files, 2);
    assert_eq!(summary.conversations, 2);
    assert_eq!(ids, vec!["one", "two"]);
}

#[test]
fn a_nested_privacy_zip_is_not_opened() {
    let json = serde_json::to_vec(&serde_json::json!([{"uuid":"nested","name":"Nested","created_at":"2026-01-03T00:00:00Z","chat_messages":[{"sender":"human","text":"invented"}]}])).unwrap();
    let inner = zip_with(&[("conversations.json", &json)]);
    let outer = zip_with(&[("User Online Activity/invented.zip", &inner)]);
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("privacy.zip");
    std::fs::write(&file, outer).unwrap();
    let err = scan_export(&file, &|| false, |_| panic!("unexpected visit")).unwrap_err();
    assert_eq!(err.message, "This zip is not a ChatGPT or Claude export.");
}

#[test]
fn a_zip_without_conversations_gets_one_plain_sentence() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("other.zip");
    std::fs::write(&file, zip_with(&[("user.json", b"{}")]).as_slice()).unwrap();
    let err = scan_export(&file, &|| false, |_| Ok(())).unwrap_err();
    assert_eq!(err.message, "This zip is not a ChatGPT or Claude export.");
}

#[test]
fn too_many_conversation_shards_are_refused_even_when_names_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.zip");
    let entries = vec![("conversations.json", b"[]".as_slice()); 10_001];
    std::fs::write(&file, zip_with(&entries)).unwrap();
    let error = scan_export(&file, &|| false, |_| panic!("read body")).unwrap_err();
    assert_eq!(error.message, "This export is too large to read safely.");
}

#[test]
fn unused_media_do_not_spend_the_conversation_budget() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.zip");
    let json = serde_json::to_vec(&chatgpt_export()).unwrap();
    let mut entries = vec![("media/audio", b"".as_slice()); 10_001];
    entries.push(("conversations.json", &json));
    let mut zip = zip_with(&entries);
    // Unopened media claim more than 2 GiB. No large allocation in this fixture.
    let cd = zip.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    zip[cd + 24..cd + 28].copy_from_slice(&3_000_000_000u32.to_le_bytes());
    std::fs::write(&file, zip).unwrap();
    let summary = scan_export(&file, &|| false, |_| Ok(())).unwrap();
    assert_eq!((summary.files, summary.conversations), (1, 1));
}

#[test]
fn incomplete_lineage_and_internal_only_blocks_never_become_transcripts() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let list = serde_json::json!([
        {"uuid":"a","chat_messages":[{"uuid":"q","sender":"human","text":"question"},
            {"uuid":"r","parent_message_uuid":"absent","sender":"assistant","text":"reply"}]},
        {"uuid":"b","current_leaf_message_uuid":"absent","chat_messages":[{"uuid":"q","sender":"human","text":"no leaf"}]},
        {"uuid":"c","chat_messages":[{"sender":"assistant","text":"internal",
            "content":[{"type":"thinking","thinking":"internal"}]}]},
        {"uuid":"d","chat_messages":[{"sender":"human","text":"visible","content":[]}]}
    ]);
    std::fs::write(&file, serde_json::to_vec(&list).unwrap()).unwrap();
    let summary = scan_export(&file, &|| false, |item| {
        assert_eq!(item.parsed.native_id, "d");
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.damaged, summary.conversations), (2, 1));
}

#[test]
fn wrong_compression_size_and_checksum_are_not_success() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.zip");
    let plain = serde_json::to_vec(&chatgpt_export()).unwrap();
    let zip = zip_with(&[("conversations.json", &plain)]);
    let cd = zip.windows(4).position(|w| w == b"PK\x01\x02").unwrap();
    for (offset, bytes) in [(10, vec![99, 0]), (24, u32::MAX.to_le_bytes().to_vec()), (16, vec![0; 4])] {
        let mut bad = zip.clone();
        bad[cd + offset..cd + offset + bytes.len()].copy_from_slice(&bytes);
        bad[offset - 2..offset - 2 + bytes.len()].copy_from_slice(&bytes);
        std::fs::write(&file, bad).unwrap();
        let error = scan_export(&file, &|| false, |_| Ok(())).unwrap_err();
        assert_eq!(error.message.matches('.').count(), 1, "offset {offset}");
    }
}

#[test]
fn damage_is_local_and_large_messages_keep_whitespace_and_escapes() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let long = " \n\t{} [,] \\\" ".repeat(100_000);
    let item = |body: &str| {
        serde_json::json!({
            "uuid":"a","chat_messages":[{"sender":"human","text":body,"created_at":null}]
        })
        .to_string()
    };
    std::fs::write(&file, format!("[{},{{bad}},{}]", item(&"x".repeat(8 * 1024 * 1024)), item(&long))).unwrap();
    let summary = scan_export(&file, &|| false, |item| {
        assert_eq!(item.parsed.started_at, None);
        assert_eq!(item.parsed.messages[0].at, None);
        assert_eq!(item.parsed.messages[0].blocks[0], ContentBlock::Text { text: long.clone() });
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.conversations, summary.damaged, summary.too_large), (1, 1, 1));
    std::fs::write(&file, format!("[{}]", item(&"x".repeat(8 * 1024 * 1024)))).unwrap();
    let only = scan_export(&file, &|| false, |_| panic!("too large")).unwrap();
    assert_eq!((only.damaged, only.too_large), (0, 1));
}

#[test]
fn the_shared_file_boundary_still_applies() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("auth.json");
    std::fs::write(&file, serde_json::to_vec(&chatgpt_export()).unwrap()).unwrap();
    let err = scan_export(&file, &|| false, |_| panic!("wrong file")).unwrap_err();
    assert!(err.message.contains("cannot open"));
}

#[test]
fn no_hidden_text_no_tree_loops_and_no_guessed_siblings() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("export.json");
    let mut current = chatgpt_export()[0].clone();
    current["mapping"]["n2"]["message"]["metadata"] =
        serde_json::json!({"is_visually_hidden_from_conversation":true});
    let mut looping = current.clone();
    looping["mapping"]["n1"]["parent"] = serde_json::json!("n3");
    let ambiguous = serde_json::json!({"uuid":"a","chat_messages":[
        {"uuid":"q","sender":"human","text":"question"},
        {"uuid":"r","parent_message_uuid":"q","sender":"assistant","text":"one"},
        {"uuid":"s","parent_message_uuid":"q","sender":"assistant","text":"two"}
    ]});
    let mut missing = ambiguous.clone();
    missing["current_leaf_message_uuid"] = serde_json::json!("missing");
    let items = serde_json::json!([looping, current, ambiguous, missing]);
    std::fs::write(&file, serde_json::to_vec(&items).unwrap()).unwrap();
    let summary = scan_export(&file, &|| false, |item| {
        assert_eq!(item.parsed.messages.len(), 2);
        assert!(item.parsed.messages.iter().all(|m| m.role == "user"));
        Ok(())
    })
    .unwrap();
    assert_eq!((summary.damaged, summary.other_answers), (3, 1));
}
