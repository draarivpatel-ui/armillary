mod common;

use common::{archive, batch};
use orrery_archive::{stable_message_id, stable_session_id};

#[test]
fn pi_links_are_available_only_while_the_parent_is_archived() {
    let db = archive();
    let mut both = batch(1, 1, "p");
    both.source.adapter_id = "pi".into();
    both.sessions[0].session.provenance = both.source.clone();
    let mut child = both.sessions[0].clone();
    let parent = &both.sessions[0].session;
    let parent_id = parent.id.clone();
    child.session.parent_id = Some(parent_id.clone());
    child.session.native_parent_id = parent.native_id.clone();
    child.session.native_id = Some("child".into());
    let id = stable_session_id(&both.source.store.id, "child");
    child.session.id = id.clone();
    child.messages[0].session_id = id.clone();
    child.messages[0].id = stable_message_id(&id, "event-1");
    both.sessions.push(child);
    assert!(db.import_batch(&both).unwrap().applied);
    assert_eq!(db.get_session(&id).unwrap().unwrap().parent_id, Some(parent_id.clone()));
    assert!(db.remove_session(&parent_id).unwrap());
    assert!(db.get_session(&id).unwrap().unwrap().parent_id.is_none());
    assert!(db.sessions_query(&Default::default()).unwrap().items[0].parent_id.is_none());
    assert_eq!(db.import_batch(&both).unwrap().reason.as_deref(), Some("replay"));
    assert!(db.get_session(&id).unwrap().unwrap().parent_id.is_none());
}
