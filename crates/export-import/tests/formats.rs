use armillary_model::ContentBlock;
use orrery_export_import::{scan_export, ParsedConversation, ScanSummary};
use serde_json::{json, Value};
use std::fs;

// Invented records in the shapes documented by convoviz (6487652), agentsview
// (054e6cd) and chatgpt-exporter (0a3fb59). Do not derive inputs from the reader.
fn scan(data: Value) -> (ScanSummary, Vec<ParsedConversation>) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("conversations.json");
    fs::write(&path, data.to_string()).unwrap();
    let mut chats = Vec::new();
    let result = scan_export(&path, &|| false, |item| {
        chats.push(item.parsed);
        Ok(())
    })
    .unwrap();
    (result, chats)
}

fn words(s: &str) -> ContentBlock {
    ContentBlock::Text { text: s.into() }
}

#[test]
fn claude_first_parent_with_and_without_a_selected_leaf() {
    for parent in [json!("00000000-0000-4000-8000-000000000000"), Value::Null, json!("00000000-0000-0000-0000-000000000000")] {
        let flat = json!({"uuid":"c","chat_messages":[
            {"uuid":"q","parent_message_uuid":parent,"sender":"human","text":"question"},
            {"uuid":"a","parent_message_uuid":"q","sender":"assistant","text":"answer"}
        ]});
        let mut named = flat.clone();
        named["current_leaf_message_uuid"] = json!("a");
        let (summary, chats) = scan(json!([flat, named]));
        assert_eq!((chats.len(), summary.damaged), (2, 0), "{parent}");
        for chat in chats {
            assert_eq!(chat.messages[0].blocks, [words("question")]);
            assert_eq!(chat.messages[1].blocks, [words("answer")]);
        }
    }
}

#[test]
fn retry_uses_the_newest_leaf_not_the_last_record() {
    let mut chat = json!({"uuid":"c","chat_messages":[
        {"uuid":"new","parent_message_uuid":"q","sender":"assistant","text":"new","created_at":"2026-09-02T10:00:00.000002+00:00"},
        {"uuid":"q","parent_message_uuid":null,"sender":"human","text":"question","created_at":"2026-09-05T12:00:00Z"},
        {"uuid":"old","parent_message_uuid":"q","sender":"assistant","text":"old","created_at":"2026-09-02T10:00:00.000001Z"}
    ]});
    let mut selected = chat.clone();
    selected["current_leaf_message_uuid"] = json!("old");
    let mut tied = chat.clone();
    tied["chat_messages"][0]["created_at"] = json!("2026-09-02T10:00:00.000001Z");
    let mut missing = chat.clone();
    missing["chat_messages"][2]["created_at"] = Value::Null;
    chat["chat_messages"].as_array_mut().unwrap().push(json!({
        "uuid":"tool","parent_message_uuid":"q","sender":"assistant","content":[{"type":"tool_use"}],
        "created_at":"2026-09-01T00:00:00Z"
    }));
    let (summary, chats) = scan(json!([chat, selected, tied, missing]));
    assert_eq!((chats.len(), summary.other_answers), (4, 4));
    for (chat, expected) in chats.iter().zip(["new", "old", "old", "old"]) {
        assert_eq!(chat.messages.len(), 2);
        assert_eq!(chat.messages[0].blocks, [words("question")]);
        assert_eq!(chat.messages[1].blocks, [words(expected)]);
    }
}

#[test]
fn flat_lists_keep_file_order_and_broken_trees_do_not_guess() {
    let (summary, chats) = scan(json!([
        {"uuid":"flat","current_leaf_message_uuid":null,"chat_messages":[
            {"uuid":"q","sender":"human","text":"first","created_at":"2026-09-03T00:00:00Z"},
            {"uuid":"a","sender":"assistant","text":"second","created_at":"2026-09-02T00:00:00Z"}]},
        {"uuid":"cycle","chat_messages":[
            {"uuid":"q","sender":"human","text":"loop","parent_message_uuid":"a"},
            {"uuid":"a","sender":"assistant","text":"loop","parent_message_uuid":"q"}]},
        {"uuid":"fork","chat_messages":[
            {"uuid":"q","sender":"human","text":"one","parent_message_uuid":null},
            {"uuid":"a","sender":"assistant","text":"two","parent_message_uuid":"q"},
            {"uuid":"q2","sender":"human","text":"revised","parent_message_uuid":null}]}
    ]));
    assert_eq!((summary.damaged, summary.other_answers, chats.len()), (1, 1, 2));
    assert_eq!(chats[0].messages[0].blocks, [words("first")]);
    assert_eq!(chats[0].messages[1].blocks, [words("second")]);
    assert_eq!(chats[1].messages.len(), 1);
    assert_eq!(chats[1].messages[0].blocks, [words("revised")]);
}

#[test]
fn spoken_words_survive_both_directions_without_audio_labels() {
    let (_, chats) = scan(json!([{"id":"voice","current_node":"a","mapping":{
        "q":{"parent":null,"message":{"author":{"role":"user"},"content":{"content_type":"multimodal_text","parts":[
            {"content_type":"audio_asset_pointer","asset_pointer":"unused"},
            {"content_type":"audio_transcription","direction":"in","text":"  blue?\n"}
        ]}}},
        "a":{"parent":"q","message":{"author":{"role":"assistant"},"content":{"content_type":"multimodal_text","parts":[
            "first ",{"content_type":"audio_transcription","direction":"out","text":"blue."},
            {"content_type":"audio_asset_pointer","audio_asset_pointer":"unused"}
        ]}}}
    }}]));
    assert_eq!(chats[0].messages[0].blocks, [words("  blue?\n")]);
    assert_eq!(chats[0].messages[1].blocks, [words("first "), words("blue.")]);
}

#[test]
fn unnamed_pastes_are_text_and_a_named_file_is_listed_once() {
    let (_, chats) = scan(json!([{"uuid":"paste","chat_messages":[
        {"sender":"human","attachments":[{"file_name":"","extracted_content":"\n first "},{"extracted_content":"second\t"}]},
        {"sender":"assistant","text":"reply"},
        {"sender":"human","attachments":[{"file_name":"memo.txt","extracted_content":"not chat"}],
         "files":[{"file_name":"memo.txt","file_uuid":"file-1"}]}
    ]}]));
    assert_eq!(chats[0].messages[0].blocks, [words("\n first "), words("second\t")]);
    let files = &chats[0].messages[2].blocks;
    assert!(matches!(&files[..], [ContentBlock::Attachment { reference, .. }] if reference == "memo.txt"));
}

#[test]
fn no_visible_text_is_not_damage() {
    let (summary, chats) = scan(json!([
        {"uuid":"empty","chat_messages":[]},
        {"uuid":"only","chat_messages":[{"sender":"assistant","content":[{"type":"thinking","thinking":"private"}]}]},
        {"id":"empty","mapping":{},"current_node":null},
        {"id":"hidden","current_node":"q","mapping":{"q":{"parent":null,"message":{"author":{"role":"tool"},"content":{"content_type":"text","parts":["private"]}}}}},
        {"uuid":"bad","chat_messages":false}
    ]));
    assert!(chats.is_empty());
    assert_eq!(summary.damaged, 1);
}

#[test]
fn tool_steps_without_a_recipient_are_not_answers() {
    let (summary, chats) = scan(json!([{"id":"tools","current_node":"final","mapping":{
        "q":{"parent":null,"message":{"author":{"role":"user"},"content":{"content_type":"text","parts":["draw"]}}},
        "browser":{"parent":"q","message":{"author":{"role":"assistant"},"content":{"content_type":"code","text":"search()"}}},
        "python":{"parent":"browser","message":{"author":{"role":"assistant"},"content":{"content_type":"text","parts":["plot()"]}}},
        "out":{"parent":"python","message":{"author":{"role":"tool","name":"python"},"content":{"content_type":"execution_output","text":"done"}}},
        "final":{"parent":"out","message":{"author":{"role":"assistant"},"content":{"content_type":"text","parts":["```python\nprint(1)\n```"]}}},
        "image":{"parent":"q","message":{"author":{"role":"assistant"},"content":{"content_type":"code","text":"generate()"}}}
    }}]));
    assert_eq!((chats[0].messages.len(), summary.other_answers), (2, 0));
    assert_eq!(chats[0].messages[1].blocks, [words("```python\nprint(1)\n```")]);
}

#[test]
fn ordinary_text_objects_and_voice_notes_survive_while_progress_notes_do_not() {
    let (_, chats) = scan(json!([
        {"id":"answer","current_node":"a","mapping":{
            "progress":{"parent":null,"message":{"author":{"role":"assistant"},"content":{"content_type":"text","parts":["checking"]}}},
            "thinking":{"parent":"progress","message":{"author":{"role":"assistant"},"content":{"content_type":"thoughts"}}},
            "a":{"parent":"thinking","message":{"author":{"role":"assistant"},"content":{"content_type":"text","parts":[
                {"content_type":"text","text":"ordinary words"}, {"content_type":"other","text":"not a known part"}
            ]}}}
        }},
        {"uuid":"note","chat_messages":[{"sender":"human","content":[{"type":"voice_note","text":"ordinary words"}]}]}
    ]));
    assert_eq!(chats.len(), 2);
    for chat in chats {
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].blocks, [words("ordinary words")]);
    }
}

#[test]
fn named_image_does_not_get_an_extra_label() {
    let (_, chats) = scan(json!([{"id":"photo","current_node":"q","mapping":{
        "q":{"parent":null,"message":{"author":{"role":"user"},"content":{"content_type":"multimodal_text","parts":[
            {"content_type":"image_asset_pointer","asset_pointer":"file-service://file-7"},
            {"content_type":"image_asset_pointer","asset_pointer":"sediment://file_8"}
        ]},"metadata":{"attachments":[{"id":"file-7","name":"dawn.png","mime_type":"image/png"}]}}}
    }}]));
    let blocks = &chats[0].messages[0].blocks;
    assert_eq!(blocks.len(), 2);
    for expected in ["dawn.png", "Image"] {
        assert!(blocks.iter().any(|b| matches!(b, ContentBlock::Attachment { reference, .. } if reference == expected)));
    }
}
