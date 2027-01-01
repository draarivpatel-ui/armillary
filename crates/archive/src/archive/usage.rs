//! Cross-session token use, read without holding the archive's writer connection.
//!
//! Rows are agent/model totals for exactly the sessions selected by `sessions_query`. A session
//! counts only when both input and output are known. A parent-linked session counts only when its
//! adapter version proves that such children hold only their own token records.

use super::{session_filter_where, statuses_json, Archive, SessionFilter};
use crate::{
    error::{ArchiveError, Result},
    model::{Usage, UsageObservation, UsageSemantics, MAX_SAFE_INTEGER},
};
use rusqlite::{Connection, ErrorCode};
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
    /// Chats in the exact session filter with both token counts usable.
    pub sessions_with_usage: u64,
    /// Chats in the exact session filter, whether their usage can be counted or not.
    pub sessions_total: u64,
}

struct SessionUsage {
    rowid: i64,
    session_id: String,
    agent_id: String,
    model: Option<String>,
    parent_id: Option<String>,
    adapter_id: String,
    adapter_version: String,
    semantics: UsageSemantics,
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    observations: Vec<UsageObservation>,
    messages: Vec<StoredMessage>,
    uncountable: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct StoredMessage {
    role: String,
    native_id: Option<String>,
    at: Option<i64>,
    words: String,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum AnswerKey {
    Id(String),
    WordsAt(i64, String),
}

type UsageRules = HashMap<String, HashMap<String, bool>>;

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
        let conn = self.to_write();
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
            return usage_report_file(&path, filter);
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

fn usage_report_file(path: &std::path::Path, filter: &UsageFilter) -> Result<UsageReport> {
    // VACUUM can keep a new read out for longer than the connection's short busy timeout. The scan
    // is background work, so it waits and tries again instead of surfacing that passing lock.
    let mut wait = Duration::from_millis(20);
    loop {
        let result = read_only_connection(path).and_then(|conn| usage_report_on(&conn, filter));
        match result {
            Err(e) if lock_error(&e) => {
                std::thread::sleep(wait);
                wait = (wait * 2).min(Duration::from_millis(500));
            }
            result => return result,
        }
    }
}

fn lock_error(error: &ArchiveError) -> bool {
    matches!(
        error,
        ArchiveError::Sqlite(e)
            if matches!(
                e.sqlite_error_code(),
                Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked | ErrorCode::OperationInterrupted)
            )
    )
}

fn usage_report_on(conn: &Connection, filter: &UsageFilter) -> Result<UsageReport> {
    let rules = usage_rules(conn)?;
    let where_sql = session_filter_where(conn, filter)?;
    let mut sessions = read_usage_summaries(conn, filter, &where_sql)?;
    for session in &mut sessions {
        recheck_stored_usage(session);
    }
    apply_claude_copy_rules(&mut sessions);
    Ok(build_usage_report(sessions, &rules))
}

fn usage_rules(conn: &Connection) -> Result<UsageRules> {
    let exists = conn
        .prepare_cached(
            "SELECT 1 FROM sqlite_master WHERE type='table' AND name='adapter_usage_rules'",
        )?
        .exists([])?;
    if !exists {
        return Ok(HashMap::new());
    }
    let mut stmt = conn.prepare_cached(
        "SELECT adapter_id,adapter_version,children_count_own_usage FROM adapter_usage_rules",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, bool>(2)?,
        ))
    })?;
    let mut out = UsageRules::new();
    for row in rows {
        let (adapter, version, children_own) = row?;
        out.entry(adapter)
            .or_default()
            .insert(version, children_own);
    }
    Ok(out)
}

/// The few fields the report needs, read only for rows selected by the session filter itself.
/// First take the matching row ids without their payloads. The payload reads then end every few
/// hundred rows, so a large scan cannot pin the WAL for long while a removal writes the archive
/// file anew. The row ids are fixed first; a session that arrives later belongs to the next report.
fn read_usage_summaries(
    conn: &Connection,
    filter: &UsageFilter,
    where_sql: &str,
) -> Result<Vec<SessionUsage>> {
    const CHUNK: usize = 500;
    let id_sql = format!("SELECT sessions.rowid FROM sessions {where_sql} ORDER BY sessions.rowid");
    let mut id_stmt = conn.prepare(&id_sql)?;
    let rowids = id_stmt.query_map(
        rusqlite::params![
            filter.agent,
            filter.project,
            filter.from,
            filter.to,
            filter.status,
            filter.model,
            statuses_json(filter)
        ],
        |r| r.get::<_, i64>(0),
    )?;
    let rowids = rowids.collect::<rusqlite::Result<Vec<_>>>()?;
    drop(id_stmt);

    let mut out = Vec::with_capacity(rowids.len());
    for (index, ids) in rowids.chunks(CHUNK).enumerate() {
        let marks = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT sessions.rowid, sessions.id, sessions.agent_id, sessions.model,
                    json_extract(sessions.payload,'$.parent_id'),
                    json_extract(sessions.payload,'$.provenance.adapter_id'),
                    json_extract(sessions.payload,'$.provenance.adapter_version'),
                    json_extract(sessions.payload,'$.usage.semantics'),
                    json_extract(sessions.payload,'$.usage.input_tokens'),
                    json_extract(sessions.payload,'$.usage.output_tokens'),
                    json_extract(sessions.payload,'$.usage.observations')
             FROM sessions WHERE sessions.rowid IN ({marks})"
        );
        let mut chunk = {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
                let observations_json = r.get::<_, Option<String>>(10)?;
                let observations = observations_json
                    .and_then(|json| serde_json::from_str::<Vec<UsageObservation>>(&json).ok())
                    .unwrap_or_default();
                Ok(SessionUsage {
                    rowid: r.get(0)?,
                    session_id: r.get(1)?,
                    agent_id: r.get(2)?,
                    model: r.get(3)?,
                    parent_id: r.get(4)?,
                    adapter_id: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
                    adapter_version: r.get::<_, Option<String>>(6)?.unwrap_or_default(),
                    semantics: parse_semantics(r.get::<_, Option<String>>(7)?.as_deref()),
                    input_tokens: r.get::<_, Option<i64>>(8)?.and_then(nonnegative_u64),
                    output_tokens: r.get::<_, Option<i64>>(9)?.and_then(nonnegative_u64),
                    observations,
                    messages: vec![],
                    uncountable: false,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        read_stored_messages(conn, &mut chunk)?;
        out.extend(chunk);
        if (index + 1) * CHUNK < rowids.len() {
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    Ok(out)
}

fn read_stored_messages(
    conn: &Connection,
    chunk: &mut [SessionUsage],
) -> Result<()> {
    let session_ids: Vec<String> = chunk
        .iter()
        .filter(|session| session.adapter_id == "claude-code")
        .map(|session| session.session_id.clone())
        .collect();
    if session_ids.is_empty() {
        return Ok(());
    }
    let marks = session_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT m.session_id, m.seq,
                json_extract(m.payload,'$.native_id'),
                json_extract(m.payload,'$.role'),
                m.at,
                (SELECT group_concat(json_extract(blocks.value,'$.text'), char(10))
                 FROM json_each(json_extract(m.payload,'$.blocks')) blocks)
         FROM messages m WHERE m.session_id IN ({marks})
         ORDER BY m.session_id, m.seq"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(session_ids.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            StoredMessage {
                native_id: r.get::<_, Option<String>>(2)?.filter(|id| !id.is_empty()),
                role: r.get::<_, Option<String>>(3)?.unwrap_or_default(),
                at: r.get::<_, Option<i64>>(4)?,
                words: r.get::<_, Option<String>>(5)?.unwrap_or_default(),
            },
        ))
    })?;
    let mut by_session: HashMap<String, Vec<StoredMessage>> = HashMap::new();
    for row in rows {
        let (session_id, message) = row?;
        by_session.entry(session_id).or_default().push(message);
    }
    for session in chunk.iter_mut().filter(|session| session.adapter_id == "claude-code") {
        session.messages = by_session.remove(&session.session_id).unwrap_or_default();
    }
    Ok(())
}

/// Stored summaries were written by older rules. Recompute them from the retained observations
/// before counting, so a falling cumulative series or a missing side is unknown exactly as it is
/// in a fresh reading. A summary without observations keeps its old evidence rather than becoming
/// unknown only because its file is gone.
fn recheck_stored_usage(session: &mut SessionUsage) {
    if session.observations.is_empty() {
        return;
    }
    match Usage::from_observations(session.observations.clone()) {
        Ok(usage) => {
            session.semantics = usage.semantics;
            session.input_tokens = usage.input_tokens;
            session.output_tokens = usage.output_tokens;
        }
        Err(_) => {
            session.semantics = UsageSemantics::Unknown;
            session.input_tokens = None;
            session.output_tokens = None;
        }
    }
}

fn answer_key(message: &StoredMessage) -> Option<AnswerKey> {
    if message.role != "assistant" {
        return None;
    }
    if let Some(id) = &message.native_id {
        return Some(AnswerKey::Id(id.clone()));
    }
    let at = message.at?;
    (!message.words.trim().is_empty()).then(|| AnswerKey::WordsAt(at, message.words.trim().to_string()))
}

fn print_of(message: &StoredMessage) -> (String, Option<String>, Option<i64>, String) {
    (
        message.role.clone(),
        message.native_id.clone(),
        message.at,
        message.words.clone(),
    )
}

fn strict_prefix(shorter: &SessionUsage, longer: &SessionUsage) -> bool {
    !shorter.messages.is_empty()
        && shorter.messages.len() < longer.messages.len()
        && shorter
            .messages
            .iter()
            .zip(&longer.messages)
            .all(|(a, b)| print_of(a) == print_of(b))
}

fn usage_at(session: &SessionUsage, at: i64) -> Vec<(Option<u64>, Option<u64>)> {
    session
        .observations
        .iter()
        .filter(|observation| observation.at == Some(at))
        .map(|observation| (observation.input_tokens, observation.output_tokens))
        .collect()
}

/// Claude Code resume copies can contain a parent's answer again. Fresh readers leave the copied
/// usage out. For archives written before that rule, count a copy once when the stored messages and
/// observations identify it; otherwise leave the copied chat out rather than inventing a number.
/// Chats that share no answer are not touched: an old file being gone is not evidence of a copy.
fn apply_claude_copy_rules(sessions: &mut [SessionUsage]) {
    let mut by_answer: HashMap<AnswerKey, Vec<(usize, usize)>> = HashMap::new();
    for (session_index, session) in sessions.iter().enumerate() {
        if session.adapter_id != "claude-code" {
            continue;
        }
        for (message_index, message) in session.messages.iter().enumerate() {
            if let Some(key) = answer_key(message) {
                by_answer.entry(key).or_default().push((session_index, message_index));
            }
        }
    }

    let mut uncertain = HashSet::new();
    let mut deductions: HashMap<usize, Vec<(u64, u64)>> = HashMap::new();
    let mut deducted = HashSet::<(usize, AnswerKey)>::new();
    for (key, places) in by_answer {
        let mut first_in_session = HashMap::<usize, usize>::new();
        let mut repeated_in_one = HashSet::new();
        for (session_index, message_index) in places {
            if first_in_session.insert(session_index, message_index).is_some() {
                repeated_in_one.insert(session_index);
            }
        }
        for session_index in repeated_in_one {
            uncertain.insert(session_index);
        }
        let ordered = first_in_session.into_iter().collect::<Vec<_>>();
        for left in 0..ordered.len() {
            for right in left + 1..ordered.len() {
                let (a_session, a_message) = ordered[left];
                let (b_session, b_message) = ordered[right];
                let a = &sessions[a_session];
                let b = &sessions[b_session];
                let (original, copy) = if strict_prefix(a, b) {
                    (a_session, b_session)
                } else if strict_prefix(b, a) {
                    (b_session, a_session)
                } else {
                    // The answer is shared, but the stored rows do not say which side is the copy.
                    // Keep the earlier one and leave the later row out, as unknown is better than double.
                    uncertain.insert(if a.rowid < b.rowid { b_session } else { a_session });
                    continue;
                };
                // An adapter that already knows Claude's copied-record pointer never wrote the
                // copied answer's usage into this session. It needs no repair and, more important,
                // its first own observation must not be mistaken for the copied one.
                if version_at_least(&sessions[copy].adapter_version, [1, 9, 0]) {
                    continue;
                }
                if !deducted.insert((copy, key.clone())) {
                    continue;
                }
                let original_message_index = if original == a_session { a_message } else { b_message };
                let copy_message_index = if copy == a_session { a_message } else { b_message };
                let original_message = &sessions[original].messages[original_message_index];
                let copy_message = &sessions[copy].messages[copy_message_index];
                let Some(at) = original_message.at.filter(|at| Some(*at) == copy_message.at) else {
                    uncertain.insert(copy);
                    continue;
                };
                let before = usage_at(&sessions[original], at);
                let again = usage_at(&sessions[copy], at);
                match before.as_slice() {
                    [] => {
                        // The parent carries no count for this answer, so the copy cannot count it twice.
                    }
                    [one] => {
                        let same = again.iter().filter(|two| *two == one).count();
                        if same == 1 {
                            if let (Some(input), Some(output)) = (one.0, one.1) {
                                deductions.entry(copy).or_default().push((input, output));
                            } else {
                                uncertain.insert(copy);
                            }
                        } else if same > 1 {
                            uncertain.insert(copy);
                        }
                        // No equal event in the copy means the copied answer was never counted there.
                    }
                    _ => {
                        uncertain.insert(copy);
                    }
                }
            }
        }
    }

    for index in uncertain {
        sessions[index].uncountable = true;
    }
    for (index, amounts) in deductions {
        if sessions[index].uncountable {
            continue;
        }
        for (input, output) in amounts {
            let Some(input_left) = sessions[index].input_tokens.and_then(|total| total.checked_sub(input)) else {
                sessions[index].uncountable = true;
                break;
            };
            let Some(output_left) = sessions[index].output_tokens.and_then(|total| total.checked_sub(output)) else {
                sessions[index].uncountable = true;
                break;
            };
            sessions[index].input_tokens = Some(input_left);
            sessions[index].output_tokens = Some(output_left);
        }
    }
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
    row.adapter_id != "amp" || version_at_least(&row.adapter_version, [1, 1, 1])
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

fn own_usage_child(row: &SessionUsage, rules: &UsageRules) -> bool {
    row.semantics == UsageSemantics::Delta
        && rules
            .get(&row.adapter_id)
            .and_then(|versions| versions.get(&row.adapter_version))
            .copied()
            .unwrap_or(false)
}

fn countable_totals(row: &SessionUsage, rules: &UsageRules) -> Totals {
    if row.uncountable {
        return Totals::default();
    }
    let totals = clear_totals(row);
    if totals.input_tokens.is_none() || totals.output_tokens.is_none() {
        return Totals::default();
    }
    if row.parent_id.is_some() && !own_usage_child(row, rules) {
        return Totals::default();
    }
    totals
}

fn add_safe(total: Option<u64>, add: u64) -> Option<u64> {
    let next = total?.checked_add(add)?;
    (next <= MAX_SAFE_INTEGER).then_some(next)
}

struct RowSum {
    input_tokens: Option<u64>,
    output_tokens: Option<u64>,
    sessions: u64,
}

impl RowSum {
    fn new() -> Self {
        Self {
            input_tokens: Some(0),
            output_tokens: Some(0),
            sessions: 0,
        }
    }
}

fn build_usage_report(sessions: Vec<SessionUsage>, rules: &UsageRules) -> UsageReport {
    let sessions_total = sessions.len() as u64;
    let mut rows = BTreeMap::<(String, Option<String>), RowSum>::new();
    let mut with_usage = 0_u64;
    for session in sessions {
        let totals = countable_totals(&session, rules);
        let (Some(input), Some(output)) = (totals.input_tokens, totals.output_tokens) else {
            continue;
        };
        with_usage += 1;
        let key = (session.agent_id.clone(), session.model.clone());
        let row = rows.entry(key).or_insert_with(RowSum::new);
        row.input_tokens = add_safe(row.input_tokens, input);
        row.output_tokens = add_safe(row.output_tokens, output);
        row.sessions += 1;
    }
    UsageReport {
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
        sessions_total,
    }
}
