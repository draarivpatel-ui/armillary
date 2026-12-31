//! The one cross-store copy rule for documented moved agent homes.

use std::collections::BTreeSet;

use armillary_model::{ContentBlock, ImportBatch, Message, StoreIdentity};

use crate::{Archive, Result};

/// Drop sessions from `batch` when a paired default or moved home already holds every
/// message they contain. A reading with anything new stays untouched, so it is archived
/// under its own store-scoped id. A removed session id in either paired home blocks the
/// same native id from the other home. `other_stores` is deliberately small: the importer
/// passes only stores of the same agent that form a default/moved pair.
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
            if removed_ids.contains(&other_id) {
                dropped.insert(reading.session.id.clone());
                break;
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

/// Whether every message of `reading` already occurs in `stored`, in the same order.
/// Native message ids are the strongest identity. Where either side does not always
/// have them, role and text are compared in order instead.
fn reading_within_stored(reading: &[Message], stored: &[Message]) -> bool {
    if reading.is_empty() {
        return true;
    }
    if stored.is_empty() {
        return false;
    }
    if reading.iter().all(|m| m.native_id.is_some()) && stored.iter().all(|m| m.native_id.is_some())
    {
        return contained_in_order(reading, stored, |a, b| {
            a.native_id.as_deref() == b.native_id.as_deref()
        });
    }
    contained_in_order(reading, stored, |a, b| {
        a.role == b.role && message_text(a) == message_text(b)
    })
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

fn message_text(message: &Message) -> String {
    message
        .blocks
        .iter()
        .filter_map(|block| match block {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}
