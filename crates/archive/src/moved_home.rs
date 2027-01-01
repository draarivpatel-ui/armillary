//! The one cross-store copy rule for documented moved agent homes.

use std::collections::BTreeSet;

use armillary_model::{ContentBlock, ImportBatch, Message, StoreIdentity};

use crate::{Archive, Result};

/// Drop sessions from `batch` when a paired default or moved home already holds every
/// message they contain. A reading with anything new stays untouched, so it is archived
/// under its own store-scoped id. A removed session id in either paired home blocks a
/// reading that is not already stored under its own id. `other_stores` is deliberately
/// small: the importer passes only stores of the same agent that form a default/moved pair.
/// Agents whose session ids are unique only inside one database. Goose numbers a chat by the
/// day and the next free number in that one database, so two folders used on the same day hold
/// different chats under one id. For these a removal mark counts only in the folder it was made
/// in, exactly as in 0.1.12: the cross-store removal check below does not apply to them. The
/// price is that a removed chat of such an agent comes back from a copied folder.
const IDS_UNIQUE_ONLY_PER_DATABASE: &[&str] = &["goose"];

pub fn suppress_moved_home_copies(
    archive: &Archive,
    batch: &mut ImportBatch,
    other_stores: &[StoreIdentity],
    removed_ids: &BTreeSet<String>,
) -> Result<usize> {
    if other_stores.is_empty() || batch.sessions.is_empty() {
        return Ok(0);
    }

    let mut dropped = BTreeSet::new();
    for reading in &batch.sessions {
        let Some(native_id) = reading.session.native_id.as_deref() else {
            continue;
        };
        for other_store in other_stores {
            if other_store.namespace != batch.source.store.namespace
                || other_store.profile_id != batch.source.store.profile_id
            {
                continue;
            }
            let other_id = armillary_model::stable_session_id(&other_store.id, native_id);
            if removed_ids.contains(&other_id)
                && !IDS_UNIQUE_ONLY_PER_DATABASE.contains(&reading.session.agent_id.as_str())
            {
                // Removal is only a reason to keep out a copy that never became a chat of
                // its own. Once this store has the session, ordinary archive updates decide
                // what happens to it, whichever paired copy was removed.
                if archive.get_session(&reading.session.id)?.is_none() {
                    dropped.insert(reading.session.id.clone());
                    break;
                }
            }
            let Some(stored) = archive.get_session(&other_id)? else {
                continue;
            };
            if stored.agent_id != reading.session.agent_id
                || stored.native_id.as_deref() != Some(native_id)
                || stored.provenance.store.profile_id != batch.source.store.profile_id
            {
                continue;
            }
            // A longer reading cannot be contained. Counting the stored messages uses the
            // SQLite index and avoids decoding what can be a very large chat.
            let stored_count = archive.session_message_count(&stored.id)? as usize;
            if reading.messages.len() > stored_count {
                continue;
            }
            let stored_messages = archive.session_messages(&stored.id)?;
            if reading_within_stored(&reading.messages, &stored_messages) {
                dropped.insert(reading.session.id.clone());
                break;
            }
        }
    }

    let count = dropped.len();
    if count != 0 {
        batch
            .sessions
            .retain(|session| !dropped.contains(&session.session.id));
        batch
            .live_updates
            .retain(|update| !dropped.contains(&update.session_id));
    }
    Ok(count)
}

/// Whether every message of `reading` already occurs in `stored`, in the same order. Message
/// ids deliberately play no part: the same is role plus every content block, exactly and in
/// order. Any difference, including a tool input, result, edit or attachment, keeps the reading.
fn reading_within_stored(reading: &[Message], stored: &[Message]) -> bool {
    if reading.is_empty() {
        return true;
    }
    if stored.is_empty() {
        return false;
    }
    contained_in_order(reading, stored, |a, b| {
        a.role == b.role && blocks_same(&a.blocks, &b.blocks)
    })
}

fn blocks_same(a: &[ContentBlock], b: &[ContentBlock]) -> bool {
    a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| block_same(x, y))
}

/// A tool call the agent gave no id of its own carries a made-up call id that names the store
/// it was read from, so it differs between exact copies. Compare such a call without it.
fn block_same(a: &ContentBlock, b: &ContentBlock) -> bool {
    match (a, b) {
        (
            ContentBlock::ToolCall {
                call_id: _,
                native_id: None,
                name: n1,
                input: i1,
                files: f1,
            },
            ContentBlock::ToolCall {
                call_id: _,
                native_id: None,
                name: n2,
                input: i2,
                files: f2,
            },
        ) => n1 == n2 && i1 == i2 && f1 == f2,
        _ => a == b,
    }
}

fn contained_in_order(
    reading: &[Message],
    stored: &[Message],
    same: impl Fn(&Message, &Message) -> bool,
) -> bool {
    let mut at = 0;
    for wanted in reading {
        let mut found = false;
        while at < stored.len() {
            if same(wanted, &stored[at]) {
                at += 1;
                found = true;
                break;
            }
            at += 1;
        }
        if !found {
            return false;
        }
    }
    true
}
