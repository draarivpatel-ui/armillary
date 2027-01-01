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
use rusqlite::{functions::FunctionFlags, Connection, ErrorCode};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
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
    started_at: Option<i64>,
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
    words_hash: String,
    text_len: usize,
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
    deductions: BTreeSet<usize>,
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
    let copy_decisions = if claude_selected(conn, filter, &where_sql)? {
        claude_copy_decisions(conn)?
    } else {
        HashMap::new()
    };
    apply_claude_copy_decisions(&mut sessions, &copy_decisions);
    Ok(build_usage_report(sessions, &rules))
}

/// Ownership is decided over the whole archive, but the expensive message scan happens only when
/// the exact report filter can contain a Claude chat.
fn claude_selected(conn: &Connection, filter: &UsageFilter, where_sql: &str) -> Result<bool> {
    if filter.agent.as_deref().is_some_and(|agent| agent != "claude-code") {
        return Ok(false);
    }
    let sql = format!("SELECT 1 FROM sessions {where_sql} AND sessions.agent_id='claude-code' LIMIT 1");
    Ok(conn.prepare(&sql)?.exists(rusqlite::params![
        filter.agent,
        filter.project,
        filter.from,
        filter.to,
        filter.status,
        filter.model,
        statuses_json(filter)
    ])?)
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
fn read_usage_chunks(conn: &Connection, rowids: &[i64], pause: bool, messages: bool) -> Result<Vec<SessionUsage>> {
    const CHUNK: usize = 500;
    let mut out = Vec::with_capacity(rowids.len());
    for (index, ids) in rowids.chunks(CHUNK).enumerate() {
        let marks = ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
        let sql = format!(
            "SELECT sessions.rowid, sessions.id, sessions.agent_id, sessions.model,
                    json_extract(sessions.payload,'$.parent_id'),
                    json_extract(sessions.payload,'$.provenance.adapter_id'),
                    json_extract(sessions.payload,'$.provenance.adapter_version'),
                    sessions.started_at,
                    json_extract(sessions.payload,'$.usage.semantics'),
                    json_extract(sessions.payload,'$.usage.input_tokens'),
                    json_extract(sessions.payload,'$.usage.output_tokens'),
                    json_extract(sessions.payload,'$.usage.observations')
             FROM sessions WHERE sessions.rowid IN ({marks})"
        );
        let mut chunk = {
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| {
                let observations_json = r.get::<_, Option<String>>(11)?;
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
                    started_at: r.get::<_, Option<i64>>(7)?,
                    semantics: parse_semantics(r.get::<_, Option<String>>(8)?.as_deref()),
                    input_tokens: r.get::<_, Option<i64>>(9)?.and_then(nonnegative_u64),
                    output_tokens: r.get::<_, Option<i64>>(10)?.and_then(nonnegative_u64),
                    observations,
                    messages: vec![],
                    uncountable: malformed,
                })
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        if messages {
            read_stored_messages(conn, &mut chunk)?;
        }
        out.extend(chunk);
        if pause && (index + 1) * CHUNK < rowids.len() {
            std::thread::sleep(Duration::from_millis(1));
        }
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
    read_usage_chunks(conn, &rowids, true, false)
}

fn read_claude_usage_summaries(conn: &Connection) -> Result<Vec<SessionUsage>> {
    let mut id_stmt = conn.prepare_cached(
        "SELECT sessions.rowid FROM sessions WHERE sessions.agent_id='claude-code' ORDER BY sessions.rowid",
    )?;
    let rowids = id_stmt
        .query_map([], |r| r.get::<_, i64>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(id_stmt);
    read_usage_chunks(conn, &rowids, false, true)
}

fn register_words_hash(conn: &Connection) -> Result<()> {
    conn.create_scalar_function(
        "arm_words_hash",
        1,
        FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC,
        |ctx| {
            let text = ctx.get::<Option<String>>(0)?.unwrap_or_default();
            let mut hash = std::collections::hash_map::DefaultHasher::new();
            text.hash(&mut hash);
            Ok(format!("{:016x}", hash.finish()))
        },
    )?;
    Ok(())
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
    register_words_hash(conn)?;
    let marks = session_ids.iter().map(|_| "?").collect::<Vec<_>>().join(",");
    let sql = format!(
        "SELECT m.session_id, m.seq,
                json_extract(m.payload,'$.native_id'),
                json_extract(m.payload,'$.role'),
                m.at,
                COALESCE((SELECT arm_words_hash(group_concat(arm_words_hash(json_extract(blocks.value,'$.text')), char(10)))
                 FROM json_each(json_extract(m.payload,'$.blocks')) blocks),''),
                COALESCE((SELECT sum(length(json_extract(blocks.value,'$.text')))
                 FROM json_each(json_extract(m.payload,'$.blocks')) blocks),0)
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
                words_hash: r.get::<_, String>(5)?,
                text_len: r.get::<_, i64>(6)?.max(0) as usize,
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
    (message.text_len > 0).then(|| AnswerKey::WordsAt(at, message.words_hash.clone()))
}

fn same_print(a: &StoredMessage, b: &StoredMessage) -> bool {
    a.role == b.role && a.native_id == b.native_id && a.at == b.at && a.words_hash == b.words_hash && a.text_len == b.text_len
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

fn observations_at(
    index: &HashMap<i64, Vec<usize>>,
    at: Option<i64>,
) -> Vec<usize> {
    at.and_then(|at| index.get(&at)).into_iter().flatten().copied().collect()
}

fn choose_owner(
    sessions: &[SessionUsage],
    candidates: &[usize],
    prefix_cache: &mut HashMap<(usize, usize), bool>,
) -> usize {
    // A helper file repeats rows of its parent. The parent is the conversation they belong to.
    let mut parents: Vec<usize> = candidates
        .iter()
        .copied()
        .filter_map(|child| {
            candidates.iter().copied().find(|parent| {
                *parent != child
                    && sessions[child].parent_id.as_deref() == Some(sessions[*parent].session_id.as_str())
            })
        })
        .collect();
    parents.sort_by(|a, b| sessions[*a].session_id.cmp(&sessions[*b].session_id));
    if let Some(parent) = parents.first() {
        return *parent;
    }

    // Equal histories are not a strict beginning of one another and fall through to the time rule.
    let strict: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|possible| {
            candidates.iter().copied().all(|other| {
                other == *possible || strict_prefix_cached(sessions, *possible, other, prefix_cache)
            })
        })
        .collect();
    if strict.len() == 1 {
        return strict[0];
    }

    candidates
        .iter()
        .copied()
        .min_by(|a, b| {
            let at = sessions[*a].started_at.unwrap_or(i64::MAX);
            let bt = sessions[*b].started_at.unwrap_or(i64::MAX);
            at.cmp(&bt)
                .then_with(|| sessions[*a].session_id.cmp(&sessions[*b].session_id))
        })
        .unwrap_or(candidates[0])
}

fn fresh_model_proof(session: &SessionUsage) -> bool {
    version_at_least(&session.adapter_version, [1, 9, 2])
}

fn choose_deduction(
    observations: &[UsageObservation],
    candidates: &[usize],
    owner_amounts: &[(Option<u64>, Option<u64>)],
    used: Option<&BTreeSet<usize>>,
) -> Option<usize> {
    let open: Vec<usize> = candidates
        .iter()
        .copied()
        .filter(|index| used.is_none_or(|used| !used.contains(index)))
        .collect();
    let amount = |index: usize| (observations[index].input_tokens, observations[index].output_tokens);
    open.iter()
        .copied()
        .find(|index| owner_amounts.contains(&amount(*index)))
        .or_else(|| open.first().copied())
}

/// Copied Claude answers are decided over the whole archive, never only over the rows a report
/// filter selected. One answer counts once: direct parent before strict prefix, then the chat that
/// started first. Database order and import order play no part. Copies never make a chat uncountable;
/// at most one observation in another chat is deducted for the shared answer.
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
                    index.entry(time).or_default().push(at);
                }
            }
            index
        })
        .collect();

    let mut prefix_cache = HashMap::new();
    for (_key, places) in by_answer {
        let mut first_in_session = BTreeMap::<usize, usize>::new();
        for (session_index, message_index) in places.iter().copied() {
            first_in_session.entry(session_index).or_insert(message_index);
        }
        if first_in_session.len() < 2 {
            continue;
        }
        let holders: Vec<usize> = first_in_session.keys().copied().collect();

        // A stored model can come from the copied parent answer in archives written before
        // adapter 1.9.2. A different model, or a model read by the repaired adapter, is own proof.
        let model_owner = choose_owner(&sessions, &holders, &mut prefix_cache);
        for copy in holders.iter().copied().filter(|copy| *copy != model_owner) {
            if sessions[copy].model.is_some()
                && sessions[copy].model == sessions[model_owner].model
                && !fresh_model_proof(&sessions[copy])
            {
                decisions
                    .entry(sessions[copy].session_id.clone())
                    .or_insert_with(CopyDecision::default)
                    .unknown_model = true;
            }
        }

        let count_holders: Vec<usize> = holders
            .iter()
            .copied()
            .filter(|session_index| {
                let message = &sessions[*session_index].messages[first_in_session[session_index]];
                !observations_at(&observation_index[*session_index], message.at).is_empty()
            })
            .collect();
        if count_holders.len() < 2 {
            continue;
        }
        let owner = choose_owner(&sessions, &count_holders, &mut prefix_cache);
        let owner_message = &sessions[owner].messages[first_in_session[&owner]];
        let owner_amounts: Vec<_> = observations_at(&observation_index[owner], owner_message.at)
            .into_iter()
            .map(|index| {
                let observation = &sessions[owner].observations[index];
                (observation.input_tokens, observation.output_tokens)
            })
            .collect();
        for copy in count_holders.iter().copied().filter(|copy| *copy != owner) {
            let copy_message = &sessions[copy].messages[first_in_session[&copy]];
            let candidates = observations_at(&observation_index[copy], copy_message.at);
            let used = decisions
                .get(&sessions[copy].session_id)
                .map(|decision| &decision.deductions);
            if let Some(index) = choose_deduction(&sessions[copy].observations, &candidates, &owner_amounts, used) {
                decisions
                    .entry(sessions[copy].session_id.clone())
                    .or_insert_with(CopyDecision::default)
                    .deductions
                    .insert(index);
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
        for index in &decision.deductions {
            let Some(observation) = session.observations.get(*index) else { continue };
            if let Some(input) = observation.input_tokens {
                session.input_tokens = session.input_tokens.map(|total| total.saturating_sub(input));
            }
            if let Some(output) = observation.output_tokens {
                session.output_tokens = session.output_tokens.map(|total| total.saturating_sub(output));
            }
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
