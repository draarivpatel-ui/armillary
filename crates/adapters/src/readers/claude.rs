//! Claude Code's `/branch` writes `forkedFrom` on every copied record. A `--fork-session` resume
//! does not: it writes the fork's own head records, then copies the live chain under the new
//! session id with the records' original uuids and times. The copied prompts are therefore older
//! than the fork head. Recognize only that narrow shape here and mark the copied usage rows, so
//! their text is kept but their token records are not counted again. The shape is documented from
//! generated transcripts because Claude Code has no official schema.

use crate::mapping::parse_timestamp;
use serde_json::{json, Value};

const HEAD_LINES: usize = 64;

fn at(row: &Value) -> Option<i64> {
    row.get("timestamp")
        .and_then(|v| parse_timestamp(v, Some("iso8601")))
}

fn root_compact_boundary(row: &Value) -> bool {
    row.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
        && row.get("parentUuid").is_none_or(|v| v.is_null())
}

/// The fork begin time when the head is a resume copy. Ordinary sessions write their queue record
/// before the prompt that belongs to it. A resume copy writes its own queue records first and then
/// appends older copied prompts. A copy can also start at the source's last compact boundary.
fn resume_copy_began(rows: &[Value]) -> Option<Option<i64>> {
    let mut newest_before_uuid = None;
    let mut first_uuid: Option<(bool, Option<i64>)> = None;
    for row in rows.iter().take(HEAD_LINES) {
        let at = at(row);
        let has_uuid = row.get("uuid").and_then(Value::as_str).is_some();
        if !has_uuid {
            if let (None, Some(at)) = (first_uuid, at) {
                newest_before_uuid = Some(newest_before_uuid.map_or(at, |old: i64| old.max(at)));
            }
            continue;
        }
        if first_uuid.is_none() {
            let boundary = root_compact_boundary(row);
            first_uuid = Some((boundary, newest_before_uuid));
            if boundary {
                return Some(newest_before_uuid);
            }
        }
        if row.get("type").and_then(Value::as_str) == Some("user") {
            let began = first_uuid.and_then(|(_, began)| began);
            return match (at, began) {
                (Some(at), Some(began)) if at < began => Some(Some(began)),
                _ => None,
            };
        }
    }
    None
}

/// Add the same copied-record marker that an explicit branch carries. When the begin time itself
/// is missing there is no safe way to separate copied rows from the fork's own rows, so every
/// usage row in the copied-looking file is left uncounted rather than exact by accident.
pub(crate) fn mark_resume_fork_copies(rows: &mut [Value]) {
    let Some(began) = resume_copy_began(rows) else {
        return;
    };
    for row in rows {
        if row.get("forkedFrom").is_some_and(|v| !v.is_null()) {
            continue;
        }
        if row.pointer("/message/usage").is_none() {
            continue;
        }
        let copied = match began {
            Some(began) => at(row).is_none_or(|at| at < began),
            None => true,
        };
        if copied {
            row["forkedFrom"] = json!({"inferred": "resume-fork-copy"});
        }
    }
}
