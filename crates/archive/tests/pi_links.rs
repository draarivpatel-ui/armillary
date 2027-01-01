mod common;

use common::{archive, batch};
use orrery_archive::{stable_message_id, stable_session_id, suppress_moved_home_copies, StoreIdentity};

#[test]
fn pi_fork_in_a_moved_folder_replays_after_parent_removal() {
    let db = archive();
    let mut parent = batch(1, 1, "p");
    parent.source.adapter_id = "pi".into();
    parent.sessions[0].session.provenance = parent.source.clone();
    let parent_id = parent.sessions[0].session.id.clone();
    assert!(db.import_batch(&parent).unwrap().applied);
    let partners = [parent.source.store.clone()];
    let mut fork = parent.clone();
    fork.source.store = StoreIdentity::new("test-history", "fixture://moved", "p");
    let id = stable_session_id(&fork.source.store.id, "fork");
    let child = &mut fork.sessions[0];
    child.session.provenance = fork.source.clone();
    child.session.id = id.clone();
    child.session.native_id = Some("fork".into());
    child.session.parent_id = Some(stable_session_id(&fork.source.store.id, "1"));
    child.session.native_parent_id = Some("1".into());
    child.messages[0].session_id = id.clone();
    child.messages[0].id = stable_message_id(&id, "event-1");
    let import = || {
        let mut reading = fork.clone();
        suppress_moved_home_copies(&db, &mut reading, &partners).unwrap();
        db.import_batch_paired(&reading, &partners).unwrap()
    };
    assert!(import().applied);
    assert_eq!(db.get_session(&id).unwrap().unwrap().parent_id.as_ref(), Some(&parent_id));
    assert!(db.remove_session(&parent_id).unwrap());
    assert_eq!(import().reason.as_deref(), Some("replay"));
    assert!(db.get_session(&id).unwrap().unwrap().parent_id.is_none());
}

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
