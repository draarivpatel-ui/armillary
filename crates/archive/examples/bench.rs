//! Benchmark for arm-speed: measures archive operations with a large synthetic archive.
//! Generates ~3000 sessions and ~500k messages across Claude Code, Codex, Gemini file formats,
//! then measures import, rescan, list, search and session-open times.
//!
//! Usage: cargo run --release --example bench -- <work-dir> [--runs N] [--seed S]

use orrery_adapters::engine::AdapterEngine;
use orrery_adapters::get_builtin_adapter;
use orrery_archive::*;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Instant;

// Simple deterministic RNG (xorshift64*)
struct Rng(u64);
impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.max(1))
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, n: u64) -> u64 {
        self.next() % n
    }
    fn bool(&mut self) -> bool {
        self.next() % 2 == 0
    }
}

const WORDS: &[&str] = &[
    "alpha", "beta", "gamma", "delta", "error", "build", "test", "config", "parser", "function",
    "variable", "return", "import", "export", "class", "method", "async", "await", "promise",
    "callback", "timeout", "retry", "cache", "buffer", "stream", "socket", "thread", "mutex",
    "lock", "queue", "stack", "heap", "array", "vector", "map", "set", "tree", "graph", "node",
    "edge", "path", "file", "directory", "read", "write", "delete", "update", "create", "search",
    "index", "query", "filter", "sort", "merge", "split", "join", "parse", "render", "compile",
    "link", "load", "save", "dump", "debug", "trace", "log", "warn", "info", "fatal", "panic",
];

const RARE_WORDS: &[&str] = &[
    "zyxwvut", "qjkxvb", "wmzqkp", "vxjkwq", "zqxjkv", "bwkjqx", "vzwxjq", "kqjvxw",
];

fn word(rng: &mut Rng) -> &'static str {
    WORDS[rng.range(WORDS.len() as u64) as usize]
}

fn rare_word(rng: &mut Rng) -> &'static str {
    RARE_WORDS[rng.range(RARE_WORDS.len() as u64) as usize]
}

fn sentence(rng: &mut Rng, len: usize) -> String {
    (0..len).map(|_| word(rng)).collect::<Vec<_>>().join(" ")
}

fn uuid(rng: &mut Rng) -> String {
    let hex: String = (0..32).map(|_| format!("{:x}", rng.range(16))).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

// --- File generators for each agent format ---
// All rng calls are extracted to local variables before use in json!/format! macros
// to avoid double mutable borrow errors.

fn gen_claude_code_file(rng: &mut Rng, path: &Path, session_id: &str, num_messages: usize, base_time: i64) {
    let mut lines = String::new();
    let cwd = format!("/home/user/project-{}", rng.range(20));
    for i in 0..num_messages {
        let ts = base_time + i as i64 * 5000;
        let iso = format!("2026-12-01T{:02}:{:02}:{:02}.000Z", (ts / 3600000) % 24, (ts / 60000) % 60, (ts / 1000) % 60);
        let msg_uuid = uuid(rng);
        if i % 2 == 0 {
            let n = 5 + rng.range(20) as usize;
            let text = sentence(rng, n);
            let line = json!({
                "type": "user",
                "uuid": msg_uuid,
                "sessionId": session_id,
                "timestamp": iso,
                "cwd": cwd,
                "message": {"role": "user", "content": [{"type": "text", "text": text}]}
            }).to_string();
            lines.push_str(&line);
        } else {
            let n = 5 + rng.range(30) as usize;
            let text = sentence(rng, n);
            let tool_idx = rng.range(6) as usize;
            let tool_name = ["Read", "Edit", "Write", "Bash", "Grep", "Glob"][tool_idx];
            let proj_idx = rng.range(20);
            let file_idx = rng.range(100);
            let file_path = format!("/home/user/project-{}/src/file{}.rs", proj_idx, file_idx);
            let tool_id = format!("toolu_{}", rng.range(100000));
            let tokens_in = 1000 + rng.range(5000);
            let tokens_out = 50 + rng.range(500);
            let line = json!({
                "type": "assistant",
                "uuid": msg_uuid,
                "sessionId": session_id,
                "timestamp": iso,
                "cwd": cwd,
                "message": {
                    "role": "assistant",
                    "model": "claude-3-7-sonnet-20250219",
                    "content": [
                        {"type": "text", "text": text},
                        {"type": "tool_use", "id": tool_id, "name": tool_name, "input": {"file_path": file_path}}
                    ],
                    "usage": {"input_tokens": tokens_in, "output_tokens": tokens_out}
                }
            }).to_string();
            lines.push_str(&line);
        }
        lines.push('\n');
    }
    if num_messages != 20_000 && rng.bool() {
        let rw = rare_word(rng);
        let s = sentence(rng, 5);
        let rare_text = format!("{} {}", rw, s);
        let rare_uuid = uuid(rng);
        let line = json!({
            "type": "user",
            "uuid": rare_uuid,
            "sessionId": session_id,
            "timestamp": "2026-12-01T23:59:59.000Z",
            "cwd": cwd,
            "message": {"role": "user", "content": [{"type": "text", "text": rare_text}]}
        }).to_string();
        lines.push_str(&line);
        lines.push('\n');
    }
    std::fs::write(path, lines).unwrap();
}

fn gen_codex_file(rng: &mut Rng, path: &Path, session_id: &str, num_messages: usize, base_time: i64) {
    let mut lines = String::new();
    let cwd = format!("/home/user/project-{}", rng.range(20));
    let header = json!({
        "type": "session_meta",
        "payload": {
            "id": session_id,
            "timestamp": "2026-12-01T12:00:00Z",
            "cwd": cwd,
            "model": "gpt-5.2-codex",
            "model_provider": "openai",
            "source": "cli",
            "cli_version": "0.162.1"
        }
    }).to_string();
    lines.push_str(&header);
    lines.push('\n');
    for i in 0..num_messages {
        let ts = base_time + i as i64 * 5000;
        let iso = format!("2026-12-01T{:02}:{:02}:{:02}Z", (ts / 3600000) % 24, (ts / 60000) % 60, (ts / 1000) % 60);
        if i % 2 == 0 {
            let n = 5 + rng.range(20) as usize;
            let text = sentence(rng, n);
            let item_id = format!("item_{}", i);
            let line = json!({
                "type": "event_msg",
                "payload": {
                    "type": "item_completed",
                    "timestamp": iso,
                    "item": {"id": item_id, "type": "user_message", "content": text}
                }
            }).to_string();
            lines.push_str(&line);
        } else {
            let cmd_idx = rng.range(3) as usize;
            let cmd_name = ["test", "build", "run"][cmd_idx];
            let test_idx = rng.range(50);
            let cmd = format!("cargo {} --test {}", cmd_name, test_idx);
            let stdout = sentence(rng, 10);
            let item_id = format!("item_{}", i);
            let line = json!({
                "type": "event_msg",
                "payload": {
                    "type": "item_completed",
                    "timestamp": iso,
                    "item": {"id": item_id, "type": "command_execution", "command": cmd, "exit_code": 0, "stdout": stdout, "stderr": ""}
                }
            }).to_string();
            lines.push_str(&line);
        }
        lines.push('\n');
    }
    if rng.bool() {
        let rw = rare_word(rng);
        let s = sentence(rng, 5);
        let rare_text = format!("{} {}", rw, s);
        let line = json!({
            "type": "event_msg",
            "payload": {
                "type": "item_completed",
                "timestamp": "2026-12-01T23:59:59Z",
                "item": {"id": "item_rare", "type": "user_message", "content": rare_text}
            }
        }).to_string();
        lines.push_str(&line);
        lines.push('\n');
    }
    std::fs::write(path, lines).unwrap();
}

fn gen_gemini_file(rng: &mut Rng, path: &Path, session_id: &str, num_messages: usize, base_time: i64) {
    let mut lines = String::new();
    let cwd = format!("/home/user/project-{}", rng.range(20));
    let project_hash = format!("{:x}", rng.range(0xffffffff));
    let header = json!({
        "sessionId": session_id,
        "projectHash": project_hash,
        "startTime": "2026-12-01T12:00:00.000Z",
        "lastUpdated": "2026-12-01T23:59:59.000Z",
        "kind": "main",
        "cwd": cwd,
        "model": "gemini-2.5-pro"
    }).to_string();
    lines.push_str(&header);
    lines.push('\n');
    for i in 0..num_messages {
        let ts = base_time + i as i64 * 5000;
        let iso = format!("2026-12-01T{:02}:{:02}:{:02}.000Z", (ts / 3600000) % 24, (ts / 60000) % 60, (ts / 1000) % 60);
        if i % 2 == 0 {
            let n = 5 + rng.range(20) as usize;
            let text = sentence(rng, n);
            let msg_id = format!("msg-{}", i);
            let line = json!({
                "id": msg_id,
                "sessionId": session_id,
                "timestamp": iso,
                "type": "user",
                "content": text
            }).to_string();
            lines.push_str(&line);
        } else {
            let n = 5 + rng.range(30) as usize;
            let text = sentence(rng, n);
            let msg_id = format!("msg-{}", i);
            let call_id = format!("call-{}", i);
            let proj_idx = rng.range(20);
            let file_idx = rng.range(100);
            let file_path = format!("/home/user/project-{}/file{}.rs", proj_idx, file_idx);
            let tokens_in = 1000 + rng.range(5000);
            let tokens_out = 50 + rng.range(500);
            let line = json!({
                "id": msg_id,
                "sessionId": session_id,
                "timestamp": iso,
                "type": "gemini",
                "model": "gemini-2.5-pro",
                "content": text,
                "toolCalls": [{
                    "id": call_id,
                    "name": "read_file",
                    "args": {"file_path": file_path},
                    "status": "success",
                    "timestamp": iso
                }],
                "tokens": {"input": tokens_in, "output": tokens_out}
            }).to_string();
            lines.push_str(&line);
        }
        lines.push('\n');
    }
    if rng.bool() {
        let rw = rare_word(rng);
        let s = sentence(rng, 5);
        let rare_text = format!("{} {}", rw, s);
        let line = json!({
            "id": "msg-rare",
            "sessionId": session_id,
            "timestamp": "2026-12-01T23:59:59.000Z",
            "type": "user",
            "content": rare_text
        }).to_string();
        lines.push_str(&line);
        lines.push('\n');
    }
    std::fs::write(path, lines).unwrap();
}

// --- Benchmark harness ---

fn peak_memory_mb() -> f64 {
    if let Ok(status) = std::fs::read_to_string("/proc/self/status") {
        for line in status.lines() {
            if line.starts_with("VmHWM:") {
                if let Some(kb) = line.split_whitespace().nth(1) {
                    if let Ok(kb) = kb.parse::<f64>() {
                        return kb / 1024.0;
                    }
                }
            }
        }
    }
    0.0
}

/// Generate files for one adapter in its fixture directory structure.
fn generate_adapter_files(
    rng: &mut Rng,
    base: &Path,
    adapter_id: &str,
    num_sessions: usize,
    messages_per_session: usize,
    base_time: i64,
) -> PathBuf {
    let root = base.join(adapter_id);
    std::fs::create_dir_all(&root).unwrap();

    match adapter_id {
        "claude-code" => {
            let proj_dir = root.join("projects");
            for i in 0..num_sessions {
                let proj_idx = rng.range(20);
                let proj = format!("proj-{}", proj_idx);
                let dir = proj_dir.join(&proj);
                std::fs::create_dir_all(&dir).unwrap();
                let session_id = format!("claude-{:05}-{}", i, uuid(rng));
                let num_msgs = if i == 0 { 20_000 } else { varied_message_count(rng, messages_per_session, i) };
                let path = dir.join(format!("{}.jsonl", session_id));
                gen_claude_code_file(rng, &path, &session_id, num_msgs, base_time + i as i64 * 100000);
            }
        }
        "codex-cli" => {
            let sess_dir = root.join("sessions/2026/12/01");
            std::fs::create_dir_all(&sess_dir).unwrap();
            for i in 0..num_sessions {
                let session_id = format!("codex-{:05}-{}", i, uuid(rng));
                let num_msgs = varied_message_count(rng, messages_per_session, i);
                let path = sess_dir.join(format!("rollout-2026-12-01T12-00-00-{}.jsonl", session_id));
                gen_codex_file(rng, &path, &session_id, num_msgs, base_time + i as i64 * 100000);
            }
        }
        "gemini-cli" => {
            let chat_dir = root.join("tmp/abc12345/chats");
            std::fs::create_dir_all(&chat_dir).unwrap();
            for i in 0..num_sessions {
                let session_id = format!("gemini-{:05}-{}", i, uuid(rng));
                let num_msgs = varied_message_count(rng, messages_per_session, i);
                let path = chat_dir.join(format!("session-2026-12-01T12-00-{}.jsonl", session_id));
                gen_gemini_file(rng, &path, &session_id, num_msgs, base_time + i as i64 * 100000);
            }
        }
        _ => panic!("unknown adapter: {}", adapter_id),
    }
    root
}

fn varied_message_count(rng: &mut Rng, base: usize, index: usize) -> usize {
    if index % 100 == 0 {
        base * 10
    } else if index % 10 == 0 {
        base * 3
    } else {
        (base / 2 + rng.range(base as u64) as usize).max(10)
    }
}

/// Read all batches for an adapter from its fixture root.
fn read_batches(adapter_id: &str, root: &Path) -> Vec<ImportBatch> {
    let def = get_builtin_adapter(adapter_id).unwrap();
    AdapterEngine::fixture_batches(&def, root).unwrap_or_else(|e| {
        eprintln!("Warning: failed to read {} batches: {}", adapter_id, e);
        vec![]
    })
}

fn import_batches(archive: &Archive, batches: &[ImportBatch]) -> usize {
    let mut count = 0;
    for b in batches {
        if b.read_status == ReadStatus::Complete {
            { let outcome = archive.import_batch(b).unwrap();
                if outcome.applied {
                    count += b.sessions.len();
                }
            }
        }
    }
    count
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let work_dir = args.get(1).map(|s| s.as_str()).unwrap_or("/tmp/arm-bench");
    let runs = args
        .iter()
        .position(|a| a == "--runs")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(3);
    let seed = args
        .iter()
        .position(|a| a == "--seed")
        .and_then(|i| args.get(i + 1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(42);

    let base = PathBuf::from(work_dir);
    assert!(!base.exists());
    std::fs::create_dir_all(&base).unwrap();

    let adapters = ["claude-code", "codex-cli", "gemini-cli"];
    let sessions_per_adapter = 1000;
    let messages_per_session = 167;

    eprintln!("Generating dataset: {} sessions per adapter, ~{} messages per session...", sessions_per_adapter, messages_per_session);
    let gen_start = Instant::now();
    let mut rng = Rng::new(seed);
    let base_time = 1_700_000_000_000i64;

    let mut adapter_roots: Vec<(&str, PathBuf)> = Vec::new();
    for adapter_id in adapters {
        let root = generate_adapter_files(&mut rng, &base, adapter_id, sessions_per_adapter, messages_per_session, base_time);
        adapter_roots.push((adapter_id, root));
    }
    eprintln!("Generated dataset in {:?}", gen_start.elapsed());

    let archive_path = base.join("archive.db");

    eprintln!("Pre-reading batches...");
    let mut all_batches: Vec<(&str, Vec<ImportBatch>)> = Vec::new();
    for (adapter_id, root) in &adapter_roots {
        let batches = read_batches(adapter_id, root);
        eprintln!("  {}: {} batches", adapter_id, batches.len());
        all_batches.push((adapter_id, batches));
    }

    let mut results: Vec<(String, Vec<f64>, Vec<f64>)> = Vec::new();

    for run in 0..runs {
        eprintln!("\n=== Run {} ===", run + 1);
        let _ = std::fs::remove_file(&archive_path);
        let _ = std::fs::remove_file(format!("{}-wal", archive_path.display()));
        let _ = std::fs::remove_file(format!("{}-shm", archive_path.display()));

        // 1. First import
        let mem_before = peak_memory_mb();
        let start = Instant::now();
        let archive = Archive::open(&archive_path).unwrap();
        for adapter_id in adapters {
            archive
                .register_agent(&Agent {
                    id: adapter_id.into(),
                    name: adapter_id.into(),
                    vendor: "Synthetic".into(),
                    family: "other".into(),
                    kind: "cli".into(),
                })
                .unwrap();
        }
        let mut total_imported = 0;
        for (_, batches) in &all_batches {
            total_imported += import_batches(&archive, batches);
        }
        let import_time = start.elapsed().as_secs_f64() * 1000.0;
        let import_mem = peak_memory_mb() - mem_before;
        eprintln!("  First import: {:.1} ms ({} sessions, {:.1} MB)", import_time, total_imported, import_mem);
        results.push(("first_import".into(), vec![import_time], vec![import_mem]));

        let stats = archive.stats().unwrap();
        eprintln!("  Archive: {} sessions, {} messages, {} search rows", stats.sessions, stats.messages, stats.search_rows);

        // 2. Rescan when nothing changed
        let mem_before = peak_memory_mb();
        let start = Instant::now();
        for (_, batches) in &all_batches {
            import_batches(&archive, batches);
        }
        let rescan_time = start.elapsed().as_secs_f64() * 1000.0;
        let rescan_mem = peak_memory_mb() - mem_before;
        eprintln!("  Rescan (no change): {:.1} ms ({:.1} MB)", rescan_time, rescan_mem);
        results.push(("rescan_no_change".into(), vec![rescan_time], vec![rescan_mem]));

        // 3. Rescan with re-read from disk
        let mem_before = peak_memory_mb();
        let start = Instant::now();
        for (adapter_id, root) in &adapter_roots {
            let batches = read_batches(adapter_id, root);
            import_batches(&archive, &batches);
        }
        let grow_time = start.elapsed().as_secs_f64() * 1000.0;
        let grow_mem = peak_memory_mb() - mem_before;
        eprintln!("  Rescan (re-read from disk): {:.1} ms ({:.1} MB)", grow_time, grow_mem);
        results.push(("rescan_reread".into(), vec![grow_time], vec![grow_mem]));

        // 4. List first page
        let mem_before = peak_memory_mb();
        let start = Instant::now();
        let page = archive
            .sessions_query(&SessionFilter {
                limit: Some(50),
                ..Default::default()
            })
            .unwrap();
        let list_time = start.elapsed().as_secs_f64() * 1000.0;
        let list_mem = peak_memory_mb() - mem_before;
        eprintln!("  List first page: {:.1} ms ({} items, total {}, {:.1} MB)", list_time, page.items.len(), page.total, list_mem);
        results.push(("list_first_page".into(), vec![list_time], vec![list_mem]));

        // 5. Search common word
        let mem_before = peak_memory_mb();
        let start = Instant::now();
        let hits = archive
            .search("error", &SearchFilter {
                limit: Some(50),
                ..Default::default()
            })
            .unwrap();
        let search_common_time = start.elapsed().as_secs_f64() * 1000.0;
        let search_common_mem = peak_memory_mb() - mem_before;
        eprintln!("  Search common ('error'): {:.1} ms ({} hits, {:.1} MB)", search_common_time, hits.len(), search_common_mem);
        results.push(("search_common".into(), vec![search_common_time], vec![search_common_mem]));

        // 6. Search rare word
        let mem_before = peak_memory_mb();
        let start = Instant::now();
        let hits = archive
            .search("zyxwvut", &SearchFilter {
                limit: Some(50),
                ..Default::default()
            })
            .unwrap();
        let search_rare_time = start.elapsed().as_secs_f64() * 1000.0;
        let search_rare_mem = peak_memory_mb() - mem_before;
        eprintln!("  Search rare ('zyxwvut'): {:.1} ms ({} hits, {:.1} MB)", search_rare_time, hits.len(), search_rare_mem);
        results.push(("search_rare".into(), vec![search_rare_time], vec![search_rare_mem]));

        assert_eq!(stats.sessions, 3000);
        let id = all_batches[0].1.iter().flat_map(|b| &b.sessions).find(|s| s.messages.len()==20_000).unwrap().session.id.clone();
        let start = Instant::now();
        let mut n = 0;
        for offset in (0..20000).step_by(200) {
            let page = archive.messages_page(&id, 200, offset).unwrap();
            n += page.items.len();
        }
        assert_eq!(n,20000);
        results.push(("pages_20k".into(), vec![start.elapsed().as_secs_f64()*1000.], vec![0.]));
        // 7. Open a long session
        let start = Instant::now();
        let messages = archive.session_messages(&id).unwrap();
        assert_eq!(messages.len(),20000);
        results.push(("all_20k".into(), vec![start.elapsed().as_secs_f64()*1000.], vec![0.]));
        drop(archive);
    }

    // Aggregate and print results as JSON
    eprintln!("\n=== Summary (median of {} runs) ===", runs);
    let mut aggregated: std::collections::HashMap<String, (Vec<f64>, Vec<f64>)> = std::collections::HashMap::new();
    for (name, times, mems) in results {
        let entry = aggregated.entry(name).or_default();
        entry.0.extend(times);
        entry.1.extend(mems);
    }

    let mut output = Vec::new();
    let mut names: Vec<_> = aggregated.keys().collect();
    names.sort();
    for name in &names {
        let (times, mems) = &aggregated[*name];
        let mut sorted_t = times.clone();
        sorted_t.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median_t = sorted_t[sorted_t.len() / 2];
        let mut sorted_m = mems.clone();
        sorted_m.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let median_m = sorted_m[sorted_m.len() / 2];
        output.push(json!({
            "name": name,
            "median_ms": median_t,
            "peak_mem_mb": median_m,
            "runs": times,
        }));
        eprintln!("  {}: {:.1} ms, {:.1} MB", name, median_t, median_m);
    }
    println!("{}", json!({ "results": output }));
}
