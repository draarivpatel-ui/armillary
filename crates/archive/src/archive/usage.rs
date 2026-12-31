//! Cross-session token use, read out of the archive without changing its stored format.
//!
//! The report is deliberately strict: unknown or mixed semantics, an unknown event time, and a
//! metric that appears in only part of a stream never become a precise-looking total. Cumulative
//! streams are turned into increments by neighbouring records in their accepted order. The first
//! increment of a fork that inherited its parent's messages is measured from the parent's total at
//! the fork, so the shared prefix is counted with the parent and not again with the child.

use super::{has_pins, Archive};
use crate::{
    error::{ArchiveError, Result},
    model::{UsageSemantics, MAX_SAFE_INTEGER},
};
use rusqlite::Connection;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Filters for a cross-session usage report. Times are Unix milliseconds and bound usage events,
/// not only the session's start. Agent, project, status, model and pin filters match sessions_query.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageFilter {
    pub agent: Option<String>,
    pub project: Option<String>,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub status: Option<String>,
    pub model: Option<String>,
    pub pinned: Option<bool>,
}

/// One finest-grain usage sum. The UI can total these rows by day, project, agent or model without
/// reading the archive again. A metric is null when no counted chat in the row knows it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReportRow {
    /// Local calendar day, YYYY-MM-DD, of the messages the increment belongs to.
    pub day: String,
    pub project_root: Option<String>,
    pub agent_id: String,
    pub model: Option<String>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Distinct chats that contributed a usable number to this row.
    pub sessions: u64,
}

/// Cross-session token use plus the coverage needed to read it honestly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageReport {
    pub rows: Vec<UsageReportRow>,
    pub input_tokens: Option<u64>,
    pub output_tokens: Option<u64>,
    /// Distinct chats in the chosen view with at least one usable dated number.
    pub sessions_with_usage: u64,
    /// Chats in the chosen view, whether their usage can be counted or not.
    pub sessions_total: u64,
    /// `sessions_total - sessions_with_usage`, stored so a caller cannot forget the gap.
    pub sessions_without_usage: u64,
}

struct SessionRows {
    agent_id: String,
    project_root: Option<String>,
    model: Option<String>,
    status: String,
    started_at: Option<i64>,
    ended_at: Option<i64>,
    parent_id: Option<String>,
    semantics: UsageSemantics,
    shares_parent_messages: bool,
    pinned: bool,
    observations: Vec<UsageObservationLite>,
}

impl Default for SessionRows {
    fn default() -> Self {
        Self {
            agent_id: String::new(),
            project_root: None,
            model: None,
            status: String::new(),
            started_at: None,
            ended_at: None,
            parent_id: None,
            semantics: UsageSemantics::Unknown,
            shares_parent_messages: false,
            pinned: false,
            observations: Vec::new(),
        }
    }
}

#[derive(Clone)]
struct UsageObservationLite {
    semantics: UsageSemantics,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    at: Option<i64>,
}

#[derive(Clone, Copy, Default)]
struct UsageIncrement {
    at: i64,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

#[derive(Clone, Copy, Default)]
struct Baseline {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
}

#[derive(Default)]
struct RowSum {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    sessions: HashSet<String>,
}

type RowKey = (String, Option<String>, String, Option<String>);

impl Archive {
    /// Token use of the archive in one SQLite scan. The scan carries only the fields and usage
    /// observations needed for the report, never whole session payloads or message text.
    pub fn usage_report(&self, filter: &UsageFilter) -> Result<UsageReport> {
        if let (Some(from), Some(to)) = (filter.from, filter.to) {
            if from > to {
                return Err(ArchiveError::Invalid(
                    "from timestamp cannot be greater than to timestamp".into(),
                ));
            }
        }
        let conn = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let sessions = read_usage_rows(&conn)?;
        Ok(build_usage_report(sessions, filter))
    }
}

fn read_usage_rows(conn: &Connection) -> Result<HashMap<String, SessionRows>> {
    let pin = if has_pins(conn)? {
        "EXISTS (SELECT 1 FROM session_pins WHERE session_id = s.id)"
    } else {
        "0"
    };
    // One query, as promised. json_each keeps the observations in the order the archive accepted;
    // je.key is the array index. Dimension filters are applied after the scan, so a continuation
    // baseline can still come from its parent when that parent is outside the chosen agent or model.
    // Continuation detection compares only the first native message of parent and child through the
    // (session_id, seq) ordering, never a product of their messages.
    let sql = format!(
        "SELECT \
            s.id, s.agent_id, s.project_root, s.model, s.status, s.started_at, s.ended_at, \
            json_extract(s.payload,'$.parent_id'), \
            json_extract(s.payload,'$.usage.semantics'), \
            je.key, \
            json_extract(je.value,'$.semantics'), \
            json_extract(je.value,'$.input_tokens'), \
            json_extract(je.value,'$.output_tokens'), \
            json_extract(je.value,'$.at'), \
            CASE WHEN json_extract(s.payload,'$.parent_id') IS NULL THEN 0 ELSE COALESCE( \
                (SELECT json_extract(child.payload,'$.native_id') FROM messages child \
                 WHERE child.session_id=s.id ORDER BY child.seq LIMIT 1) \
                = \
                (SELECT json_extract(parent.payload,'$.native_id') FROM messages parent \
                 WHERE parent.session_id=json_extract(s.payload,'$.parent_id') ORDER BY parent.seq LIMIT 1), \
                0) END, \
            {} \
        FROM sessions s \
        LEFT JOIN json_each(s.payload,'$.usage.observations') je ON 1=1 \
        ORDER BY s.id, je.key",
        pin
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, Option<String>>(2)?,
            r.get::<_, Option<String>>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<i64>>(5)?,
            r.get::<_, Option<i64>>(6)?,
            r.get::<_, Option<String>>(7)?,
            r.get::<_, Option<String>>(8)?,
            r.get::<_, Option<i64>>(9)?,
            r.get::<_, Option<String>>(10)?,
            r.get::<_, Option<i64>>(11)?,
            r.get::<_, Option<i64>>(12)?,
            r.get::<_, Option<i64>>(13)?,
            r.get::<_, bool>(14)?,
            r.get::<_, bool>(15)?,
        ))
    })?;

    let mut out = HashMap::<String, SessionRows>::new();
    for row in rows {
        let (
            id,
            agent_id,
            project_root,
            model,
            status,
            started_at,
            ended_at,
            parent_id,
            semantics,
            obs_index,
            obs_semantics,
            input_tokens,
            output_tokens,
            at,
            shares_parent_messages,
            pinned,
        ) = row?;
        let session_semantics = stored_semantics(&agent_id, parse_semantics(semantics.as_deref()));
        let observation_semantics =
            stored_semantics(&agent_id, parse_semantics(obs_semantics.as_deref()));
        let entry = out.entry(id).or_insert_with(|| SessionRows {
            agent_id,
            project_root,
            model,
            status,
            started_at,
            ended_at,
            parent_id,
            semantics: session_semantics,
            shares_parent_messages,
            pinned,
            ..SessionRows::default()
        });
        if obs_index.is_some() {
            entry.observations.push(UsageObservationLite {
                semantics: observation_semantics,
                input_tokens: input_tokens.and_then(nonnegative_u64),
                output_tokens: output_tokens.and_then(nonnegative_u64),
                at,
            });
        }
    }
    Ok(out)
}

fn nonnegative_u64(v: i64) -> Option<u64> {
    u64::try_from(v).ok()
}

/// Amp ledger events are one record per request. Adapter versions through 1.1.0 mislabeled them
/// cumulative; the archive cannot rewrite every old payload here, so the report reads that one
/// stored form as the delta it always was. New Amp imports write delta directly.
fn stored_semantics(agent_id: &str, semantics: UsageSemantics) -> UsageSemantics {
    if agent_id == "amp" && semantics == UsageSemantics::Cumulative {
        UsageSemantics::Delta
    } else {
        semantics
    }
}

fn parse_semantics(s: Option<&str>) -> UsageSemantics {
    match s {
        Some("cumulative") => UsageSemantics::Cumulative,
        Some("delta") => UsageSemantics::Delta,
        _ => UsageSemantics::Unknown,
    }
}

fn build_usage_report(sessions: HashMap<String, SessionRows>, filter: &UsageFilter) -> UsageReport {
    let baselines = parent_baselines(&sessions);
    let mut rows = BTreeMap::<RowKey, RowSum>::new();
    let mut counted = HashSet::<String>::new();
    let mut total = 0_u64;

    for (id, session) in &sessions {
        if !session_matches(session, filter) || !session_in_view(session, filter) {
            continue;
        }
        total += 1;
        let increments = increments_for(session, baselines.get(id).copied().unwrap_or_default());
        let mut session_counted = false;
        for increment in increments {
            if !in_time(increment.at, filter)
                || (increment.input_tokens.is_none() && increment.output_tokens.is_none())
            {
                continue;
            }
            let Some(day) = local_day(increment.at) else {
                continue;
            };
            let key = (
                day,
                session.project_root.clone(),
                session.agent_id.clone(),
                session.model.clone(),
            );
            let row = rows.entry(key).or_default();
            if let Some(input) = increment.input_tokens {
                row.input_tokens = add_safe(row.input_tokens, input);
            }
            if let Some(output) = increment.output_tokens {
                row.output_tokens = add_safe(row.output_tokens, output);
            }
            row.sessions.insert(id.clone());
            session_counted = true;
        }
        if session_counted {
            counted.insert(id.clone());
        }
    }

    let mut input_tokens = None;
    let mut output_tokens = None;
    let mut out_rows = Vec::new();
    for ((day, project_root, agent_id, model), sum) in rows {
        if let Some(input) = sum.input_tokens {
            input_tokens = add_safe(input_tokens, input);
        }
        if let Some(output) = sum.output_tokens {
            output_tokens = add_safe(output_tokens, output);
        }
        out_rows.push(UsageReportRow {
            day,
            project_root,
            agent_id,
            model,
            input_tokens: sum.input_tokens,
            output_tokens: sum.output_tokens,
            sessions: sum.sessions.len() as u64,
        });
    }
    let sessions_with_usage = counted.len() as u64;
    UsageReport {
        rows: out_rows,
        input_tokens,
        output_tokens,
        sessions_with_usage,
        sessions_total: total,
        sessions_without_usage: total.saturating_sub(sessions_with_usage),
    }
}

fn add_safe(total: Option<u64>, add: u64) -> Option<u64> {
    let next = total.unwrap_or(0).checked_add(add)?;
    (next <= MAX_SAFE_INTEGER).then_some(next)
}

fn in_time(at: i64, filter: &UsageFilter) -> bool {
    filter.from.is_none_or(|from| at >= from) && filter.to.is_none_or(|to| at <= to)
}

/// Whether the session itself belongs to the chosen agent, project, status, model and pin set.
/// These filters are not in the SQL scan: a filtered child can still need its unfiltered parent
/// as the baseline of a cumulative counter it inherited.
fn session_matches(session: &SessionRows, filter: &UsageFilter) -> bool {
    filter
        .agent
        .as_deref()
        .is_none_or(|agent| agent == session.agent_id.as_str())
        && filter
            .project
            .as_deref()
            .is_none_or(|project| Some(project) == session.project_root.as_deref())
        && filter
            .status
            .as_deref()
            .is_none_or(|status| status == session.status.as_str())
        && filter
            .model
            .as_deref()
            .is_none_or(|model| Some(model) == session.model.as_deref())
        && filter.pinned.is_none_or(|pinned| pinned == session.pinned)
}

/// Whether the chat belongs to the chosen view. Usage observations decide first because they are
/// message times; a chat with no usable observations still counts when its recorded session span
/// overlaps the chosen time.
fn session_in_view(session: &SessionRows, filter: &UsageFilter) -> bool {
    if filter.from.is_none() && filter.to.is_none() {
        return true;
    }
    if session
        .observations
        .iter()
        .filter_map(|o| o.at)
        .any(|at| in_time(at, filter))
    {
        return true;
    }
    let start = session.started_at;
    let end = session.ended_at.or(session.started_at);
    match (start, end) {
        (Some(start), Some(end)) => {
            filter.from.is_none_or(|from| end >= from) && filter.to.is_none_or(|to| start <= to)
        }
        (Some(start), None) => filter.to.is_none_or(|to| start <= to),
        _ => false,
    }
}

/// The semantics of one observation stream. The session field is a stored summary; when old and
/// new reader versions meet it can say unknown even though every corrected observation now agrees.
/// Truly mixed delta and cumulative records still have no single meaning and stay unknown.
fn stream_semantics(session: &SessionRows) -> UsageSemantics {
    if session.semantics != UsageSemantics::Unknown {
        return session.semantics;
    }
    let Some(first) = session.observations.first().map(|o| o.semantics) else {
        return UsageSemantics::Unknown;
    };
    if first != UsageSemantics::Unknown && session.observations.iter().all(|o| o.semantics == first)
    {
        first
    } else {
        UsageSemantics::Unknown
    }
}

/// Baselines of cumulative children whose messages really continue a parent. The native-message
/// overlap is read in the one archive query as a first-message witness; without it a parent link is
/// a subagent or another independent child, whose cumulative count begins at its own first value.
fn parent_baselines(sessions: &HashMap<String, SessionRows>) -> HashMap<String, Baseline> {
    let mut out = HashMap::new();
    for (id, child) in sessions {
        if !child.shares_parent_messages || stream_semantics(child) != UsageSemantics::Cumulative {
            continue;
        }
        let Some(parent_id) = child.parent_id.as_deref() else {
            continue;
        };
        let Some(parent) = sessions.get(parent_id) else {
            continue;
        };
        if stream_semantics(parent) != UsageSemantics::Cumulative {
            continue;
        }
        let Some(fork_at) = first_usage_time(child) else {
            continue;
        };
        out.insert(id.clone(), baseline_at(parent, fork_at));
    }
    out
}

fn first_usage_time(session: &SessionRows) -> Option<i64> {
    session.observations.iter().find_map(|o| o.at)
}

fn baseline_at(parent: &SessionRows, fork_at: i64) -> Baseline {
    let mut baseline = Baseline::default();
    for observation in &parent.observations {
        if observation.at.is_some_and(|at| at <= fork_at) {
            if let Some(input) = observation.input_tokens {
                baseline.input_tokens = Some(input);
            }
            if let Some(output) = observation.output_tokens {
                baseline.output_tokens = Some(output);
            }
        }
    }
    baseline
}

/// The dated increments of one session, or an empty list when anything needed for a truthful
/// per-day sum is unknown. A metric with inconsistent presence is left null in every increment.
fn increments_for(session: &SessionRows, baseline: Baseline) -> Vec<UsageIncrement> {
    let semantics = stream_semantics(session);
    if session.observations.is_empty() || semantics == UsageSemantics::Unknown {
        return Vec::new();
    }
    if session
        .observations
        .iter()
        .any(|o| o.semantics != semantics || o.at.is_none())
    {
        return Vec::new();
    }
    let input_known = consistent_presence(&session.observations, true);
    let output_known = consistent_presence(&session.observations, false);
    match semantics {
        UsageSemantics::Delta => session
            .observations
            .iter()
            .map(|o| UsageIncrement {
                at: o.at.unwrap_or(0),
                input_tokens: if input_known { o.input_tokens } else { None },
                output_tokens: if output_known { o.output_tokens } else { None },
            })
            .collect(),
        UsageSemantics::Cumulative => {
            let input_known =
                input_known && monotonic(&session.observations, baseline.input_tokens, true);
            let output_known =
                output_known && monotonic(&session.observations, baseline.output_tokens, false);
            cumulative_increments(session, baseline, input_known, output_known)
        }
        UsageSemantics::Unknown => Vec::new(),
    }
}

/// Whether one metric is present in every observation (true), or absent in every one (also true:
/// the metric is simply unknown, while the other can still be summed). Mixed presence would make a
/// total look more complete than it is.
fn consistent_presence(observations: &[UsageObservationLite], input: bool) -> bool {
    let mut seen = None;
    for observation in observations {
        let present = if input {
            observation.input_tokens.is_some()
        } else {
            observation.output_tokens.is_some()
        };
        match seen {
            None => seen = Some(present),
            Some(before) if before != present => return false,
            _ => {}
        }
    }
    true
}

/// A cumulative metric cannot fall inside one accepted stream. When it does, the stream does not
/// show whether the counter reset or the records are ordered wrongly, so no daily split is known.
fn monotonic(observations: &[UsageObservationLite], baseline: Option<u64>, input: bool) -> bool {
    let mut before = baseline;
    for observation in observations {
        let now = if input {
            observation.input_tokens
        } else {
            observation.output_tokens
        };
        if let Some(now) = now {
            if before.is_some_and(|before| now < before) {
                return false;
            }
            before = Some(now);
        }
    }
    true
}

fn same_local_day(a: i64, b: i64) -> bool {
    match (local_day(a), local_day(b)) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

fn cumulative_increments(
    session: &SessionRows,
    baseline: Baseline,
    input_known: bool,
    output_known: bool,
) -> Vec<UsageIncrement> {
    let mut previous_input = baseline.input_tokens;
    let mut previous_output = baseline.output_tokens;
    let mut out = Vec::new();
    for (index, observation) in session.observations.iter().enumerate() {
        let input = observation.input_tokens.map(|now| {
            let increment = previous_input.map_or(now, |before| now.saturating_sub(before));
            previous_input = Some(now);
            increment
        });
        let output = observation.output_tokens.map(|now| {
            let increment = previous_output.map_or(now, |before| now.saturating_sub(before));
            previous_output = Some(now);
            increment
        });
        // The first value of an independent running total includes everything before the first
        // observation. It can go on that day only when the session is known to have started on the
        // same local day; otherwise the split across days is unknown. A zero needs no such proof,
        // and a continuation has its parent's baseline already subtracted.
        let first_day_known = index != 0
            || session.started_at.is_some_and(|started| {
                observation.at.is_some_and(|at| same_local_day(started, at))
            });
        let first_independent = index == 0 && !first_day_known;
        let hide_input = first_independent && baseline.input_tokens.is_none() && input != Some(0);
        let hide_output =
            first_independent && baseline.output_tokens.is_none() && output != Some(0);
        out.push(UsageIncrement {
            at: observation.at.unwrap_or(0),
            input_tokens: if input_known && !hide_input {
                input
            } else {
                None
            },
            output_tokens: if output_known && !hide_output {
                output
            } else {
                None
            },
        });
    }
    out
}

/// Local calendar day of a Unix-millisecond time, using the host's real time zone. The archive is a
/// Mac app and tests also run this path on Linux. The fallback is UTC on non-Unix targets, whose
/// history reads already fail closed.
#[cfg(unix)]
fn local_day(at: i64) -> Option<String> {
    let seconds = at.div_euclid(1000) as libc::time_t;
    let mut parts: libc::tm = unsafe { std::mem::zeroed() };
    let written = unsafe { libc::localtime_r(&seconds, &mut parts) };
    if written.is_null() {
        return None;
    }
    Some(format!(
        "{:04}-{:02}-{:02}",
        parts.tm_year + 1900,
        parts.tm_mon + 1,
        parts.tm_mday
    ))
}

#[cfg(not(unix))]
fn local_day(at: i64) -> Option<String> {
    let days = at.div_euclid(86_400_000);
    let (year, month, day) = civil_from_days(days);
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

#[cfg(not(unix))]
fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    // Howard Hinnant's civil calendar conversion, shifted from 1970-01-01 to 0000-03-01.
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 456) / 153;
    let d = doy - (153 * mp - 457) / 5 + 1;
    let m = mp + if mp < 10 { 3 } else { -9 };
    (y + if m <= 2 { 1 } else { 0 }, m as u32, d as u32)
}
