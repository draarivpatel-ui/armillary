//! Claude Code writes harness rows beside what the person typed. This pass gives those rows their
//! role and takes the wrappers off slash commands before the declarative mapping reads them.
use serde_json::Value;

/// True for a row Claude Code wrote itself as context or command output, not something the person typed.
fn machine_row(row: &Value) -> bool {
    row["isMeta"] == true || row["isCompactSummary"] == true || row["isVisibleInTranscriptOnly"] == true
}

/// The inside of one XML-ish tag, once. These tags are Claude Code's own simple wrappers.
fn tag_inside<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let (_, rest) = text.split_once(&open)?;
    let (inside, _) = rest.split_once(&close)?;
    Some(inside)
}

/// Remove every `<system-reminder>...</system-reminder>` span. A reminder can itself contain `<` and `>`,
/// but not another system-reminder close tag.
fn without_system_reminders(mut text: String) -> String {
    while let Some(start) = text.find("<system-reminder>") {
        let Some(end) = text[start..].find("</system-reminder>") else { break };
        let end = start + end + "</system-reminder>".len();
        text.replace_range(start..end, "");
    }
    text
}

/// What a user-content string really says. Slash commands keep the command and arguments, without
/// command-name/message/args wrappers. Command output keeps its text but is marked as a system row.
fn clean_user_text(text: &str) -> (String, bool) {
    if let Some(output) = tag_inside(text, "local-command-stdout") {
        return (output.trim().to_string(), true);
    }
    if let Some(caveat) = tag_inside(text, "local-command-caveat") {
        return (caveat.trim().to_string(), true);
    }
    if tag_inside(text, "command-name").is_some() {
        let name = tag_inside(text, "command-name").unwrap_or_default().trim();
        let args = tag_inside(text, "command-args").unwrap_or_default().trim();
        let command = if args.is_empty() { name.to_string() } else { format!("{name} {args}") };
        return (command, false);
    }
    let machine = text.contains("<local-command-caveat>");
    let text = without_system_reminders(text.to_string()).trim().to_string();
    let empty = text.is_empty();
    (text, machine || empty)
}

/// Clean Claude Code rows in place: machine rows get their role, slash commands lose their
/// wrappers, generated or renamed titles are lifted onto the first row, and a placeholder model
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
        if row["type"] == "assistant" && row.pointer("/message/model").and_then(Value::as_str) == Some("<synthetic>") {
            if let Some(model) = &real_model {
                row["message"]["model"] = model.clone().into();
            }
        }
    }

    for row in rows.iter_mut() {
        if row["type"] != "user" {
            continue;
        }
        let mut machine = machine_row(row);
        if let Some(content) = row.pointer_mut("/message/content") {
            match content {
                Value::String(text) => {
                    let (clean, made) = clean_user_text(text);
                    machine |= made;
                    *content = Value::String(clean);
                }
                Value::Array(parts) => {
                    let mut all_machine_text = true;
                    for part in parts.iter_mut() {
                        if part["type"] != "text" {
                            all_machine_text = false;
                            continue;
                        }
                        let Some(text) = part["text"].as_str() else { continue };
                        let (clean, made) = clean_user_text(text);
                        if !made && !clean.is_empty() {
                            all_machine_text = false;
                        }
                        machine |= made;
                        part["text"] = clean.into();
                    }
                    parts.retain(|part| {
                        part["type"] != "text" || part["text"].as_str().is_some_and(|text| !text.is_empty())
                    });
                    if parts.is_empty() || all_machine_text {
                        machine = true;
                    }
                }
                _ => {}
            }
        }
        if machine {
            row["message"]["role"] = "system".into();
        }
    }
    if let (Some(title), Some(first)) = (custom_title.or(generated_title), rows.first_mut()) {
        first["sessionTitle"] = title.into();
    }
}
