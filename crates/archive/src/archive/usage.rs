//! Cross-session token use, read without holding the archive's writer connection.
//!
//! Rows are agent/model totals for exactly the sessions selected by `sessions_query`. Stored
//! session totals are used when their observations are coherent. A parent-linked chat counts only
//! when the first-message witness proves a fork and a cumulative parent baseline can be subtracted;
//! every other parent-linked count is unknown.

use super::{session_filter_where, Archive, SessionFilter};
use crate::{
    error::{ArchiveError, Result},
    model::{UsageSemantics, MAX_SAFE_INTEGER},
};
use rusqlite::{Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;

/// The report takes the same filter as sessions_query. Limit and offset are paging controls and
/// do not narrow its coverage.
pub type UsageFilter = SessionFilter;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReportRow {
    pub agent_id: String,
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Chats contributing at least one usable number to this row.
    pub sessions: u64,
    /// True when the agent rounds token counts before writing them (Aider).
    pub approximate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    pub rows: Vec<UsageReportRow>,
    /// Chats in the exact session filter with at least one usable token count.
    pub sessions_with_usage: u64,
    /// Chats in the exact session filter, whether their usage can be counted or not.
    pub sessions_total: u64,
}

struct SessionUsage {
    id: String,
    agent_id: String,
    model: Option<String>,
    parent_id: Option<String>,
    adapter_version: String,
    shares_parent_messages: bool,
    semantics: UsageSemantics,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    observation_count: i64,
    input_present: i64,
    output_present: i64,
    input_decreases: i64,
    output_decreases: i64,
}

#[derive(Clone, Copy, Default)]
struct Totals {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Archive {
    /// Token use of the archive. File archives are read on a new read-only SQLite connection, so
    /// this scan never queues behind or blocks the connection used by imports and live views.
    /// In-memory archives have no file to reopen and use their one test connection.
    pub fn usage_report(&self, filter: &UsageFilter) -> Result<UsageReport> {
        if let (Some(from), Some(to)) = (filter.from, filter.to) {
            if from > to {
                return Err(ArchiveError::Invalid(
                    "from timestamp cannot be greater than to timestamp".into(),
                ));
            }
        }
        if let Some(path) = self.path() {
            let conn = read_only_connection(&path)?;
            return usage_report_on(&conn, filter);
        }
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        usage_report_on(&conn, filter)
    }
}

fn read_only_connection(path: &std::path::Path) -> Result<Connection> {
    use rusqlite::OpenFlags;
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(Duration::from_secs(5))?;
    conn.pragma_update(None, "query_only", true)?;
    Ok(conn)
}

fn usage_report_on(conn: &Connection, filter: &UsageFilter) -> Result<UsageReport> {
    let where_sql = session_filter_where(conn, filter)?;
    let mut id_stmt = conn.prepare(&format!("SELECT id FROM sessions {where_sql}"))?;
    let filtered: HashSet<String> = id_stmt
        .query_map(
            rusqlite::params![
                filter.agent,
                filter.project,
                filter.from,
                filter.to,
                filter.status,
                filter.model
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let sessions = read_usage_summaries(conn)?;
    build_usage_report(conn, sessions, filtered)
}

/// One row per session in SQLite. Totals come from `session.usage`; observations are aggregated
/// only to decide whether those totals are coherent, not decoded one by one in Rust.
fn read_usage_summaries(conn: &Connection) -> Result<HashMap<String, SessionUsage>> {
    let sql = "WITH ordered AS (
        SELECT s.id AS session_id, json_extract(je.value,'$.input_tokens') AS input_tokens, json_extract(je.value,'$.output_tokens') AS output_tokens,
               lag(json_extract(je.value,'$.input_tokens')) OVER (PARTITION BY s.id ORDER BY je.key) AS previous_input,
               lag(json_extract(je.value,'$.output_tokens')) OVER (PARTITION BY s.id ORDER BY je.key) AS previous_output
        FROM sessions s JOIN json_each(s.payload,'$.usage.observations') je
      ), aggregates AS (
        SELECT session_id, count(*) AS observation_count,
               sum(CASE WHEN input_tokens IS NOT NULL THEN 1 ELSE 0 END) AS input_present,
               sum(CASE WHEN output_tokens IS NOT NULL THEN 1 ELSE 0 END) AS output_present,
               sum(CASE WHEN input_tokens < previous_input THEN 1 ELSE 0 END) AS input_decreases,
               sum(CASE WHEN output_tokens < previous_output THEN 1 ELSE 0 END) AS output_decreases
        FROM ordered GROUP BY session_id
      )
      SELECT s.id, s.agent_id, s.model, json_extract(s.payload,'$.parent_id'), json_extract(s.payload,'$.provenance.adapter_version'),
             json_extract(s.payload,'$.usage.semantics'), json_extract(s.payload,'$.usage.input_tokens'), json_extract(s.payload,'$.usage.output_tokens'),
             CASE WHEN json_extract(s.payload,'$.parent_id') IS NULL THEN 0 ELSE COALESCE(
               (SELECT json_extract(child.payload,'$.native_id') FROM messages child WHERE child.session_id=s.id ORDER BY child.seq LIMIT 1)
               = (SELECT json_extract(parent.payload,'$.native_id') FROM messages parent WHERE parent.session_id=json_extract(s.payload,'$.parent_id') ORDER BY parent.seq LIMIT 1), 0) END,
             COALESCE(a.observation_count,0), COALESCE(a.input_present,0), COALESCE(a.output_present,0), COALESCE(a.input_decreases,0), COALESCE(a.output_decreases,0)
      FROM sessions s LEFT JOIN aggregates a ON a.session_id=s.id ORDER BY s.id";
    let mut stmt = conn.prepare(sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            SessionUsage {
                id: r.get(0)?,
                agent_id: r.get(1)?,
                model: r.get(2)?,
                parent_id: r.get(3)?,
                adapter_version: r.get::<_, Option<String>>(4)?.unwrap_or_default(),
                semantics: parse_semantics(r.get::<_, Option<String>>(5)?.as_deref()),
                input_tokens: r.get::<_, Option<i64>>(6)?.and_then(nonnegative_u64),
                output_tokens: r.get::<_, Option<i64>>(7)?.and_then(nonnegative_u64),
                shares_parent_messages: r.get(8)?,
                observation_count: r.get(9)?,
                input_present: r.get(10)?,
                output_present: r.get(11)?,
                input_decreases: r.get(12)?,
                output_decreases: r.get(13)?,
            },
        ))
    })?;
    let mut out = HashMap::new();
    for row in rows {
        let (id, session) = row?;
        out.insert(id, session);
    }
    Ok(out)
}

fn parent_baseline(conn: &Connection, child_id: &str, parent_id: &str) -> Result<Totals> {
    let mut stmt = conn.prepare(
        "WITH fork AS (
           SELECT json_extract(je.value,'$.at') AS at FROM sessions s JOIN json_each(s.payload,'$.usage.observations') je
           WHERE s.id=?1 AND json_extract(je.value,'$.at') IS NOT NULL ORDER BY je.key LIMIT 1
         ), base AS (
           SELECT json_extract(je.value,'$.input_tokens') AS input_tokens, json_extract(je.value,'$.output_tokens') AS output_tokens
           FROM sessions s JOIN json_each(s.payload,'$.usage.observations') je JOIN fork
           WHERE s.id=?2 AND json_extract(je.value,'$.at') <= fork.at ORDER BY je.key DESC LIMIT 1
         ) SELECT input_tokens, output_tokens FROM base",
    )?;
    let row = stmt
        .query_row(rusqlite::params![child_id, parent_id], |r| {
            Ok(Totals {
                input_tokens: r.get::<_, Option<i64>>(0)?.and_then(nonnegative_u64),
                output_tokens: r.get::<_, Option<i64>>(1)?.and_then(nonnegative_u64),
            })
        })
        .optional()?;
    Ok(row.unwrap_or_default())
}

fn nonnegative_u64(v: i64) -> Option<u64> {
    u64::try_from(v).ok().filter(|v| *v <= MAX_SAFE_INTEGER)
}

fn parse_semantics(s: Option<&str>) -> UsageSemantics {
    match s {
        Some("cumulative") => UsageSemantics::Cumulative,
        Some("delta") => UsageSemantics::Delta,
        _ => UsageSemantics::Unknown,
    }
}

fn stream_semantics(row: &SessionUsage) -> UsageSemantics {
    // Usage::from_observations already makes mixed streams unknown.
    row.semantics
}

fn metric_clear(row: &SessionUsage, semantics: UsageSemantics, input: bool) -> bool {
    if row.observation_count == 0 {
        return true;
    }
    let present = if input {
        row.input_present
    } else {
        row.output_present
    };
    if present != 0 && present != row.observation_count {
        return false;
    }
    let decreases = if input {
        row.input_decreases
    } else {
        row.output_decreases
    };
    semantics != UsageSemantics::Cumulative || decreases == 0
}

/// Amp's own published CLI appends one ledger event for every `inference:completed` usage object
/// (`@sourcegraph/amp` 0.0.1767211275-g453f32, dist/main.js). Adapter 1.1.1 writes those events as
/// deltas. Archives written by 1.1.0 or older carry the opposite label and are never remapped.
fn amp_is_trusted(row: &SessionUsage) -> bool {
    row.agent_id != "amp" || version_at_least(&row.adapter_version, [1, 1, 1])
}

fn version_at_least(version: &str, want: [u64; 3]) -> bool {
    let mut parts = version.split('.').map(|part| part.parse::<u64>().ok());
    for wanted in want {
        let got = parts.next().flatten().unwrap_or(0);
        if got != wanted {
            return got > wanted;
        }
    }
    true
}

fn clear_totals(row: &SessionUsage) -> Totals {
    let semantics = stream_semantics(row);
    if semantics == UsageSemantics::Unknown || !amp_is_trusted(row) {
        return Totals::default();
    }
    Totals {
        input_tokens: if metric_clear(row, semantics, true) {
            row.input_tokens
        } else {
            None
        },
        output_tokens: if metric_clear(row, semantics, false) {
            row.output_tokens
        } else {
            None
        },
    }
}

fn subtract_baseline(total: Option<u64>, baseline: Option<u64>) -> Option<u64> {
    total.and_then(|total| total.checked_sub(baseline?))
}

/// The only countable parent-linked case: first-message witness, cumulative parent and child,
/// a dated first child observation, and a baseline that does not exceed the child's total.
fn continuation_totals(
    conn: &Connection,
    child: &SessionUsage,
    parent: &SessionUsage,
    totals: Totals,
) -> Result<Totals> {
    if !child.shares_parent_messages
        || stream_semantics(child) != UsageSemantics::Cumulative
        || stream_semantics(parent) != UsageSemantics::Cumulative
        || !amp_is_trusted(parent)
        || !metric_clear(parent, UsageSemantics::Cumulative, true)
        || !metric_clear(parent, UsageSemantics::Cumulative, false)
    {
        return Ok(Totals::default());
    }
    let baseline = parent_baseline(conn, &child.id, &parent.id)?;
    Ok(Totals {
        input_tokens: subtract_baseline(totals.input_tokens, baseline.input_tokens),
        output_tokens: subtract_baseline(totals.output_tokens, baseline.output_tokens),
    })
}

fn add_safe(total: Option<u64>, add: u64) -> Option<u64> {
    let next = total.unwrap_or(0).checked_add(add)?;
    (next <= MAX_SAFE_INTEGER).then_some(next)
}

#[derive(Default)]
struct RowSum {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    sessions: u64,
}

fn build_usage_report(
    conn: &Connection,
    sessions: HashMap<String, SessionUsage>,
    filtered: HashSet<String>,
) -> Result<UsageReport> {
    let mut rows = BTreeMap::<(String, Option<String>), RowSum>::new();
    let mut with_usage = 0_u64;
    for id in &filtered {
        let Some(session) = sessions.get(id) else {
            continue;
        };
        let clear = clear_totals(session);
        let totals = if session.parent_id.is_some() {
            match session
                .parent_id
                .as_deref()
                .and_then(|parent| sessions.get(parent))
            {
                Some(parent) if clear.input_tokens.is_some() || clear.output_tokens.is_some() => {
                    continuation_totals(conn, session, parent, clear)?
                }
                _ => Totals::default(),
            }
        } else {
            clear
        };
        if totals.input_tokens.is_none() && totals.output_tokens.is_none() {
            continue;
        }
        with_usage += 1;
        let key = (session.agent_id.clone(), session.model.clone());
        let row = rows.entry(key).or_default();
        if let Some(input) = totals.input_tokens {
            row.input_tokens = add_safe(row.input_tokens, input);
        }
        if let Some(output) = totals.output_tokens {
            row.output_tokens = add_safe(row.output_tokens, output);
        }
        row.sessions += 1;
    }
    Ok(UsageReport {
        rows: rows
            .into_iter()
            .map(|((agent_id, model), row)| UsageReportRow {
                approximate: agent_id == "aider",
                agent_id,
                model,
                input_tokens: row.input_tokens,
                output_tokens: row.output_tokens,
                sessions: row.sessions,
            })
            .collect(),
        sessions_with_usage: with_usage,
        sessions_total: filtered.len() as u64,
    })
}
