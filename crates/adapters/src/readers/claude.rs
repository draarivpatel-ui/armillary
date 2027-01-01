//! Claude Code JSONL helpers. One pass gives harness rows their role without rewriting typed
//! words; another recognizes a resume-copy head so token usage is not counted twice.
use serde_json::Value;

/// True for a row Claude Code wrote itself as context or command output, not something the person typed.
fn machine_row(row: &Value) -> bool {
    row["isMeta"] == true || row["isCompactSummary"] == true || row["isVisibleInTranscriptOnly"] == true
}

/// Whether the whole trimmed text is exactly one XML-ish wrapper. Only this whole-block
/// shape is evidence enough for a harness row; the same tags inside typed or pasted prose are not.
fn exact_wrapper(text: &str, tag: &str) -> bool {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let Some(inside) = text.trim().strip_prefix(&open).and_then(|rest| rest.strip_suffix(&close)) else {
        return false;
    };
    !inside.contains(&open) && !inside.contains(&close)
}

/// True only for text whose whole shape is one wrapper Claude Code writes itself. The text is
/// never cut or rewritten: a person can quote or paste the same tags, and those words stay intact.
fn machine_text(text: &str) -> bool {
    // Of the exact wrappers, only local command output occurs without a machine field in the
    // captured real files. Rows with machine metadata are already handled above.
    exact_wrapper(text, "local-command-stdout")
}

/// Whether the content consists only of whole machine wrappers. A mixed content array never
/// decides row-wide: one machine-looking part must not relabel typed text or an image beside it.
fn machine_content(content: &Value) -> bool {
    match content {
        Value::String(text) => machine_text(text),
        Value::Array(parts) => {
            !parts.is_empty()
                && parts.iter().all(|part| {
                    part["type"] == "text" && part["text"].as_str().is_some_and(machine_text)
                })
        }
        _ => false,
    }
}

/// Clean Claude Code rows in place: machine rows get their role,
/// generated or renamed titles are lifted onto the first row, and a placeholder model
/// is replaced when the transcript names the real one.
pub(crate) fn project(rows: &mut [Value]) {
    let mut generated_title = None;
    let mut custom_title = None;
    let mut attached_model = None;
    let mut answering_model = None;
    for row in rows.iter() {
        match row["type"].as_str() {
            Some("ai-title") => {
                if let Some(title) = row["aiTitle"].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                    generated_title = Some(title.to_string());
                }
            }
            Some("custom-title") => {
                // An emptied rename means the generated title is used again.
                custom_title = row["customTitle"].as_str().map(str::trim).filter(|t| !t.is_empty()).map(str::to_string);
            }
            Some("attachment") if row.pointer("/attachment/type").and_then(Value::as_str) == Some("model") => {
                if attached_model.is_none() {
                    attached_model = row
                        .pointer("/attachment/identity/modelId")
                        .and_then(Value::as_str)
                        .filter(|model| !model.is_empty())
                        .map(str::to_string);
                }
            }
            Some("assistant") => {
                if answering_model.is_none() {
                    answering_model = row
                        .pointer("/message/model")
                        .and_then(Value::as_str)
                        .filter(|model| !model.is_empty() && *model != "<synthetic>")
                        .map(str::to_string);
                }
            }
            _ => {}
        }
    }
    let real_model = attached_model.or(answering_model);
    for row in rows.iter_mut() {
        if row["type"] == "assistant"
            && row.get("forkedFrom").is_none_or(Value::is_null)
            && row.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>")
        {
            if let (Some(model), Some(message)) = (&real_model, row.get_mut("message").and_then(Value::as_object_mut)) {
                message.insert("model".into(), model.clone().into());
            }
        }
    }

    for row in rows.iter_mut() {
        if row["type"] != "user" {
            continue;
        }
        let machine = machine_row(row)
            || row.pointer("/message/content").is_some_and(machine_content);
        if machine {
            if let Some(message) = row.get_mut("message").and_then(Value::as_object_mut) {
                message.insert("role".into(), "system".into());
            }
        }
    }
    if let (Some(title), Some(first)) = (custom_title.or(generated_title), rows.first_mut()) {
        if let Some(object) = first.as_object_mut() {
            object.insert("sessionTitle".into(), title.into());
        }
    }
}
