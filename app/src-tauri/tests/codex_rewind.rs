//! Turns that are taken back in Codex 0.180.0 after Armillary has read them. It goes on in a second rollout.
#[path = "../src/importer.rs"]
mod importer;
#[path = "../src/archive_api.rs"]
mod archive_api;
mod lab;

use lab::Lab;
use serde_json::{json, Value};

const THREAD: &str = "01a2ccd1-0000-7000-8000-000000000001";

fn header(ordinal: u64, base: Option<Value>) -> Value {
    json!({"timestamp": "2026-12-01T12:00:00.000Z", "type": "session_meta", "ordinal": ordinal, "payload": {
        "id": THREAD, "cwd": "/blue", "cli_version": "0.180.0", "history_mode": "paginated", "history_base": base}})
}
fn turn(ordinal: u64, word: &str, total: u64) -> [Value; 2] {
    let at = format!("2026-12-01T12:{ordinal:02}:00.000Z");
    [
        json!({"timestamp": at, "type": "event_msg", "ordinal": ordinal, "payload": {"type": "user_message", "message": word}}),
        json!({"timestamp": at, "type": "event_msg", "ordinal": ordinal + 1, "payload": {"type": "token_count",
            "info": {"total_token_usage": {"input_tokens": total, "output_tokens": 1}}}}),
    ]
}
fn length(lines: &[Value]) -> usize {
    lines.iter().map(|l| format!("{l}\n").len()).sum()
}

#[test]
fn a_rewind_after_an_import_moves_the_turns_out_of_the_conversation() {
    let lab = Lab::new("codex-cli");
    let folder = ".codex/sessions/2026/12/01";
    let words = |now: &[&str], tokens: u64, back: &[&str]| {
        let told = |id: String, of: Option<&str>, title: Option<String>, words: &[&str], tokens| {
            (id, of.map(String::from), title, words.iter().map(|w| w.to_string()).collect::<Vec<_>>(), tokens)
        };
        let mut all = vec![told(THREAD.into(), None, None, now, Some(tokens))];
        if let Some(first) = back.first() {
            all.push(told(format!("{THREAD}#taken-back"), Some(THREAD), Some(format!("Taken back: {first}")), back, None));
        }
        all
    };
    let mut one = vec![header(0, None)];
    for (i, word) in ["Amber", "Bronze", "Cobalt"].iter().enumerate() {
        one.extend(turn(1 + 2 * i as u64, word, 100 * (i as u64 + 1)));
    }
    lab.write(&format!("{folder}/rollout-2026-12-01T12-00-00-{THREAD}.jsonl"), &one);
    assert_eq!(lab.import(), words(&["Amber", "Bronze", "Cobalt"], 300, &[]));

    let after = |lines: usize| Some(json!({"thread_id": THREAD, "end_ordinal_exclusive": lines, "end_byte_offset": length(&one[..lines])}));
    let second = format!("{folder}/rollout-2026-12-01T13-00-00-{THREAD}_01a2ccd2-0000-7000-8000-000000000002.jsonl");
    let mut two = vec![header(5, after(5))];
    two.extend(turn(6, "Denim", 210));
    lab.write(&second, &two);
    assert_eq!(lab.import(), words(&["Amber", "Bronze", "Denim"], 210, &["Cobalt"]));
    two.extend(turn(8, "Emerald", 320));
    lab.write(&second, &two);
    assert_eq!(lab.import(), words(&["Amber", "Bronze", "Denim", "Emerald"], 320, &["Cobalt"]));

    let mut three = vec![header(3, after(3))];
    three.extend(turn(4, "Fuchsia", 110));
    lab.write(&format!("{folder}/rollout-2026-12-01T14-00-00-{THREAD}_01a2ccd3-0000-7000-8000-000000000003.jsonl"), &three);
    assert_eq!(lab.import(), words(&["Amber", "Fuchsia"], 110, &["Bronze", "Cobalt", "Denim", "Emerald"]));
}
