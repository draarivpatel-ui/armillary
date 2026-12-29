#![allow(dead_code, unused)]
mod importer;
use importer::{discover_targets, Importer};
use orrery_adapters::env::{MockEnvironment, SystemFileSystem, TargetOs};
use orrery_archive::{Archive, SessionFilter};
use std::{path::Path, sync::Arc, time::Instant};
/// lane HOME ARCHIVE AGENT [time]: two imports by the app's own importer, then everything the archive holds.
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let archive = Arc::new(Archive::open(Path::new(&a[2])).unwrap());
    let env = MockEnvironment::new(TargetOs::current(), &a[1]);
    let mut notices = vec![];
    let mut seconds = vec![];
    for _ in 0..2 {
        let targets = discover_targets(&env, &SystemFileSystem);
        let start = Instant::now();
        Importer::new(archive.clone()).run_with_env(&targets, Some(&a[3]), &env, &|_| {}).unwrap();
        seconds.push(start.elapsed().as_secs_f64());
        notices.push(archive.recent_diagnostics(50).unwrap().into_iter().map(|d| format!("{}: {}", d.code, d.message)).collect::<Vec<_>>());
    }
    if a.len() > 4 {
        let s = archive.stats().unwrap();
        println!("{} {} {:.2?} {:?}", s.sessions, s.messages, seconds, notices);
        return;
    }
    let filter = SessionFilter { limit: Some(500), ..Default::default() };
    let mut all: Vec<_> = archive.sessions_query(&filter).unwrap().items.into_iter().map(|s| {
        let messages: Vec<_> = archive.session_messages(&s.id).unwrap().into_iter()
            .map(|m| serde_json::json!({"role": m.role, "at": m.at, "native_id": m.native_id, "blocks": m.blocks})).collect();
        serde_json::json!({"id": s.native_id, "parent": s.native_parent_id, "title": s.title, "model": s.model, "started_at": s.started_at,
            "ended_at": s.ended_at, "turns": s.turns, "in": s.usage.input_tokens, "out": s.usage.output_tokens, "messages": messages})
    }).collect();
    all.sort_by_key(|s| s.to_string());
    println!("{}", serde_json::to_string_pretty(&serde_json::json!({"sessions": all, "notices": notices})).unwrap());
}
