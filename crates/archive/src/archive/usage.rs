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

#[derive(Clone, Default)]
struct CopyDecision {
    uncountable: bool,
    deductions: Vec<(u64, u64)>,
    unknown_model: bool,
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
    let copy_decisions = claude_copy_decisions(conn)?;
    apply_claude_copy_decisions(&mut sessions, &copy_decisions);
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
                let (observations, malformed) = match observations_json {
                    Some(json) => match serde_json::from_str::<Vec<UsageObservation>>(&json) {
                        Ok(observations) => (observations, false),
                        Err(_) => (vec![], true),
                    },
                    None => (vec![], false),
                };
                Ok(SessionUsage {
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
                    uncountable: malformed,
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

fn read_claude_usage_summaries(conn: &Connection) -> Result<Vec<SessionUsage>> {
    const CHUNK: usize = 500;
    let mut id_stmt = conn.prepare_cached(
        "SELECT sessions.rowid FROM sessions WHERE sessions.agent_id='claude-code' ORDER BY sessions.rowid",
    )?;
    let rowids = id_stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(id_stmt);

    let mut out = Vec::with_capacity(rowids.len());
    for ids in rowids.chunks(CHUNK) {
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
                let (observations, malformed) = match observations_json {
                    Some(json) => match serde_json::from_str::<Vec<UsageObservation>>(&json) {
                        Ok(observations) => (observations, false),
                        Err(_) => (vec![], true),
                    },
                    None => (vec![], false),
                };
                Ok(SessionUsage {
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
                    uncountable: malformed,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        read_stored_messages(conn, &mut chunk)?;
        out.extend(chunk);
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

fn same_print(a: &StoredMessage, b: &StoredMessage) -> bool {
    a.role == b.role && a.native_id == b.native_id && a.at == b.at && a.words == b.words
}

fn strict_prefix(shorter: &SessionUsage, longer: &SessionUsage) -> bool {
    !shorter.messages.is_empty()
        && shorter.messages.len() < longer.messages.len()
        && shorter.messages.iter().zip(&longer.messages).all(|(a, b)| same_print(a, b))
}

fn strict_prefix_cached(
    sessions: &[SessionUsage],
    shorter: usize,
    longer: usize,
    cache: &mut HashMap<(usize, usize), bool>,
) -> bool {
    if shorter == longer {
        return false;
    }
    *cache
        .entry((shorter, longer))
        .or_insert_with(|| strict_prefix(&sessions[shorter], &sessions[longer]))
}

fn observations_at<'a>(
    index: &HashMap<i64, Vec<usize>>,
    observations: &'a [UsageObservation],
    at: Option<i64>,
) -> Vec<&'a UsageObservation> {
    at.and_then(|at| index.get(&at))
        .into_iter()
        .flatten()
        .map(|index| &observations[*index])
        .collect()
}

/// Copied Claude answers are decided over the whole archive, never only over the rows a report
/// filter selected. The only ownership proof used here is the stored conversation itself: when one
/// chat is exactly the beginning of another, the shorter chat owns the shared prefix. Adapter
/// versions and database order say nothing about who wrote an answer.
fn claude_copy_decisions(conn: &Connection) -> Result<HashMap<String, CopyDecision>> {
    let mut decisions = HashMap::new();
    let any_claude = conn
        .prepare_cached("SELECT 1 FROM sessions WHERE sessions.agent_id='claude-code' LIMIT 1")?
        .exists([])?;
    if !any_claude {
        return Ok(decisions);
    }
    let mut sessions = read_claude_usage_summaries(conn)?;
    for session in &mut sessions {
        recheck_stored_usage(session);
    }

    let mut by_answer: HashMap<AnswerKey, Vec<(usize, usize)>> = HashMap::new();
    for (session_index, session) in sessions.iter().enumerate() {
        for (message_index, message) in session.messages.iter().enumerate() {
            if let Some(key) = answer_key(message) {
                by_answer.entry(key).or_default().push((session_index, message_index));
            }
        }
    }
    let observation_index: Vec<HashMap<i64, Vec<usize>>> = sessions
        .iter()
        .map(|session| {
            let mut index = HashMap::<i64, Vec<usize>>::new();
            for (at, observation) in session.observations.iter().enumerate() {
                if let Some(time) = observation.at {
                    index.entry(time).or_insert_with(Vec::new).push(at);
                }
            }
            index
        })
        .collect();
    let mut prefix_cache = HashMap::new();

    for (_, places) in by_answer {
        let mut first_in_session = BTreeMap::<usize, usize>::new();
        let mut repeated = HashSet::new();
        for (session_index, message_index) in places {
            if first_in_session.insert(session_index, message_index).is_some() {
                repeated.insert(session_index);
            }
        }
        if first_in_session.len() < 2 {
            continue;
        }
        for session_index in repeated {
            decisions.entry(sessions[session_index].session_id.clone()).or_insert_with(CopyDecision::default).uncountable = true;
        }
        let places: Vec<(usize, usize)> = first_in_session.into_iter().collect();
        let session_indexes: Vec<usize> = places.iter().map(|(session_index, _)| *session_index).collect();

        // A unique chat that is a strict beginning of every other chat is the owner of this shared
        // answer. If the histories diverge, nobody is proven to own it; that is uncertainty, not a guess.
        let owners: Vec<usize> = session_indexes
            .iter()
            .copied()
            .filter(|possible| {
                session_indexes.iter().copied().all(|other| {
                    other == *possible
                        || strict_prefix_cached(&sessions, *possible, other, &mut prefix_cache)
                })
            })
            .collect();
        let owner = (owners.len() == 1).then_some(owners[0]);

        if let Some(owner) = owner {
            let owner_session = &sessions[owner];
            for (copy, copy_message_index) in places.iter().copied().filter(|(copy, _)| *copy != owner) {
                if copy_message_index >= sessions[copy].messages.len() {
                    eprintln!("copy index missing copy={copy} at={copy_message_index} len={} session={} messages={:?}", sessions[copy].messages.len(), sessions[copy].session_id, sessions[copy].messages);
                }
                let copy_message = &sessions[copy].messages[copy_message_index];
                let owner_message_index = places.iter().find(|(session_index, _)| *session_index == owner).map(|(_, message_index)| *message_index).unwrap();
                let owner_message = &owner_session.messages[owner_message_index];
                let decision = decisions.entry(sessions[copy].session_id.clone()).or_insert_with(CopyDecision::default);
                if sessions[copy].model.is_some() && sessions[copy].model == owner_session.model {
                    decision.unknown_model = true;
                }
                if owner_message.at != copy_message.at {
                    decision.uncountable = true;
                    continue;
                }
                let owner_observations = observations_at(
                    &observation_index[owner],
                    &sessions[owner].observations,
                    owner_message.at,
                );
                let copy_observations = observations_at(
                    &observation_index[copy],
                    &sessions[copy].observations,
                    copy_message.at,
                );
                match (owner_observations.as_slice(), copy_observations.as_slice()) {
                    // The copy did not count the answer. Fresh marked forks take this path.
                    (_, []) => {}
                    // One count at the copied answer's time is the copied count when ownership is
                    // proven. Remove exactly it; usage written after the copied prefix stays whole.
                    ([], [copy_event]) | ([_], [copy_event]) => {
                        if owner_observations.len() == 1
                            && (owner_observations[0].input_tokens, owner_observations[0].output_tokens)
                                != (copy_event.input_tokens, copy_event.output_tokens)
                        {
                            decision.uncountable = true;
                        } else if let (Some(input), Some(output)) = (copy_event.input_tokens, copy_event.output_tokens) {
                            decision.deductions.push((input, output));
                        } else {
                            decision.uncountable = true;
                        }
                    }
                    _ => decision.uncountable = true,
                }
            }
        } else {
            // Without an owner, count nothing that more than one side appears to have counted. A
            // count present on only one side is independent evidence and stays where it is.
            let mut counted = Vec::new();
            for (session_index, message_index) in places {
                let at = sessions[session_index].messages[message_index].at;
                if !observations_at(&observation_index[session_index], &sessions[session_index].observations, at).is_empty() {
                    counted.push(session_index);
                }
            }
            if counted.len() > 1 {
                for session_index in counted {
                    decisions.entry(sessions[session_index].session_id.clone()).or_insert_with(CopyDecision::default).uncountable = true;
                }
            }
        }
    }
    Ok(decisions)
}

fn apply_claude_copy_decisions(sessions: &mut [SessionUsage], decisions: &HashMap<String, CopyDecision>) {
    for session in sessions.iter_mut().filter(|session| session.adapter_id == "claude-code") {
        let Some(decision) = decisions.get(&session.session_id) else { continue };
        if decision.unknown_model {
            session.model = None;
        }
        if decision.uncountable {
            session.uncountable = true;
            continue;
        }
        for (input, output) in &decision.deductions {
            let Some(input_left) = session.input_tokens.and_then(|total| total.checked_sub(*input)) else {
                session.uncountable = true;
                break;
            };
            let Some(output_left) = session.output_tokens.and_then(|total| total.checked_sub(*output)) else {
                session.uncountable = true;
                break;
            };
            session.input_tokens = Some(input_left);
            session.output_tokens = Some(output_left);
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
