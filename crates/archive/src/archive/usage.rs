//! Cross-session token use, read without holding the archive's writer connection.
//!
//! Rows are agent/model totals for exactly the sessions selected by `sessions_query`. Stored
//! session totals are used directly; observations are opened only for a parent-linked chat, where
//! a cumulative parent baseline is needed. Without a proved fork baseline, that chat is unknown.

use super::{session_filter_where, statuses_json, Archive, SessionFilter};
use crate::{
    error::{ArchiveError, Result},
    model::{UsageObservation, UsageSemantics, MAX_SAFE_INTEGER},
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
    /// Sum of input tokens as reported by this agent. Null means unknown, never zero.
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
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
}

#[derive(Clone, Copy, Default)]
struct Totals {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

impl Archive {
    /// Remember whether this adapter version proves that its child sessions hold only their own
    /// token records. The fact is versioned because a later importer can read the same agent differently.
    pub fn register_adapter_usage_rule(
        &self,
        adapter_id: &str,
        adapter_version: &str,
        children_count_own_usage: bool,
    ) -> Result<()> {
        if adapter_id.is_empty() || adapter_version.is_empty() {
            return Err(ArchiveError::Invalid(
                "adapter id or version is empty".into(),
            ));
        }
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS adapter_usage_rules(
                adapter_id TEXT NOT NULL,
                adapter_version TEXT NOT NULL,
                children_count_own_usage INTEGER NOT NULL,
                PRIMARY KEY(adapter_id, adapter_version)
            )",
        )?;
        conn.execute(
            "INSERT INTO adapter_usage_rules(adapter_id,adapter_version,children_count_own_usage)
             VALUES(?1,?2,?3)
             ON CONFLICT(adapter_id,adapter_version) DO UPDATE SET
             children_count_own_usage=excluded.children_count_own_usage",
            rusqlite::params![adapter_id, adapter_version, children_count_own_usage],
        )?;
        Ok(())
    }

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
    // One deferred read transaction gives the filter query and the usage scan one SQLite snapshot.
    // In WAL mode a writer can still commit while this snapshot is open.
    let tx = conn.unchecked_transaction()?;
    let conn = &tx;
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
                filter.model,
                statuses_json(filter)
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    let sessions = read_usage_summaries(conn)?;
    build_usage_report(conn, sessions, filtered)
}

/// One row per session in SQLite. The stored usage sums are the totals; no observation is decoded
/// here. The only payload comparison is the first-native-message fork witness.
fn read_usage_summaries(conn: &Connection) -> Result<HashMap<String, SessionUsage>> {
    let sql = "SELECT s.id, s.agent_id, s.model, json_extract(s.payload,'$.parent_id'), json_extract(s.payload,'$.provenance.adapter_version'),
             json_extract(s.payload,'$.usage.semantics'), json_extract(s.payload,'$.usage.input_tokens'), json_extract(s.payload,'$.usage.output_tokens'),
             CASE WHEN json_extract(s.payload,'$.parent_id') IS NULL THEN 0 ELSE COALESCE(
               NULLIF((SELECT json_extract(child.payload,'$.native_id') FROM messages child WHERE child.session_id=s.id ORDER BY child.seq LIMIT 1),'')
               = NULLIF((SELECT json_extract(parent.payload,'$.native_id') FROM messages parent WHERE parent.session_id=json_extract(s.payload,'$.parent_id') ORDER BY parent.seq LIMIT 1),''), 0) END
      FROM sessions s";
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
    if row.semantics == UsageSemantics::Unknown || !amp_is_trusted(row) {
        return Totals::default();
    }
    Totals {
        input_tokens: row.input_tokens,
        output_tokens: row.output_tokens,
    }
}

fn usage_observations(conn: &Connection, session_id: &str) -> Result<Vec<UsageObservation>> {
    let json = conn
        .query_row(
            "SELECT json_extract(payload,'$.usage.observations') FROM sessions WHERE id=?1",
            rusqlite::params![session_id],
            |r| r.get::<_, Option<String>>(0),
        )
        .optional()?
        .flatten();
    match json {
        Some(json) => Ok(serde_json::from_str(&json)?),
        None => Ok(vec![]),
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
        || child.semantics != UsageSemantics::Cumulative
        || parent.semantics != UsageSemantics::Cumulative
        || !amp_is_trusted(parent)
    {
        return Ok(Totals::default());
    }
    let child_observations = usage_observations(conn, &child.id)?;
    let Some(fork_at) = child_observations.first().and_then(|o| o.at) else {
        return Ok(Totals::default());
    };
    let mut baseline = Totals::default();
    for o in usage_observations(conn, &parent.id)?
        .iter()
        .filter(|o| o.at.is_some_and(|at| at <= fork_at))
    {
        if let Some(input) = o.input_tokens {
            baseline.input_tokens = Some(input);
        }
        if let Some(output) = o.output_tokens {
            baseline.output_tokens = Some(output);
        }
    }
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
