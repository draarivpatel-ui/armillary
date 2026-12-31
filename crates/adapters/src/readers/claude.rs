//! Claude Code JSONL helpers.
use crate::mapping::parse_timestamp;
use serde_json::Value;

fn at(v: &Value) -> Option<i64> {
    v.get("timestamp")
        .and_then(|v| parse_timestamp(v, Some("iso8601")))
}

/// Yes or no: does this file's head look like a Claude Code resume copy? In that copy the
/// queue records of the new process can precede older copied messages, or the copied part can
/// begin with a root compact boundary. The answer is only about the file as a whole; no row is
/// changed or marked here.
pub(crate) fn copy_looking_head(rows: &[Value]) -> bool {
    let mut newest_before_user: Option<i64> = None;
    let mut first_uuid_seen = false;
    for row in rows {
        let has_uuid = row.get("uuid").and_then(Value::as_str).is_some();
        if has_uuid && !first_uuid_seen {
            first_uuid_seen = true;
            if row.get("type").and_then(Value::as_str) == Some("system")
                && row.get("subtype").and_then(Value::as_str) == Some("compact_boundary")
                && row.get("parentUuid").is_some_and(Value::is_null)
            {
                return true;
            }
        }
        if row.get("type").and_then(Value::as_str) == Some("user")
            && row
                .get("message")
                .and_then(|m| m.get("role"))
                .and_then(Value::as_str)
                == Some("user")
        {
            return match (at(row), newest_before_user) {
                (Some(user_at), Some(before)) => user_at < before,
                _ => false,
            };
        }
        if let Some(at) = at(row) {
            newest_before_user = Some(newest_before_user.map_or(at, |newest| newest.max(at)));
        }
    }
    false
}
