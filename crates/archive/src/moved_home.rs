//! The one cross-store copy rule for documented moved agent homes.

use std::collections::BTreeSet;

use armillary_model::{ContentBlock, ImportBatch, Message, StoreIdentity};

use crate::{Archive, Result};

/// Agents whose session ids are unique only inside one database. Goose numbers a chat by the
/// day and the next free number in that one database, so two folders used on the same day hold
/// different chats under one id. For these a removal mark counts only in the folder it was made
/// in, exactly as in 0.1.12: the cross-store removal check in the archive's write does not
/// apply to them. The price is that a removed chat of such an agent comes back from a copied
/// folder.
pub(crate) const IDS_UNIQUE_ONLY_PER_DATABASE: &[&str] = &["goose"];

/// Drop sessions from `batch` when a paired default or moved home already holds every
/// message they contain. A reading with anything new stays untouched, so it is archived
/// under its own store-scoped id. A chat and its taken-back part are one thing: when the
/// chat is dropped its taken-back part is dropped too, and when the chat stays the part
/// stays with it. A parent link that would point to a copy dropped here is turned to the
/// copy that was kept. The removal question is not asked here any more: it is answered
/// inside the archive's write transaction, where a removal made during the import is seen.
/// `other_stores` is deliberately small: the importer passes only stores of the same agent
/// that form a default/moved pair.
pub fn suppress_moved_home_copies(
    archive: &Archive,
    batch: &mut ImportBatch,
    other_stores: &[StoreIdentity],
) -> Result<usize> {
    if other_stores.is_empty() || batch.sessions.is_empty() {
        return Ok(0);
    }

    let mut dropped = BTreeSet::new();
    // The kept copy each dropped reading was measured against, for parent links below.
    let mut kept_for: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for reading in &batch.sessions {
        let Some(native_id) = reading.session.native_id.as_deref() else {
            continue;
        };
        // A taken-back part is not judged on its own: it shares its chat's verdict below.
        if native_id.ends_with("#taken-back") {
            continue;
        }
        // A chat already stored under its own id is a chat of its own: the copy rule would
        // leave out exactly the readings that update it, for example a rewind.
        if archive.get_session(&reading.session.id)?.is_some() {
            continue;
        }
        for other_store in other_stores {
            if other_store.namespace != batch.source.store.namespace
                || other_store.profile_id != batch.source.store.profile_id
            {
                continue;
            }
            let other_id = armillary_model::stable_session_id(&other_store.id, native_id);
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
            let old = &stored.provenance;
            let new = &batch.source;
            let reclassified = match stored.agent_id.as_str() {
                // Claude 1.4.0 recorded machine context as user text. Require the same bytes.
                "claude-code" => old.adapter_version == "1.4.0"
                    && new.adapter_version != old.adapter_version
                    && new.checkpoint.digest == old.checkpoint.digest,
                // Gemini now labels session context as system text. Its digest can
                // change even for the same transcript because it includes .project_root.
                "gemini-cli" => old.adapter_id == "gemini-cli"
                    && new.adapter_id == "gemini-cli"
                    && gemini_version(&old.adapter_version)
                        .zip(gemini_version(&new.adapter_version))
                        .is_some_and(|(before, after)| before < after),
                _ => false,
            };
            if reading_within_stored(&reading.messages, &stored_messages, reclassified) {
                kept_for.insert(reading.session.id.clone(), stored.id.clone());
                dropped.insert(reading.session.id.clone());
                break;
            }
        }
    }

    // A chat and its taken-back part are one thing: the part leaves when the chat leaves,
    // and stays when the chat stays.
    for reading in &batch.sessions {
        let Some(native_id) = reading.session.native_id.as_deref() else {
            continue;
        };
        let Some(main_native) = native_id.strip_suffix("#taken-back") else {
            continue;
        };
        let main_id = armillary_model::stable_session_id(&batch.source.store.id, main_native);
        if dropped.contains(&main_id) {
            dropped.insert(reading.session.id.clone());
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

    // A parent link that would point at a copy dropped here, or at a copy that was never
    // stored because the other folder already had it, points to the kept copy instead.
    let batch_ids: BTreeSet<String> = batch
        .sessions
        .iter()
        .map(|n| n.session.id.clone())
        .collect();
    for reading in &mut batch.sessions {
        let (Some(parent_id), Some(native_parent)) = (
            reading.session.parent_id.clone(),
            reading.session.native_parent_id.clone(),
        ) else {
            continue;
        };
        // A link once stored does not change: the unchanged reading of a finished file must
        // compare equal to what is stored, or it is refused at every import.
        if let Some(stored) = archive.session_as_stored(&reading.session.id)? {
            if stored.native_parent_id.as_deref() == Some(native_parent.as_str()) {
                reading.session.parent_id = stored.parent_id.clone();
                continue;
            }
        }
        if batch_ids.contains(&parent_id) {
            continue;
        }
        let mut resolved = kept_for.get(&parent_id).cloned();
        if resolved.is_none() && archive.get_session(&parent_id)?.is_some() {
            continue;
        }
        if resolved.is_none() && !IDS_UNIQUE_ONLY_PER_DATABASE.contains(&reading.session.agent_id.as_str()) {
            for other_store in other_stores {
                if other_store.namespace != batch.source.store.namespace
                    || other_store.profile_id != batch.source.store.profile_id
                {
                    continue;
                }
                let candidate = armillary_model::stable_session_id(&other_store.id, &native_parent);
                if let Some(stored) = archive.get_session(&candidate)? {
                    if stored.agent_id == reading.session.agent_id {
                        resolved = Some(candidate);
                        break;
                    }
                }
            }
        }
        if let Some(kept) = resolved {
            reading.session.parent_id = Some(kept);
        }
    }
    Ok(count)
}

fn gemini_version(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.strip_suffix("-unverified").unwrap_or(version).split('.');
    let numbers = [
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
        parts.next()?.parse().ok()?,
    ];
    parts.next().is_none().then_some(numbers)
}

/// Whether every message of `reading` already occurs in `stored`, in the same order. Message
/// ids deliberately play no part. Even a corrected role needs every content block to match.
fn reading_within_stored(reading: &[Message], stored: &[Message], reclassified: bool) -> bool {
    if reading.is_empty() {
        return true;
    }
    if stored.is_empty() {
        return false;
    }
    contained_in_order(reading, stored, |a, b| {
        (a.role == b.role || (reclassified && a.role == "system" && b.role == "user"))
            && blocks_same(&a.blocks, &b.blocks)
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
