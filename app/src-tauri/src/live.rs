use serde::Deserialize;
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::Emitter;

pub const BUILTIN_CLAUDE_CODE: &str = include_str!("../../../crates/adapters/src/builtins/claude-code.toml");
pub const BUILTIN_CODEX_CLI: &str = include_str!("../../../crates/adapters/src/builtins/codex-cli.toml");

pub use orrery_adapters::{Confidence, Evidence, Live, LiveState, ProcessIdentity};

/// Evidence kind for a live chat whose archive copy was removed. It carries no archived content.
pub const REMOVED_FROM_ARCHIVE: &str = "removed_from_archive";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ResumeTarget {
    /// A resume command that does not name one transcript in its arguments.
    Any,
    /// A resume command naming a session id exactly as the transcript records it.
    Session(String),
    /// A resume command naming the transcript file path.
    TranscriptPath(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessInfo {
    pub pid: u32,
    pub binary: String,
    pub cwd: Option<PathBuf>,
    pub started_at: Option<i64>,
    pub resume: Option<ResumeTarget>,
    /// The command line has an exact `exec`, `e` or `review` argument before `--`.
    pub may_exec: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessMatchRule {
    pub binary: String,
    pub npm_packages: Vec<String>,
    pub install_paths: Vec<String>,
}

impl ProcessMatchRule {
    pub fn new(binary: impl Into<String>, npm_packages: Vec<String>) -> Self {
        Self {
            binary: binary.into(),
            npm_packages,
            install_paths: Vec::new(),
        }
    }
}

pub trait ProcessScanner: Send + Sync {
    fn scan(&self, known_agents: &[ProcessMatchRule]) -> Vec<ProcessInfo>;
}

pub struct FakeProcessScanner {
    processes: Vec<ProcessInfo>,
}

impl FakeProcessScanner {
    pub fn new(processes: Vec<ProcessInfo>) -> Self {
        Self { processes }
    }
}

impl ProcessScanner for FakeProcessScanner {
    fn scan(&self, _known_agents: &[ProcessMatchRule]) -> Vec<ProcessInfo> {
        self.processes.clone()
    }
}

/// Scanner used when `ARMILLARY_PROCESS_SCAN=off`: never reads the process table.
pub struct DisabledProcessScanner;

impl ProcessScanner for DisabledProcessScanner {
    fn scan(&self, _known_agents: &[ProcessMatchRule]) -> Vec<ProcessInfo> {
        Vec::new()
    }
}

/// Reads the `ARMILLARY_PROCESS_SCAN` switch: "off", "0" and "false" (any case) turn the
/// process scan off; anything else, or no value, leaves it on.
pub fn process_scan_enabled(value: Option<&str>) -> bool {
    match value {
        Some(v) => {
            let v = v.trim();
            !(v.eq_ignore_ascii_case("off") || v == "0" || v.eq_ignore_ascii_case("false"))
        }
        None => true,
    }
}

pub struct SysinfoProcessScanner {
    system: Mutex<sysinfo::System>,
}

impl Default for SysinfoProcessScanner {
    fn default() -> Self {
        Self {
            system: Mutex::new(sysinfo::System::new()),
        }
    }
}

impl SysinfoProcessScanner {
    pub fn new() -> Self {
        Self::default()
    }
}

fn live_process_refresh_kind() -> sysinfo::ProcessRefreshKind {
    // The convenience refresh keeps memory, CPU, disk, executable and tasks. The program, the
    // working folder and the command line are read every time: each can be wrong for a process
    // first seen between fork and exec, and a process can change its folder while it runs.
    sysinfo::ProcessRefreshKind::nothing()
        .with_memory()
        .with_cpu()
        .with_disk_usage()
        .with_exe(sysinfo::UpdateKind::Always)
        .with_tasks()
        .with_user(sysinfo::UpdateKind::OnlyIfNotSet)
        .with_cwd(sysinfo::UpdateKind::Always)
        .with_cmd(sysinfo::UpdateKind::Always)
}

#[cfg(unix)]
fn process_belongs_to_current_user(process: &sysinfo::Process) -> bool {
    let expected = unsafe { libc::geteuid() };
    process.user_id().is_some_and(|uid| **uid == expected)
}

#[cfg(not(unix))]
fn process_belongs_to_current_user(_process: &sysinfo::Process) -> bool {
    true
}

fn strip_exe_suffix(name: &str) -> &str {
    name.strip_suffix(".exe").unwrap_or(name)
}

fn is_python_interpreter_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    let name = strip_exe_suffix(&lower);
    if name == "python" || name == "pythonw" {
        return true;
    }
    name.strip_prefix("python")
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| c.is_ascii_digit())
}

fn is_javascript_interpreter_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    matches!(strip_exe_suffix(&lower), "node" | "nodejs" | "bun" | "deno")
}

fn is_interpreter_name(name: &str) -> bool {
    is_javascript_interpreter_name(name) || is_python_interpreter_name(name)
}

fn path_tail_lower(arg: &OsStr) -> String {
    let text = arg.to_string_lossy().replace('\\', "/");
    text.rsplit('/').next().unwrap_or(&text).to_lowercase()
}

fn path_tail_matches_agent(arg: &OsStr, known_lower: &str) -> bool {
    let tail = path_tail_lower(arg);
    tail == known_lower || tail == format!("{known_lower}.exe")
}

fn path_tail_matches_packaged_agent(arg: &OsStr, known_lower: &str) -> bool {
    let tail = path_tail_lower(arg);
    path_tail_matches_agent(arg, known_lower)
        || tail.starts_with(&format!("{known_lower}."))
        || tail.starts_with(&format!("{known_lower}-"))
        || tail.starts_with(&format!("{known_lower}_"))
}

fn path_tail_matches_native_install(arg: &OsStr, known_lower: &str) -> bool {
    if path_tail_matches_packaged_agent(arg, known_lower) {
        return true;
    }
    let tail = path_tail_lower(arg);
    let tail = strip_exe_suffix(&tail).strip_prefix('v').unwrap_or(strip_exe_suffix(&tail));
    let parts = tail.split('.').collect::<Vec<_>>();
    parts.len() >= 2 && parts.iter().all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_digit()))
}

fn normalized_path_parts(path: &OsStr) -> Vec<String> {
    let text = path.to_string_lossy().replace('\\', "/");
    let absolute = text.starts_with('/') || (text.len() > 2 && text.as_bytes()[1] == b':');
    let mut out: Vec<String> = Vec::new();
    for part in text.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if out.last().is_some_and(|last| last != "..") {
                    out.pop();
                } else if !absolute {
                    out.push(part.to_string());
                }
            }
            _ => out.push(part.to_string()),
        }
    }
    out
}

fn path_has_node_modules_part(path: &OsStr) -> bool {
    Path::new(path)
        .components()
        .any(|part| part.as_os_str() == OsStr::new("node_modules"))
}

fn normalized_parts_inside_npm_package(parts: &[String], package: &str) -> bool {
    let package_parts = package
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if package_parts.is_empty() {
        return false;
    }
    if parts.iter().any(|part| part == "..") || parts.len() <= package_parts.len() + 1 {
        return false;
    }
    let width = package_parts.len() + 1;
    (0..=parts.len() - width).any(|start| {
        parts[start] == "node_modules"
            && parts[start + 1..start + width]
                .iter()
                .map(String::as_str)
                .eq(package_parts.iter().copied())
            && start + width < parts.len()
    })
}

fn normalized_parts_inside_any_npm_package(parts: &[String], packages: &[String]) -> bool {
    packages.iter().any(|package| normalized_parts_inside_npm_package(parts, package))
}

fn path_inside_npm_package(path: &OsStr, package: &str) -> bool {
    normalized_parts_inside_npm_package(&normalized_path_parts(path), package)
}

fn path_inside_any_npm_package(path: &OsStr, packages: &[String]) -> bool {
    packages.iter().any(|package| path_inside_npm_package(path, package))
}

fn path_inside_install_path(path: &OsStr, install_path: &str) -> bool {
    let install_text = install_path.replace('\\', "/");
    let install_parts = install_text
        .split('/')
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>();
    if install_parts.is_empty() {
        return false;
    }
    let parts = normalized_path_parts(path);
    if parts.iter().any(|part| part == "..") || parts.len() <= install_parts.len() {
        return false;
    }
    (0..=parts.len() - install_parts.len()).any(|start| {
        parts[start..start + install_parts.len()]
            .iter()
            .map(String::as_str)
            .eq(install_parts.iter().copied())
            && start + install_parts.len() < parts.len()
    })
}

fn path_inside_any_install_path(path: &OsStr, install_paths: &[String]) -> bool {
    install_paths.iter().any(|install_path| path_inside_install_path(path, install_path))
}

fn npm_exec_title_matches(arg0: &OsStr, package: &str) -> bool {
    let text = arg0.to_string_lossy();
    let Some(rest) = text.strip_prefix("npm exec ").or_else(|| text.strip_prefix("npm x ")) else {
        return false;
    };
    rest == package || rest.strip_prefix(package).is_some_and(|tail| tail.starts_with(' '))
}

/// npm writes its command line over argv[0], so `npm install @openai/codex` ends like a path to the
/// agent. Only `npm exec` is evidence, and npm_exec_title_matches looks at it.
fn is_package_manager_title(arg0: &OsStr) -> bool {
    let text = arg0.to_string_lossy();
    text.split_once(' ').is_some_and(|(program, _)| matches!(program, "npm" | "pnpm" | "yarn" | "bun"))
}

fn joined_npm_script_path<'a>(
    script: &'a OsStr,
    process_cwd: Option<&Path>,
) -> Option<Cow<'a, Path>> {
    let typed = Path::new(script);
    if typed.is_absolute() {
        Some(Cow::Borrowed(typed))
    } else {
        process_cwd.map(|cwd| Cow::Owned(cwd.join(typed)))
    }
}

fn resolve_npm_script_link(path: Cow<'_, Path>) -> Cow<'_, Path> {
    let is_link = fs::symlink_metadata(path.as_ref())
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false);
    if !is_link {
        return path;
    }
    match fs::canonicalize(path.as_ref()) {
        Ok(real) => Cow::Owned(real),
        Err(_) => path,
    }
}

fn tail_matches_binary_name(tail: &str, binary: &str) -> bool {
    tail.eq_ignore_ascii_case(binary)
        || tail.strip_suffix(".exe").is_some_and(|stem| stem.eq_ignore_ascii_case(binary))
}

fn path_tail_matches_binary_name(path: &OsStr, binary: &str) -> bool {
    let text = path.to_string_lossy();
    let tail = text.rsplit(|c| c == '/' || c == '\\').next().unwrap_or("");
    tail_matches_binary_name(tail, binary)
}

fn npm_script_evidence_path<'a>(
    script: &'a OsStr,
    process_cwd: Option<&Path>,
    known_agents: &[ProcessMatchRule],
) -> Option<Cow<'a, Path>> {
    let path = joined_npm_script_path(script, process_cwd)?;
    let already_inside_package = path_has_node_modules_part(path.as_os_str())
        && known_agents.iter().any(|known| path_inside_any_npm_package(path.as_os_str(), &known.npm_packages));
    if already_inside_package {
        return Some(path);
    }
    let may_be_npm_bin = known_agents
        .iter()
        .any(|known| path_tail_matches_binary_name(path.as_os_str(), &known.binary));
    if may_be_npm_bin {
        Some(resolve_npm_script_link(path))
    } else {
        Some(path)
    }
}

fn option_is_eval_or_module(text: &str) -> bool {
    matches!(text, "-c" | "-m" | "-e" | "-p" | "--eval" | "--print")
        || text.starts_with("--eval=")
        || text.starts_with("--print=")
        || (text.starts_with("-e") && text.len() > 2)
        || (text.starts_with("-p") && text.len() > 2)
}

fn option_takes_separate_value(text: &str) -> bool {
    matches!(
        text,
        "-r"
            | "-C"
            | "-W"
            | "-X"
            | "--require"
            | "--import"
            | "--loader"
            | "--experimental-loader"
            | "--inspect-port"
            | "--inspect-publish-uid"
            | "--cpu-prof-name"
            | "--cpu-prof-dir"
            | "--heapsnapshot-name"
            | "--heapsnapshot-dir"
            | "--check-hash-based-pycs"
    )
}

/// Claude's own binary is also its bfs, ugrep and rg, and it starts itself under those names for
/// each search. Such a run is a search, not a second chat, and its options are no resume command.
fn is_search_tool_run(cmd: &[OsString]) -> bool {
    cmd.first().is_some_and(|arg0| matches!(path_tail_lower(arg0).as_str(), "bfs" | "ugrep" | "rg"))
}

/// Codex starts one shared server and its updater beside the first window, in that window's folder.
/// Both stay when the window ends, so neither shows that a chat is open. An app-server that another
/// program starts for itself is not meant.
fn is_codex_background_run(args: &[OsString]) -> bool {
    let positional = codex_positionals(args);
    let word = |at: usize| positional.get(at).map(|index| args[*index].to_string_lossy());
    word(0).as_deref() == Some("app-server")
        && (word(1).as_deref() == Some("daemon") || is_codex_server(args))
}

fn is_codex_server(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg == "--managed-daemon")
}

/// How a scan lists Codex's shared server. This is the name of no agent, so the server is never the
/// process of a chat by its folder. Its `cwd` is the Codex home whose chats it runs.
const CODEX_SERVER: &str = "codex app-server";

/// Codex runs its server from a copy in `<Codex home>/packages/app-server-daemon/`. Windows can name
/// the program in a short form, so the real folder is asked for.
fn codex_server_home(exe: Option<&Path>) -> Option<PathBuf> {
    let home = exe?.ancestors()
        .find(|dir| dir.ends_with("packages/app-server-daemon"))
        .and_then(|dir| dir.parent()?.parent())?;
    Some(home.canonicalize().unwrap_or_else(|_| home.to_path_buf()))
}

/// Process starts have whole seconds, and a coarse file clock can round a write down to the second before.
fn started_before(process: &ProcessInfo, mtime_ms: i64) -> bool {
    process.started_at.is_some_and(|start| start.div_euclid(1000) <= mtime_ms.div_euclid(1000) + 1)
}

/// A start in the future: the clock was set back since, so nothing says which came first.
fn starts_later(process: &ProcessInfo, now_ms: i64) -> bool {
    process.started_at.is_some_and(|start| start > now_ms)
}

/// The server that can have written this chat last. A turn goes on there when its window is closed.
/// A server that started after the last write had no part in it, and an archived chat is at rest.
fn codex_server_of<'a>(processes: &'a [ProcessInfo], file_path: &Path, mtime_ms: i64, now_ms: i64) -> Option<&'a ProcessInfo> {
    processes.iter().filter(|p| p.binary == CODEX_SERVER && (started_before(p, mtime_ms) || starts_later(p, now_ms))).find(|server| {
        let sessions = server.cwd.as_ref().and_then(|home| home.join("sessions").canonicalize().ok());
        sessions.is_some_and(|sessions| file_path.canonicalize().is_ok_and(|real| real.starts_with(sessions)))
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Turn {
    /// The chat names the start of its last turn and no end. A crash leaves the same behind.
    Open,
    /// The same, and a call in this turn has no output yet: it runs, or Codex asks for an approval.
    InCall,
    /// The last turn has an end, or the chat names no turn at all.
    Ended,
    /// Neither was found in the part that is read.
    NotKnown,
}

/// The last turn of a rollout, as far as its whole lines were read.
struct CodexTurn {
    turn: Turn,
    /// The calls of an open turn that have no output yet.
    calls: Vec<String>,
    /// The turn is one of `codex exec`. It runs in that process and never in the server.
    exec: bool,
    /// The end of the last turn is written down, not only missing: a chat that never names a turn
    /// reads as not known, never as ended, however the missing end is counted.
    end_written: bool,
    /// The end of the last whole line, and what stands right before it. Empty without a whole line.
    read_to: u64,
    mark: Vec<u8>,
}

/// What the backward look at the lines of a rollout found.
struct TailScan {
    turn: Turn,
    calls: Vec<String>,
    exec: bool,
    end_written: bool,
}

impl CodexTurn {
    /// Long output can lie between the start and now, so a larger part of the file is read when the
    /// end of it names neither. `before` is the place in a file that only grew since.
    fn read(path: &Path, before: Option<Self>) -> Option<Self> {
        let mut file = open_history_file(path)?;
        let len = file.metadata().ok()?.len();
        let before = before.filter(|before| {
            read_part(&mut file, before.read_to - before.mark.len() as u64, before.read_to)
                .is_some_and(|bytes| bytes == before.mark)
        });
        let start = before.unwrap_or(Self {
            turn: Turn::Ended,
            calls: Vec::new(),
            exec: false,
            end_written: false,
            read_to: 0,
            mark: Vec::new(),
        });
        for window in [64 << 10, 1 << 20, 16 << 20] {
            let from = len.saturating_sub(window).max(start.read_to);
            let mut lines = read_part(&mut file, from, len)?;
            lines.truncate(lines.iter().rposition(|byte| *byte == b'\n').map_or(0, |at| at + 1));
            let found = match last_turn(&lines, (from == start.read_to).then_some(&start)) {
                scan if scan.turn == Turn::NotKnown && from > start.read_to && window < 16 << 20 => continue,
                scan => scan,
            };
            let mark = if lines.is_empty() && from == start.read_to {
                start.mark
            } else {
                lines[lines.len().saturating_sub(64)..].to_vec()
            };
            return Some(Self {
                turn: found.turn,
                calls: found.calls,
                exec: found.exec,
                end_written: found.end_written,
                read_to: from + lines.len() as u64,
                mark,
            });
        }
        None
    }
}

/// `None` when not all of it could be read.
fn read_part(file: &mut fs::File, from: u64, to: u64) -> Option<Vec<u8>> {
    use std::io::Read;
    let size = to.checked_sub(from)?;
    let mut bytes = Vec::new();
    file.seek(SeekFrom::Start(from)).ok()?;
    file.take(size).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 == size).then_some(bytes)
}

/// The state of the last turn in these lines, its calls without an output, and whether it is one
/// of `codex exec`. `before` is what is known of the lines in front of them, if anything is.
fn last_turn(lines: &[u8], before: Option<&CodexTurn>) -> TailScan {
    let mut answered = HashSet::new();
    let mut open = Vec::new();
    // Input or context met before the first end on the way back stands after that end. Codex
    // 0.50 to 0.99 write no start of the turn it belongs to, so the end is no proof then.
    let mut work_after_end = false;
    for line in lines.rsplit(|byte| *byte == b'\n') {
        let Ok(RecordTypeProbe { record_type: Some(record), payload: Some(payload) }) = serde_json::from_slice(line) else {
            continue;
        };
        let PayloadTypeProbe { payload_type, call_id, turn_attribution, .. } = payload;
        let kind = payload_type.as_deref().unwrap_or_default();
        match record.as_str() {
            "event_msg" if kind == "task_started" || kind == "turn_started" => {
                let trigger = turn_attribution.as_ref().and_then(|turn| turn.get("turn_trigger"));
                return TailScan {
                    turn: Turn::Open,
                    calls: open,
                    exec: trigger.is_some_and(|trigger| trigger == "exec"),
                    end_written: false,
                };
            }
            "event_msg" if kind == "user_message" => work_after_end = true,
            "event_msg" if kind == "task_complete" || kind == "turn_complete" || kind == "turn_aborted" => {
                return TailScan { turn: Turn::Ended, calls: Vec::new(), exec: false, end_written: !work_after_end };
            }
            "turn_context" => work_after_end = true,
            "response_item" => match call_id {
                Some(id) if kind.ends_with("_output") => {
                    answered.insert(id);
                }
                Some(id) if kind.ends_with("_call") && !answered.contains(&id) => open.push(id),
                _ => {}
            },
            _ => {}
        }
    }
    match before {
        Some(before) if before.turn == Turn::Open => {
            open.extend(before.calls.iter().filter(|id| !answered.contains(*id)).cloned());
            TailScan {
                turn: Turn::Open,
                calls: open,
                exec: before.exec,
                end_written: false,
            }
        }
        Some(before) if before.turn == Turn::Ended => TailScan {
            turn: Turn::Ended,
            calls: Vec::new(),
            exec: false,
            end_written: before.end_written && !work_after_end,
        },
        Some(before) => TailScan {
            turn: before.turn,
            calls: Vec::new(),
            exec: before.exec,
            end_written: before.end_written,
        },
        None => TailScan {
            turn: Turn::NotKnown,
            calls: Vec::new(),
            exec: false,
            end_written: false,
        },
    }
}

/// What Claude Code says about one of its own processes, in `<its folder>/sessions/<pid>.json`.
/// The chat there is exact, where folder and time are only a guess, and a permission prompt is
/// named nowhere else: the transcript is silent while Claude waits for an answer.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ClaudeSays {
    pid: u32,
    session_id: String,
    started_at: i64,
    status: Option<String>,
    /// Which of the Claude Code folders the file is in. A copied folder has the same chat ids.
    #[serde(skip)]
    home: usize,
    #[serde(skip)]
    written_at: i64,
}

/// Claude Code's folder for a transcript or a history folder: what holds `projects`.
fn claude_home(path: &Path) -> Option<&Path> {
    path.ancestors().find(|dir| dir.ends_with("projects"))?.parent()
}

/// The parent chat id in `<parent id>/subagents/agent-*.jsonl`.
fn claude_subagent_parent(path: &Path) -> Option<&str> {
    let subagents = path.parent()?;
    if !subagents.ends_with("subagents") {
        return None;
    }
    subagents.parent()?.file_name()?.to_str()
}

/// The status files are read through the boundary of the whole folder, so a link at `sessions` to
/// another place is refused and a link at the folder itself is not.
struct ClaudeHome {
    real: PathBuf,
    boundary: orrery_adapters::boundary::ReadBoundary,
}

impl ClaudeHome {
    fn open(home: &Path) -> Option<Self> {
        let real = home.canonicalize().ok()?;
        let boundary = orrery_adapters::boundary::ReadBoundary::new(std::slice::from_ref(&real)).ok()?;
        Some(Self { real, boundary })
    }
}

/// Claude Code writes its file once it is ready, 1 to 6 seconds after the process began.
const CLAUDE_LAUNCH_MS: i64 = 120_000;

impl ClaudeSays {
    fn read(home: &ClaudeHome, process: &ProcessInfo) -> Option<Self> {
        use std::io::Read;
        let started = process.started_at?;
        let path = home.real.join("sessions").join(format!("{}.json", process.pid));
        let source = home.boundary.open(&path).ok()?;
        let mut says: Self = serde_json::from_reader(source.file.take(64 << 10)).ok()?;
        says.written_at = Stamp::of(&source.metadata).mtime_ms;
        // A killed process leaves its file behind, and its number can be given to a new one.
        let of_this_run = (started..=started + CLAUDE_LAUNCH_MS).contains(&says.started_at);
        (says.pid == process.pid && of_this_run).then_some(says)
    }

    /// Of two processes with one chat the one waiting for the person counts first, then one at work,
    /// then an idle one. A state this version does not know comes last.
    fn rank(&self) -> u8 {
        match self.status.as_deref() {
            Some("waiting") => 0,
            Some("busy") => 1,
            Some("idle") => 2,
            _ => 3,
        }
    }

    fn is_about(&self, home: Option<usize>, id: Option<&str>, path: &Path) -> bool {
        Some(self.home) == home
            && match id {
                Some(id) => id == self.session_id,
                // The first lines can come without an id, but the file always has its name.
                None => path.file_stem().is_some_and(|name| name == self.session_id.as_str()),
            }
    }
}

/// The script argument index of a supported interpreter. Later positional arguments belong to
/// the script and are never evidence. Eval and module forms have no script path.
fn interpreter_script_index(cmd: &[OsString], runtime: &str) -> Option<usize> {
    let mut index = 1;
    let runtime = strip_exe_suffix(runtime);
    if matches!(runtime, "bun" | "deno")
        && cmd.get(1).is_some_and(|arg| arg.to_string_lossy() == "run")
    {
        index = 2;
    }
    while index < cmd.len() {
        let text = cmd[index].to_string_lossy();
        if text == "--" {
            index += 1;
            return cmd.get(index).and_then(|arg| {
                let script = arg.to_string_lossy();
                (!script.starts_with('-')).then_some(index)
            });
        }
        if !text.starts_with('-') {
            return Some(index);
        }
        if text == "-" || option_is_eval_or_module(&text) {
            return None;
        }
        index += if option_takes_separate_value(&text) { 2 } else { 1 };
    }
    None
}

fn interpreter_script<'a>(cmd: &'a [OsString], runtime: &str) -> Option<&'a OsStr> {
    interpreter_script_index(cmd, runtime).map(|index| cmd[index].as_os_str())
}

fn resume_target(text: &str) -> ResumeTarget {
    let lower = text.to_lowercase();
    let path_like = text.starts_with('/')
        || text.starts_with("~/")
        || (text.len() > 2 && text.as_bytes()[1] == b':' && matches!(text.as_bytes()[2], b'/' | b'\\'))
        || text.contains(['/', '\\']);
    if path_like && lower.ends_with(".jsonl") {
        ResumeTarget::TranscriptPath(text.to_string())
    } else {
        ResumeTarget::Session(text.to_string())
    }
}

fn claude_resume_target(args: &[OsString]) -> Option<ResumeTarget> {
    let mut index = 0;
    while index < args.len() {
        let text = args[index].to_string_lossy();
        if text == "--" {
            return None;
        }
        if text == "--continue" || text == "-c" {
            return Some(ResumeTarget::Any);
        }
        if text == "--resume" || text == "-r" {
            return args
                .get(index + 1)
                .and_then(|arg| {
                    let value = arg.to_string_lossy();
                    (!value.starts_with('-')).then_some(value.into_owned())
                })
                .map(|value| resume_target(&value));
        }
        if let Some(value) = text.strip_prefix("--resume=") {
            return (!value.is_empty()).then(|| resume_target(value));
        }
        index += 1;
    }
    None
}

fn codex_option_takes_value(text: &str) -> bool {
    if text.contains('=') {
        return false;
    }
    matches!(
        text,
        "-c" | "--config"
            | "-m" | "--model"
            | "-p" | "--profile"
            | "-s" | "--sandbox"
            | "-a" | "--ask-for-approval"
            | "--approval-policy"
            | "-C" | "--cd" | "--cwd"
            | "-i" | "--image"
            | "--add-dir"
            | "--output-file"
    )
}

fn codex_positionals(args: &[OsString]) -> Vec<usize> {
    let mut positional = Vec::new();
    let mut index = 0;
    let mut after_double_dash = false;
    while index < args.len() {
        let text = args[index].to_string_lossy();
        if after_double_dash {
            positional.push(index);
        } else if text == "--" {
            after_double_dash = true;
        } else if text.starts_with('-') {
            if codex_option_takes_value(&text) {
                index += 1;
            }
        } else {
            positional.push(index);
        }
        index += 1;
    }
    positional
}

/// The folder a Codex command line names for its chat with `-C` or `--cd`. The process itself stays
/// in the folder it was started in.
fn codex_folder(args: &[OsString]) -> Option<PathBuf> {
    let mut folder = None;
    let mut index = 0;
    while index < args.len() {
        let text = args[index].to_string_lossy();
        if text == "--" {
            break;
        }
        if text == "-C" || text == "--cd" {
            folder = args.get(index + 1).map(PathBuf::from);
        } else if let Some(value) = text.strip_prefix("--cd=") {
            folder = Some(PathBuf::from(value));
        }
        index += if text.starts_with('-') && codex_option_takes_value(&text) { 2 } else { 1 };
    }
    folder
}

fn codex_may_exec(args: &[OsString]) -> bool {
    args.iter()
        .take_while(|arg| arg.to_string_lossy() != "--")
        .any(|arg| matches!(&*arg.to_string_lossy(), "exec" | "e" | "review"))
}

fn codex_resume_target(args: &[OsString]) -> Option<ResumeTarget> {
    let positional = codex_positionals(args);
    let resume_at = if positional.first().is_some_and(|index| args[*index].to_string_lossy() == "resume") {
        positional.first().copied()
    } else if positional.len() >= 2
        && matches!(&*args[positional[0]].to_string_lossy(), "exec" | "e")
        && args[positional[1]].to_string_lossy() == "resume"
    {
        Some(positional[1])
    } else {
        None
    }?;
    let mut index = resume_at + 1;
    let mut automatic_choice = false;
    while index < args.len() {
        let text = args[index].to_string_lossy();
        if text == "--" {
            break;
        }
        if matches!(&*text, "--all" | "--include-non-interactive") {
            index += 1;
            continue;
        }
        if text == "--last" {
            automatic_choice = true;
            index += 1;
            continue;
        }
        if text.starts_with('-') {
            index += if codex_option_takes_value(&text) { 2 } else { 1 };
            continue;
        }
        return Some(if automatic_choice { ResumeTarget::Any } else { resume_target(&text) });
    }
    automatic_choice.then_some(ResumeTarget::Any)
}

fn resume_intent_for_command(known_lower: &str, cmd: &[OsString], agent_args_start: usize) -> Option<ResumeTarget> {
    let args = cmd.get(agent_args_start..).unwrap_or(&[]);
    match strip_exe_suffix(known_lower) {
        "claude" => claude_resume_target(args),
        "codex" => codex_resume_target(args),
        _ => None,
    }
}

fn inside_app_bundle(path: Option<&Path>) -> bool {
    path.is_some_and(|path| {
        path.components().any(|part| {
            part.as_os_str()
                .to_string_lossy()
                .to_lowercase()
                .ends_with(".app")
        })
    })
}

fn same_agent_child_in_same_folder(
    info: &ProcessInfo,
    parent: Option<u32>,
    candidates_by_pid: &HashMap<u32, (String, Option<PathBuf>)>,
) -> bool {
    parent.is_some_and(|parent| {
        candidates_by_pid.get(&parent).is_some_and(|(parent_binary, parent_cwd)| {
            parent_binary == &info.binary
                && match (&info.cwd, parent_cwd) {
                    (Some(child), Some(parent)) => same_path_text(
                        &child.to_string_lossy(),
                        &parent.to_string_lossy(),
                    ),
                    _ => false,
                }
        })
    })
}

/// A dropped child can carry the only whole command line of an exec. Move that one boolean
/// up through same-agent ancestors, never the pid, folder or resume target. The visited pids
/// make the walk end even if the parent table has a circle.
fn pass_may_exec_to_same_binary_ancestors(
    candidates: &mut [(ProcessInfo, Option<u32>)],
    candidates_by_pid: &HashMap<u32, (String, Option<PathBuf>)>,
) {
    let index_by_pid: HashMap<u32, usize> = candidates
        .iter()
        .enumerate()
        .map(|(index, (info, _))| (info.pid, index))
        .collect();
    let starts: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter(|(_, (info, parent))| {
            info.may_exec && same_agent_child_in_same_folder(info, *parent, candidates_by_pid)
        })
        .map(|(index, _)| index)
        .collect();
    // The mark climbs only along links that the filter drops: each step is the same agent in the
    // same folder, so it ends at the row that stands for the dropped child and never reaches a
    // window in another folder.
    for start in starts {
        let mut seen = HashSet::from([candidates[start].0.pid]);
        let mut child = start;
        while same_agent_child_in_same_folder(&candidates[child].0, candidates[child].1, candidates_by_pid) {
            let Some(&index) = candidates[child].1.and_then(|pid| index_by_pid.get(&pid)) else { break };
            if !seen.insert(candidates[index].0.pid) {
                break;
            }
            candidates[index].0.may_exec = true;
            child = index;
        }
    }
}

impl ProcessScanner for SysinfoProcessScanner {
    fn scan(&self, known_agents: &[ProcessMatchRule]) -> Vec<ProcessInfo> {
        let mut sys = self.system.lock().unwrap_or_else(|e| e.into_inner());
        sys.refresh_processes_specifics(
            sysinfo::ProcessesToUpdate::All,
            true,
            live_process_refresh_kind(),
        );

        let mut candidates = Vec::new();
        let mut npm_titles = HashMap::new();
        for (pid, process) in sys.processes() {
            let proc_name = process.name().to_string_lossy().to_lowercase();
            let exe_name = process
                .exe()
                .and_then(|p| p.file_name())
                .map(|f| f.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            let interpreter = is_interpreter_name(&proc_name) || is_interpreter_name(&exe_name);
            if (inside_app_bundle(process.exe()) && !interpreter) || !process_belongs_to_current_user(process) {
                continue;
            }
            if is_search_tool_run(process.cmd()) {
                continue;
            }
            let javascript_interpreter = is_javascript_interpreter_name(&proc_name)
                || is_javascript_interpreter_name(&exe_name);
            let interpreter_runtime = if is_interpreter_name(&proc_name) {
                proc_name.as_str()
            } else {
                exe_name.as_str()
            };
            let script_evidence_path = if javascript_interpreter {
                interpreter_script(process.cmd(), interpreter_runtime)
                    .and_then(|script| npm_script_evidence_path(script, process.cwd(), known_agents))
            } else {
                None
            };
            let script_evidence_parts = script_evidence_path
                .as_ref()
                .filter(|path| path_has_node_modules_part(path.as_os_str()))
                .map(|path| normalized_path_parts(path.as_os_str()));

            for known in known_agents {
                let known_lower = known.binary.to_lowercase();
                let matches_name = proc_name == known_lower
                    || proc_name.starts_with(&format!("{}.", known_lower));
                let matches_exe = exe_name == known_lower
                    || exe_name.starts_with(&format!("{}.", known_lower));
                let matches_argv0 = process
                    .cmd()
                    .first()
                    .is_some_and(|arg0| path_tail_matches_agent(arg0, &known_lower) && !is_package_manager_title(arg0));
                // Only an interpreter may use its script path as evidence, and only the script
                // itself counts. For node, bun and deno that script must be inside the agent's
                // own npm package; a bare cli.js or codex.js in someone's project never counts.
                let matches_script = interpreter
                    && (if javascript_interpreter {
                        script_evidence_parts.as_ref().is_some_and(|parts| {
                            normalized_parts_inside_any_npm_package(parts, &known.npm_packages)
                        })
                    } else {
                        interpreter_script(process.cmd(), interpreter_runtime)
                            .is_some_and(|script| path_tail_matches_agent(script, &known_lower))
                    });
                let matches_npm_exec = javascript_interpreter
                    && process.cmd().first().is_some_and(|arg0| {
                        known.npm_packages.iter().any(|package| npm_exec_title_matches(arg0, package))
                    });
                let matches_packaged_executable = !interpreter
                    && !known.npm_packages.is_empty()
                    && (process.exe().is_some_and(|exe| {
                        path_tail_matches_packaged_agent(exe.as_os_str(), &known_lower)
                            && path_inside_any_npm_package(exe.as_os_str(), &known.npm_packages)
                    }) || process.cmd().first().is_some_and(|arg0| {
                        path_tail_matches_packaged_agent(arg0, &known_lower)
                            && path_inside_any_npm_package(arg0, &known.npm_packages)
                    }));
                let matches_install_executable = !interpreter
                    && !known.install_paths.is_empty()
                    && (process.exe().is_some_and(|exe| {
                        path_tail_matches_native_install(exe.as_os_str(), &known_lower)
                            && path_inside_any_install_path(exe.as_os_str(), &known.install_paths)
                    }) || process.cmd().first().is_some_and(|arg0| {
                        path_tail_matches_native_install(arg0, &known_lower)
                            && path_inside_any_install_path(arg0, &known.install_paths)
                    }));

                if matches_name || matches_exe || matches_argv0 || matches_script || matches_npm_exec || matches_packaged_executable || matches_install_executable {
                    let mut cwd = process.cwd().map(|p| p.to_path_buf());
                    let script_index = interpreter.then(|| interpreter_script_index(process.cmd(), interpreter_runtime)).flatten();
                    let agent_args_start = if interpreter {
                        script_index.map(|index| index + 1).unwrap_or(1)
                    } else {
                        1
                    };
                    let agent_args = process.cmd().get(agent_args_start..).unwrap_or(&[]);
                    let started_at = {
                        let st = process.start_time();
                        if st > 0 {
                            Some((st * 1000) as i64)
                        } else {
                            None
                        }
                    };
                    if known_lower == "codex" && is_codex_background_run(agent_args) {
                        if let Some(home) = codex_server_home(process.exe()).filter(|_| is_codex_server(agent_args)) {
                            let server = ProcessInfo {
                                pid: pid.as_u32(),
                                binary: CODEX_SERVER.to_string(),
                                cwd: Some(home),
                                started_at,
                                resume: None,
                                may_exec: false,
                            };
                            candidates.push((server, None));
                        }
                        break;
                    }
                    if let Some(folder) = (known_lower == "codex").then(|| codex_folder(agent_args)).flatten() {
                        cwd = cwd.map(|cwd| cwd.join(folder));
                    }
                    let resume = resume_intent_for_command(&known_lower, process.cmd(), agent_args_start);
                    let may_exec = known_lower == "codex" && codex_may_exec(agent_args);
                    if matches_npm_exec {
                        npm_titles.insert(pid.as_u32(), known.binary.clone());
                    }
                    candidates.push((
                        ProcessInfo {
                            pid: pid.as_u32(),
                            binary: known.binary.clone(),
                            cwd,
                            started_at,
                            resume,
                            may_exec,
                        },
                        process.parent().map(|p| p.as_u32()),
                    ));
                    break;
                }
            }
        }

        // npm writes its title over its own arguments. Once the agent it started is there, that
        // process alone counts: only it still has the whole resume command and its own start.
        let started_by_npm: HashSet<u32> = candidates
            .iter()
            .filter_map(|(info, parent)| parent.filter(|parent| npm_titles.get(parent) == Some(&info.binary)))
            .collect();
        candidates.retain(|(info, _)| !started_by_npm.contains(&info.pid));

        // A helper or wrapper child of the same agent in the same folder is evidence only
        // through its parent. In another folder it can be a real second chat and counts on its own.
        let candidates_by_pid: HashMap<u32, (String, Option<PathBuf>)> = candidates
            .iter()
            .map(|(info, _)| (info.pid, (info.binary.clone(), info.cwd.clone())))
            .collect();
        pass_may_exec_to_same_binary_ancestors(&mut candidates, &candidates_by_pid);
        candidates
            .into_iter()
            .filter(|(info, parent)| !same_agent_child_in_same_folder(info, *parent, &candidates_by_pid))
            .map(|(info, _)| info)
            .collect()
    }
}

#[derive(Debug, Clone)]
pub struct LiveDetectorConfig {
    pub history_roots: HashMap<String, PathBuf>,
    pub active_window_secs: u64,
    pub idle_threshold_secs: u64,
    pub min_emit_interval: Duration,
}

impl Default for LiveDetectorConfig {
    fn default() -> Self {
        Self {
            history_roots: HashMap::new(),
            active_window_secs: 900,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        }
    }
}

#[derive(Debug, Clone)]
pub struct KnownAgentConfig {
    pub agent_id: String,
    pub binaries: Vec<String>,
    pub process_npm_packages: Vec<String>,
    pub process_install_paths: Vec<String>,
    pub history_patterns: Vec<String>,
}

struct PreviousClaim {
    started_at: i64,
    session_id: String,
    newest_write: i64,
}

/// Which state of a file was seen: when two looks find the same stamp, the file did not change.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    mtime_ms: i64,
    len: u64,
    modified: Option<SystemTime>,
    /// Device, file number, and the time of the last change of any kind, which no program can set back.
    #[cfg(unix)]
    unix: (u64, u64, i64, i64),
}

impl Stamp {
    fn of(meta: &fs::Metadata) -> Self {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        let modified = meta.modified().ok();
        let since_1970 = modified.and_then(|time| time.duration_since(UNIX_EPOCH).ok());
        Self {
            mtime_ms: since_1970.unwrap_or_default().as_millis() as i64,
            len: meta.len(),
            modified,
            #[cfg(unix)]
            unix: (meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()),
        }
    }

    /// Whether this is the same file as before, only longer. Windows gives no file number here.
    fn grew_from(&self, before: &Self) -> bool {
        #[cfg(unix)]
        let same_file = (self.unix.0, self.unix.1) == (before.unix.0, before.unix.1);
        #[cfg(not(unix))]
        let same_file = false;
        same_file && self.len > before.len
    }
}

/// What a look learned of one history file. The next look uses it again when the stamp is the same,
/// so that old chats are listed every two seconds but not read.
struct Learned {
    stamp: Stamp,
    /// The file was written so lately that a clock with coarse steps could hide another write.
    fresh: bool,
    /// When a look first found this stamp, by the clock of the looks.
    first_seen_ms: i64,
    /// `None` when the file could not be read. Then the next look tries again.
    header: Option<SessionHeader>,
    waiting: Option<bool>,
    /// Whether the answer of a Claude Code subagent is there.
    answered: Option<bool>,
    /// The last turn of a Codex chat, and whether it was read for this stamp.
    turn: Option<CodexTurn>,
    turn_is_read: bool,
}

/// Files beyond this number are read at every look. One takes about 1.4 KB here, so all 28 MB.
const MAX_LEARNED: usize = 20_000;
/// Longer ids and folder names are no usual ones and are not kept.
const MAX_LEARNED_TEXT: usize = 1024;
const COARSE_CLOCK_MS: i64 = 3_000;

impl Learned {
    fn look(agent_id: &str, path: &Path, stamp: &Stamp, now_ms: i64, before: Option<Learned>) -> Self {
        let same = before.as_ref().filter(|known| known.stamp == *stamp);
        let first_seen_ms = same.map_or(now_ms, |known| known.first_seen_ms.min(now_ms));
        let fresh = now_unix_ms() - stamp.mtime_ms < COARSE_CLOCK_MS;
        match before {
            Some(known) if known.stamp == *stamp && !known.fresh && known.header.is_some() => Self { first_seen_ms, ..known },
            before => Self {
                stamp: stamp.clone(),
                fresh,
                first_seen_ms,
                header: parse_session_header(agent_id, path),
                waiting: None,
                answered: None,
                // While the file is fresh the last place is kept for an equal stamp too, so that a look
                // reads only what came since. Once it is old, the whole tail is read one more time.
                turn: before.filter(|known| stamp.grew_from(&known.stamp) || (fresh && known.stamp == *stamp))
                    .and_then(|known| known.turn)
                    .filter(|turn| !turn.mark.is_empty()),
                turn_is_read: false,
            },
        }
    }

    fn is_short(&self) -> bool {
        let header = self.header.iter()
            .flat_map(|header| [&header.session_id, &header.cwd, &header.codex_parent]).flatten();
        let calls = self.turn.iter().flat_map(|turn| &turn.calls);
        header.chain(calls).map(|text| text.len()).sum::<usize>() <= MAX_LEARNED_TEXT
    }

    fn is_waiting(&mut self, agent_id: &str, path: &Path) -> bool {
        if self.waiting.is_none() {
            self.waiting = is_waiting_record(agent_id, path);
        }
        self.waiting == Some(true)
    }

    fn subagent_has_answered(&mut self, path: &Path) -> bool {
        if self.answered.is_none() {
            self.answered = claude_has_answered(path);
        }
        self.answered == Some(true)
    }

    /// Whether the last turn can go on in Codex's server when no window has the chat.
    fn may_run_in_server(&mut self, path: &Path) -> bool {
        self.codex_turn(path) != Turn::Ended && !self.turn.as_ref().is_some_and(|read| read.exec)
    }

    /// Whether the last turn is one of `codex exec` and has no end.
    fn has_open_exec_turn(&mut self, path: &Path) -> bool {
        matches!(self.codex_turn(path), Turn::Open | Turn::InCall) && self.turn.as_ref().is_some_and(|read| read.exec)
    }

    fn read_codex_turn(&mut self, path: &Path) {
        if !self.turn_is_read {
            self.turn = CodexTurn::read(path, self.turn.take());
            self.turn_is_read = self.turn.is_some();
        }
    }

    fn codex_turn(&mut self, path: &Path) -> Turn {
        self.read_codex_turn(path);
        match &self.turn {
            Some(read) if read.turn == Turn::Open && !read.calls.is_empty() => Turn::InCall,
            Some(read) => read.turn,
            None => Turn::NotKnown,
        }
    }
}

struct SessionFile {
    index: usize,
    file_path: PathBuf,
    mtime_ms: i64,
    native_id: String,
    session_id: String,
    elapsed_secs: i64,
    project_root: Option<String>,
    /// The processes that say of themselves that they have this chat.
    own_processes: HashSet<u32>,
    /// A subagent transcript whose parent process is named exactly may share it with the parent chat.
    shares_parent_process: bool,
}

/// A finished helper wrote last, but the only window still belongs to the open chat
/// that started it. A sibling still at work keeps its usual place ahead of the parent.
fn codex_window_after_helper(
    helper: &SessionFile,
    window: &ProcessInfo,
    pending: &[(std::cmp::Reverse<usize>, SessionFile, Vec<&ProcessInfo>)],
    files: &mut [(PathBuf, Learned)],
    stop: &dyn Fn() -> bool,
) -> Option<usize> {
    let parent = files[helper.index].1.header.as_ref()?.codex_parent.as_deref()?;
    let fits = |chat: &SessionFile| chat.project_root == helper.project_root
        && (window.started_at.is_none() || started_before(window, chat.mtime_ms));
    let at = pending.iter().position(|(_, chat, _)| chat.native_id == parent && fits(chat))?;
    if stop() || files[helper.index].1.codex_turn(&helper.file_path) != Turn::Ended
        || !files[helper.index].1.turn.as_ref()?.end_written
    {
        return None;
    }
    let root = &pending[at].1;
    if stop() || !matches!(files[root.index].1.codex_turn(&root.file_path), Turn::Open | Turn::InCall) {
        return None;
    }
    for (i, (_, chat, _)) in pending[..at].iter().enumerate() {
        let sibling = files[chat.index].1.header.as_ref().and_then(|h| h.codex_parent.as_ref());
        if fits(chat) && sibling == Some(&root.native_id) {
            if stop() {
                return None;
            }
            if matches!(files[chat.index].1.codex_turn(&chat.file_path), Turn::Open | Turn::InCall) {
                return Some(i);
            }
        }
    }
    Some(at)
}

type CanonicalResolver = fn(&str) -> Option<String>;

#[derive(Debug, Clone)]
enum CachedCanonicalPath {
    Ready {
        resolved: Option<String>,
        checked_at_ms: i64,
    },
    Pending,
}

struct CanonicalPathCache {
    entries: HashMap<String, CachedCanonicalPath>,
    attempts: usize,
    request_tx: mpsc::Sender<(String, String)>,
    answer_rx: mpsc::Receiver<(String, Option<String>)>,
    // Dropping this handle detaches the worker. Dropping the cache closes both channels, so
    // the worker leaves after its current filesystem call without the drop ever joining it.
    _worker: std::thread::JoinHandle<()>,
}

impl CanonicalPathCache {
    fn with_resolver(resolver: CanonicalResolver) -> Self {
        let (request_tx, request_rx) = mpsc::channel::<(String, String)>();
        let (answer_tx, answer_rx) = mpsc::channel::<(String, Option<String>)>();
        let worker = std::thread::spawn(move || {
            while let Ok((key, path)) = request_rx.recv() {
                let resolved = resolver(&path);
                if answer_tx.send((key, resolved)).is_err() {
                    break;
                }
            }
        });
        Self {
            entries: HashMap::new(),
            attempts: 0,
            request_tx,
            answer_rx,
            _worker: worker,
        }
    }

    fn drain_answers(&mut self, now_ms: i64) {
        while let Ok((key, resolved)) = self.answer_rx.try_recv() {
            self.entries.insert(
                key,
                CachedCanonicalPath::Ready {
                    resolved,
                    checked_at_ms: now_ms,
                },
            );
        }
    }

    fn wait_for_answer(&mut self, key: &str, now_ms: i64) -> Option<String> {
        let timeout = Duration::from_millis(250);
        let started = Instant::now();
        loop {
            let elapsed = started.elapsed();
            if elapsed >= timeout {
                return None;
            }
            let Ok((answer_key, resolved)) = self.answer_rx.recv_timeout(timeout - elapsed) else {
                return None;
            };
            let answered_key = answer_key.as_str() == key;
            self.entries.insert(
                answer_key,
                CachedCanonicalPath::Ready {
                    resolved: resolved.clone(),
                    checked_at_ms: now_ms,
                },
            );
            if answered_key {
                return resolved;
            }
        }
    }

    fn resolve(&mut self, path: &str, now_ms: i64) -> Option<String> {
        let key = normalize_path_str(path);
        self.drain_answers(now_ms);
        if let Some(entry) = self.entries.get(&key) {
            match entry {
                CachedCanonicalPath::Ready {
                    resolved,
                    checked_at_ms,
                } if resolved.is_some() || now_ms.saturating_sub(*checked_at_ms) < 60_000 => {
                    return resolved.clone();
                }
                CachedCanonicalPath::Pending => return None,
                _ => {}
            }
        }

        let resolver_busy = self
            .entries
            .values()
            .any(|entry| matches!(entry, CachedCanonicalPath::Pending));
        self.attempts += 1;
        self.entries.insert(key.clone(), CachedCanonicalPath::Pending);
        if self.request_tx.send((key.clone(), path.to_string())).is_err() {
            self.entries.insert(
                key,
                CachedCanonicalPath::Ready {
                    resolved: None,
                    checked_at_ms: now_ms,
                },
            );
            return None;
        }
        if resolver_busy {
            return None;
        }
        self.wait_for_answer(&key, now_ms)
    }
}

impl Default for CanonicalPathCache {
    fn default() -> Self {
        Self::with_resolver(canonical_path_text)
    }
}

/// Only a completely empty window can skip a walk. Directory stamps catch new entries, not
/// appends: a process always cancels the shortcut, and even without one we walk every fifth tick.
struct QuietHistory {
    checked_at: i64,
    ticks_left: u8,
    window: u64,
    roots: Vec<PathBuf>,
    folders: Vec<(PathBuf, Option<Stamp>)>,
}

impl QuietHistory {
    fn folder(path: &Path) -> Option<Option<Stamp>> {
        match fs::symlink_metadata(path) {
            Ok(meta) if meta.is_dir() => Some(Some(Stamp::of(&meta))),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Some(None),
            _ => None, // A link, an unreadable folder or a changed file type needs the usual walk.
        }
    }

    fn remember(detector: &LiveDetector, now_ms: i64, stop: &dyn Fn() -> bool) -> Option<Self> {
        let roots = detector.history_bases();
        let mut dirs: BTreeSet<_> = roots.iter().cloned().collect();
        for (_, file) in detector.learned.keys() {
            let mut dir = file.parent()?;
            while !dirs.contains(dir) {
                if dirs.len() >= 1024 || !roots.iter().any(|root| dir.starts_with(root)) {
                    return None;
                }
                dirs.insert(dir.to_path_buf());
                dir = dir.parent()?;
            }
        }
        let mut folders = Vec::new();
        for dir in dirs {
            if stop() {
                return None;
            }
            let stamp = Self::folder(&dir)?;
            #[cfg(target_os = "macos")]
            if stamp.is_some() && !local_folder(&dir) {
                return None;
            }
            folders.push((dir, stamp));
        }
        Some(Self { checked_at: now_ms, ticks_left: 4, window: detector.config.active_window_secs, roots, folders })
    }

    fn unchanged(&self, detector: &LiveDetector, now_ms: i64, stop: &dyn Fn() -> bool) -> bool {
        self.ticks_left > 0
            && (1..10_000).contains(&now_ms.saturating_sub(self.checked_at))
            && self.window == detector.config.active_window_secs
            && self.roots == detector.history_bases()
            && self.folders.iter().all(|(path, stamp)| !stop() && Self::folder(path).as_ref() == Some(stamp))
    }
}

#[cfg(target_os = "macos")]
fn local_folder(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(path.as_os_str().as_bytes()) else { return false };
    let mut info = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: name is NUL terminated and statfs initializes info on success only.
    unsafe { libc::statfs(name.as_ptr(), info.as_mut_ptr()) == 0 && info.assume_init().f_flags & libc::MNT_LOCAL as u32 != 0 }
}

pub struct LiveDetector {
    previous_claims: HashMap<u32, PreviousClaim>,
    pub config: LiveDetectorConfig,
    pub scanner: Box<dyn ProcessScanner>,
    pub state_tracker: HashMap<String, (LiveState, i64)>,
    pub known_agents: Vec<KnownAgentConfig>,
    pub rate_limiter: RateLimiter,
    /// False when process scanning is switched off: nobody looked at processes.
    pub process_scan: bool,
    /// Whether the person was told that Claude Code's own status files are read. Until then the
    /// live view goes by folder and time alone.
    pub reads_claude_status: bool,
    path_cache: RefCell<CanonicalPathCache>,
    /// By agent and file, and only for files the last look found.
    learned: HashMap<(usize, PathBuf), Learned>,
    quiet_history: Option<QuietHistory>,
}

impl LiveDetector {
    pub fn new(config: LiveDetectorConfig, scanner: Box<dyn ProcessScanner>) -> Self {
        let min_interval = config.min_emit_interval;
        let mut detector = Self {
            config,
            scanner,
            state_tracker: HashMap::new(),
            previous_claims: HashMap::new(),
            known_agents: Vec::new(),
            rate_limiter: RateLimiter::new(min_interval),
            process_scan: true,
            reads_claude_status: false,
            path_cache: RefCell::new(CanonicalPathCache::default()),
            learned: HashMap::new(),
            quiet_history: None,
        };
        detector.load_builtins();
        detector
    }

    fn load_builtins(&mut self) {
        let os_str = orrery_adapters::env::TargetOs::current().as_str();
        for toml_str in [BUILTIN_CLAUDE_CODE, BUILTIN_CODEX_CLI] {
            if let Ok(spec) = orrery_adapters::AdapterDef::from_toml(toml_str) {
                let mut patterns = Vec::new();
                for src in &spec.history_sources {
                    if let Some(paths) = src.paths.get(os_str) {
                        patterns.extend(paths.clone());
                    }
                }
                self.known_agents.push(KnownAgentConfig {
                    agent_id: spec.id,
                    binaries: spec.detection.binaries,
                    process_npm_packages: spec.detection.process_npm_packages,
                    process_install_paths: spec.detection.process_install_paths,
                    history_patterns: patterns,
                });
            }
        }
    }

    pub fn scan(&mut self, now_ms: i64) -> Vec<Live> {
        self.scan_until(now_ms, &|| false).unwrap_or_default()
    }

    pub fn scan_until(&mut self, now_ms: i64, stop: &dyn Fn() -> bool) -> Option<Vec<Live>> {
        if stop() {
            return None;
        }
        let process_rules: Vec<ProcessMatchRule> = self
            .known_agents
            .iter()
            .flat_map(|agent| {
                agent.binaries.iter().map(|binary| {
                    let mut rule = ProcessMatchRule::new(binary.clone(), agent.process_npm_packages.clone());
                    rule.install_paths = agent.process_install_paths.clone();
                    rule
                })
            })
            .collect();

        // With the scan switched off nobody reads the process table at all.
        let mut running_processes = if self.process_scan {
            self.scanner.scan(&process_rules)
        } else {
            Vec::new()
        };
        // A folder from a command line can be a link or go through `..`; the system's own names do not.
        for cwd in running_processes.iter_mut().filter(|p| p.binary == "codex").filter_map(|p| p.cwd.as_mut()) {
            if let Some(real) = self.path_cache.borrow_mut().resolve(&cwd.to_string_lossy(), now_ms) {
                *cwd = PathBuf::from(real);
            }
        }
        if stop() {
            return None;
        }

        let nobody = self.process_scan && running_processes.is_empty();
        if let Some(mut quiet) = self.quiet_history.take() {
            if nobody && quiet.unchanged(self, now_ms, stop) {
                if !remember_live_scan(&[], stop) {
                    self.learned.clear();
                    return None;
                }
                quiet.ticks_left -= 1;
                self.quiet_history = Some(quiet);
                return Some(Vec::new());
            }
        }
        // Taken out, so a look that is stopped forgets what it knew: then nothing may be read any more.
        let mut learned = std::mem::take(&mut self.learned);
        let mut next_learned = HashMap::new();
        let mut file_count = 0;
        let mut results = Vec::new();
        let mut next_tracker = HashMap::new();
        let mut next_claims = HashMap::new();
        let mut seen_sessions = HashMap::new();
        let mut stores = crate::importer::StoreFinder::default();
        // A process is evidence for at most one session across all agents.
        let mut claimed_pids: HashSet<u32> = HashSet::new();

        for (agent_index, agent) in self.known_agents.iter().enumerate() {
            if stop() {
                return None;
            }
            let mut files = self.collect_agent_session_files(agent);
            file_count += files.len();
            // Newest first, ties broken by path, so the assignment below is deterministic.
            files.sort_by(|a, b| b.1.mtime_ms.cmp(&a.1.mtime_ms).then_with(|| a.0.cmp(&b.0)));

            let mut says: HashMap<u32, ClaudeSays> = HashMap::new();
            // Each folder under the name it was found by, with its place in `homes`.
            let mut home_of: HashMap<PathBuf, Option<usize>> = HashMap::new();
            if agent.agent_id == "claude-code" && self.reads_claude_status {
                let mut homes: Vec<ClaudeHome> = Vec::new();
                let roots = self.history_folders(agent);
                let found = roots.iter().chain(files.iter().map(|(path, _)| path));
                let names: BTreeSet<&Path> = found.filter_map(|path| claude_home(path)).collect();
                for name in names {
                    let place = ClaudeHome::open(name).map(|home| {
                        homes.iter().position(|known| known.real == home.real).unwrap_or_else(|| {
                            homes.push(home);
                            homes.len() - 1
                        })
                    });
                    home_of.insert(name.to_path_buf(), place);
                }
                for process in running_processes.iter().filter(|p| agent.binaries.contains(&p.binary)) {
                    let mut own = Vec::new();
                    for (place, home) in homes.iter().enumerate() {
                        if stop() {
                            return None;
                        }
                        own.extend(ClaudeSays::read(home, process).map(|says| ClaudeSays { home: place, ..says }));
                    }
                    // One process writes in one folder. Two files are a copy, and which is not known.
                    if let (Some(only), None) = (own.pop(), own.pop()) {
                        says.insert(process.pid, only);
                    }
                }
            }

            let mut files_seen: Vec<(PathBuf, Learned)> = Vec::with_capacity(files.len());
            let mut sessions = Vec::new();
            let mut claims = Vec::new();
            let mut newest_write = HashMap::new();
            let mut exact_owner_pids = HashSet::new();
            for (file_path, stamp) in files {
                if stop() {
                    return None;
                }
                if orrery_adapters::credentials::is_credential_file(&file_path) {
                    continue;
                }

                let mtime_ms = stamp.mtime_ms;
                let index = files_seen.len();
                let before = learned.remove(&(agent_index, file_path.clone()));
                let seen = Learned::look(&agent.agent_id, &file_path, &stamp, now_ms, before);
                let header = seen.header.as_ref();
                let native_id = header
                    .and_then(|header| header.session_id.clone())
                    .unwrap_or_else(|| file_path.to_string_lossy().to_string());
                let session_id = contract_session_id(
                    agent,
                    &file_path,
                    &native_id,
                    Some(&self.config.history_roots),
                    &mut stores,
                );
                let project_root = header.and_then(|header| header.cwd.clone());
                files_seen.push((file_path.clone(), seen));

                if seen_sessions.contains_key(&session_id) {
                    continue;
                }
                seen_sessions.insert(session_id.clone(), ());

                // An archived Codex chat is at rest: no process has it, and it is no sign of one at work.
                let archived = agent.agent_id == "codex-cli"
                    && file_path.parent().is_some_and(|dir| dir.ends_with("archived_sessions"));
                let mut candidates = if archived {
                    Vec::new()
                } else {
                    matching_processes_cached(
                        agent,
                        project_root.as_deref(),
                        &running_processes,
                        now_ms,
                        &self.path_cache,
                    )
                };
                let subagent_parent = (agent.agent_id == "claude-code")
                    .then(|| claude_subagent_parent(&file_path))
                    .flatten();
                let own_processes: HashSet<u32> = if says.is_empty() {
                    HashSet::new()
                } else {
                    let home = claude_home(&file_path).and_then(|name| home_of.get(name).copied().flatten());
                    let id = files_seen[index].1.header.as_ref().and_then(|header| header.session_id.as_deref());
                    let status_id = subagent_parent.or(id);
                    says.iter().filter(|(_, own)| own.is_about(home, status_id, &file_path)).map(|(pid, _)| *pid).collect()
                };
                let shares_parent_process = subagent_parent.is_some() && !own_processes.is_empty();
                if let Some(own) = running_processes.iter()
                    .filter(|p| own_processes.contains(&p.pid))
                    .min_by_key(|p| (says[&p.pid].rank(), p.pid))
                {
                    candidates = vec![own];
                }
                let elapsed_secs = (now_ms - mtime_ms).max(0) / 1000;
                let session = SessionFile {
                    index,
                    file_path,
                    mtime_ms,
                    native_id,
                    session_id,
                    elapsed_secs,
                    project_root: project_root.clone(),
                    own_processes,
                    shares_parent_process,
                };
                // The first lines of a chat can come without its folder. While a process is open whose chat
                // is not known, this can be that chat, so nobody can say that it is done.
                let has_no_folder_yet = project_root.is_none() && !archived
                    && running_processes.iter().any(|p| agent.binaries.contains(&p.binary) && !says.contains_key(&p.pid));
                if candidates.is_empty() {
                    if !has_no_folder_yet && elapsed_secs <= self.config.active_window_secs as i64 {
                        sessions.push((session, None));
                    }
                } else {
                    let depth = normalize_path_str(project_root.as_deref().unwrap_or_default())
                        .split(['/', '\\']).count();
                    // Files arrive newest first. A change in the most recent matching
                    // write is fresh evidence for assigning this process.
                    for p in &candidates {
                        newest_write.entry(p.pid).or_insert(mtime_ms);
                        if process_exactly_in_root(p, project_root.as_deref(), now_ms, &self.path_cache) {
                            exact_owner_pids.insert(p.pid);
                        }
                    }
                    claims.push((std::cmp::Reverse(depth), session, candidates));
                }
            }

            // Most specific project first, newest transcript first within a project.
            // Keep the original file order for the resulting live list.
            claims.sort_by_key(|(depth, _, _)| *depth);
            // First match writes that could belong to each process. A process younger than
            // that write is accepted in the second pass only when its command line really
            // resumes the chat.
            let mut safety_blocked = Vec::new();
            // Chats whose folder has a process, but one that is taken for a newer chat.
            let mut behind_another = Vec::new();
            for allow_resume in [false, true] {
                let mut deferred = Vec::new();
                let mut pending = claims.into_iter();
                while let Some((depth, mut session, candidates)) = pending.next() {
                    if stop() {
                        return None;
                    }
                    let mut eligible = 0;
                    let process = candidates.iter().copied()
                        .filter(|p| !claimed_pids.contains(&p.pid) || session.shares_parent_process)
                        .filter(|p| !says.contains_key(&p.pid) || session.own_processes.contains(&p.pid))
                        .filter(|p| {
                            says.contains_key(&p.pid) || !exact_owner_pids.contains(&p.pid)
                                || process_exactly_in_root(
                                    p,
                                    session.project_root.as_deref(),
                                    now_ms,
                                    &self.path_cache,
                                )
                        })
                        // Process starts have whole seconds. A two-second filesystem clock
                        // can round a write down to the second before that start.
                        .filter(|p| {
                            let has_write_evidence = p.started_at.is_none_or(|start| {
                                started_before(p, session.mtime_ms)
                                    // The clock was set back, and a fresh write is all that can be known.
                                    || (starts_later(p, now_ms) && session.elapsed_secs <= self.config.active_window_secs as i64)
                                    // If the parent process exits, its unchanged transcript
                                    // must not take the process we saw resume in the child.
                                    || self.previous_claims.get(&p.pid).is_some_and(|old|
                                        old.started_at == start && old.session_id == session.session_id
                                            && old.newest_write == newest_write[&p.pid])
                            });
                            has_write_evidence || says.contains_key(&p.pid) || (allow_resume && resume_target_matches_session(
                                p.resume.as_ref(),
                                &session.native_id,
                                &session.file_path,
                                now_ms,
                                &self.path_cache,
                            ))
                        })
                        .inspect(|_| eligible += 1)
                        .min_by_key(|p| (
                            p.cwd.as_ref().map(|cwd| cwd.components().count()),
                            std::cmp::Reverse(p.started_at),
                        ));
                    if let Some(p) = process {
                        if eligible == 1 && !allow_resume && agent.agent_id == "codex-cli" {
                            if let Some(at) = codex_window_after_helper(&session, p, pending.as_slice(), &mut files_seen, stop) {
                                std::mem::swap(&mut session, &mut pending.as_mut_slice()[at].1);
                            }
                        }
                        if !session.shares_parent_process {
                            claimed_pids.insert(p.pid);
                            if let Some(started_at) = p.started_at {
                                next_claims.insert(p.pid, PreviousClaim {
                                    started_at,
                                    session_id: session.session_id.clone(),
                                    newest_write: newest_write[&p.pid],
                                });
                            }
                        }
                        sessions.push((session, Some(p)));
                    } else if candidates.iter().any(|p| !claimed_pids.contains(&p.pid)) {
                        if allow_resume {
                            safety_blocked.push((depth, session, candidates));
                        } else {
                            deferred.push((depth, session, candidates));
                        }
                    } else if session.elapsed_secs <= self.config.active_window_secs as i64 {
                        behind_another.push(session);
                    }
                }
                claims = deferred;
            }
            for (_, session, _) in safety_blocked {
                if session.elapsed_secs <= self.config.active_window_secs as i64 {
                    sessions.push((session, None));
                }
            }

            if agent.agent_id == "codex-cli" {
                for (session, process) in sessions.iter_mut().filter(|(_, process)| process.is_none()) {
                    if stop() {
                        return None;
                    }
                    *process = codex_server_of(&running_processes, &session.file_path, session.mtime_ms, now_ms)
                        .filter(|_| files_seen[session.index].1.may_run_in_server(&session.file_path));
                }
                for session in behind_another {
                    if stop() {
                        return None;
                    }
                    let server = codex_server_of(&running_processes, &session.file_path, session.mtime_ms, now_ms);
                    if server.is_some() && files_seen[session.index].1.may_run_in_server(&session.file_path) {
                        sessions.push((session, server));
                    }
                }
            }

            sessions.sort_unstable_by_key(|(session, _)| session.index);
            for (session, matching_process) in sessions {
                let SessionFile {
                    index,
                    file_path,
                    mtime_ms,
                    native_id,
                    session_id,
                    elapsed_secs,
                    project_root,
                    own_processes,
                    shares_parent_process,
                } = session;
                if stop() {
                    return None;
                }
                let is_alive = matching_process.is_some();
                let pid = matching_process.map(|p| p.pid);
                let own = pid.and_then(|pid| says.get(&pid));
                let own_status = own.and_then(|own| own.status.as_deref())
                    .filter(|status| matches!(*status, "busy" | "idle" | "waiting"));
                let process = matching_process.map(|p| ProcessIdentity {
                    pid: p.pid,
                    started_at: p.started_at,
                });

                // A time in the future says nothing, so what counts is how long the file stays as it is.
                let quiet_since = if mtime_ms > now_ms { files_seen[index].1.first_seen_ms } else { mtime_ms };
                let quiet_ms = now_ms - quiet_since;
                let in_server = matching_process.is_some_and(|p| p.binary == CODEX_SERVER);
                let active_window_ms = (self.config.active_window_secs * 1000) as i64;
                let idle_threshold_ms = (self.config.idle_threshold_secs * 1000) as i64;
                // A subagent has no state of its own. It is listed only while its file is being written,
                // and not after its answer: the window it ran in can stay open for hours.
                // One that a window before this one left behind ended with that window.
                if shares_parent_process {
                    let could_write = running_processes.iter().any(|p| {
                        own_processes.contains(&p.pid) && (started_before(p, mtime_ms) || starts_later(p, now_ms))
                    });
                    if !could_write || quiet_ms >= idle_threshold_ms || files_seen[index].1.subagent_has_answered(&file_path) {
                        continue;
                    }
                }
                let own_status = own_status.filter(|_| !shares_parent_process);
                let expires_at = Some(mtime_ms + active_window_ms);

                // What the chat says of its last turn is read at every look, not only after two quiet
                // minutes: when the turn is ended for sure the chat is idle within one look. A look
                // reads only what came since the last one, and once a file has been still for three
                // seconds its tail one more time. A turn that was left open before this window and this
                // server began is not running any more, and one of `codex exec` runs only while such a
                // process is there. A window beside it never had it.
                let codex = agent.agent_id == "codex-cli";
                let turn_read = (codex && is_alive).then(|| {
                    files_seen[index].1.read_codex_turn(&file_path);
                    let end_written = files_seen[index].1.turn.as_ref().is_some_and(|read| read.end_written);
                    (files_seen[index].1.codex_turn(&file_path), end_written)
                });
                let is_quiet = codex && is_alive && quiet_ms >= idle_threshold_ms;
                // A process claimed in its own folder is no evidence for an exec above it.
                // An old transcript that never claimed it must not hide a running exec.
                let exec_is_gone = is_quiet
                    && files_seen[index].1.has_open_exec_turn(&file_path)
                    && !matching_processes_cached(agent, project_root.as_deref(), &running_processes, now_ms, &self.path_cache)
                        .iter()
                        .any(|p| {
                            let claimed_elsewhere = claimed_pids.contains(&p.pid) && exact_owner_pids.contains(&p.pid)
                                && !process_exactly_in_root(p, project_root.as_deref(), now_ms, &self.path_cache);
                            (p.may_exec && !claimed_elsewhere)
                                || resume_target_matches_session(p.resume.as_ref(), &native_id, &file_path, now_ms, &self.path_cache)
                        })
                    && !running_processes.iter().any(|p| {
                        matches!(&p.resume, Some(ResumeTarget::Session(id)) if id == &native_id)
                    });
                let quiet_turn = (is_quiet && !exec_is_gone
                    && (matching_process.is_some_and(|p| started_before(p, mtime_ms) || starts_later(p, now_ms))
                        || (codex_server_of(&running_processes, &file_path, mtime_ms, now_ms).is_some()
                            && files_seen[index].1.may_run_in_server(&file_path))))
                    .then(|| files_seen[index].1.codex_turn(&file_path));
                let clock_was_set_back = (mtime_ms > now_ms && quiet_ms >= idle_threshold_ms)
                    || (matching_process.is_some_and(|p| starts_later(p, now_ms))
                        && (in_server || quiet_turn.is_some_and(|turn| turn != Turn::Ended)));
                let (state, confidence, evidence) = if !self.process_scan {
                    (
                        LiveState::Unknown,
                        Confidence::Low,
                        vec![Evidence {
                            kind: "file_activity".to_string(),
                            detail: "Session file was written recently; process scanning is disabled, so liveness is unknown".to_string(),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if !is_alive {
                    (
                        LiveState::Done,
                        Confidence::Medium,
                        vec![Evidence {
                            kind: "process_exit".to_string(),
                            detail: "Process terminated or not found in process table".to_string(),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if {
                    if stop() {
                        return None;
                    }
                    match own_status {
                        // What the process says now counts more than an old record in the chat.
                        Some(status) => status == "waiting",
                        // A subagent has no prompt state of its own. Several processes have the chat and
                        // do not all wait, so an old prompt says nothing in either case.
                        None if shares_parent_process || own_processes.len() > 1 => false,
                        None => files_seen[index].1.is_waiting(&agent.agent_id, &file_path),
                    }
                } {
                    (
                        LiveState::Waiting,
                        Confidence::High,
                        vec![Evidence {
                            kind: "native_waiting_signal".to_string(),
                            detail: format!("Native waiting event observed in session log for {}", agent.agent_id),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if own_status.is_none() && clock_was_set_back {
                    (
                        LiveState::Unknown,
                        Confidence::Low,
                        vec![Evidence {
                            kind: "clock_set_back".to_string(),
                            detail: "The process or the last write has a time in the future, so what the chat does now is unknown".to_string(),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if turn_read.is_some_and(|(turn, end_written)| turn == Turn::Ended && end_written) {
                    // The file says the last turn is ended for sure, so nothing of it runs: not while
                    // the writes of its end are still fresh, and not in the server or in `codex exec`.
                    // A turn that goes on, a `codex exec` turn still at work, a new turn that began and a
                    // compaction never let the end of an older turn count here, and never read idle.
                    (
                        LiveState::Idle,
                        Confidence::High,
                        vec![Evidence {
                            kind: "turn_ended".to_string(),
                            detail: "The last turn has an end in the session log".to_string(),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if quiet_turn == Some(Turn::InCall) {
                    (
                        LiveState::Unknown,
                        Confidence::Low,
                        vec![Evidence {
                            kind: "call_without_output".to_string(),
                            detail: format!("Codex may be waiting for you or running a tool; no writes for {elapsed_secs}s"),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if quiet_turn == Some(Turn::Open) && !in_server && quiet_ms < active_window_ms {
                    (
                        LiveState::Working,
                        Confidence::Medium,
                        vec![Evidence {
                            kind: "turn_without_end".to_string(),
                            detail: format!(
                                "Process {} is open and the last turn has no end yet; no writes for {elapsed_secs}s",
                                pid.unwrap_or_default()
                            ),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if quiet_turn.is_some_and(|turn| turn != Turn::Ended)
                    || (in_server && files_seen[index].1.codex_turn(&file_path) == Turn::NotKnown) {
                    // A long thought and a crash look the same here.
                    (
                        LiveState::Unknown,
                        Confidence::Low,
                        vec![Evidence {
                            kind: "turn_without_end".to_string(),
                            detail: format!("No end of the last turn was found and the last write was {elapsed_secs}s ago, so whether it still runs is unknown"),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else if match own_status {
                    Some("busy") => false,
                    Some("idle") => true,
                    _ => quiet_ms >= idle_threshold_ms,
                } {
                    (
                        LiveState::Idle,
                        Confidence::Medium,
                        vec![Evidence {
                            kind: "process_idle".to_string(),
                            detail: format!(
                                "Process {} running but no writes for {}s",
                                pid.unwrap_or_default(),
                                elapsed_secs
                            ),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                } else {
                    (
                        LiveState::Working,
                        Confidence::High,
                        vec![Evidence {
                            kind: "process_and_activity".to_string(),
                            detail: format!(
                                "Process {} active with recent file write",
                                pid.unwrap_or_default()
                            ),
                            native_event_id: None,
                            at: Some(mtime_ms),
                        }],
                    )
                };

                let (confidence, evidence) = match own.zip(own_status).filter(|_| is_alive && self.process_scan) {
                    Some((own, status)) => (Confidence::High, vec![Evidence {
                        kind: evidence[0].kind.clone(),
                        detail: format!("Process {} says in its own status that it is {status}", own.pid),
                        native_event_id: None,
                        at: Some(own.written_at),
                    }]),
                    None => (confidence, evidence),
                };

                let since = match self.state_tracker.get(&session_id) {
                    Some(&(prev_state, prev_since)) if prev_state == state => Some(prev_since.min(now_ms)),
                    _ => Some(now_ms),
                };
                next_tracker.insert(session_id.clone(), (state, since.unwrap_or(now_ms)));

                results.push(Live {
                    session_id,
                    state,
                    since,
                    observed_at: now_ms,
                    evidence,
                    confidence,
                    process,
                    expires_at,
                });
            }
            // Newest first, so beyond the limit it is the oldest that are read again.
            let room = MAX_LEARNED.saturating_sub(next_learned.len());
            next_learned.extend(files_seen.into_iter()
                .filter(|(_, seen)| seen.is_short())
                .take(room)
                .map(|(path, seen)| ((agent_index, path), seen)));
        }

        if !remember_live_scan(&results, stop) {
            return None;
        }
        self.learned = next_learned;
        if nobody && results.is_empty() && file_count != 0 && self.learned.len() == file_count {
            self.quiet_history = QuietHistory::remember(self, now_ms, stop);
            if stop() {
                self.quiet_history = None;
                self.learned.clear();
                return None;
            }
        }
        // Only consecutive observations count toward the same wait.
        self.state_tracker = next_tracker;
        self.previous_claims = next_claims;
        Some(results)
    }

    /// The folders this agent's chats are looked for in, also while they hold none.
    fn history_bases(&self) -> Vec<PathBuf> {
        self.known_agents.iter().flat_map(|agent| self.history_folders(agent)).collect()
    }

    fn history_folders(&self, agent: &KnownAgentConfig) -> Vec<PathBuf> {
        if !self.config.history_roots.is_empty() {
            return self.config.history_roots.get(&agent.agent_id).cloned().into_iter().collect();
        }
        history_globs(agent).iter().map(|pattern| glob_base(pattern)).collect()
    }

    fn collect_agent_session_files(&self, agent: &KnownAgentConfig) -> Vec<(PathBuf, Stamp)> {
        let mut out = Vec::new();
        let mut by_real_file: HashMap<PathBuf, usize> = HashMap::new();

        if !self.config.history_roots.is_empty() {
            if let Some(custom_root) = self.config.history_roots.get(&agent.agent_id) {
                if custom_root.exists() {
                    find_session_files_recursively(custom_root, &mut out);
                }
            }
            return out;
        }

        for expanded_pattern in history_globs(agent) {
            // Every match must really sit under the pattern's fixed folder, must not be a link,
            // and no part of its resolved path may name a credential file (R2-RC-2).
            let base = glob_base(&expanded_pattern).canonicalize().ok();
            let mut real_dirs: HashMap<PathBuf, Option<PathBuf>> = HashMap::new();
            if let Ok(entries) = glob::glob(&expanded_pattern) {
                for entry in entries.flatten() {
                    #[cfg(test)]
                    tests::FILE_LOOKS.with(|count| count.set(count.get() + 1));
                    let Ok(meta) = fs::symlink_metadata(&entry) else { continue };
                    let (Some(base), Some(dir), Some(name)) = (&base, entry.parent(), entry.file_name()) else { continue };
                    if !meta.is_file() {
                        continue;
                    }
                    // The entry itself is no link, so its real place is its folder's real place.
                    if !real_dirs.contains_key(dir) {
                        real_dirs.insert(dir.to_path_buf(), dir.canonicalize().ok());
                    }
                    let Some(real) = real_dirs[dir].as_ref().map(|dir| dir.join(name)) else { continue };
                    if real.starts_with(base) && !credential_path(&real) && !credential_path(&entry) {
                        let stamp = Stamp::of(&meta);
                        // Two patterns can name the same file, for example the moved and the ordinary
                        // Claude folder. Its place in the list is the first match. The real path is
                        // kept when one name is it, as the importer does; otherwise the lexically
                        // first name, so pattern order does not change it.
                        if let Some(&index) = by_real_file.get(&real) {
                            if entry == real || (out[index].0 != real && entry.as_os_str() < out[index].0.as_os_str()) {
                                out[index] = (entry, stamp);
                            }
                        } else {
                            by_real_file.insert(real.clone(), out.len());
                            out.push((entry, stamp));
                        }
                    }
                }
            }
        }

        out
    }

    pub fn get_live_list(&mut self, stop: &dyn Fn() -> bool) -> Vec<Live> {
        self.scan_until(now_unix_ms(), stop).unwrap_or_default()
    }

    pub fn maybe_emit_update<R: tauri::Runtime>(
        &mut self,
        app_handle: &tauri::AppHandle<R>,
        now_ms: i64,
        removed: &[String],
    ) -> Result<bool, String> {
        let now = Instant::now();
        if !self.rate_limiter.can_emit(now) {
            return Ok(false);
        }

        let mut list = self.scan(now_ms);
        mark_removed_sessions(&mut list, removed);
        app_handle
            .emit("live:update", &list)
            .map_err(|e| e.to_string())?;
        self.rate_limiter.record_emit(now);
        Ok(true)
    }

    /// Like `maybe_emit_update`, but emits only when the list changed since the last emitted
    /// one (ignoring `observed_at`), still honouring the rate limiter.
    pub fn maybe_emit_if_changed<R: tauri::Runtime>(
        &mut self,
        app_handle: &tauri::AppHandle<R>,
        now_ms: i64,
        gate: &mut EmitGate,
        removed: &[String],
    ) -> Result<bool, String> {
        let never = std::sync::atomic::AtomicBool::new(false);
        self.maybe_emit_if_changed_until(app_handle, now_ms, gate, removed, &never)
    }

    pub fn maybe_emit_if_changed_until<R: tauri::Runtime>(
        &mut self,
        app_handle: &tauri::AppHandle<R>,
        now_ms: i64,
        gate: &mut EmitGate,
        removed: &[String],
        stop: &std::sync::atomic::AtomicBool,
    ) -> Result<bool, String> {
        let now = Instant::now();
        if !self.rate_limiter.can_emit(now) {
            return Ok(false);
        }

        let Some(mut list) = self.scan_until(now_ms, &|| stop.load(std::sync::atomic::Ordering::SeqCst)) else {
            return Ok(false);
        };
        mark_removed_sessions(&mut list, removed);
        if !gate.should_emit(&list) {
            return Ok(false);
        }
        if let Err(e) = app_handle.emit("live:update", &list) {
            gate.reset();
            return Err(e.to_string());
        }
        self.rate_limiter.record_emit(now);
        Ok(true)
    }
}

/// True when the file name names a credential file, or any folder of `path` is a credential store
/// (.ssh, .aws, ~/Library/Keychains, ...). Folder names are not checked as key files: history
/// folders encode project paths, and a project may be called keychain-app (R-5, r2 fix round 2).
fn credential_path(path: &Path) -> bool {
    orrery_adapters::credentials::is_credential_file(path)
        || path
            .components()
            .any(|c| orrery_adapters::credentials::is_credential_place(&c.as_os_str().to_string_lossy()))
}

/// The patterns an agent's chats are found by, for this computer and its environment.
fn history_globs(agent: &KnownAgentConfig) -> Vec<String> {
    let (scoped_env, _scoped_fs) = crate::archive_api::scope::detection_env();
    let os = scoped_env.os();
    let expand = |pattern: &String| {
        let path = orrery_adapters::path_expansion::expand_path(pattern, os, scoped_env.as_ref()).ok()?;
        if orrery_adapters::path_expansion::env_rooted(pattern) && !orrery_adapters::path_expansion::absolute_any_os(&path) {
            return None;
        }
        orrery_adapters::engine::glob_text_for(pattern, &path, os).map(|text| text.to_string())
    };
    agent.history_patterns.iter().filter_map(expand).collect()
}

/// The fixed folder part of a glob pattern: everything before the first component with a glob
/// character.
fn glob_base(pattern: &str) -> PathBuf {
    let mut base = PathBuf::new();
    for component in Path::new(pattern).components() {
        let text = component.as_os_str().to_string_lossy();
        if text.contains(['*', '?', '[', '{']) {
            break;
        }
        base.push(component.as_os_str());
    }
    base
}

/// Open a history file for the header and tail readers without following a link (R2-RC-2): the
/// last component is opened with O_NOFOLLOW, the result must be a regular file, and no part of
/// the declared or resolved path may name a credential file.
fn open_history_file(path: &Path) -> Option<fs::File> {
    #[cfg(test)]
    tests::count_open();
    if credential_path(path) {
        return None;
    }
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    if credential_path(&path.canonicalize().ok()?) {
        return None;
    }
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC);
    }
    let file = options.open(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    Some(file)
}

/// Collect session files under a history root. Links (to files or folders) are never followed.
fn find_session_files_recursively(dir: &Path, out: &mut Vec<(PathBuf, Stamp)>) {
    #[cfg(test)]
    tests::DIRECTORIES.with(|count| count.set(count.get() + 1));
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            // file_type does not follow links.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_symlink() {
                continue;
            }
            if kind.is_dir() {
                // A folder is skipped only when it is a credential store (R-5): history folders
                // are named after projects, and a project may be called keychain-app.
                if !orrery_adapters::credentials::is_credential_place(&entry.file_name().to_string_lossy()) {
                    find_session_files_recursively(&path, out);
                }
            } else if kind.is_file() {
                if credential_path(&path) {
                    continue;
                }
                if let Some(ext) = path.extension() {
                    if ext == "jsonl" || ext == "json" {
                        #[cfg(test)]
                        tests::FILE_LOOKS.with(|count| count.set(count.get() + 1));
                        if let Ok(meta) = fs::symlink_metadata(&path) {
                            out.push((path, Stamp::of(&meta)));
                        }
                    }
                }
            }
        }
    }
}

fn normalize_path_str(p: &str) -> String {
    p.trim_end_matches(['/', '\\']).to_string()
}

/// True when `cwd` is `root` or lies under it. Compares normalized path components
/// (trailing separators trimmed, both `/` and `\\` split, ASCII case-insensitive), as strings
/// only: the paths need not exist on disk. An empty root never contains anything.
fn path_is_within(root: &str, cwd: &str) -> bool {
    let root = normalize_path_str(root);
    let cwd = normalize_path_str(cwd);
    if root.is_empty() {
        return false;
    }
    let root_parts: Vec<&str> = root.split(['/', '\\']).collect();
    let cwd_parts: Vec<&str> = cwd.split(['/', '\\']).collect();
    cwd_parts.len() >= root_parts.len()
        && root_parts
            .iter()
            .zip(cwd_parts.iter())
            .all(|(r, c)| r.eq_ignore_ascii_case(c))
}

/// A process is evidence for a session only when its binary matches the agent, its cwd is
/// known, and the session's project root is known and contains that cwd.
#[cfg(test)]
fn find_matching_process<'a>(
    agent: &KnownAgentConfig,
    project_root: Option<&str>,
    processes: &'a [ProcessInfo],
) -> Option<&'a ProcessInfo> {
    let cache = RefCell::new(CanonicalPathCache::default());
    matching_processes_cached(agent, project_root, processes, 0, &cache).into_iter().next()
}

fn canonical_path_text(path: &str) -> Option<String> {
    fs::canonicalize(path)
        .ok()
        .map(|p| p.to_string_lossy().into_owned())
}

fn same_path_text(a: &str, b: &str) -> bool {
    let a = normalize_path_str(a);
    let b = normalize_path_str(b);
    !a.is_empty() && !b.is_empty() && a.eq_ignore_ascii_case(&b)
}

fn canonical_path_cached(cache: &RefCell<CanonicalPathCache>, path: &str, now_ms: i64) -> Option<String> {
    cache.borrow_mut().resolve(path, now_ms)
}

fn same_path_text_or_real_cached(
    a: &str,
    b: &str,
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> bool {
    if same_path_text(a, b) {
        return true;
    }
    let Some(real_a) = canonical_path_cached(cache, a, now_ms) else {
        return false;
    };
    let real_b = canonical_path_cached(cache, b, now_ms).unwrap_or_else(|| b.to_string());
    same_path_text(&real_a, &real_b)
}

// The runner probe found sysinfo's process cwd already canonical on macOS and Linux: a sleeper
// started through a symlink was reported at the real target on both. Only the spelling recorded
// in a chat therefore needs resolution here; resolving the process folder would be repeated work.
fn same_project_path_text_or_real_cached(
    root: &str,
    cwd: &str,
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> bool {
    if same_path_text(root, cwd) {
        return true;
    }
    let Some(real_root) = canonical_path_cached(cache, root, now_ms) else {
        return false;
    };
    same_path_text(&real_root, cwd)
}

fn path_is_within_text_or_real_cached(
    root: &str,
    cwd: &str,
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> bool {
    if path_is_within(root, cwd) {
        return true;
    }
    let Some(real_root) = canonical_path_cached(cache, root, now_ms) else {
        return false;
    };
    path_is_within(&real_root, cwd)
}

/// The project-root containment rule, narrowed at the person's home folder. Home itself is a
/// valid project folder, but it is not a container for every folder beneath it: that would let
/// an unrelated agent in another project wake a finished home-folder chat.
fn project_path_matches_cached(
    root: &str,
    cwd: &str,
    home: Option<&str>,
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> bool {
    if home.is_some_and(|home| same_path_text(root, home)) {
        same_project_path_text_or_real_cached(root, cwd, now_ms, cache)
    } else {
        path_is_within_text_or_real_cached(root, cwd, now_ms, cache)
    }
}

fn process_exactly_in_root(
    process: &ProcessInfo,
    project_root: Option<&str>,
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> bool {
    let Some(root) = project_root else {
        return false;
    };
    process.cwd.as_ref().is_some_and(|cwd| {
        same_project_path_text_or_real_cached(root, &cwd.to_string_lossy(), now_ms, cache)
    })
}

fn resume_target_matches_session(
    target: Option<&ResumeTarget>,
    native_id: &str,
    file_path: &Path,
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> bool {
    match target {
        Some(ResumeTarget::Any) => true,
        Some(ResumeTarget::Session(id)) => id == native_id,
        Some(ResumeTarget::TranscriptPath(path)) => same_path_text_or_real_cached(
            path,
            &file_path.to_string_lossy(),
            now_ms,
            cache,
        ),
        None => false,
    }
}

/// Every process that fits the binary and cwd-under-root rule, in scanner order.
fn matching_processes_cached<'a>(
    agent: &KnownAgentConfig,
    project_root: Option<&str>,
    processes: &'a [ProcessInfo],
    now_ms: i64,
    cache: &RefCell<CanonicalPathCache>,
) -> Vec<&'a ProcessInfo> {
    let Some(root) = project_root else {
        return Vec::new();
    };
    let home = std::env::var("HOME")
        .or_else(|_| std::env::var("USERPROFILE"))
        .ok();
    processes.iter().filter(|proc| {
        let matches_binary = agent
            .binaries
            .iter()
            .any(|b| b.eq_ignore_ascii_case(&proc.binary));
        matches_binary
            && proc
                .cwd
                .as_ref()
                .is_some_and(|cwd| project_path_matches_cached(
                    root,
                    &cwd.to_string_lossy(),
                    home.as_deref(),
                    now_ms,
                    cache,
                ))
    }).collect()
}

#[cfg(test)]
fn project_path_matches(root: &str, cwd: &str, home: Option<&str>) -> bool {
    let cache = RefCell::new(CanonicalPathCache::default());
    project_path_matches_cached(root, cwd, home, 0, &cache)
}

/// Session id as the frozen contract (crates/model/CONTRACT.md, armillary.cf.v1) defines it, so a
/// live session lines up with the archived one: uses the shared store identity helper from the
/// importer with the canonical data folder, then the native session id.
fn contract_session_id(
    agent: &KnownAgentConfig,
    file_path: &Path,
    native_id: &str,
    history_roots: Option<&HashMap<String, PathBuf>>,
    stores: &mut crate::importer::StoreFinder,
) -> String {
    let store = stores.resolve(&agent.agent_id, file_path, history_roots);
    let is_path_fallback = native_id == file_path.to_string_lossy();
    let relative = file_path
        .strip_prefix(&store.canonical_root)
        .map(|p| p.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| file_path.to_string_lossy().to_string());
    orrery_adapters::normalized_session_id(
        &store.id,
        if is_path_fallback { None } else { Some(native_id) },
        &relative,
    )
}

#[derive(Default, Debug)]
pub struct SessionHeader {
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    codex_parent: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeRecordHeader {
    #[serde(rename = "sessionId")]
    session_id: Option<String>,
    #[serde(rename = "isSidechain")]
    is_sidechain: Option<serde_json::Value>,
    #[serde(rename = "agentId")]
    agent_id: Option<serde_json::Value>,
    cwd: Option<String>,
}

#[derive(Deserialize)]
struct CodexRecordHeader {
    #[serde(rename = "type")]
    record_type: Option<String>,
    payload: Option<CodexPayloadHeader>,
}

#[derive(Deserialize)]
struct CodexPayloadHeader {
    id: Option<String>,
    source: Option<serde_json::Value>,
    cwd: Option<String>,
}

fn history_reader(file: fs::File) -> BufReader<fs::File> {
    let mut reader = BufReader::new(file);
    if reader.fill_buf().is_ok_and(|bytes| bytes.starts_with(b"\xef\xbb\xbf")) {
        reader.consume(3);
    }
    reader
}

/// `None` when the file could not be read.
fn parse_session_header(agent_id: &str, file_path: &Path) -> Option<SessionHeader> {
    if orrery_adapters::credentials::is_credential_file(file_path) {
        return Some(SessionHeader::default());
    }

    let reader = history_reader(open_history_file(file_path)?);
    let mut header = SessionHeader::default();

    for line in reader.lines().take(20) {
        let line = match line {
            Ok(line) => line,
            // Not text, so there is no header to find.
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => break,
            Err(_) => return None,
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if agent_id == "claude-code" {
            if let Ok(parsed) = serde_json::from_str::<ClaudeRecordHeader>(trimmed) {
                if header.session_id.is_none() && parsed.session_id.is_some() {
                    // Claude 2.0 sidechains carry the parent's sessionId. Match the
                    // importer's choice on the first record that names the session.
                    let sidechain = matches!(parsed.is_sidechain, Some(serde_json::Value::Bool(true)));
                    let child = parsed.agent_id.filter(|_| sidechain);
                    header.session_id = match child {
                        Some(serde_json::Value::String(id)) if !id.is_empty() => Some(id),
                        Some(serde_json::Value::Number(id)) if id.is_i64() => Some(id.to_string()),
                        _ => parsed.session_id,
                    };
                }
                if header.cwd.is_none() && parsed.cwd.is_some() {
                    header.cwd = parsed.cwd;
                }
            }
        } else if agent_id == "codex-cli" {
            if let Ok(parsed) = serde_json::from_str::<CodexRecordHeader>(trimmed) {
                if let Some(payload) = parsed.payload {
                    if header.session_id.is_none() && payload.id.is_some() {
                        header.session_id = payload.id;
                        if parsed.record_type.as_deref() == Some("session_meta") {
                            header.codex_parent = payload.source.as_ref()
                                .and_then(|source| source.pointer("/subagent/thread_spawn/parent_thread_id"))
                                .and_then(|id| id.as_str()).filter(|id| !id.is_empty()).map(str::to_owned);
                        }
                    }
                    if header.cwd.is_none() && payload.cwd.is_some() {
                        header.cwd = payload.cwd;
                    }
                }
            }
        }

        if header.session_id.is_some() && header.cwd.is_some() {
            break;
        }
    }

    Some(header)
}

#[derive(Deserialize)]
struct RecordTypeProbe {
    #[serde(rename = "type")]
    record_type: Option<String>,
    payload: Option<PayloadTypeProbe>,
}

#[derive(Deserialize)]
struct PayloadTypeProbe {
    #[serde(rename = "type")]
    payload_type: Option<String>,
    call_id: Option<String>,
    item: Option<ItemTypeProbe>,
    turn_attribution: Option<serde_json::Value>,
}

#[derive(Deserialize)]
struct ItemTypeProbe {
    #[serde(rename = "type")]
    item_type: Option<String>,
}

#[derive(Deserialize)]
struct ClaudeTurnProbe {
    #[serde(rename = "type")]
    record_type: Option<String>,
    message: Option<ClaudeStopProbe>,
}

#[derive(Deserialize)]
struct ClaudeStopProbe {
    stop_reason: Option<String>,
}

/// Whether the last message of a Claude Code transcript is an answer that ends the turn. Notes that
/// Claude Code makes for itself can stand behind it. `None` when the file could not be read.
fn claude_has_answered(path: &Path) -> Option<bool> {
    let mut file = open_history_file(path)?;
    let len = file.metadata().ok()?.len();
    let lines = read_part(&mut file, len.saturating_sub(256 << 10), len)?;
    let last = lines.rsplit(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<ClaudeTurnProbe>(line).ok())
        .find(|probe| matches!(probe.record_type.as_deref(), Some("user" | "assistant")));
    Some(last.is_some_and(|probe| {
        probe.record_type.as_deref() == Some("assistant")
            && probe.message.and_then(|message| message.stop_reason).as_deref() == Some("end_turn")
    }))
}

/// `None` when the file has no line that could be read.
pub fn is_waiting_record(agent_id: &str, file_path: &Path) -> Option<bool> {
    let line = read_last_non_empty_line(file_path)?;
    let Ok(probe) = serde_json::from_str::<RecordTypeProbe>(&line) else {
        return Some(false);
    };

    let r_type = probe.record_type.as_deref().unwrap_or_default();
    let p_type = probe
        .payload
        .as_ref()
        .and_then(|p| p.payload_type.as_deref())
        .unwrap_or_default();
    let i_type = probe
        .payload
        .as_ref()
        .and_then(|p| p.item.as_ref())
        .and_then(|i| i.item_type.as_deref())
        .unwrap_or_default();

    Some(if agent_id == "claude-code" {
        matches!(
            r_type,
            "permission_prompt"
                | "permission_request"
                | "permission"
                | "idle_prompt"
                | "agent_needs_input"
                | "elicitation_dialog"
                | "ask_user"
                | "user_input_request"
                | "input_request"
                | "waiting_for_input"
        )
    } else if agent_id == "codex-cli" {
        matches!(
            r_type,
            "request_approval"
                | "approval_request"
                | "permission_request"
                | "permission"
                | "waiting_for_input"
                | "user_input_request"
                | "input_request"
                | "ask_user"
        ) || matches!(
            p_type,
            "request_approval"
                | "approval_request"
                | "permission_request"
                | "permission"
                | "waiting_for_input"
                | "user_input_request"
                | "input_request"
                | "ask_user"
        ) || matches!(
            i_type,
            "request_approval"
                | "approval_request"
                | "permission_request"
                | "permission"
                | "waiting_for_input"
                | "user_input_request"
                | "input_request"
                | "ask_user"
        )
    } else {
        false
    })
}

const LAST_LINE_READ_CAP: u64 = 64 << 10;

fn read_last_non_empty_line_within(path: &Path, cap: u64) -> Option<String> {
    if cap == 0 || orrery_adapters::credentials::is_credential_file(path) {
        return None;
    }
    let mut file = open_history_file(path)?;
    let file_len = file.metadata().ok()?.len();
    if file_len == 0 {
        return None;
    }

    let read_size = std::cmp::min(file_len, cap);
    file.seek(SeekFrom::End(-(read_size as i64))).ok()?;
    let mut buf = vec![0u8; read_size as usize];
    use std::io::Read;
    file.read_exact(&mut buf).ok()?;

    let tail = if file_len == read_size { orrery_adapters::readers::without_utf8_bom(&buf) } else { &buf };
    let mut end = tail.len();
    while end > 0 && tail[end - 1].is_ascii_whitespace() {
        end -= 1;
    }
    if end == 0 {
        return None;
    }
    let start = tail[..end].iter().rposition(|byte| *byte == b'\n').map(|pos| pos + 1).unwrap_or(0);
    // Without a line end inside the part that was read, the last line can begin before it.
    if file_len > read_size && start == 0 {
        return None;
    }
    let text = String::from_utf8_lossy(&tail[start..end]);
    let line = text.trim();
    (!line.is_empty()).then(|| line.to_string())
}

pub fn read_last_non_empty_line(path: &Path) -> Option<String> {
    read_last_non_empty_line_within(path, LAST_LINE_READ_CAP)
}

pub fn read_first_non_empty_line(path: &Path) -> Option<String> {
    if orrery_adapters::credentials::is_credential_file(path) {
        return None;
    }
    let file = open_history_file(path)?;
    let reader = history_reader(file);
    for line in reader.lines().map_while(Result::ok) {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

pub struct RateLimiter {
    pub min_interval: Duration,
    pub last_emit: Option<Instant>,
}

impl RateLimiter {
    pub fn new(min_interval: Duration) -> Self {
        Self {
            min_interval,
            last_emit: None,
        }
    }

    pub fn can_emit(&self, now: Instant) -> bool {
        match self.last_emit {
            None => true,
            Some(last) => now.duration_since(last) >= self.min_interval,
        }
    }

    pub fn record_emit(&mut self, now: Instant) {
        self.last_emit = Some(now);
    }
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64
}

static GLOBAL_DETECTOR: OnceLock<Mutex<LiveDetector>> = OnceLock::new();
static LAST_SCAN: OnceLock<Mutex<Vec<Live>>> = OnceLock::new();

fn last_scan_cell() -> &'static Mutex<Vec<Live>> {
    LAST_SCAN.get_or_init(|| Mutex::new(Vec::new()))
}

/// False after a stop, and then nothing is kept. Whoever stops the detector empties this after the
/// stop, so the stop is looked at while the list is held.
fn remember_live_scan(list: &[Live], stop: &dyn Fn() -> bool) -> bool {
    let mut last = last_scan_cell().lock().unwrap_or_else(|e| e.into_inner());
    if stop() {
        return false;
    }
    *last = list.to_vec();
    FIRST_SCAN_DONE.store(true, std::sync::atomic::Ordering::SeqCst);
    true
}

static FIRST_SCAN_DONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the detector finished at least one scan since services last started. Until then an
/// empty answer only means "not looked yet", never "no agent is running".
pub fn first_scan_done() -> bool {
    FIRST_SCAN_DONE.load(std::sync::atomic::Ordering::SeqCst)
}

fn cached_live_scan() -> Vec<Live> {
    last_scan_cell().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn clear_cached_live_scan() {
    last_scan_cell().lock().unwrap_or_else(|e| e.into_inner()).clear();
    FIRST_SCAN_DONE.store(false, std::sync::atomic::Ordering::SeqCst);
}

pub fn get_global_detector() -> &'static Mutex<LiveDetector> {
    GLOBAL_DETECTOR.get_or_init(|| {
        let scan_on = process_scan_enabled(std::env::var("ARMILLARY_PROCESS_SCAN").ok().as_deref());
        let scanner: Box<dyn ProcessScanner> = if scan_on {
            Box::new(SysinfoProcessScanner::new())
        } else {
            Box::new(DisabledProcessScanner)
        };
        #[allow(unused_mut)]
        let mut config = LiveDetectorConfig::default();
        #[cfg(test)]
        {
            let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
            config.history_roots.insert(
                "claude-code".to_string(),
                repo_root.join("fixtures/live/claude-code"),
            );
            config.history_roots.insert(
                "codex-cli".to_string(),
                repo_root.join("fixtures/live/codex-cli"),
            );
        }
        let mut detector = LiveDetector::new(config, scanner);
        detector.process_scan = scan_on;
        Mutex::new(detector)
    })
}

pub const SCAN_INTERVAL: Duration = Duration::from_secs(2);

/// True when two lists are the same apart from `observed_at` (which changes every scan).
pub fn live_lists_equivalent(a: &[Live], b: &[Live]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(x, y)| {
            x.session_id == y.session_id
                && x.state == y.state
                && x.since == y.since
                && x.evidence == y.evidence
                && x.confidence == y.confidence
                && x.process == y.process
                && x.expires_at == y.expires_at
        })
}

/// Decides whether a scanned list should be emitted as `live:update`: the first list, and
/// then only lists that differ from the last emitted one (ignoring `observed_at`).
#[derive(Default)]
pub struct EmitGate {
    last: Option<Vec<Live>>,
}

impl EmitGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn should_emit(&mut self, list: &[Live]) -> bool {
        if let Some(last) = &self.last {
            if live_lists_equivalent(last, list) {
                return false;
            }
        }
        self.last = Some(list.to_vec());
        true
    }

    /// Forget the last emitted list so the next one is emitted (used after a failed emit).
    pub fn reset(&mut self) {
        self.last = None;
    }
}

/// Add content-free removal evidence to a scan. The caller reads the marker snapshot outside the
/// detector lock, so archive work can never hold up process detection.
fn mark_removed_sessions(list: &mut [Live], removed_ids: &[String]) {
    let removed: BTreeSet<&str> = removed_ids.iter().map(String::as_str).collect();
    for live in list {
        if removed.contains(live.session_id.as_str()) {
            live.evidence.push(Evidence {
                kind: REMOVED_FROM_ARCHIVE.into(),
                detail: "Session was removed from the archive".into(),
                native_event_id: None,
                at: None,
            });
        }
    }
}

fn live_list_from_reading(
    detector: &Mutex<LiveDetector>,
    removed: &[String],
    stop: &dyn Fn() -> bool,
) -> Result<Vec<Live>, crate::archive_api::ApiError> {
    let mut list = {
        let mut d = detector.lock().map_err(|e| crate::archive_api::ApiError {
            code: "live_failed".to_string(),
            message: format!("Detector lock error: {}", e),
        })?;
        d.get_live_list(stop)
    };
    mark_removed_sessions(&mut list, removed);
    Ok(list)
}

/// Runs the list command against a given detector; a poisoned lock is the typed
/// `live_failed` error.
pub fn live_list_from(
    detector: &Mutex<LiveDetector>,
    archive: &orrery_archive::Archive,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<Live>, crate::archive_api::ApiError> {
    let removed = archive.removed_sessions_nonblocking();
    live_list_from_reading(detector, &removed, stop)
}

/// The detector loop: scans every `SCAN_INTERVAL` until `stop` is set (consent withdrawn or the
/// archive deleted); then it ends without another scan.
fn background_detector_loop<R: tauri::Runtime>(
    app_handle: tauri::AppHandle<R>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    archive: std::sync::Arc<orrery_archive::Archive>,
    detector: &Mutex<LiveDetector>,
) {
    let mut gate = EmitGate::new();
    let mut refresh_all = false;
    loop {
        std::thread::sleep(SCAN_INTERVAL);
        if stop.load(std::sync::atomic::Ordering::SeqCst) {
            break;
        }
        let now_ms = now_unix_ms();
        let removed = archive.removed_sessions_nonblocking();
        // A chat can enter the live list before the import commits. Notify just the rows
        // already on screen, even when the state list itself needs no update.
        let changed = archive.take_changed_sessions();
        if refresh_all || changed.as_ref().is_none_or(|ids| !ids.is_empty()) {
            let ids: Vec<_> = gate.last.iter().flatten()
                .map(|live| &live.session_id)
                .filter(|id| refresh_all || changed.as_ref().is_none_or(|set| set.contains(*id)))
                .collect();
            refresh_all = !ids.is_empty() && app_handle.emit("live:archive", &ids).is_err();
        }
        let told = crate::archive_api::app_data_dir_of(&app_handle)
            .is_ok_and(|dir| crate::archive_api::consent::told_claude_status(&dir));
        if let Ok(mut detector) = detector.lock() {
            detector.reads_claude_status = told;
            let _ = detector.maybe_emit_if_changed_until(&app_handle, now_ms, &mut gate, &removed, &stop);
        }
    }
}

pub fn start_background_detector<R: tauri::Runtime>(
    app_handle: tauri::AppHandle<R>,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    archive: std::sync::Arc<orrery_archive::Archive>,
) {
    std::thread::spawn(move || {
        background_detector_loop(app_handle, stop, archive, get_global_detector());
    });
}

/// Consent-gated form of the command: without recorded consent neither the process table nor any
/// history file is read. A stop ends the look, and nothing of it is kept.
pub fn live_list_in(
    data_dir: &Path,
    detector: &Mutex<LiveDetector>,
    archive: &orrery_archive::Archive,
    stop: &dyn Fn() -> bool,
) -> Result<Vec<Live>, crate::archive_api::ApiError> {
    crate::archive_api::consent::require(data_dir)?;
    if let Ok(mut detector) = detector.lock() {
        detector.reads_claude_status = crate::archive_api::consent::told_claude_status(data_dir);
    }
    live_list_from(detector, archive, stop)
}

#[tauri::command]
pub fn live_scan_ready(app: tauri::AppHandle) -> Result<bool, crate::archive_api::ApiError> {
    let data_dir = crate::archive_api::app_data_dir_of(&app)?;
    crate::archive_api::consent::require(&data_dir)?;
    Ok(first_scan_done())
}

#[tauri::command]
pub fn live_list(
    app: tauri::AppHandle,
    state: tauri::State<'_, crate::archive_api::CoreState>,
) -> Result<Vec<Live>, crate::archive_api::ApiError> {
    let data_dir = crate::archive_api::app_data_dir_of(&app)?;
    crate::archive_api::consent::require(&data_dir)?;
    // The command answers from the background scan. It never walks a history folder itself:
    // a disappeared network disk can delay that worker, but never the window. The next
    // `live:update` event carries the fresh list when the worker finishes.
    let removed = state.archive.removed_sessions_nonblocking();
    let mut list = cached_live_scan();
    mark_removed_sessions(&mut list, &removed);
    Ok(list)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn process_rules(binaries: &[&str]) -> Vec<ProcessMatchRule> {
        binaries
            .iter()
            .map(|binary| ProcessMatchRule::new(*binary, Vec::new()))
            .collect()
    }

    fn npm_process_rule(binary: &str, package: &str) -> ProcessMatchRule {
        ProcessMatchRule::new(binary, vec![package.to_string()])
    }


    fn explicit_resume_follows_the_newer_chat(native: &str) {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "old.jsonl", "old", "/proj", false,
                             now - Duration::from_secs(30));
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", native, "/proj", false,
                                                 now - Duration::from_secs(5));
        let process = process_with_resume(
            41,
            "/proj",
            now - Duration::from_secs(600),
            Some(ResumeTarget::Session("old".into())),
        );
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        let follower_id = expected_session_id(&detector, &follower_path, native);
        let follower = list.iter().find(|live| live.session_id == follower_id).unwrap_or_else(|| panic!("follower missing: {list:?}"));
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(41), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn explicit_resume_follows_clear_into_the_running_chat() {
        explicit_resume_follows_the_newer_chat("new-after-clear");
    }

    #[test]
    fn explicit_resume_follows_fork_into_the_running_chat() {
        explicit_resume_follows_the_newer_chat("fork-of-old");
    }

    #[test]
    fn a_resume_target_missing_from_the_scan_can_follow_the_new_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", "new-after-clear", "/proj", false,
                                                 now - Duration::from_secs(5));
        let process = process_with_resume(41, "/proj", now - Duration::from_secs(600),
                                          Some(ResumeTarget::Session("missing-old".into())));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        let follower_id = expected_session_id(&detector, &follower_path, "new-after-clear");
        let follower = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("follower missing: {list:?}"));
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(41), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn missing_resume_target_and_untargeted_process_keep_their_own_chats() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", "new-after-clear", "/proj", false,
                                                 now - Duration::from_secs(20));
        let other_path = write_claude_session(dir.path(), "other.jsonl", "other", "/proj", false,
                                              now - Duration::from_secs(5));
        let targeted = process_with_resume(41, "/proj", now - Duration::from_secs(600),
                                           Some(ResumeTarget::Session("missing-old".into())));
        let untargeted = process_with_resume(52, "/proj", now - Duration::from_secs(10), None);
        let mut detector = claim_detector(dir.path(), vec![targeted, untargeted]);
        let list = detector.scan(ms(now));
        let follower_id = expected_session_id(&detector, &follower_path, "new-after-clear");
        let other_id = expected_session_id(&detector, &other_path, "other");
        let follower = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("follower missing: {list:?}"));
        let other = list.iter().find(|live| live.session_id == other_id)
            .unwrap_or_else(|| panic!("other chat missing: {list:?}"));
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(41), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
        assert_eq!(other.process.as_ref().map(|p| p.pid), Some(52), "{list:?}");
        assert_ne!(other.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn a_plain_bystander_does_not_take_a_cleared_follower_from_the_resuming_process() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let target_path = write_claude_session(dir.path(), "target.jsonl", "target", "/proj", false,
                                               now - Duration::from_secs(200));
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", "follower", "/proj", false,
                                                 now - Duration::from_secs(50));
        let plain = process_with_resume(41, "/proj", now - Duration::from_secs(150), None);
        let resuming = process_with_resume(42, "/proj", now - Duration::from_secs(100),
                                           Some(ResumeTarget::Session("target".into())));
        let mut detector = claim_detector(dir.path(), vec![plain, resuming]);
        let list = detector.scan(ms(now));
        let target_id = expected_session_id(&detector, &target_path, "target");
        let follower_id = expected_session_id(&detector, &follower_path, "follower");
        let target = list.iter().find(|live| live.session_id == target_id)
            .unwrap_or_else(|| panic!("target missing: {list:?}"));
        let follower = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("follower missing: {list:?}"));
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(42), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
        assert_eq!(target.process.as_ref().map(|p| p.pid), None, "{list:?}");
        assert_eq!(target.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn two_processes_resuming_one_chat_keep_their_own_writers() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", "follower", "/proj", false,
                                                 now - Duration::from_secs(80));
        let target_path = write_claude_session(dir.path(), "target.jsonl", "target", "/proj", false,
                                               now - Duration::from_secs(70));
        let first = process_with_resume(41, "/proj", now - Duration::from_secs(100),
                                        Some(ResumeTarget::Session("target".into())));
        let second = process_with_resume(42, "/proj", now - Duration::from_secs(90),
                                         Some(ResumeTarget::Session("target".into())));
        let mut detector = claim_detector(dir.path(), vec![first, second]);
        let list = detector.scan(ms(now));
        let follower_id = expected_session_id(&detector, &follower_path, "follower");
        let target_id = expected_session_id(&detector, &target_path, "target");
        let follower = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("follower missing: {list:?}"));
        let target = list.iter().find(|live| live.session_id == target_id)
            .unwrap_or_else(|| panic!("target missing: {list:?}"));
        assert_eq!(target.process.as_ref().map(|p| p.pid), Some(42), "{list:?}");
        assert_ne!(target.state, LiveState::Done, "{list:?}");
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(41), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn continue_and_explicit_resume_keep_their_own_writers() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let target_path = write_claude_session(dir.path(), "target.jsonl", "target", "/proj", false,
                                               now - Duration::from_secs(70));
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", "follower", "/proj", false,
                                                 now - Duration::from_secs(60));
        let continuing = process_with_resume(51, "/proj", now - Duration::from_secs(100), Some(ResumeTarget::Any));
        let explicit = process_with_resume(52, "/proj", now - Duration::from_secs(90),
                                           Some(ResumeTarget::Session("target".into())));
        let mut detector = claim_detector(dir.path(), vec![continuing, explicit]);
        let list = detector.scan(ms(now));
        let target_id = expected_session_id(&detector, &target_path, "target");
        let follower_id = expected_session_id(&detector, &follower_path, "follower");
        let target = list.iter().find(|live| live.session_id == target_id)
            .unwrap_or_else(|| panic!("target missing: {list:?}"));
        let follower = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("follower missing: {list:?}"));
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(52), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
        assert_eq!(target.process.as_ref().map(|p| p.pid), Some(51), "{list:?}");
        assert_ne!(target.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn a_backup_of_the_named_chat_elsewhere_does_not_take_the_followers_process() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "target.jsonl", "target", "/other-project", false,
                             now - Duration::from_secs(90));
        write_claude_session(dir.path(), "target-backup.jsonl", "target", "/other-project", false,
                             now - Duration::from_secs(60));
        let follower_path = write_claude_session(dir.path(), "follower.jsonl", "follower", "/proj", false,
                                                 now - Duration::from_secs(80));
        let process = process_with_resume(61, "/proj", now - Duration::from_secs(100),
                                          Some(ResumeTarget::Session("target".into())));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        let follower_id = expected_session_id(&detector, &follower_path, "follower");
        let follower = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("follower missing: {list:?}"));
        assert_eq!(follower.process.as_ref().map(|p| p.pid), Some(61), "{list:?}");
        assert_ne!(follower.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn clock_correction_cannot_make_wait_start_in_future() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "a.jsonl", "A", "/work", true, now);
        let mut d = claim_detector(dir.path(), vec![started_process(11, "/work",now-Duration::from_secs(7200))]);
        assert_eq!(d.scan(ms(now))[0].state, LiveState::Waiting);
        let wait = &d.scan(ms(now)-3600000)[0];
        assert_eq!(wait.state, LiveState::Waiting);
        assert!(wait.since.unwrap() <= wait.observed_at, "since minus observed = {}ms", wait.since.unwrap()-wait.observed_at);
    }

    #[test]
    fn test_state_working() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s1\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n{\"type\":\"assistant\",\"sessionId\":\"s1\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 1001,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from("/app")),
            started_at: Some(mtime_ms - 60_000),
            resume: None,
            may_exec: false
        }]));

        let mut detector = LiveDetector::new(config, scanner);
        let now_ms = mtime_ms + 10_000; // 10 seconds after modification
        let list = detector.scan(now_ms);

        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Working);
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(1001));
        assert_eq!(
            list[0].process.as_ref().and_then(|p| p.started_at),
            Some(mtime_ms - 60_000)
        );
        assert_eq!(list[0].confidence, Confidence::High);
    }

    #[test]
    fn test_state_idle() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s2\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T14:00:00Z\"}\n{\"type\":\"assistant\",\"sessionId\":\"s2\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T14:01:00Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 1002,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from("/app")),
            started_at: None,
            resume: None,
            may_exec: false
        }]));

        let mut detector = LiveDetector::new(config, scanner);
        let now_ms = mtime_ms + 150_000; // 150 seconds after write (> 120s threshold)
        let list = detector.scan(now_ms);

        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Idle);
        assert_eq!(list[0].confidence, Confidence::Medium);
    }

    #[test]
    fn test_state_done_process_gone() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s3\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T14:00:00Z\"}\n{\"type\":\"assistant\",\"sessionId\":\"s3\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T14:01:00Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        // Process table is EMPTY -> process gone
        let scanner = Box::new(FakeProcessScanner::new(vec![]));

        let mut detector = LiveDetector::new(config, scanner);
        let now_ms = mtime_ms + 10_000;
        let list = detector.scan(now_ms);

        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Done);
        assert!(list[0].process.is_none());
        assert_eq!(list[0].confidence, Confidence::Medium);
    }

    #[test]
    fn a_utf8_bom_does_not_hide_the_live_session_or_its_wait() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("session.jsonl");
        let record = r#"{"type":"permission_prompt","sessionId":"s","cwd":"/app"}"#;
        fs::write(&file, format!("\u{feff}{record}\r\n")).unwrap();
        assert_eq!(parse_session_header("claude-code", &file).unwrap().session_id.as_deref(), Some("s"));
        assert_eq!(is_waiting_record("claude-code", &file), Some(true));
    }

    #[test]
    fn test_state_waiting_claude_permission() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s4\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n{\"type\":\"permission_prompt\",\"sessionId\":\"s4\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n",
        ).unwrap();

        assert_eq!(is_waiting_record("claude-code", &session_file), Some(true));
    }

    #[test]
    fn test_state_waiting_claude_input() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s5\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n{\"type\":\"idle_prompt\",\"sessionId\":\"s5\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n",
        ).unwrap();

        assert_eq!(is_waiting_record("claude-code", &session_file), Some(true));
    }

    #[test]
    fn test_state_waiting_codex_approval() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("rollout.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"c1\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"request_approval\"}}\n",
        ).unwrap();

        assert_eq!(is_waiting_record("codex-cli", &session_file), Some(true));
    }

    #[test]
    fn test_state_waiting_codex_input() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("rollout.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"session_meta\",\"payload\":{\"id\":\"c2\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"waiting_for_input\"}}\n",
        ).unwrap();

        assert_eq!(is_waiting_record("codex-cli", &session_file), Some(true));
    }

    #[test]
    fn test_read_only_record_type_never_content() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session_privacy.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"permission_prompt\",\"sensitive_secret_content\":\"SUPER_SECRET_USER_INPUT_DO_NOT_READ\"}\n",
        ).unwrap();

        assert_eq!(is_waiting_record("claude-code", &session_file), Some(true));
    }

    #[test]
    fn test_credential_files_never_opened() {
        let dir = tempdir().unwrap();
        let auth_file = dir.path().join("auth.json");
        fs::write(&auth_file, "{\"secret\":\"top_secret\"}").unwrap();

        assert!(orrery_adapters::credentials::is_credential_file(&auth_file));
        assert_eq!(read_first_non_empty_line(&auth_file), None);
        assert_eq!(read_last_non_empty_line(&auth_file), None);
        assert_eq!(is_waiting_record("claude-code", &auth_file), None);
    }

    struct CountingScanner(std::sync::Arc<std::sync::atomic::AtomicUsize>);
    impl ProcessScanner for CountingScanner {
        fn scan(&self, _known_agents: &[ProcessMatchRule]) -> Vec<ProcessInfo> {
            self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Vec::new()
        }
    }

    /// R2-REV-1 / LA-2: the Orrery's live list refuses after "Not now": no process-table scan and
    /// no history file is opened.
    #[test]
    fn live_list_refuses_after_decline_and_reads_nothing() {
        use crate::archive_api::testkit::{tmp, write_consented, write_declined};
        let data = tmp();
        let home = tmp();
        fs::write(
            home.path().join("s.jsonl"),
            "{\"type\":\"user\",\"sessionId\":\"FAKE_SID\",\"cwd\":\"/app\"}\n",
        )
        .unwrap();
        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), home.path().to_path_buf());
        let config = LiveDetectorConfig { history_roots: roots, ..LiveDetectorConfig::default() };
        let scans = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let detector = Mutex::new(LiveDetector::new(config, Box::new(CountingScanner(scans.clone()))));
        for declined in [false, true] {
            if declined {
                write_declined(data.path());
            }
            let archive = orrery_archive::Archive::in_memory().unwrap();
            let err = live_list_in(data.path(), &detector, &archive, &|| false).unwrap_err();
            assert_eq!(err.code, "consent_required");
            assert_eq!(scans.load(std::sync::atomic::Ordering::SeqCst), 0, "no process scan");
        }
        write_consented(data.path());
        let archive = orrery_archive::Archive::in_memory().unwrap();
        let list = live_list_in(data.path(), &detector, &archive, &|| false).unwrap();
        assert_eq!(list.len(), 1, "control: consent reads the fake history");
        assert!(scans.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    /// R2-RC-2 / R2-REV-6: a session-named link to a credential file (or out of the history folder)
    /// is never opened by the walk, the header reader or the tail readers.
    #[test]
    fn live_scanner_skips_links_to_credential_files() {
        let outer = crate::archive_api::testkit::tmp();
        let root = outer.path().join("history");
        fs::create_dir_all(root.join("proj")).unwrap();
        let cred = root.join(".credentials.json");
        fs::write(&cred, "{\"type\":\"user\",\"sessionId\":\"CANARY_SID_ONLY_IN_CRED\",\"cwd\":\"/canary\"}\n").unwrap();
        let outside = outer.path().join("outside.jsonl");
        fs::write(&outside, "{\"type\":\"user\",\"sessionId\":\"CANARY_OUTSIDE\",\"cwd\":\"/canary\"}\n").unwrap();
        std::os::unix::fs::symlink(&cred, root.join("session.jsonl")).unwrap();
        std::os::unix::fs::symlink(&outside, root.join("proj/other.jsonl")).unwrap();
        std::os::unix::fs::symlink(outer.path(), root.join("linkdir")).unwrap();

        let link = root.join("session.jsonl");
        assert_eq!(parse_session_header("claude-code", &link).and_then(|header| header.session_id), None);
        assert_eq!(read_first_non_empty_line(&link), None);
        assert_eq!(read_last_non_empty_line(&link), None);

        let mut found = Vec::new();
        find_session_files_recursively(&root, &mut found);
        assert!(found.is_empty(), "links are skipped by the walk: {found:?}");

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), root.clone());
        let config = LiveDetectorConfig { history_roots: roots, ..LiveDetectorConfig::default() };
        let mut detector = LiveDetector::new(config, Box::new(FakeProcessScanner::new(vec![])));
        detector.process_scan = false;
        assert!(detector.scan(now_unix_ms()).is_empty());
    }

    /// R-5 (r2 fix round 2): a project folder named like a key file (keychain-app) keeps its
    /// live session; a credential store or a key file under the history folder stays skipped.
    #[test]
    fn live_scanner_reads_a_project_folder_named_keychain() {
        let outer = crate::archive_api::testkit::tmp();
        let root = outer.path().join("history");
        let session = root.join("-Users-dev-code-keychain-app/session.jsonl");
        fs::create_dir_all(session.parent().unwrap()).unwrap();
        fs::write(&session, "{\"type\":\"user\",\"sessionId\":\"KEYCHAIN_APP_SID\",\"cwd\":\"/Users/dev/code/keychain-app\"}\n").unwrap();
        for refused in [".ssh/s.jsonl", "-Users-dev-x/.aws/s.jsonl", "-Users-dev-x/login.keychain.jsonl"] {
            let p = root.join(refused);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            fs::write(&p, "{\"type\":\"user\",\"sessionId\":\"CANARY_REFUSED\",\"cwd\":\"/canary\"}\n").unwrap();
        }
        assert_eq!(parse_session_header("claude-code", &session).unwrap().session_id.as_deref(), Some("KEYCHAIN_APP_SID"));
        let mut found = Vec::new();
        find_session_files_recursively(&root, &mut found);
        let names: Vec<_> = found.iter().map(|(p, _)| p.clone()).collect();
        assert!(names.iter().any(|p| p.ends_with("-Users-dev-code-keychain-app/session.jsonl")), "{names:?}");
        assert_eq!(names.len(), 1, "credential stores and key files stay skipped: {names:?}");
    }

    #[test]
    fn test_rate_limiter_at_most_4_per_second() {
        let mut limiter = RateLimiter::new(Duration::from_millis(250));
        let t0 = Instant::now();

        assert!(limiter.can_emit(t0));
        limiter.record_emit(t0);

        let t1 = t0 + Duration::from_millis(100);
        assert!(!limiter.can_emit(t1));

        let t2 = t0 + Duration::from_millis(250);
        assert!(limiter.can_emit(t2));
    }

    #[test]
    fn test_state_since_preservation() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s-since\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n{\"type\":\"assistant\",\"sessionId\":\"s-since\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 1005,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from("/app")),
            started_at: None,
            resume: None,
            may_exec: false
        }]));

        let mut detector = LiveDetector::new(config, scanner);
        let t1_ms = mtime_ms + 10_000;
        let list1 = detector.scan(t1_ms);
        assert_eq!(list1[0].since, Some(t1_ms));

        let t2_ms = mtime_ms + 20_000;
        let list2 = detector.scan(t2_ms);
        assert_eq!(list2[0].state, LiveState::Working);
        assert_eq!(list2[0].since, Some(t1_ms)); // Preserved since!
    }

    fn copy_dir_all(src: &Path, dst: &Path) -> std::io::Result<()> {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            if ty.is_dir() {
                copy_dir_all(&entry.path(), &dst.join(entry.file_name()))?;
            } else {
                fs::copy(entry.path(), dst.join(entry.file_name()))?;
            }
        }
        Ok(())
    }

    #[test]
    fn test_synthetic_fixtures_detection_claude() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let claude_fixture_dir = repo_root.join("fixtures/live/claude-code");
        assert!(claude_fixture_dir.exists());

        let temp = tempdir().unwrap();
        copy_dir_all(&claude_fixture_dir, temp.path()).unwrap();

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), temp.path().to_path_buf());

        let fake_procs = vec![
            ProcessInfo {
                pid: 2001,
                binary: "claude".to_string(),
                cwd: Some(PathBuf::from("/workspace/frontend")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            ProcessInfo {
                pid: 2002,
                binary: "claude".to_string(),
                cwd: Some(PathBuf::from("/workspace/backend")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            ProcessInfo {
                pid: 2003,
                binary: "claude".to_string(),
                cwd: Some(PathBuf::from("/workspace/cli-tool")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            ProcessInfo {
                pid: 2004,
                binary: "claude".to_string(),
                cwd: Some(PathBuf::from("/workspace/docs-site")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            // /workspace/finished-project has no process running
        ];

        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 7200,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(fake_procs));
        let mut detector = LiveDetector::new(config, scanner);

        let test_now = SystemTime::now();
        let test_now_ms = test_now.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let work_file = temp.path().join("projects/demo-working/session.jsonl");
        let f_work = fs::OpenOptions::new().write(true).open(&work_file).unwrap();
        f_work.set_modified(test_now).unwrap();

        let idle_file = temp.path().join("projects/demo-idle/session.jsonl");
        let f_idle = fs::OpenOptions::new().write(true).open(&idle_file).unwrap();
        f_idle.set_modified(test_now - Duration::from_secs(200)).unwrap();

        let perm_file = temp.path().join("projects/demo-waiting-perm/session.jsonl");
        let f_perm = fs::OpenOptions::new().write(true).open(&perm_file).unwrap();
        f_perm.set_modified(test_now - Duration::from_secs(30)).unwrap();

        let input_file = temp.path().join("projects/demo-waiting-input/session.jsonl");
        let f_input = fs::OpenOptions::new().write(true).open(&input_file).unwrap();
        f_input.set_modified(test_now - Duration::from_secs(40)).unwrap();

        let done_file = temp.path().join("projects/demo-done/session.jsonl");
        let f_done = fs::OpenOptions::new().write(true).open(&done_file).unwrap();
        f_done.set_modified(test_now - Duration::from_secs(60)).unwrap();

        let list = detector.scan(test_now_ms + 1_000);
        let state_by_pid: HashMap<u32, LiveState> = list
            .iter()
            .filter_map(|l| l.process.as_ref().map(|p| (p.pid, l.state)))
            .collect();

        assert_eq!(state_by_pid.get(&2001), Some(&LiveState::Working));
        assert_eq!(state_by_pid.get(&2002), Some(&LiveState::Idle));
        assert_eq!(state_by_pid.get(&2003), Some(&LiveState::Waiting));
        assert_eq!(state_by_pid.get(&2004), Some(&LiveState::Waiting));

        let done_session = list.iter().find(|l| l.process.is_none());
        assert!(done_session.is_some());
        assert_eq!(done_session.unwrap().state, LiveState::Done);
    }

    #[test]
    fn test_synthetic_fixtures_detection_codex() {
        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let codex_fixture_dir = repo_root.join("fixtures/live/codex-cli");
        assert!(codex_fixture_dir.exists());

        let temp = tempdir().unwrap();
        copy_dir_all(&codex_fixture_dir, temp.path()).unwrap();

        let mut roots = HashMap::new();
        roots.insert("codex-cli".to_string(), temp.path().to_path_buf());

        let fake_procs = vec![
            ProcessInfo {
                pid: 3001,
                binary: "codex".to_string(),
                cwd: Some(PathBuf::from("/projects/engine")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            ProcessInfo {
                pid: 3002,
                binary: "codex".to_string(),
                cwd: Some(PathBuf::from("/projects/parser")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            ProcessInfo {
                pid: 3003,
                binary: "codex".to_string(),
                cwd: Some(PathBuf::from("/projects/db-migrator")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            ProcessInfo {
                pid: 3004,
                binary: "codex".to_string(),
                cwd: Some(PathBuf::from("/projects/indexer")),
                started_at: None,
                resume: None,
                may_exec: false
            },
            // /projects/old-task has no process running
        ];

        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 7200,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(fake_procs));
        let mut detector = LiveDetector::new(config, scanner);

        let test_now = SystemTime::now();
        let test_now_ms = test_now.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let work_file = temp.path().join("sessions/2026/10/12/rollout-work.jsonl");
        let f_work = fs::OpenOptions::new().write(true).open(&work_file).unwrap();
        f_work.set_modified(test_now).unwrap();

        let idle_file = temp.path().join("sessions/2026/10/12/rollout-idle.jsonl");
        let f_idle = fs::OpenOptions::new().write(true).open(&idle_file).unwrap();
        f_idle.set_modified(test_now - Duration::from_secs(200)).unwrap();

        let wait_appr_file = temp.path().join("sessions/2026/10/12/rollout-wait-approval.jsonl");
        let f_appr = fs::OpenOptions::new().write(true).open(&wait_appr_file).unwrap();
        f_appr.set_modified(test_now - Duration::from_secs(30)).unwrap();

        let wait_input_file = temp.path().join("sessions/2026/10/12/rollout-wait-input.jsonl");
        let f_input = fs::OpenOptions::new().write(true).open(&wait_input_file).unwrap();
        f_input.set_modified(test_now - Duration::from_secs(40)).unwrap();

        let done_file = temp.path().join("sessions/2026/10/12/rollout-done.jsonl");
        let f_done = fs::OpenOptions::new().write(true).open(&done_file).unwrap();
        f_done.set_modified(test_now - Duration::from_secs(60)).unwrap();

        let list = detector.scan(test_now_ms + 1_000);
        let state_by_pid: HashMap<u32, LiveState> = list
            .iter()
            .filter_map(|l| l.process.as_ref().map(|p| (p.pid, l.state)))
            .collect();

        assert_eq!(state_by_pid.get(&3001), Some(&LiveState::Working));
        assert_eq!(state_by_pid.get(&3002), Some(&LiveState::Idle));
        assert_eq!(state_by_pid.get(&3003), Some(&LiveState::Waiting));
        assert_eq!(state_by_pid.get(&3004), Some(&LiveState::Waiting));

        let done_session = list.iter().find(|l| l.process.is_none());
        assert!(done_session.is_some());
        assert_eq!(done_session.unwrap().state, LiveState::Done);
    }

    /// The background loop itself, not the web side, tells rows already on screen when their
    /// archive copy commits. Taking the `live:archive` block out leaves this test waiting in vain.
    #[test]
    fn the_detector_loop_notifies_a_live_row_when_its_archive_copy_commits() {
        use tauri::Listener;

        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = write_claude_session(dir.path(), "chat.jsonl", "archive-notice", "/proj", false, now - Duration::from_secs(30));
        let detector = claim_detector(dir.path(), vec![claude_proc(4242, "/proj")]);
        let expected = expected_session_id(&detector, &path, "archive-notice");
        let detector = Mutex::new(detector);
        let archive = std::sync::Arc::new(orrery_archive::Archive::in_memory().unwrap());
        let app = tauri::test::mock_app();
        let (update_tx, update_rx) = mpsc::channel();
        app.listen("live:update", move |event| {
            let _ = update_tx.send(event.payload().to_owned());
        });
        let (notice_tx, notice_rx) = mpsc::channel();
        app.listen("live:archive", move |event| {
            let _ = notice_tx.send(event.payload().to_owned());
        });
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        struct StopOnDrop(std::sync::Arc<std::sync::atomic::AtomicBool>);
        impl Drop for StopOnDrop {
            fn drop(&mut self) {
                self.0.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let handle = app.handle().clone();
        let thread_stop = stop.clone();
        let thread_archive = archive.clone();
        std::thread::scope(|scope| {
            let _stop_on_drop = StopOnDrop(stop.clone());
            let running = scope.spawn(move || {
                background_detector_loop(handle, thread_stop, thread_archive, &detector);
            });
            let update = update_rx.recv_timeout(Duration::from_secs(6)).expect("the first live scan is emitted");
            assert!(update.contains(&expected), "the live row is on screen first: {update}");
            put_archived_session(&archive, dir.path(), "archive-notice", &expected);
            let notice = notice_rx.recv_timeout(Duration::from_secs(6)).expect("the archive notice is emitted");
            let ids: Vec<String> = serde_json::from_str(&notice).unwrap();
            assert_eq!(ids, vec![expected]);
            stop.store(true, std::sync::atomic::Ordering::SeqCst);
            running.join().unwrap();
        });
    }

    #[test]
    fn test_live_list_command() {
        let archive = orrery_archive::Archive::in_memory().unwrap();
        let list = live_list_from(get_global_detector(), &archive, &|| false);
        assert!(list.is_ok());
    }

    fn put_archived_session(
        archive: &orrery_archive::Archive,
        root: &Path,
        native_id: &str,
        expected_id: &str,
    ) {
        use armillary_model::{
            Agent, Checkpoint, ContentBlock, ImportBatch, ImportMode, Message, NormalizedSession,
            ReadStatus, Session, SourceProvenance, StoreIdentity, Usage,
        };
        let canonical = root.canonicalize().unwrap();
        let store = StoreIdentity::new("claude-history", &canonical.to_string_lossy(), "default");
        let id = armillary_model::stable_session_id(&store.id, native_id);
        assert_eq!(id, expected_id, "the test archive must use the live detector's store identity");
        archive
            .register_agent(&Agent {
                id: "claude-code".into(),
                name: "Claude Code".into(),
                vendor: "Anthropic".into(),
                family: "anthropic".into(),
                kind: "cli".into(),
            })
            .unwrap();
        let source = SourceProvenance {
            store,
            source_id: "history".into(),
            adapter_id: "claude-code".into(),
            adapter_version: "1".into(),
            source_path: "removed.jsonl".into(),
            file_identity: "synthetic:removed-live".into(),
            generation: 1,
            checkpoint: Checkpoint { revision: 1, offset: 1, records: 1, digest: "0".repeat(64) },
        };
        let message = Message {
            id: armillary_model::stable_message_id(&id, "m1"),
            session_id: id.clone(),
            native_id: Some("m1".into()),
            seq: 1,
            role: "user".into(),
            at: Some(1),
            blocks: vec![ContentBlock::Text { text: "removed words".into() }],
        };
        let session = Session {
            id: id.clone(),
            agent_id: "claude-code".into(),
            installation_id: None,
            native_id: Some(native_id.into()),
            provenance: source.clone(),
            project_root: Some("/proj".into()),
            title: Some("removed words".into()),
            started_at: Some(1),
            ended_at: None,
            model: None,
            status: "unknown".into(),
            completion: None,
            turns: 1,
            usage: Usage::default(),
            parent_id: None,
            native_parent_id: None,
        };
        let batch = ImportBatch {
            source,
            mode: ImportMode::Snapshot,
            read_status: ReadStatus::Complete,
            sessions: vec![NormalizedSession { session, messages: vec![message] }],
            diagnostics: vec![],
            live_updates: vec![],
        };
        assert!(archive.import_batch(&batch).unwrap().applied);
    }

    fn archive_with_removed_session(root: &Path, native_id: &str, expected_id: &str) -> orrery_archive::Archive {
        let archive = orrery_archive::Archive::in_memory().unwrap();
        put_archived_session(&archive, root, native_id, expected_id);
        assert!(archive.remove_session(expected_id).unwrap());
        archive
    }

    #[test]
    fn live_list_marks_only_a_removed_running_chat() {
        use crate::archive_api::testkit::{tmp, write_consented};
        let data = tmp();
        write_consented(data.path());
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let removed_path = write_claude_session(
            dir.path(),
            "removed.jsonl",
            "removed-live",
            "/proj",
            false,
            now - Duration::from_secs(30),
        );
        let kept_path = write_claude_session(
            dir.path(),
            "kept.jsonl",
            "kept-live",
            "/other",
            false,
            now - Duration::from_secs(30),
        );
        let detector = claim_detector(
            dir.path(),
            vec![claude_proc(6100, "/proj"), claude_proc(6101, "/other")],
        );
        let removed_id = expected_session_id(&detector, &removed_path, "removed-live");
        let kept_id = expected_session_id(&detector, &kept_path, "kept-live");
        let archive = archive_with_removed_session(dir.path(), "removed-live", &removed_id);
        let detector = Mutex::new(detector);

        let list = live_list_in(data.path(), &detector, &archive, &|| false).unwrap();

        let removed = list.iter().find(|live| live.session_id == removed_id).expect("removed chat stays live");
        assert_eq!(removed.state, LiveState::Working);
        assert!(removed.process.is_some(), "the running agent is not hidden");
        assert!(removed.evidence.iter().any(|e| e.kind == "process_and_activity"));
        assert!(
            removed.evidence.iter().any(|e| e.kind == "removed_from_archive"),
            "the live answer must say that this chat was removed: {removed:?}"
        );
        let kept = list.iter().find(|live| live.session_id == kept_id).expect("kept chat stays live");
        assert!(!kept.evidence.iter().any(|e| e.kind == "removed_from_archive"));
    }

    #[test]
    fn live_list_marks_a_supplied_removed_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = write_claude_session(dir.path(), "one.jsonl", "one", "/proj", false, now - Duration::from_secs(30));
        let detector = scan_disabled_detector(dir.path(), 600);
        let id = expected_session_id(&detector, &path, "one");
        let detector = Mutex::new(detector);
        let list = live_list_from_reading(&detector, &[id], &|| false).unwrap();
        assert_eq!(list.len(), 1);
        assert!(list[0].evidence.iter().any(|e| e.kind == "removed_from_archive"));
    }

    fn file_archive_with_session(root: &Path, path: &Path, native_id: &str, expected_id: &str) -> orrery_archive::Archive {
        let archive = orrery_archive::Archive::open(path).unwrap();
        put_archived_session(&archive, root, native_id, expected_id);
        archive
    }

    struct RemovedLiveFixture {
        data: tempfile::TempDir,
        _dir: tempfile::TempDir,
        detector: Mutex<LiveDetector>,
        archive: orrery_archive::Archive,
        removed_id: String,
        archive_path: PathBuf,
    }

    fn one_removed_live_fixture() -> RemovedLiveFixture {
        use crate::archive_api::testkit::{tmp, write_consented};
        let data = tmp();
        write_consented(data.path());
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = write_claude_session(dir.path(), "removed.jsonl", "removed-live", "/proj", false, now - Duration::from_secs(30));
        let detector = claim_detector(dir.path(), vec![claude_proc(6100, "/proj")]);
        let removed_id = expected_session_id(&detector, &path, "removed-live");
        let archive_path = dir.path().join("archive.sqlite");
        let archive = file_archive_with_session(dir.path(), &archive_path, "removed-live", &removed_id);
        RemovedLiveFixture {
            data,
            _dir: dir,
            detector: Mutex::new(detector),
            archive,
            removed_id,
            archive_path,
        }
    }

    #[test]
    fn live_list_keeps_last_marks_when_marker_read_fails() {
        let fixture = one_removed_live_fixture();
        assert!(fixture.archive.remove_session(&fixture.removed_id).unwrap());
        let first = live_list_in(fixture.data.path(), &fixture.detector, &fixture.archive, &|| false).unwrap();
        assert!(first[0].evidence.iter().any(|e| e.kind == "removed_from_archive"));

        rusqlite::Connection::open(&fixture.archive_path)
            .unwrap()
            .execute_batch("DROP TABLE removed_sessions")
            .unwrap();

        let list = live_list_in(fixture.data.path(), &fixture.detector, &fixture.archive, &|| false)
            .expect("a marker read failure must not hide running agents");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Working);
        assert!(list[0].process.is_some());
        assert!(list[0].evidence.iter().any(|e| e.kind == "removed_from_archive"), "the last good marks remain in use");
    }

    #[test]
    fn busy_archive_does_not_delay_live_list_and_mark_follows_when_free() {
        let fixture = one_removed_live_fixture();
        let outside = rusqlite::Connection::open(&fixture.archive_path).unwrap();
        outside.execute_batch("BEGIN IMMEDIATE").unwrap();

        std::thread::scope(|scope| {
            let removal = scope.spawn(|| fixture.archive.remove_session(&fixture.removed_id));
            std::thread::sleep(Duration::from_millis(250));
            let started = Instant::now();
            let list = live_list_in(fixture.data.path(), &fixture.detector, &fixture.archive, &|| false)
                .expect("a busy archive must not hide running agents");
            assert!(
                started.elapsed() < Duration::from_secs(1),
                "the live list waited for the archive: {:?}",
                started.elapsed()
            );
            assert_eq!(list.len(), 1);
            assert!(list[0].process.is_some());
            assert!(!list[0].evidence.iter().any(|e| e.kind == "removed_from_archive"), "no mark has been read yet");

            outside.execute_batch("ROLLBACK").unwrap();
            assert!(removal.join().unwrap().unwrap(), "the synthetic chat is removed once the archive is free");
            let list = live_list_in(fixture.data.path(), &fixture.detector, &fixture.archive, &|| false).unwrap();
            assert!(list[0].evidence.iter().any(|e| e.kind == "removed_from_archive"), "a later scan reads the mark");
        });
    }

    /// The clean-up after a removal rewrites the archive file, for a large one in many seconds. It is held in the
    /// middle of that here: a write waits, the live view does not.
    #[test]
    fn a_running_clean_up_does_not_delay_live_list() {
        let fixture = one_removed_live_fixture();
        assert!(fixture.archive.remove_session(&fixture.removed_id).unwrap());
        let path = fixture.archive_path.clone();
        rusqlite::Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE filler AS WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<20000)
                 SELECT i FROM n",
            )
            .unwrap();
        let (paused, ready) = crossbeam_channel::bounded(1);
        let (go, wait) = crossbeam_channel::bounded::<()>(0);
        std::thread::scope(|scope| {
            let sweep = scope.spawn(|| {
                fixture.archive.sweep_removed(move || {
                    let other = rusqlite::Connection::open(&path).unwrap();
                    other.busy_timeout(Duration::ZERO).unwrap();
                    if other.execute_batch("BEGIN IMMEDIATE; ROLLBACK").is_err() && paused.try_send(()).is_ok() {
                        // Not for ever: if the live list waited for the archive, it has to fail here and not hang.
                        let _ = wait.recv_timeout(Duration::from_secs(10));
                    }
                    false
                })
            });
            ready.recv_timeout(Duration::from_secs(20)).expect("the clean-up never held the archive");
            let write = scope.spawn(|| fixture.archive.clear_diagnostics("synthetic"));
            std::thread::sleep(Duration::from_millis(100));
            for _ in 0..5 {
                let started = Instant::now();
                let list = live_list_in(fixture.data.path(), &fixture.detector, &fixture.archive, &|| false);
                let took = started.elapsed();
                let still_held = !write.is_finished();
                if took > Duration::from_secs(1) || !still_held {
                    drop(go);
                    panic!("the live list took {took:?}, the archive was still held: {still_held}");
                }
                assert!(list.unwrap()[0].evidence.iter().any(|e| e.kind == "removed_from_archive"));
            }
            drop(go);
            write.join().unwrap().unwrap();
            sweep.join().unwrap().unwrap();
        });
    }

    #[test]
    fn test_process_without_cwd_is_never_evidence() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_no_cwd\",\"cwd\":\"/some/restricted/dir\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        // Process has cwd: None (the OS did not give it up): it must not count as evidence.
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 4001,
            binary: "claude".to_string(),
            cwd: None,
            started_at: None,
            resume: None,
            may_exec: false
        }]));

        let mut detector = LiveDetector::new(config, scanner);
        let list = detector.scan(mtime_ms + 10_000);

        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Done);
        assert!(list[0].process.is_none());
    }

    fn claude_agent() -> KnownAgentConfig {
        KnownAgentConfig {
            agent_id: "claude-code".to_string(),
            binaries: vec!["claude".to_string()],
            process_npm_packages: vec!["@anthropic-ai/claude-code".to_string()],
            process_install_paths: vec![".local/share/claude/versions".to_string()],
            history_patterns: Vec::new(),
        }
    }

    fn proc_at(pid: u32, cwd: Option<&str>) -> ProcessInfo {
        ProcessInfo {
            pid,
            binary: "claude".to_string(),
            cwd: cwd.map(PathBuf::from),
            started_at: None,
            resume: None,
            may_exec: false
        }
    }

    #[test]
    fn test_process_cwd_under_root_matches() {
        let procs = vec![proc_at(10, Some("/x/proj/src/deep"))];
        let found = find_matching_process(&claude_agent(), Some("/x/proj"), &procs);
        assert_eq!(found.map(|p| p.pid), Some(10));
    }

    #[test]
    fn test_process_cwd_sibling_prefix_does_not_match() {
        let procs = vec![proc_at(11, Some("/x/project"))];
        assert!(find_matching_process(&claude_agent(), Some("/x/proj"), &procs).is_none());
        let procs = vec![proc_at(12, Some("/a/bc"))];
        assert!(find_matching_process(&claude_agent(), Some("/a/b"), &procs).is_none());
    }

    #[test]
    fn test_unknown_root_never_matches() {
        let procs = vec![proc_at(13, Some("/x/proj")), proc_at(14, None)];
        assert!(find_matching_process(&claude_agent(), None, &procs).is_none());
    }

    #[test]
    fn test_equal_path_with_trailing_slash_matches() {
        let procs = vec![proc_at(15, Some("/x/proj/"))];
        let found = find_matching_process(&claude_agent(), Some("/x/proj"), &procs);
        assert_eq!(found.map(|p| p.pid), Some(15));
        let procs = vec![proc_at(16, Some("/x/proj"))];
        let found = find_matching_process(&claude_agent(), Some("/x/proj/"), &procs);
        assert_eq!(found.map(|p| p.pid), Some(16));
    }

    #[test]
    fn test_root_missing_on_disk_still_matches_by_string() {
        let root = "/Users/fictional-dev/projects/skyline-weather";
        assert!(!Path::new(root).exists());
        let procs = vec![proc_at(17, Some("/Users/fictional-dev/projects/skyline-weather/src"))];
        let found = find_matching_process(&claude_agent(), Some(root), &procs);
        assert_eq!(found.map(|p| p.pid), Some(17));
    }

    #[test]
    fn test_binary_must_still_match() {
        let mut p = proc_at(18, Some("/x/proj"));
        p.binary = "codex".to_string();
        let procs = vec![p];
        assert!(find_matching_process(&claude_agent(), Some("/x/proj"), &procs).is_none());
    }

    #[test]
    fn test_process_scan_enabled_parsing() {
        assert!(process_scan_enabled(None));
        assert!(process_scan_enabled(Some("on")));
        assert!(process_scan_enabled(Some("")));
        assert!(process_scan_enabled(Some("1")));
        assert!(!process_scan_enabled(Some("off")));
        assert!(!process_scan_enabled(Some("OFF")));
        assert!(!process_scan_enabled(Some("Off")));
        assert!(!process_scan_enabled(Some("0")));
        assert!(!process_scan_enabled(Some("false")));
        assert!(!process_scan_enabled(Some("FALSE")));
    }

    #[test]
    fn test_disabled_scanner_returns_nothing() {
        let scanner = DisabledProcessScanner;
        assert!(scanner.scan(&process_rules(&["claude", "codex"])).is_empty());
    }

    fn scan_disabled_detector(dir: &Path, active_window_secs: u64) -> LiveDetector {
        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let mut detector = LiveDetector::new(config, Box::new(DisabledProcessScanner));
        detector.process_scan = false;
        detector
    }

    #[test]
    fn test_scan_off_recent_session_is_unknown_not_done() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_off\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n",
        ).unwrap();
        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut detector = scan_disabled_detector(dir.path(), 600);
        let list = detector.scan(mtime_ms + 10_000);

        assert_eq!(list.len(), 1);
        let live = &list[0];
        assert_eq!(live.state, LiveState::Unknown);
        assert_eq!(live.confidence, Confidence::Low);
        assert!(live.process.is_none());
        assert_eq!(live.evidence.len(), 1);
        assert_eq!(live.evidence[0].kind, "file_activity");
        assert!(live.evidence.iter().all(|e| e.kind != "process_exit"));
        assert_eq!(live.expires_at, Some(mtime_ms + 600_000));
    }

    #[test]
    fn test_scan_off_old_session_is_not_listed() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_off_old\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T10:00:00Z\"}\n",
        ).unwrap();
        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut detector = scan_disabled_detector(dir.path(), 600);
        assert!(detector.scan(mtime_ms + 1_200_000).is_empty());
    }

    fn sample_live(id: &str, state: LiveState, observed_at: i64) -> Live {
        Live {
            session_id: id.to_string(),
            state,
            since: Some(1_000),
            observed_at,
            evidence: vec![Evidence {
                kind: "process_and_activity".to_string(),
                detail: "d".to_string(),
                native_event_id: None,
                at: Some(500),
            }],
            confidence: Confidence::High,
            process: Some(ProcessIdentity { pid: 1, started_at: None }),
            expires_at: Some(9_000),
        }
    }

    #[test]
    fn test_lists_equivalent_ignores_only_observed_at() {
        let a = vec![sample_live("s1", LiveState::Working, 100)];
        let b = vec![sample_live("s1", LiveState::Working, 200)];
        assert!(live_lists_equivalent(&a, &b));

        let mut c = b.clone();
        c[0].since = Some(2_000);
        assert!(!live_lists_equivalent(&a, &c));
        let mut c = b.clone();
        c[0].expires_at = Some(9_001);
        assert!(!live_lists_equivalent(&a, &c));
        let mut c = b.clone();
        c[0].confidence = Confidence::Low;
        assert!(!live_lists_equivalent(&a, &c));
        let mut c = b.clone();
        c[0].process = None;
        assert!(!live_lists_equivalent(&a, &c));
        let mut c = b.clone();
        c[0].evidence[0].detail = "other".to_string();
        assert!(!live_lists_equivalent(&a, &c));
        assert!(!live_lists_equivalent(&a, &[]));
        assert!(live_lists_equivalent(&[], &[]));
    }

    #[test]
    fn test_emit_gate_first_list_emits_even_if_empty() {
        let mut gate = EmitGate::new();
        assert!(gate.should_emit(&[]));
        assert!(!gate.should_emit(&[]));
    }

    #[test]
    fn test_emit_gate_identical_except_observed_at_does_not_emit() {
        let mut gate = EmitGate::new();
        assert!(gate.should_emit(&[sample_live("s1", LiveState::Working, 100)]));
        assert!(!gate.should_emit(&[sample_live("s1", LiveState::Working, 2_100)]));
        assert!(!gate.should_emit(&[sample_live("s1", LiveState::Working, 4_100)]));
    }

    #[test]
    fn test_emit_gate_state_change_emits() {
        let mut gate = EmitGate::new();
        assert!(gate.should_emit(&[sample_live("s1", LiveState::Working, 100)]));
        assert!(gate.should_emit(&[sample_live("s1", LiveState::Idle, 2_100)]));
        assert!(!gate.should_emit(&[sample_live("s1", LiveState::Idle, 4_100)]));
    }

    #[test]
    fn test_emit_gate_removed_session_emits() {
        let mut gate = EmitGate::new();
        let two = vec![
            sample_live("s1", LiveState::Working, 100),
            sample_live("s2", LiveState::Idle, 100),
        ];
        assert!(gate.should_emit(&two));
        let one = vec![sample_live("s1", LiveState::Working, 2_100)];
        assert!(gate.should_emit(&one));
        assert!(gate.should_emit(&[]));
    }

    #[test]
    fn test_scan_interval_is_two_seconds() {
        assert_eq!(SCAN_INTERVAL, Duration::from_secs(2));
    }

    #[test]
    fn test_live_list_poisoned_lock_is_typed_live_failed() {
        let detector = Mutex::new(LiveDetector::new(
            LiveDetectorConfig::default(),
            Box::new(DisabledProcessScanner),
        ));
        std::thread::scope(|s| {
            let _ = s
                .spawn(|| {
                    let _guard = detector.lock().unwrap();
                    panic!("poison the lock on purpose");
                })
                .join();
        });
        let archive = orrery_archive::Archive::in_memory().unwrap();
        let err = live_list_from(&detector, &archive, &|| false).unwrap_err();
        assert_eq!(err.code, "live_failed");
        assert!(!err.message.is_empty());
    }

    #[test]
    fn test_waiting_state_remains_waiting_even_after_idle_timeout() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_wait_timeout\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T14:00:00Z\"}\n{\"type\":\"permission_prompt\",\"sessionId\":\"s_wait_timeout\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T14:00:05Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 1200,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 5001,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from("/app")),
            started_at: None,
            resume: None,
            may_exec: false
        }]));

        let mut detector = LiveDetector::new(config, scanner);
        // 600 seconds elapsed (way past the 120s idle threshold)
        let list = detector.scan(mtime_ms + 600_000);

        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Waiting);
    }

    #[test]
    fn test_old_done_session_filtered_out() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_old_done\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T10:00:00Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600, // 10 minutes window
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        // Process is gone
        let scanner = Box::new(FakeProcessScanner::new(vec![]));

        let mut detector = LiveDetector::new(config, scanner);
        // 20 minutes elapsed (> 10 minute active window)
        let list = detector.scan(mtime_ms + 1200_000);

        // Old done session should be filtered out from active live view
        assert_eq!(list.len(), 0);
    }

    #[test]
    fn test_multibyte_utf8_end_of_file_safety() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session_utf8.jsonl");
        let mut content = String::new();
        content.push_str("{\"type\":\"user\",\"sessionId\":\"s_utf8\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n");
        content.push_str("{\"type\":\"assistant\",\"message\":\"Observatory \u{1F52D} Star \u{2B50} \u{2728}\"}\n");
        content.push_str("{\"type\":\"idle_prompt\",\"sessionId\":\"s_utf8\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n");
        fs::write(&session_file, content).unwrap();

        let last_line = read_last_non_empty_line(&session_file);
        assert!(last_line.is_some());
        assert!(last_line.unwrap().contains("idle_prompt"));
        assert_eq!(is_waiting_record("claude-code", &session_file), Some(true));
    }

    #[test]
    fn an_overlong_last_line_is_not_known() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session-long-last.jsonl");
        let long = "x".repeat(160);
        fs::write(
            &session_file,
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"s_long\",\"cwd\":\"/app\"}}\n{{\"type\":\"assistant\",\"message\":\"{long}\"}}\n"
            ),
        ).unwrap();
        assert_eq!(read_last_non_empty_line_within(&session_file, 80), None);
    }

    #[test]
    fn test_no_em_or_en_dashes_in_source() {
        let source = include_str!("live.rs");
        assert!(!source.contains('\u{2014}'), "Source code must not contain em dashes");
        assert!(!source.contains('\u{2013}'), "Source code must not contain en dashes");
    }

    #[test]
    fn test_contract_live_shape_and_evidence() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_g2\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n{\"type\":\"assistant\",\"sessionId\":\"s_g2\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 7001,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from("/app")),
            started_at: Some(mtime_ms - 20_000),
            resume: None,
            may_exec: false
        }]));

        let mut detector = LiveDetector::new(config.clone(), scanner);
        let now_ms = mtime_ms + 10_000;
        let list = detector.scan(now_ms);

        assert_eq!(list.len(), 1);
        let live = &list[0];
        assert_eq!(live.observed_at, now_ms);
        assert_eq!(live.confidence, orrery_adapters::Confidence::High);
        assert!(!live.evidence.is_empty());
        assert_eq!(live.evidence[0].kind, "process_and_activity");
        assert_eq!(live.process.as_ref().map(|p| p.pid), Some(7001));
        assert_eq!(
            live.process.as_ref().and_then(|p| p.started_at),
            Some(mtime_ms - 20_000)
        );
        assert_eq!(
            live.expires_at,
            Some(mtime_ms + (config.active_window_secs * 1000) as i64)
        );
    }

    #[test]
    fn test_stale_observation_expired_without_inferring_completion() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session_stale.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_stale\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T10:00:00Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 300, // 5 minutes
            idle_threshold_secs: 60,
            min_emit_interval: Duration::from_millis(250),
        };
        // Process is dead
        let scanner = Box::new(FakeProcessScanner::new(vec![]));
        let mut detector = LiveDetector::new(config, scanner);

        // Within active window: observed as Done with process_exit evidence
        let list_recent = detector.scan(mtime_ms + 100_000);
        assert_eq!(list_recent.len(), 1);
        assert_eq!(list_recent[0].state, LiveState::Done);
        assert_eq!(list_recent[0].confidence, Confidence::Medium);

        // Beyond active window: observation has expired without inferring completion
        let list_expired = detector.scan(mtime_ms + 400_000);
        assert_eq!(list_expired.len(), 0);
    }

    #[test]
    fn test_waiting_requires_reliable_native_signal() {
        let dir = tempdir().unwrap();
        let session_file = dir.path().join("session_active.jsonl");
        fs::write(
            &session_file,
            "{\"type\":\"user\",\"sessionId\":\"s_active\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:00Z\"}\n{\"type\":\"assistant\",\"sessionId\":\"s_active\",\"cwd\":\"/app\",\"timestamp\":\"2026-10-12T15:00:05Z\"}\n",
        ).unwrap();

        let mtime = fs::metadata(&session_file).unwrap().modified().unwrap();
        let mtime_ms = mtime.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64;

        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let scanner = Box::new(FakeProcessScanner::new(vec![ProcessInfo {
            pid: 8001,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from("/app")),
            started_at: None,
            resume: None,
            may_exec: false
        }]));
        let mut detector = LiveDetector::new(config, scanner);

        let list = detector.scan(mtime_ms + 5_000);
        assert_eq!(list.len(), 1);
        // Without native waiting signal, state MUST be Working, NEVER Waiting!
        assert_ne!(list[0].state, LiveState::Waiting);
        assert_eq!(list[0].state, LiveState::Working);
    }

    // ---- one process is evidence for at most one session ----

    fn write_claude_session(
        dir: &Path,
        file_name: &str,
        session_id: &str,
        cwd: &str,
        waiting: bool,
        mtime: SystemTime,
    ) -> PathBuf {
        let path = dir.join(file_name);
        let mut content = format!(
            "{{\"type\":\"user\",\"sessionId\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-10-12T15:00:00Z\"}}\n",
            id = session_id,
            cwd = cwd
        );
        if waiting {
            content.push_str(&format!(
                "{{\"type\":\"permission_prompt\",\"sessionId\":\"{id}\",\"cwd\":\"{cwd}\",\"timestamp\":\"2026-10-12T15:00:05Z\"}}\n",
                id = session_id,
                cwd = cwd
            ));
        }
        fs::write(&path, content).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(mtime).unwrap();
        path
    }

    fn claim_detector(dir: &Path, procs: Vec<ProcessInfo>) -> LiveDetector {
        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let mut detector = LiveDetector::new(config, Box::new(FakeProcessScanner::new(procs)));
        detector.reads_claude_status = true;
        detector
    }

    fn claude_proc(pid: u32, cwd: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            binary: "claude".to_string(),
            cwd: Some(PathBuf::from(cwd)),
            started_at: None,
            resume: None,
            may_exec: false
        }
    }

    fn expected_session_id(detector: &LiveDetector, path: &Path, native_id: &str) -> String {
        let agent = detector
            .known_agents
            .iter()
            .find(|a| a.agent_id == "claude-code")
            .unwrap()
            .clone();
        contract_session_id(&agent, path, native_id, Some(&detector.config.history_roots), &mut Default::default())
    }

    fn ms(t: SystemTime) -> i64 {
        t.duration_since(UNIX_EPOCH).unwrap().as_millis() as i64
    }

    #[test]
    fn test_one_process_claims_only_the_newest_session_file() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let newest = write_claude_session(dir.path(), "new.jsonl", "c-new", "/proj", false, now - Duration::from_secs(30));
        let _mid = write_claude_session(dir.path(), "mid.jsonl", "c-mid", "/proj", false, now - Duration::from_secs(900));
        let _old = write_claude_session(dir.path(), "old.jsonl", "c-old", "/proj", false, now - Duration::from_secs(5000));

        let mut detector = claim_detector(dir.path(), vec![claude_proc(6001, "/proj")]);
        let list = detector.scan(ms(now));

        assert_eq!(list.len(), 1, "one process is evidence for one session only: {:?}", list);
        assert_eq!(list[0].session_id, expected_session_id(&detector, &newest, "c-new"));
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(6001));
        assert_eq!(list[0].state, LiveState::Working);
    }

    #[test]
    fn test_two_processes_claim_the_two_newest_files_one_pid_each() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let newest = write_claude_session(dir.path(), "a.jsonl", "c-a", "/proj", false, now - Duration::from_secs(20));
        let second = write_claude_session(dir.path(), "b.jsonl", "c-b", "/proj", false, now - Duration::from_secs(60));
        let _third = write_claude_session(dir.path(), "c.jsonl", "c-c", "/proj", false, now - Duration::from_secs(300));

        let mut detector = claim_detector(
            dir.path(),
            vec![claude_proc(6101, "/proj"), claude_proc(6102, "/proj/src")],
        );
        let list = detector.scan(ms(now));

        assert_eq!(list.len(), 2, "the third file has no process left: {:?}", list);
        let id_newest = expected_session_id(&detector, &newest, "c-a");
        let id_second = expected_session_id(&detector, &second, "c-b");
        let live_newest = list.iter().find(|l| l.session_id == id_newest).expect("newest listed");
        let live_second = list.iter().find(|l| l.session_id == id_second).expect("second listed");
        let pid_newest = live_newest.process.as_ref().map(|p| p.pid).unwrap();
        let pid_second = live_second.process.as_ref().map(|p| p.pid).unwrap();
        assert_ne!(pid_newest, pid_second, "each process claims at most one session");
        // The newest file takes the first matching process in scanner order.
        assert_eq!(pid_newest, 6101);
        assert_eq!(pid_second, 6102);
    }

    #[test]
    fn test_waiting_file_older_than_window_stays_waiting_when_newest_for_its_process() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        // Active window is 600s. The waiting file is 2000s old but is the newest file in /proj.
        let waiting = write_claude_session(dir.path(), "wait.jsonl", "c-wait", "/proj", true, now - Duration::from_secs(2000));
        let _older = write_claude_session(dir.path(), "older.jsonl", "c-older", "/proj", false, now - Duration::from_secs(4000));

        let mut detector = claim_detector(dir.path(), vec![claude_proc(6201, "/proj")]);
        let list = detector.scan(ms(now));

        assert_eq!(list.len(), 1, "the older file is not listed: {:?}", list);
        assert_eq!(list[0].session_id, expected_session_id(&detector, &waiting, "c-wait"));
        assert_eq!(list[0].state, LiveState::Waiting);
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(6201));
    }

    #[test]
    fn test_other_binary_does_not_claim_claude_files() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let recent = write_claude_session(dir.path(), "recent.jsonl", "c-recent", "/proj", false, now - Duration::from_secs(30));
        let _old = write_claude_session(dir.path(), "old.jsonl", "c-old2", "/proj", false, now - Duration::from_secs(5000));

        let codex = ProcessInfo {
            pid: 6301,
            binary: "codex".to_string(),
            cwd: Some(PathBuf::from("/proj")),
            started_at: None,
            resume: None,
            may_exec: false
        };
        let mut detector = claim_detector(dir.path(), vec![codex]);
        let list = detector.scan(ms(now));

        // The codex process is no evidence for claude files: recent one is Done, old one dropped.
        assert_eq!(list.len(), 1, "{:?}", list);
        assert_eq!(list[0].session_id, expected_session_id(&detector, &recent, "c-recent"));
        assert_eq!(list[0].state, LiveState::Done);
        assert!(list[0].process.is_none());
    }

    #[test]
    fn test_equal_mtimes_assign_by_path_deterministically() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let same = now - Duration::from_secs(40);
        let first = write_claude_session(dir.path(), "a-first.jsonl", "c-first", "/proj", false, same);
        let _second = write_claude_session(dir.path(), "b-second.jsonl", "c-second", "/proj", false, same);

        for _ in 0..5 {
            let mut detector = claim_detector(dir.path(), vec![claude_proc(6401, "/proj")]);
            let list = detector.scan(ms(now));
            assert_eq!(list.len(), 1, "{:?}", list);
            assert_eq!(list[0].session_id, expected_session_id(&detector, &first, "c-first"));
            assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(6401));
        }
    }

    #[test]
    fn test_running_scan_stops_immediately_when_stop_is_set() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::Arc;

        struct StoppingScanner {
            stop: Arc<AtomicBool>,
            procs: Vec<ProcessInfo>,
        }
        impl ProcessScanner for StoppingScanner {
            fn scan(&self, _known_agents: &[ProcessMatchRule]) -> Vec<ProcessInfo> {
                self.stop.store(true, Ordering::SeqCst);
                self.procs.clone()
            }
        }

        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let _s1 = write_claude_session(dir.path(), "s1.jsonl", "c-1", "/proj", false, now - Duration::from_secs(10));
        let stop = Arc::new(AtomicBool::new(false));
        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), dir.path().to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let mut detector = LiveDetector::new(
            config,
            Box::new(StoppingScanner {
                stop: stop.clone(),
                procs: vec![claude_proc(6501, "/proj")],
            }),
        );
        assert!(
            detector.scan_until(ms(now), &|| stop.load(std::sync::atomic::Ordering::SeqCst)).is_none(),
            "a live scan pass must stop immediately when stop is set during the pass"
        );
    }

    #[test]
    fn waiting_sidechain_uses_its_archived_id() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "f0.jsonl", "f0", "/proj", false,
                             now - Duration::from_secs(30));
        let side = write_claude_session(dir.path(), "agent-7c1.jsonl", "f0", "/proj", true, now);
        let body = fs::read_to_string(&side).unwrap()
            .replacen('{', r#"{"isSidechain":true,"agentId":"7c1","#, 1);
        fs::write(&side, body).unwrap();
        let mut detector = claim_detector(dir.path(), vec![claude_proc(10, "/proj")]);
        let list = detector.scan(ms(now) + 1000);
        let waiting = list.iter().find(|l| l.state == LiveState::Waiting).unwrap();
        assert_eq!(waiting.session_id, expected_session_id(&detector, &side, "7c1"));
    }

    #[test]
    fn resumed_session_does_not_inherit_a_previous_wait() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "a.jsonl", "a", "/proj", true, now);
        let mut detector = claim_detector(dir.path(), vec![claude_proc(11, "/proj")]);
        let first = detector.scan(ms(now));
        assert_eq!(first[0].state, LiveState::Waiting);
        assert_eq!(first[0].since, Some(ms(now)));

        detector.scanner = Box::new(FakeProcessScanner::new(vec![]));
        assert!(detector.scan(ms(now) + 601_000).is_empty());

        let resumed = now + Duration::from_secs(900);
        write_claude_session(dir.path(), "a.jsonl", "a", "/proj", true, resumed);
        detector.scanner = Box::new(FakeProcessScanner::new(vec![claude_proc(12, "/proj")]));
        let next = detector.scan(ms(resumed));
        assert_eq!(next[0].session_id, first[0].session_id);
        assert_eq!(next[0].state, LiveState::Waiting);
        assert_eq!(next[0].since, Some(ms(resumed)));
        assert_eq!(detector.scan(ms(resumed) + 2000)[0].since, next[0].since);
    }

    #[test]
    fn lone_nested_process_belongs_to_the_waiting_child() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, now);
        let child = write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub/", true,
                                         now - Duration::from_secs(30));
        for cwd in ["/proj/sub", "/proj/sub/src"] {
            let mut detector = claim_detector(dir.path(), vec![claude_proc(11, cwd)]);
            let list = detector.scan(ms(now));
            let id = expected_session_id(&detector, &child, "inner");
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].session_id, id, "{list:?}");
            assert_eq!(list[0].state, LiveState::Waiting);
            assert_eq!(list[0].process.as_ref().unwrap().pid, 11);
        }
    }

    fn process_with_resume(pid: u32, cwd: &str, start: SystemTime, resume: Option<ResumeTarget>) -> ProcessInfo {
        let mut process = started_process(pid, cwd, start);
        process.resume = resume;
        process
    }

    #[test]
    fn finished_chat_waits_for_first_write_when_process_is_new() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "old.jsonl", "old", "/proj", false,
                             now - Duration::from_secs(3600));
        let process = process_with_resume(21, "/proj", now, None);
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now) + 1000);
        assert!(list.is_empty(), "a new non-resume process must not wake the finished chat: {list:?}");
    }

    // One Claude process often has several transcripts at once: the main chat and the
    // sidechain files of its subagents, all in the same folder. The newest claims the
    // process. Every other one is part of the same running work, so it must never read
    // Done with "process terminated or not found" while that process runs.
    #[test]
    fn a_running_main_chat_or_sidechain_is_never_listed_as_done() {
        for (main_age, side_age) in [(60u64, 5u64), (5, 60)] {
            let dir = tempdir().unwrap();
            let now = SystemTime::now();
            let main = write_claude_session(dir.path(), "main.jsonl", "main", "/proj", false,
                                            now - Duration::from_secs(main_age));
            let side = write_claude_session(dir.path(), "agent-side.jsonl", "side", "/proj", false,
                                            now - Duration::from_secs(side_age));
            let process = started_process(31, "/proj", now - Duration::from_secs(600));
            let mut detector = claim_detector(dir.path(), vec![process]);
            let list = detector.scan(ms(now));
            for live in &list {
                assert_ne!(live.state, LiveState::Done,
                           "main {main_age}s side {side_age}s: a chat of the running process reads Done: {list:?}");
            }
            let newest_id = expected_session_id(&detector, if side_age < main_age { &side } else { &main },
                                                if side_age < main_age { "side" } else { "main" });
            let owner = list.iter().find(|live| live.session_id == newest_id)
                .unwrap_or_else(|| panic!("the newest transcript is missing: {list:?}"));
            assert_eq!(owner.process.as_ref().map(|p| p.pid), Some(31), "{list:?}");
            assert_eq!(owner.state, LiveState::Working, "{list:?}");
        }
    }

    #[test]
    fn two_running_sidechains_are_never_listed_as_done() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "main.jsonl", "main", "/proj", false,
                             now - Duration::from_secs(90));
        write_claude_session(dir.path(), "agent-a.jsonl", "side-a", "/proj", false,
                             now - Duration::from_secs(30));
        let side_b = write_claude_session(dir.path(), "agent-b.jsonl", "side-b", "/proj", false,
                                          now - Duration::from_secs(5));
        let process = started_process(32, "/proj", now - Duration::from_secs(600));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        for live in &list {
            assert_ne!(live.state, LiveState::Done,
                       "a chat of the running process reads Done: {list:?}");
        }
        let newest_id = expected_session_id(&detector, &side_b, "side-b");
        let owner = list.iter().find(|live| live.session_id == newest_id)
            .unwrap_or_else(|| panic!("the newest transcript is missing: {list:?}"));
        assert_eq!(owner.process.as_ref().map(|p| p.pid), Some(32), "{list:?}");
    }

    #[test]
    fn a_running_subagent_is_tied_to_the_process_of_its_parent_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let paths = claude_folder(dir.path(), &[("parent", 30)], now);
        let project = dir.path().join("projects/-proj");
        let subagent = write_claude_subagent(&project, "parent", "agent-one", now - Duration::from_secs(5));
        claude_status(dir.path(), 41, "parent", start, "busy");
        // A second window in the same folder already has a status file, but no transcript yet.
        claude_status(dir.path(), 42, "empty", start, "busy");
        let mut detector = claim_detector(
            &dir.path().join("projects"),
            vec![started_process(41, "/proj", start), started_process(42, "/proj", start)],
        );
        let subagent_id = expected_session_id(&detector, &subagent, "agent-one");
        let parent_id = expected_session_id(&detector, &paths[0], "parent");
        let list = detector.scan(ms(now));
        let subagent_row = list.iter().find(|live| live.session_id == subagent_id)
            .unwrap_or_else(|| panic!("subagent missing: {list:?}"));
        assert_eq!(subagent_row.state, LiveState::Working, "{list:?}");
        assert_eq!(subagent_row.process.as_ref().map(|p| p.pid), Some(41), "{list:?}");
        let parent_row = list.iter().find(|live| live.session_id == parent_id)
            .unwrap_or_else(|| panic!("parent missing: {list:?}"));
        assert_ne!(parent_row.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn a_subagent_is_not_done_when_its_parent_chat_is_open_twice() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        claude_folder(dir.path(), &[("parent", 30)], now);
        let project = dir.path().join("projects/-proj");
        let subagent = write_claude_subagent(&project, "parent", "agent-one", now - Duration::from_secs(5));
        claude_status(dir.path(), 41, "parent", start, "busy");
        claude_status(dir.path(), 42, "parent", start, "idle");
        for pids in [[41, 42], [42, 41]] {
            let processes = pids.map(|pid| started_process(pid, "/proj", start)).to_vec();
            let mut detector = claim_detector(&dir.path().join("projects"), processes);
            assert_eq!(seen(&mut detector, &subagent, "agent-one", now), Some((LiveState::Working, Some(41))), "{pids:?}");
        }
    }

    #[test]
    fn a_fresh_subagent_is_working_whatever_the_parent_status_is_and_done_when_it_is_gone() {
        for status in ["busy", "idle", "waiting"] {
            let dir = tempdir().unwrap();
            let now = SystemTime::now();
            let start = now - Duration::from_secs(300);
            claude_folder(dir.path(), &[("parent", 30)], now);
            let project = dir.path().join("projects/-proj");
            let subagent = write_claude_subagent(&project, "parent", "agent-one", now - Duration::from_secs(5));
            claude_status(dir.path(), 41, "parent", start, status);
            let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
            assert_eq!(seen(&mut detector, &subagent, "agent-one", now), Some((LiveState::Working, Some(41))), "{status}");
            detector.scanner = Box::new(FakeProcessScanner::new(vec![]));
            assert_eq!(seen(&mut detector, &subagent, "agent-one", now), Some((LiveState::Done, None)), "{status}");
        }
    }


    #[test]
    fn a_subagents_own_waiting_record_does_not_count() {
        for pids in [vec![41], vec![41, 42]] {
            let dir = tempdir().unwrap();
            let now = SystemTime::now();
            let start = now - Duration::from_secs(300);
            claude_folder(dir.path(), &[("parent", 30)], now);
            let project = dir.path().join("projects/-proj");
            let subagent = write_claude_subagent(&project, "parent", "agent-one", now - Duration::from_secs(5));
            add_text(&subagent, "{\"type\":\"permission_prompt\"}\n", now - Duration::from_secs(5));
            for pid in &pids {
                claude_status(dir.path(), *pid, "parent", start, "busy");
            }
            let processes = pids.iter().map(|pid| started_process(*pid, "/proj", start)).collect();
            let mut detector = claim_detector(&dir.path().join("projects"), processes);
            assert_eq!(
                seen(&mut detector, &subagent, "agent-one", now),
                Some((LiveState::Working, Some(41))),
                "a subagent's own prompt record must not count: {pids:?}"
            );
        }
    }

    #[test]
    fn a_quiet_subagent_has_no_row_while_its_parent_goes_on() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(900);
        claude_folder(dir.path(), &[("parent", 5)], now);
        let project = dir.path().join("projects/-proj");
        let subagent = write_claude_subagent(&project, "parent", "agent-one", now - Duration::from_secs(180));
        claude_status(dir.path(), 41, "parent", start, "busy");
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        assert_eq!(
            seen(&mut detector, &subagent, "agent-one", now),
            None,
            "a subagent quiet past the idle line has no row of its own"
        );
    }

    #[test]
    fn only_a_fresh_subagent_is_listed_and_it_is_working() {
        for (status, parent_state) in [
            ("busy", LiveState::Working),
            ("idle", LiveState::Idle),
            ("waiting", LiveState::Waiting),
        ] {
            let dir = tempdir().unwrap();
            let now = SystemTime::now();
            let start = now - Duration::from_secs(300);
            let paths = claude_folder(dir.path(), &[("parent", 30)], now);
            let project = dir.path().join("projects/-proj");
            let ages = [5, 200, 600, 172_800];
            let agents = ["agent-fresh", "agent-quiet", "agent-ten-minutes", "agent-old"];
            let subagents = ages.iter().zip(agents).map(|(age, agent)| {
                write_claude_subagent(&project, "parent", agent, now - Duration::from_secs(*age))
            }).collect::<Vec<_>>();
            claude_status(dir.path(), 41, "parent", start, status);
            let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
            let parent_id = expected_session_id(&detector, &paths[0], "parent");
            let subagent_ids = subagents.iter().zip(agents).map(|(path, agent)| expected_session_id(&detector, path, agent)).collect::<Vec<_>>();
            let list = detector.scan(ms(now));
            assert_eq!(list.len(), 2, "{status}: only the parent and the fresh subagent have rows: {list:?}");
            let parent_row = list.iter().find(|live| live.session_id == parent_id)
                .unwrap_or_else(|| panic!("parent missing: {list:?}"));
            assert_eq!(parent_row.state, parent_state, "{status}");
            assert_eq!(parent_row.process.as_ref().map(|p| p.pid), Some(41), "{status}");
            let fresh_row = list.iter().find(|live| live.session_id == subagent_ids[0])
                .unwrap_or_else(|| panic!("fresh subagent missing: {list:?}"));
            assert_eq!(fresh_row.state, LiveState::Working, "{status}");
            assert_eq!(fresh_row.process.as_ref().map(|p| p.pid), Some(41), "{status}");
            for id in &subagent_ids[1..] {
                assert!(!list.iter().any(|live| live.session_id == id.as_str()), "{status}: quiet subagent listed: {list:?}");
            }
        }
    }

    #[test]
    fn a_subagent_with_its_answer_is_not_working() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        claude_folder(dir.path(), &[("parent", 30)], now);
        claude_status(dir.path(), 41, "parent", start, "idle");
        let subagent = write_claude_subagent(&dir.path().join("projects/-proj"), "parent", "agent-one", now);
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        // What Claude Code 2.1.358 wrote, one after the other. The note came behind the answer in one of seven.
        let call = r#"{"type":"assistant","message":{"role":"assistant","content":[],"stop_reason":"tool_use"}}"#;
        let result = r#"{"type":"user","message":{"role":"user","content":[]}}"#;
        let note = r#"{"type":"attachment","attachment":{"type":"prompt_snapshot"}}"#;
        let answer = r#"{"type":"assistant","message":{"role":"assistant","content":[],"stop_reason":"end_turn"}}"#;
        let working = Some((LiveState::Working, Some(41)));
        for (line, expected) in [
            (call, working), (result, working), (note, working), (answer, None), (note, None),
            // The parent can send it another message.
            (result, working), (answer, None),
        ] {
            let mut text = fs::read_to_string(&subagent).unwrap();
            text.push_str(line);
            text.push('\n');
            fs::write(&subagent, text).unwrap();
            assert_eq!(seen(&mut detector, &subagent, "agent-one", now), expected, "after {line}");
        }
    }

    #[test]
    fn a_subagent_left_by_a_killed_window_is_not_working_when_the_chat_is_resumed() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let wrote = now - Duration::from_secs(20);
        claude_folder(dir.path(), &[("parent", 20)], now);
        let subagent = write_claude_subagent(&dir.path().join("projects/-proj"), "parent", "agent-one", wrote);
        let resumed = now - Duration::from_secs(5);
        let older = now - Duration::from_secs(300);
        claude_status(dir.path(), 41, "parent", older, "busy");
        claude_status(dir.path(), 42, "parent", resumed, "waiting");
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(42, "/proj", resumed)]);
        assert_eq!(seen(&mut detector, &subagent, "agent-one", now), None);
        // While the window that started it is open too, it can still be at work.
        detector.scanner = Box::new(FakeProcessScanner::new(vec![
            started_process(41, "/proj", older),
            started_process(42, "/proj", resumed),
        ]));
        assert_eq!(seen(&mut detector, &subagent, "agent-one", now).map(|(state, _)| state), Some(LiveState::Working));
    }

    #[test]
    fn a_subagent_without_its_parent_uses_the_old_done_window() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        claude_folder(dir.path(), &[("parent", 30)], now);
        let project = dir.path().join("projects/-proj");
        let ages = [5, 600, 960, 172_800];
        let agents = ["agent-fresh", "agent-ten-minutes", "agent-past-window", "agent-old"];
        let subagents = ages.iter().zip(agents).map(|(age, agent)| {
            write_claude_subagent(&project, "parent", agent, now - Duration::from_secs(*age))
        }).collect::<Vec<_>>();
        let mut detector = claim_detector(&dir.path().join("projects"), vec![]);
        detector.config.active_window_secs = 900;
        let subagent_ids = subagents.iter().zip(agents).map(|(path, agent)| expected_session_id(&detector, path, agent)).collect::<Vec<_>>();
        let list = detector.scan(ms(now));
        for id in &subagent_ids[..2] {
            let row = list.iter().find(|live| live.session_id == id.as_str())
                .unwrap_or_else(|| panic!("subagent inside the old window missing: {list:?}"));
            assert_eq!(row.state, LiveState::Done, "{list:?}");
            assert_eq!(row.process.as_ref().map(|p| p.pid), None, "{list:?}");
        }
        for id in &subagent_ids[2..] {
            assert!(!list.iter().any(|live| live.session_id == id.as_str()), "subagent past the old window listed: {list:?}");
        }
    }

    #[test]
    fn a_running_codex_child_chat_is_never_listed_as_done() {
        for (parent_age, child_age) in [(60u64, 5u64), (5, 60)] {
            let dir = tempdir().unwrap();
            let now = SystemTime::now();
            let parent = write_codex_session(dir.path(), "parent.jsonl", "codex-parent", "/proj",
                                             now - Duration::from_secs(parent_age));
            let child = write_codex_session(dir.path(), "child.jsonl", "codex-child", "/proj",
                                            now - Duration::from_secs(child_age));
            let mut process = started_process(33, "/proj", now - Duration::from_secs(600));
            process.binary = "codex".to_string();
            let mut detector = codex_claim_detector(dir.path(), vec![process]);
            let list = detector.scan(ms(now));
            for live in &list {
                assert_ne!(live.state, LiveState::Done,
                           "parent {parent_age}s child {child_age}s: a chat of the running process reads Done: {list:?}");
            }
            let newest_id = expected_codex_session_id(&detector, if child_age < parent_age { &child } else { &parent },
                                                      if child_age < parent_age { "codex-child" } else { "codex-parent" });
            let owner = list.iter().find(|live| live.session_id == newest_id)
                .unwrap_or_else(|| panic!("the newest transcript is missing: {list:?}"));
            assert_eq!(owner.process.as_ref().map(|p| p.pid), Some(33), "{list:?}");
        }
    }

    #[test]
    fn the_follower_of_a_clear_is_never_listed_as_done() {
        // /clear ends one transcript and the same process goes on in a new one. The follower
        // owns the process. The cleared chat is honestly finished, whatever the list does with it.
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "old.jsonl", "old", "/proj", false,
                             now - Duration::from_secs(30));
        let follower = write_claude_session(dir.path(), "new.jsonl", "new", "/proj", false,
                                            now - Duration::from_secs(5));
        let process = started_process(34, "/proj", now - Duration::from_secs(600));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        let follower_id = expected_session_id(&detector, &follower, "new");
        let owner = list.iter().find(|live| live.session_id == follower_id)
            .unwrap_or_else(|| panic!("the follower is missing: {list:?}"));
        assert_eq!(owner.process.as_ref().map(|p| p.pid), Some(34), "{list:?}");
        assert_ne!(owner.state, LiveState::Done, "{list:?}");
    }

    #[test]
    fn quiet_prompt_process_stays_after_days() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "old.jsonl", "old", "/proj", false,
                             now - Duration::from_secs(2 * 24 * 3600));
        let process = process_with_resume(22, "/proj", now - Duration::from_secs(3 * 24 * 3600), None);
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].state, LiveState::Idle);
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(22));
    }

    #[test]
    fn exact_child_folder_blocks_the_finished_parent_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let parent = write_claude_session(dir.path(), "parent.jsonl", "parent", "/proj", false,
                                          now - Duration::from_secs(60));
        write_claude_session(dir.path(), "child.jsonl", "child", "/proj/sub", false,
                             now - Duration::from_secs(3600));
        let process = process_with_resume(23, "/proj/sub", now - Duration::from_secs(120), None);
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        let parent_id = expected_session_id(&detector, &parent, "parent");
        assert!(
            list.iter().all(|live| live.process.as_ref().map(|p| p.pid) != Some(23)),
            "the parent must not take the exact child folder process: {list:?}"
        );
        assert!(
            list.iter().find(|live| live.session_id == parent_id)
                .is_none_or(|live| live.state == LiveState::Done),
            "the recent parent may be shown Done but never running: {list:?}"
        );
    }

    #[test]
    fn parent_folder_can_take_the_process_when_no_child_chat_exists() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let parent = write_claude_session(dir.path(), "parent.jsonl", "parent", "/proj", false,
                                          now - Duration::from_secs(60));
        let process = process_with_resume(24, "/proj/sub", now - Duration::from_secs(120), None);
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_session_id(&detector, &parent, "parent"));
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(24));
    }

    #[test]
    fn generic_resume_can_claim_a_finished_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "old.jsonl", "old", "/proj", false,
                             now - Duration::from_secs(3600));
        let process = process_with_resume(25, "/proj", now, Some(ResumeTarget::Any));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now) + 1000);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(25));
    }

    #[test]
    fn resume_session_id_selects_only_that_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let target = write_claude_session(dir.path(), "target.jsonl", "target-id", "/proj", false,
                                          now - Duration::from_secs(7200));
        write_claude_session(dir.path(), "decoy.jsonl", "decoy-id", "/proj", false,
                             now - Duration::from_secs(3600));
        let process = process_with_resume(
            26,
            "/proj",
            now,
            Some(ResumeTarget::Session("target-id".to_string())),
        );
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now) + 1000);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_session_id(&detector, &target, "target-id"));
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(26));

        let wrong = process_with_resume(
            27,
            "/proj",
            now,
            Some(ResumeTarget::Session("somebody-else".to_string())),
        );
        let mut detector = claim_detector(dir.path(), vec![wrong]);
        assert!(detector.scan(ms(now) + 1000).is_empty());
    }

    #[test]
    fn resume_transcript_path_selects_only_that_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let target = write_claude_session(dir.path(), "target.jsonl", "target-id", "/proj", false,
                                          now - Duration::from_secs(7200));
        write_claude_session(dir.path(), "decoy.jsonl", "decoy-id", "/proj", false,
                             now - Duration::from_secs(3600));
        let process = process_with_resume(
            28,
            "/proj",
            now,
            Some(ResumeTarget::TranscriptPath(target.to_string_lossy().into_owned())),
        );
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now) + 1000);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_session_id(&detector, &target, "target-id"));
    }

    fn write_codex_session(
        dir: &Path,
        file_name: &str,
        session_id: &str,
        cwd: &str,
        mtime: SystemTime,
    ) -> PathBuf {
        let path = dir.join(file_name);
        fs::write(
            &path,
            format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{session_id}\",\"cwd\":\"{cwd}\"}}}}\n"),
        ).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(mtime).unwrap();
        path
    }

    fn codex_claim_detector(dir: &Path, procs: Vec<ProcessInfo>) -> LiveDetector {
        let mut roots = HashMap::new();
        roots.insert("codex-cli".to_string(), dir.to_path_buf());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 600,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        LiveDetector::new(config, Box::new(FakeProcessScanner::new(procs)))
    }

    fn expected_codex_session_id(detector: &LiveDetector, path: &Path, native_id: &str) -> String {
        let agent = detector
            .known_agents
            .iter()
            .find(|a| a.agent_id == "codex-cli")
            .unwrap()
            .clone();
        contract_session_id(&agent, path, native_id, Some(&detector.config.history_roots), &mut Default::default())
    }

    #[test]
    fn codex_resume_session_id_selects_only_that_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let target = write_codex_session(dir.path(), "target.jsonl", "codex-target", "/proj",
                                         now - Duration::from_secs(7200));
        write_codex_session(dir.path(), "decoy.jsonl", "codex-decoy", "/proj",
                            now - Duration::from_secs(3600));
        let mut process = started_process(29, "/proj", now);
        process.binary = "codex".to_string();
        process.resume = Some(ResumeTarget::Session("codex-target".to_string()));
        let mut detector = codex_claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now) + 1000);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_codex_session_id(&detector, &target, "codex-target"));
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(29));
    }

    #[test]
    fn documented_resume_forms_are_understood() {
        let cmd = |parts: &[&str]| parts.iter().map(|part| OsString::from(*part)).collect::<Vec<_>>();
        assert_eq!(claude_resume_target(&cmd(&["--continue"])), Some(ResumeTarget::Any));
        assert_eq!(claude_resume_target(&cmd(&["-c"])), Some(ResumeTarget::Any));
        assert_eq!(claude_resume_target(&cmd(&["--resume"])), None);
        assert_eq!(claude_resume_target(&cmd(&["-r"])), None);
        assert_eq!(claude_resume_target(&cmd(&["--resume="])), None);
        assert_eq!(claude_resume_target(&cmd(&["-r", "abc"])), Some(ResumeTarget::Session("abc".to_string())));
        assert_eq!(claude_resume_target(&cmd(&["--resume=abc"])), Some(ResumeTarget::Session("abc".to_string())));
        assert_eq!(
            claude_resume_target(&cmd(&["--resume", "/tmp/session.jsonl"])),
            Some(ResumeTarget::TranscriptPath("/tmp/session.jsonl".to_string())),
        );
        assert_eq!(codex_resume_target(&cmd(&["resume"])), None);
        assert_eq!(codex_resume_target(&cmd(&["resume", "--all"])), None);
        assert_eq!(codex_resume_target(&cmd(&["resume", "--include-non-interactive"])), None);
        assert_eq!(codex_resume_target(&cmd(&["resume", "--last"])), Some(ResumeTarget::Any));
        assert_eq!(codex_resume_target(&cmd(&["resume", "--last", "go on"])), Some(ResumeTarget::Any));
        assert_eq!(codex_resume_target(&cmd(&["resume", "abc"])), Some(ResumeTarget::Session("abc".to_string())));
        assert_eq!(codex_resume_target(&cmd(&["exec", "resume", "abc"])), Some(ResumeTarget::Session("abc".to_string())));
        assert_eq!(codex_resume_target(&cmd(&["e", "resume", "abc"])), Some(ResumeTarget::Session("abc".to_string())));
        assert_eq!(codex_resume_target(&cmd(&["-m", "x", "exec", "resume this"])), None);
        assert_eq!(codex_resume_target(&cmd(&["exec the plan"])), None);
        assert!(codex_may_exec(&cmd(&["--enable", "x", "exec", "a prompt"])));
        assert!(codex_may_exec(&cmd(&["--oss", "--local-provider", "ollama", "exec", "a prompt"])));
        assert!(codex_may_exec(&cmd(&["exec", "resume", "some-name"])));
        assert!(codex_may_exec(&cmd(&["--enable", "exec"])), "an unknown option's value counts wherever it stands");
        assert!(codex_may_exec(&cmd(&["e"])));
        assert!(codex_may_exec(&cmd(&["review"])));
        assert!(!codex_may_exec(&cmd(&["--", "exec"])));
        assert!(!codex_may_exec(&cmd(&["execution"])));
        assert_eq!(
            codex_resume_target(&cmd(&["-c", "model=x", "resume", "abc"])),
            Some(ResumeTarget::Session("abc".to_string())),
        );
    }

    fn started_process(pid: u32, cwd: &str, start: SystemTime) -> ProcessInfo {
        let mut process = claude_proc(pid, cwd);
        process.started_at = Some(ms(start) / 1000 * 1000);
        process
    }

    #[test]
    fn same_project_wait_keeps_the_earlier_process_in_either_scan_order() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let older = started_process(11, "/proj", now - Duration::from_secs(2700));
        let newer = started_process(12, "/proj", now - Duration::from_secs(300));
        for (first, second) in [("a.jsonl", "b.jsonl"), ("b.jsonl", "a.jsonl")] {
            let wait = write_claude_session(dir.path(), first, "wait", "/proj", true,
                                            now - Duration::from_secs(900));
            let work = write_claude_session(dir.path(), second, "work", "/proj", false, now);
            for procs in [vec![older.clone(), newer.clone()], vec![newer.clone(), older.clone()]] {
                let mut detector = claim_detector(dir.path(), procs);
                let list = detector.scan(ms(now));
                assert_eq!(list.len(), 2, "{list:?}");
                assert_eq!(list[0].session_id, expected_session_id(&detector, &work, "work"));
                assert_eq!(list[0].process.as_ref().unwrap().pid, 12);
                assert_eq!(list[1].session_id, expected_session_id(&detector, &wait, "wait"));
                assert_eq!(list[1].state, LiveState::Waiting);
                assert_eq!(list[1].process.as_ref().unwrap().pid, 11);
            }
        }
    }

    #[test]
    fn resumed_session_is_live_before_its_first_write() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = write_claude_session(dir.path(), "a.jsonl", "resumed", "/proj", false,
                                        now - Duration::from_secs(86_400));
        let process = process_with_resume(11, "/proj", now, Some(ResumeTarget::Any));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_session_id(&detector, &path, "resumed"));
        assert_eq!(list[0].state, LiveState::Idle);
        assert_eq!(list[0].process.as_ref().unwrap().pid, 11);
    }

    #[test]
    fn resumed_inner_session_keeps_its_process_beside_an_active_parent() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, now);
        let child = write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub", true,
                                         now - Duration::from_secs(2000));
        let mut detector = claim_detector(dir.path(), vec![
            process_with_resume(11, "/proj/sub", now, Some(ResumeTarget::Any)),
            started_process(12, "/proj", now - Duration::from_secs(60)),
        ]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 2, "{list:?}");
        assert_eq!(list[0].process.as_ref().unwrap().pid, 12);
        assert_eq!(list[1].session_id, expected_session_id(&detector, &child, "inner"));
        assert_eq!(list[1].process.as_ref().unwrap().pid, 11);
    }

    #[test]
    fn resumed_inner_session_keeps_its_lone_process_when_the_parent_exits() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let outer = write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, now);
        let child = write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub", true,
                                         now - Duration::from_secs(2000));
        let inner = process_with_resume(11, "/proj/sub", now - Duration::from_secs(5), Some(ResumeTarget::Any));
        let parent = started_process(12, "/proj", now - Duration::from_secs(60));
        let mut detector = claim_detector(dir.path(), vec![inner.clone(), parent]);
        let id = expected_session_id(&detector, &child, "inner");
        let first = detector.scan(ms(now));
        assert_eq!(first.len(), 2);
        assert_eq!(first[1].session_id, id);
        assert_eq!(first[1].process.as_ref().unwrap().pid, 11);

        // Nothing else changed. The parent's last write still looks recent.
        detector.scanner = Box::new(FakeProcessScanner::new(vec![inner]));
        for seconds in [2, 4] {
            let list = detector.scan(ms(now) + seconds * 1000);
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].session_id, id, "{list:?}");
            assert_eq!(list[0].state, LiveState::Waiting);
            assert_eq!(list[0].since, first[1].since);
        }

        // A different process can reuse a PID. With no resume sign it belongs to neither chat.
        let replacement = started_process(11, "/proj/sub", now - Duration::from_secs(1));
        detector.scanner = Box::new(FakeProcessScanner::new(vec![replacement]));
        let list = detector.scan(ms(now) + 6000);
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_session_id(&detector, &outer, "outer"));
        assert!(list[0].process.is_none(), "{list:?}");
    }

    #[test]
    fn a_new_parent_write_does_not_take_a_child_folder_process() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub", true,
                             now - Duration::from_secs(2000));
        let mut detector = claim_detector(dir.path(), vec![started_process(11, "/proj/sub", now)]);
        assert!(detector.scan(ms(now)).is_empty());
        let next = now + Duration::from_secs(2);
        let outer = write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, next);
        let list = detector.scan(ms(next));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].session_id, expected_session_id(&detector, &outer, "outer"));
        assert!(list[0].process.is_none(), "{list:?}");
    }

    #[test]
    fn a_scan_of_many_transcripts_looks_for_the_agents_once() {
        let home = crate::archive_api::testkit::tmp();
        let projects = home.path().join(".claude/projects");
        let mut detector = LiveDetector::new(LiveDetectorConfig::default(), Box::new(FakeProcessScanner::new(vec![])));
        // Only the invented home, never the real one.
        detector.known_agents.retain(|a| a.agent_id == "claude-code");
        detector.known_agents[0].history_patterns = vec![projects.join("*/*.jsonl").to_string_lossy().into_owned()];
        let now = SystemTime::now();
        let mut expected = Vec::new();
        for n in 0..30 {
            let dir = projects.join(format!("p{}", n % 3));
            fs::create_dir_all(&dir).unwrap();
            // Old transcripts are read too, although only the recent ones are shown.
            let age = Duration::from_secs(if n < 5 { 60 } else { 86_400 * n });
            let id = format!("s{n}");
            let file = write_claude_session(&dir, &format!("{id}.jsonl"), &id, "/proj", false, now - age);
            if n < 5 {
                expected.push(expected_session_id(&detector, &file, &id));
            }
        }
        crate::importer::DISCOVERIES.with(|n| n.set(0));
        let mut shown: Vec<_> = detector.scan(ms(now)).into_iter().map(|l| l.session_id).collect();
        shown.sort();
        expected.sort();
        assert_eq!(shown, expected);
        assert_eq!(crate::importer::DISCOVERIES.with(|n| n.get()), 1);
    }

    #[test]
    fn same_second_and_coarse_file_times_do_not_rule_out_the_closest_project() {
        let dir = tempdir().unwrap();
        let start = UNIX_EPOCH + Duration::from_secs(1_800_000_001);
        let now = start + Duration::from_millis(900);
        write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, now);
        for time in [start + Duration::from_millis(200), start - Duration::from_secs(1)] {
            let child = write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub", true, time);
            let mut detector = claim_detector(dir.path(), vec![started_process(11, "/proj/sub", start)]);
            let list = detector.scan(ms(now));
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!(list[0].session_id, expected_session_id(&detector, &child, "inner"));
        }
    }

    #[test]
    fn exact_nested_chat_blocks_the_parent_from_taking_a_later_process() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let outer = write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, now);
        write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub", true,
                             now - Duration::from_secs(2000));
        let process = started_process(11, "/proj/sub", now - Duration::from_secs(60));
        let mut detector = claim_detector(dir.path(), vec![process]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].session_id, expected_session_id(&detector, &outer, "outer"));
        assert_eq!(list[0].state, LiveState::Done);
        assert!(list[0].process.is_none(), "{list:?}");
    }

    #[test]
    fn nested_project_keeps_its_waiting_process() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "a.jsonl", "outer", "/proj", false, now);
        let child = write_claude_session(dir.path(), "b.jsonl", "inner", "/proj/sub", true,
                                         now - Duration::from_secs(30));
        for procs in [
            vec![claude_proc(11, "/proj/sub"), claude_proc(12, "/proj")],
            vec![claude_proc(12, "/proj"), claude_proc(11, "/proj/sub")],
        ] {
            let mut detector = claim_detector(dir.path(), procs);
            let list = detector.scan(ms(now));
            let id = expected_session_id(&detector, &child, "inner");
            assert!(list.iter().any(|l| l.session_id == id && l.state == LiveState::Waiting
                && l.process.as_ref().map(|p| p.pid) == Some(11)), "{list:?}");
        }
    }

    // ---- real process scanner proof ---------------------------------------------------------

    #[cfg(unix)]
    struct ChildGuard(std::process::Child);

    #[cfg(unix)]
    impl ChildGuard {
        fn id(&self) -> u32 {
            self.0.id()
        }

        fn end(mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[cfg(unix)]
    fn scan_for_pid_with_rule(
        scanner: &SysinfoProcessScanner,
        rule: &ProcessMatchRule,
        pid: u32,
    ) -> Option<ProcessInfo> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Some(found) = scanner.scan(std::slice::from_ref(rule)).into_iter().find(|p| p.pid == pid) {
                return Some(found);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    fn scan_for_pid(scanner: &SysinfoProcessScanner, binary: &str, pid: u32) -> Option<ProcessInfo> {
        scan_for_pid_with_rule(scanner, &ProcessMatchRule::new(binary, Vec::new()), pid)
    }

    #[cfg(unix)]
    fn write_npm_script(root: &Path, package: &str, script_relative: &str) -> PathBuf {
        let script = root.join("node_modules").join(package).join(script_relative);
        fs::create_dir_all(script.parent().unwrap()).unwrap();
        fs::write(&script, b"").unwrap();
        script
    }

    #[cfg(unix)]
    fn spawn_compiled_sleep(dir: &Path, binary_name: &str, cwd: &Path) -> ChildGuard {
        let binary = compile_sleep_program(dir, binary_name);
        let child = std::process::Command::new(binary)
            .arg("30")
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        ChildGuard(child)
    }


    #[cfg(unix)]
    fn compile_sleep_program(dir: &Path, binary_name: &str) -> PathBuf {
        let source = dir.join(format!("{binary_name}.rs"));
        let built = dir.join(format!("{binary_name}.build"));
        let binary = dir.join(binary_name);
        fs::write(
            &source,
            r#"fn main() {
                // ARM_RUN: a program and its arguments, one per line, to start as a child first.
                if let Ok(run) = std::env::var("ARM_RUN") {
                    let mut words = run.lines();
                    let mut child = std::process::Command::new(words.next().unwrap());
                    let _ = child.args(words).env_remove("ARM_RUN").status();
                }
                std::thread::sleep(std::time::Duration::from_secs(30));
            }"#,
        ).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let output = std::process::Command::new(rustc)
            .arg("--edition=2021")
            .arg("--crate-name")
            .arg("arm_next_sleeper")
            .arg("-o")
            .arg(&built)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "test sleeper did not compile: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::rename(built, &binary).unwrap();
        binary
    }

    #[cfg(unix)]
    fn compile_tree_parent_program(dir: &Path, binary_name: &str) -> PathBuf {
        fs::create_dir_all(dir).unwrap();
        let source = dir.join(format!("{binary_name}-parent.rs"));
        let built = dir.join(format!("{binary_name}-parent.build"));
        let binary = dir.join(binary_name);
        fs::write(
            &source,
            r#"fn main() {
                let pid_file = std::env::var("ARM_PID_FILE").expect("pid file");
                let run = std::env::var("ARM_CHILD").expect("child command");
                let mut words = run.lines();
                let mut command = std::process::Command::new(words.next().expect("child program"));
                command.args(words);
                if let Ok(cwd) = std::env::var("ARM_CHILD_CWD") {
                    command.current_dir(cwd);
                }
                if let Ok(next) = std::env::var("ARM_NEXT") {
                    command.env("ARM_CHILD", next);
                } else {
                    command.env_remove("ARM_CHILD");
                }
                if let Ok(cwd) = std::env::var("ARM_NEXT_CWD") {
                    command.env("ARM_CHILD_CWD", cwd);
                } else {
                    command.env_remove("ARM_CHILD_CWD");
                }
                if let Ok(pid_file) = std::env::var("ARM_NEXT_PID_FILE") {
                    command.env("ARM_PID_FILE", pid_file);
                } else {
                    command.env_remove("ARM_PID_FILE");
                }
                command.env_remove("ARM_NEXT");
                command.env_remove("ARM_NEXT_CWD");
                command.env_remove("ARM_NEXT_PID_FILE");
                let mut child = command.spawn().expect("spawn child");
                std::fs::write(pid_file, child.id().to_string()).expect("write pid");
                let _ = child.wait();
            }"#,
        ).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let output = std::process::Command::new(rustc)
            .arg("--edition=2021")
            .arg("--crate-name")
            .arg("arm_tree_parent")
            .arg("-o")
            .arg(&built)
            .arg(&source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "tree parent did not compile: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        fs::rename(built, &binary).unwrap();
        binary
    }

    #[cfg(unix)]
    fn print_real_process_shape(label: &str, pid: u32) {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let mut sys = sysinfo::System::new();
            sys.refresh_processes_specifics(
                sysinfo::ProcessesToUpdate::All,
                true,
                live_process_refresh_kind(),
            );
            if let Some(process) = sys.process(sysinfo::Pid::from_u32(pid)) {
                eprintln!(
                    "{label}: name={:?} exe={:?} cmd={:?}",
                    process.name(),
                    process.exe(),
                    process.cmd()
                );
                return;
            }
            assert!(Instant::now() < deadline, "process {pid} did not appear for shape proof");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    fn python3_program() -> PathBuf {
        let versions = Path::new("/Library/Frameworks/Python.framework/Versions");
        if let Ok(entries) = fs::read_dir(versions) {
            let mut dirs = entries.filter_map(|entry| entry.ok().map(|e| e.path())).collect::<Vec<_>>();
            dirs.sort();
            dirs.reverse();
            for dir in dirs {
                let app_python = dir.join("Resources/Python.app/Contents/MacOS/Python");
                if app_python.is_file() {
                    return app_python;
                }
            }
        }
        ["/opt/homebrew/bin/python3", "/usr/local/bin/python3", "/usr/bin/python3"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("python3"))
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_the_working_folder_of_a_real_process() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let child = spawn_compiled_sleep(dir.path(), "claude", &project);
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "claude", child.id())
            .expect("the copied agent process must appear in the scan");
        let cwd = found.cwd.expect("the scanner must read the process working folder");
        assert_eq!(
            fs::canonicalize(&cwd).unwrap_or(cwd.clone()),
            fs::canonicalize(&project).unwrap()
        );
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_real_node_package_command_lines() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let cases = [
            ("claude", "@anthropic-ai/claude-code", "cli-wrapper.cjs"),
            ("codex", "@openai/codex", "bin/codex.js"),
            ("gemini", "@google/gemini-cli", "bundle/gemini.js"),
        ];
        let node = compile_sleep_program(dir.path(), "node");
        for (binary, package, script_relative) in cases {
            let entry = write_npm_script(dir.path(), package, script_relative);
            let child = std::process::Command::new(&node)
                .arg(&entry)
                .current_dir(&project)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let child = ChildGuard(child);
            print_real_process_shape("node-package-positive", child.id());
            let scanner = SysinfoProcessScanner::new();
            let rule = npm_process_rule(binary, package);
            let found = scan_for_pid_with_rule(&scanner, &rule, child.id())
                .unwrap_or_else(|| panic!("node running {package}/{script_relative} must match {binary}"));
            assert!(found.cwd.is_some(), "the matching process must carry its working folder");
            child.end();
        }
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_resolves_an_npm_entrypoint_symlink() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let package_root = dir.path().join("npm-global/lib");
        let entry = write_npm_script(&package_root, "@anthropic-ai/claude-code", "cli.js");
        let bin_dir = dir.path().join("npm-global/bin");
        fs::create_dir_all(&bin_dir).unwrap();
        let link = bin_dir.join("claude");
        std::os::unix::fs::symlink(&entry, &link).unwrap();
        let node = compile_sleep_program(dir.path(), "node");
        let child = std::process::Command::new(node)
            .arg(&link)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("node-npm-entrypoint", child.id());
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("claude", "@anthropic-ai/claude-code");
        let found = scan_for_pid_with_rule(&scanner, &rule, child.id())
            .expect("an npm bin symlink into the agent package must match");
        assert!(found.cwd.is_some());
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_an_npm_exec_process_title() {
        use std::os::unix::process::CommandExt;
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let node = compile_sleep_program(dir.path(), "node");
        let child = std::process::Command::new(node)
            .arg0("npm exec @openai/codex")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("node-npm-exec-title", child.id());
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("codex", "@openai/codex");
        let found = scan_for_pid_with_rule(&scanner, &rule, child.id())
            .expect("npm's own exec process title for the exact package must match");
        assert!(found.cwd.is_some());
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_keeps_the_resume_of_an_agent_started_by_npm_exec() {
        use std::os::unix::process::CommandExt;
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let script = write_npm_script(dir.path(), "@openai/codex", "bin/codex.js");
        let node = compile_sleep_program(dir.path(), "node");
        // npm writes its title over its own arguments, so only the child still has them whole.
        let npm = std::process::Command::new(&node)
            .arg0("npm exec @openai/codex resume abc")
            .env("ARM_RUN", format!("{}\n{}\nresume\nabc", node.display(), script.display()))
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let npm = ChildGuard(npm);
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("codex", "@openai/codex");
        let real = fs::canonicalize(&project).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = Vec::new();
        while Instant::now() < deadline {
            found = scanner.scan(std::slice::from_ref(&rule));
            found.retain(|p| p.cwd.as_deref() == Some(real.as_path()));
            if found.iter().any(|p| p.pid != npm.id()) {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for p in found.iter().filter(|p| p.pid != npm.id()) {
            unsafe { libc::kill(p.pid as i32, libc::SIGKILL) };
        }
        assert_eq!(found.len(), 1, "npm and the agent it started are one agent: {found:?}");
        assert_eq!(found[0].resume, Some(ResumeTarget::Session("abc".into())), "{found:?}");
        npm.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_never_counts_the_search_tools_inside_claude() {
        use std::os::unix::process::CommandExt;
        let dir = tempdir().unwrap();
        let versions = dir.path().join("home/.local/share/claude/versions");
        fs::create_dir_all(&versions).unwrap();
        let versioned = versions.join("2.1.358");
        fs::rename(compile_sleep_program(dir.path(), "versioned-claude"), &versioned).unwrap();
        let link = dir.path().join("claude");
        std::os::unix::fs::symlink(&versioned, &link).unwrap();
        let mut children = Vec::new();
        for program in [&versioned, &link] {
            for tool in ["ugrep", "bfs", "rg"] {
                let child = std::process::Command::new(program)
                    .arg0(tool)
                    .args(["-c", "word"])
                    .current_dir(dir.path())
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .spawn()
                    .unwrap();
                children.push(ChildGuard(child));
            }
        }
        let scanner = SysinfoProcessScanner::new();
        let mut rule = npm_process_rule("claude", "@anthropic-ai/claude-code");
        rule.install_paths = vec![".local/share/claude/versions".to_string()];
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let found = scanner.scan(std::slice::from_ref(&rule));
            assert!(
                found.iter().all(|p| children.iter().all(|c| c.id() != p.pid)),
                "a search that Claude runs from its own binary is not a second Claude: {found:?}"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        for child in &mut children {
            assert!(child.0.try_wait().unwrap().is_none(), "every search ran during the whole look");
        }
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_never_counts_another_npm_exec_package() {
        use std::os::unix::process::CommandExt;
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let node = compile_sleep_program(dir.path(), "node");
        let child = std::process::Command::new(node)
            .arg0("npm exec @openai/codex-cli")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("codex", "@openai/codex");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(std::slice::from_ref(&rule)).into_iter().all(|p| p.pid != child.id()),
                "another npm package with the same first letters is not this agent"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn only_npm_exec_titles_are_a_running_agent() {
        use std::os::unix::process::CommandExt;
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let node = compile_sleep_program(dir.path(), "node");
        let cases = [
            ("npm install @openai/codex", false),
            ("npm i @openai/codex", false),
            ("npm view @openai/codex", false),
            ("pnpm add @openai/codex", false),
            ("yarn add @openai/codex", false),
            ("bun add @openai/codex", false),
            ("npm exec cowsay @openai/codex", false),
            ("npm exec @openai/codex", true),
            ("npm x @openai/codex", true),
        ];
        let mut children = Vec::new();
        for (title, runs_package) in cases {
            let child = std::process::Command::new(&node)
                .arg0(title)
                .current_dir(&project)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            children.push((ChildGuard(child), title, runs_package));
        }
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("codex", "@openai/codex");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            let found: Vec<u32> = scanner.scan(std::slice::from_ref(&rule)).into_iter().map(|p| p.pid).collect();
            for (child, title, runs_package) in &children {
                assert_eq!(
                    found.contains(&child.0.id()),
                    *runs_package,
                    "process title {title:?} has the wrong live-agent meaning"
                );
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        for (child, title, _) in &mut children {
            assert!(child.0.try_wait().unwrap().is_none(), "process title {title:?} ended during the look");
        }
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_bun_and_deno_run_package_command_lines() {
        for runtime in ["bun", "deno"] {
            let dir = tempdir().unwrap();
            let project = dir.path().join("project");
            fs::create_dir(&project).unwrap();
            let entry = write_npm_script(dir.path(), "@anthropic-ai/claude-code", "cli-wrapper.cjs");
            let program = compile_sleep_program(dir.path(), runtime);
            let child = std::process::Command::new(program)
                .arg("run")
                .arg(&entry)
                .current_dir(&project)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let child = ChildGuard(child);
            print_real_process_shape(&format!("{runtime}-run-package-positive"), child.id());
            let scanner = SysinfoProcessScanner::new();
            let rule = npm_process_rule("claude", "@anthropic-ai/claude-code");
            scan_for_pid_with_rule(&scanner, &rule, child.id())
                .unwrap_or_else(|| panic!("{runtime} run inside @anthropic-ai/claude-code must match claude"));
            child.end();
        }
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_never_counts_a_bare_javascript_script_name() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let entry_dir = dir.path().join("entry");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&entry_dir).unwrap();
        let cases = [
            ("claude", "@anthropic-ai/claude-code", "cli.js"),
            ("codex", "@openai/codex", "codex.js"),
            ("claude", "@anthropic-ai/claude-code", "claude"),
        ];
        let node = compile_sleep_program(dir.path(), "node");
        for (binary, package, script_name) in cases {
            let entry = entry_dir.join(script_name);
            fs::write(&entry, b"").unwrap();
            let child = std::process::Command::new(&node)
                .arg(&entry)
                .current_dir(&project)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .unwrap();
            let child = ChildGuard(child);
            print_real_process_shape("node-bare-script-negative", child.id());
            let scanner = SysinfoProcessScanner::new();
            let rule = npm_process_rule(binary, package);
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                assert!(
                    scanner.scan(std::slice::from_ref(&rule)).into_iter().all(|p| p.pid != child.id()),
                    "a script only named {script_name} outside {package} is not the agent"
                );
                std::thread::sleep(Duration::from_millis(50));
            }
            child.end();
        }
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_never_counts_another_executable_in_the_native_install_folder() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let versions = dir.path().join("home/.local/share/claude/versions");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&versions).unwrap();
        let helper = compile_sleep_program(&versions, "helper");
        let child = std::process::Command::new(helper)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        let scanner = SysinfoProcessScanner::new();
        let mut rule = npm_process_rule("claude", "@anthropic-ai/claude-code");
        rule.install_paths = vec![".local/share/claude/versions".to_string()];
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(std::slice::from_ref(&rule)).into_iter().all(|p| p.pid != child.id()),
                "an executable in the install folder without a Claude or version name is not the agent"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_a_platform_binary_inside_the_agent_package() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let bin_dir = dir.path().join(
            "node_modules/@openai/codex/node_modules/@openai/codex-darwin-arm64/vendor/aarch64-apple-darwin/bin",
        );
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        let platform_binary = compile_sleep_program(&bin_dir, "codex-aarch64-apple-darwin");
        let child = std::process::Command::new(platform_binary)
            .arg("30")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("packaged-platform-binary", child.id());
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("codex", "@openai/codex");
        let found = scan_for_pid_with_rule(&scanner, &rule, child.id())
            .expect("a platform-named executable inside the agent package must match");
        assert!(found.cwd.is_some());
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_a_versioned_native_install_binary() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let versions = dir.path().join("home/.local/share/claude/versions");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&versions).unwrap();
        let built = compile_sleep_program(dir.path(), "versioned-claude");
        let versioned = versions.join("2.1.358");
        fs::rename(built, &versioned).unwrap();
        let child = std::process::Command::new(versioned)
            .arg("30")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("versioned-native-install", child.id());
        let scanner = SysinfoProcessScanner::new();
        let mut rule = npm_process_rule("claude", "@anthropic-ai/claude-code");
        rule.install_paths = vec![".local/share/claude/versions".to_string()];
        let found = scan_for_pid_with_rule(&scanner, &rule, child.id())
            .expect("a numeric version executable in the native install folder must match");
        assert!(found.cwd.is_some());
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_never_counts_another_tool_inside_the_agent_package() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let bin_dir = dir.path().join("node_modules/@openai/codex/vendor/bin");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&bin_dir).unwrap();
        let tool = compile_sleep_program(&bin_dir, "rg");
        let child = std::process::Command::new(tool)
            .arg("30")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("codex", "@openai/codex");
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(std::slice::from_ref(&rule)).into_iter().all(|p| p.pid != child.id()),
                "another tool only packaged with the agent is not the agent itself"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_reads_real_resume_arguments() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();

        let claude = compile_sleep_program(dir.path(), "claude");
        let child = std::process::Command::new(claude)
            .arg("--resume")
            .arg("target-id")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("claude-resume", child.id());
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "claude", child.id())
            .expect("the real claude-shaped resume process must be found");
        assert_eq!(found.resume, Some(ResumeTarget::Session("target-id".to_string())));
        child.end();

        let entry = write_npm_script(dir.path(), "@anthropic-ai/claude-code", "cli-wrapper.cjs");
        let node = compile_sleep_program(dir.path(), "node");
        let child = std::process::Command::new(node)
            .arg(&entry)
            .arg("--continue")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("node-claude-continue", child.id());
        let scanner = SysinfoProcessScanner::new();
        let rule = npm_process_rule("claude", "@anthropic-ai/claude-code");
        let found = scan_for_pid_with_rule(&scanner, &rule, child.id())
            .expect("the node wrapped claude continue process must be found");
        assert_eq!(found.resume, Some(ResumeTarget::Any));
        child.end();

        let codex = compile_sleep_program(dir.path(), "codex");
        let child = std::process::Command::new(codex)
            .arg("resume")
            .arg("codex-target")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("codex-resume", child.id());
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "codex", child.id())
            .expect("the real codex resume process must be found");
        assert_eq!(found.resume, Some(ResumeTarget::Session("codex-target".to_string())));
        child.end();
    }

    /// A Claude Code folder with chats in one project, each written so many seconds ago.
    fn claude_folder(dir: &Path, chats: &[(&str, u64)], now: SystemTime) -> Vec<PathBuf> {
        let project = dir.join("projects/-proj");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(dir.join("sessions")).unwrap();
        chats.iter().map(|(id, ago)| {
            write_claude_session(&project, &format!("{id}.jsonl"), id, "/proj", false, now - Duration::from_secs(*ago))
        }).collect()
    }

    /// A Claude Code subagent transcript in the folder shape version 2.1 writes: the parent chat id
    /// is the folder above `subagents`, while the records carry the subagent's own agent id.
    fn write_claude_subagent(project: &Path, parent: &str, agent: &str, mtime: SystemTime) -> PathBuf {
        let dir = project.join(parent).join("subagents");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(format!("{agent}.jsonl"));
        fs::write(
            &path,
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"{parent}\",\"isSidechain\":true,\"agentId\":\"{agent}\",\"cwd\":\"/proj\",\"timestamp\":\"2026-10-12T15:00:00Z\"}}\n"
            ),
        ).unwrap();
        let f = fs::OpenOptions::new().write(true).open(&path).unwrap();
        f.set_modified(mtime).unwrap();
        path
    }

    /// The file of Claude Code 2.1.358 for one of its processes, with the fields that are read.
    fn claude_status(dir: &Path, pid: u32, session: &str, started: SystemTime, status: &str) {
        fs::write(
            dir.join(format!("sessions/{pid}.json")),
            format!("{{\"pid\":{pid},\"sessionId\":\"{session}\",\"cwd\":\"/proj\",\"startedAt\":{},\"kind\":\"interactive\",\"status\":\"{status}\"}}", ms(started)),
        ).unwrap();
    }

    fn seen(detector: &mut LiveDetector, path: &Path, id: &str, now: SystemTime) -> Option<(LiveState, Option<u32>)> {
        let wanted = expected_session_id(detector, path, id);
        detector.scan(ms(now)).iter().find(|live| live.session_id == wanted)
            .map(|live| (live.state, live.process.as_ref().map(|p| p.pid)))
    }

    #[test]
    fn claude_waits_when_its_own_status_says_so() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let paths = claude_folder(dir.path(), &[("chat", 200)], now);
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        for (status, state) in [
            ("waiting", LiveState::Waiting),
            ("busy", LiveState::Working),
            ("idle", LiveState::Idle),
            ("something new", LiveState::Idle),
        ] {
            claude_status(dir.path(), 41, "chat", start, status);
            assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((state, Some(41))), "{status}");
        }
        // An answer that is finished is not work, however fresh the last write is.
        claude_folder(dir.path(), &[("chat", 1)], now);
        claude_status(dir.path(), 41, "chat", start, "idle");
        assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((LiveState::Idle, Some(41))));
    }

    #[test]
    fn of_two_claudes_in_one_folder_the_one_that_ended_is_not_shown_as_running() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        // The chat of 41 was written last, and then 41 was killed. Its file stays.
        let paths = claude_folder(dir.path(), &[("ended", 5), ("open", 20)], now);
        claude_status(dir.path(), 41, "ended", start, "idle");
        claude_status(dir.path(), 42, "open", start, "busy");
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(42, "/proj", start)]);
        assert_eq!(seen(&mut detector, &paths[1], "open", now), Some((LiveState::Working, Some(42))));
        assert!(!matches!(seen(&mut detector, &paths[0], "ended", now), Some((_, Some(_)))), "nothing runs it");
    }

    #[test]
    fn the_status_an_earlier_process_left_behind_says_nothing() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let paths = claude_folder(dir.path(), &[("chat", 5)], now);
        claude_status(dir.path(), 41, "another", now - Duration::from_secs(9000), "waiting");
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", now - Duration::from_secs(300))]);
        assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((LiveState::Working, Some(41))));
        fs::write(dir.path().join("sessions/41.json"), "{\"pid\":41").unwrap();
        assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((LiveState::Working, Some(41))));
    }

    #[test]
    fn the_status_file_is_not_read_before_the_person_was_told() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let paths = claude_folder(dir.path(), &[("chat", 20)], now);
        claude_status(dir.path(), 41, "chat", start, "waiting");
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        detector.reads_claude_status = false;
        assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((LiveState::Working, Some(41))));
        detector.reads_claude_status = true;
        assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((LiveState::Waiting, Some(41))));
    }

    #[test]
    fn an_older_consent_does_not_open_the_status_file() {
        let (dir, data) = (tempdir().unwrap(), tempdir().unwrap());
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        claude_folder(dir.path(), &[("chat", 20)], now);
        claude_status(dir.path(), 41, "chat", start, "waiting");
        let archive = orrery_archive::Archive::open(&data.path().join("archive.sqlite3")).unwrap();
        let detector = Mutex::new(claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]));
        for (told, state) in [("", LiveState::Working), (",\"toldClaudeStatus\":true", LiveState::Waiting), ("", LiveState::Working)] {
            fs::write(data.path().join("firstrun.json"), format!("{{\"version\":1,\"consentedAt\":1,\"completedAt\":2{told}}}")).unwrap();
            assert_eq!(live_list_in(data.path(), &detector, &archive, &|| false).unwrap()[0].state, state);
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_status_folder_that_is_a_link_to_another_place_is_not_read() {
        let (dir, outside) = (tempdir().unwrap(), tempdir().unwrap());
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let paths = claude_folder(dir.path(), &[("chat", 20)], now);
        fs::create_dir(outside.path().join("sessions")).unwrap();
        claude_status(outside.path(), 41, "chat", start, "waiting");
        fs::remove_dir(dir.path().join("sessions")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("sessions"), dir.path().join("sessions")).unwrap();
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some((LiveState::Working, Some(41))));
        // The whole folder can be a link: then the person keeps it in that other place.
        fs::remove_file(dir.path().join("sessions")).unwrap();
        fs::create_dir(dir.path().join("sessions")).unwrap();
        claude_status(dir.path(), 41, "chat", start, "waiting");
        let link = outside.path().join("linked");
        std::os::unix::fs::symlink(dir.path(), &link).unwrap();
        let mut detector = claim_detector(&link.join("projects"), vec![started_process(41, "/proj", start)]);
        let path = link.join("projects/-proj/chat.jsonl");
        assert_eq!(seen(&mut detector, &path, "chat", now), Some((LiveState::Waiting, Some(41))));
    }

    #[test]
    fn a_status_from_after_the_start_of_the_process_says_nothing() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let paths = claude_folder(dir.path(), &[("open", 20), ("ended", 7200)], now);
        let start = now - Duration::from_secs(300);
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        // The clock was set back after an earlier process with this number had written its file.
        claude_status(dir.path(), 41, "ended", now + Duration::from_secs(1800), "waiting");
        assert_eq!(seen(&mut detector, &paths[0], "open", now), Some((LiveState::Working, Some(41))));
        assert_eq!(seen(&mut detector, &paths[1], "ended", now), None);
        // A slow start is no other process.
        claude_status(dir.path(), 41, "open", start + Duration::from_secs(20), "waiting");
        assert_eq!(seen(&mut detector, &paths[0], "open", now), Some((LiveState::Waiting, Some(41))));
    }

    /// Runs itself again with an invented home folder, because the folders are found through it.
    #[test]
    fn a_copied_claude_folder_does_not_take_the_process_of_the_other() {
        const AGAIN: &str = "ARMILLARY_TEST_TWO_CLAUDE_FOLDERS";
        let Some(home) = std::env::var_os(AGAIN).map(PathBuf::from) else {
            let dir = tempdir().unwrap();
            let home = dir.path().canonicalize().unwrap();
            let run = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "live::tests::a_copied_claude_folder_does_not_take_the_process_of_the_other"])
                .env(AGAIN, &home)
                .env("HOME", &home)
                .env("CLAUDE_CONFIG_DIR", home.join("moved"))
                .env("ARMILLARY_DETECT_SCOPE", "home")
                .output()
                .unwrap();
            assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stdout));
            return;
        };
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let detector = |pids: &[u32]| {
            let processes = pids.iter().map(|pid| started_process(*pid, "/proj", start)).collect();
            let mut detector = LiveDetector::new(Default::default(), Box::new(FakeProcessScanner::new(processes)));
            detector.reads_claude_status = true;
            detector
        };
        let (usual, moved) = (home.join(".claude"), home.join("moved"));
        // The moved folder has a process and no chat yet, so a finished chat elsewhere is not its chat.
        let copied = claude_folder(&usual, &[("same", 5)], now).remove(0);
        claude_folder(&moved, &[], now);
        claude_status(&moved, 41, "same", start, "busy");
        assert_eq!(seen(&mut detector(&[41]), &copied, "same", now), Some((LiveState::Done, None)));
        let open = claude_folder(&moved, &[("same", 20)], now).remove(0);
        assert_eq!(seen(&mut detector(&[41]), &open, "same", now), Some((LiveState::Working, Some(41))));
        assert!(!matches!(seen(&mut detector(&[41]), &copied, "same", now), Some((_, Some(_)))));
        // Each folder can have a process of its own.
        claude_status(&usual, 42, "same", start, "idle");
        for pids in [[41, 42], [42, 41]] {
            assert_eq!(seen(&mut detector(&pids), &open, "same", now), Some((LiveState::Working, Some(41))));
            assert_eq!(seen(&mut detector(&pids), &copied, "same", now), Some((LiveState::Idle, Some(42))));
        }
        // Two files for one process are a copy, and then folder and time decide as before.
        claude_status(&usual, 41, "same", start, "waiting");
        assert_eq!(seen(&mut detector(&[41]), &copied, "same", now), Some((LiveState::Working, Some(41))));
    }

    #[test]
    fn of_two_processes_with_one_chat_the_one_at_work_counts() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let paths = claude_folder(dir.path(), &[("chat", 20)], now);
        for (one, two, wanted) in [
            ("idle", "busy", (LiveState::Working, Some(42))),
            ("busy", "waiting", (LiveState::Waiting, Some(42))),
            ("waiting", "idle", (LiveState::Waiting, Some(41))),
            ("waiting", "waiting", (LiveState::Waiting, Some(41))),
            ("busy", "busy", (LiveState::Working, Some(41))),
        ] {
            claude_status(dir.path(), 41, "chat", start, one);
            claude_status(dir.path(), 42, "chat", start, two);
            for pids in [[41, 42], [42, 41]] {
                let processes = pids.map(|pid| started_process(pid, "/proj", start)).to_vec();
                let mut detector = claim_detector(&dir.path().join("projects"), processes);
                assert_eq!(seen(&mut detector, &paths[0], "chat", now), Some(wanted), "{one} {two} {pids:?}");
            }
        }
    }

    #[test]
    fn the_present_status_counts_more_than_an_old_record_and_the_evidence_names_it() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(9000);
        claude_folder(dir.path(), &[], now);
        let project = dir.path().join("projects/-proj");
        let path = write_claude_session(&project, "chat.jsonl", "chat", "/proj", true, now - Duration::from_secs(7200));
        let mut detector = claim_detector(&project, vec![started_process(41, "/worktree", start)]);
        for (status, state) in [("busy", LiveState::Working), ("idle", LiveState::Idle), ("waiting", LiveState::Waiting)] {
            claude_status(dir.path(), 41, "chat", start, status);
            assert_eq!(seen(&mut detector, &path, "chat", now), Some((state, Some(41))));
            let evidence = detector.scan(ms(now)).remove(0).evidence.remove(0);
            assert_eq!(evidence.detail, format!("Process 41 says in its own status that it is {status}"));
            assert!(evidence.at.unwrap() > ms(now) - 60_000, "the time of the status, not of the chat");
        }
    }

    #[test]
    fn a_claude_chat_without_an_id_in_its_first_lines_is_known_by_its_file_name() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = now - Duration::from_secs(300);
        let path = claude_folder(dir.path(), &[("chat", 20)], now).remove(0);
        let text = fs::read_to_string(&path).unwrap();
        fs::write(&path, "{\"type\":\"progress\",\"cwd\":\"/proj\"}\n".repeat(24) + &text).unwrap();
        claude_status(dir.path(), 41, "chat", start, "busy");
        let mut detector = claim_detector(&dir.path().join("projects"), vec![started_process(41, "/proj", start)]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].state, LiveState::Working, "{list:?}");
    }

    /// A real process called codex in `cwd`, with these arguments.
    #[cfg(unix)]
    fn spawn_codex(program: &Path, cwd: &Path, args: &[&str]) -> ChildGuard {
        ChildGuard(std::process::Command::new(program)
            .args(args)
            .current_dir(cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap())
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_marks_an_exact_exec_word_before_the_separator() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let program = compile_sleep_program(dir.path(), "codex");
        for (args, expected) in [
            (&["--enable", "x", "exec", "a prompt"][..], true),
            (&["--", "exec"][..], false),
        ] {
            let child = spawn_codex(&program, &project, args);
            let process = scan_for_pid(&SysinfoProcessScanner::new(), "codex", child.id()).expect("the process is found");
            assert_eq!(process.may_exec, expected);
            child.end();
        }
    }

    #[cfg(unix)]
    fn written_pid(path: &Path) -> i32 {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if let Ok(text) = fs::read_to_string(path) {
                if let Ok(pid) = text.trim().parse() {
                    return pid;
                }
            }
            assert!(Instant::now() < deadline, "a test parent never wrote its child pid");
            std::thread::sleep(Duration::from_millis(30));
        }
    }

    #[cfg(unix)]
    fn scan_only_folders(scanner: &SysinfoProcessScanner, rule: &ProcessMatchRule, folders: &[PathBuf]) -> Vec<ProcessInfo> {
        scanner
            .scan(std::slice::from_ref(rule))
            .into_iter()
            .filter(|p| p.cwd.as_ref().is_some_and(|cwd| folders.iter().any(|folder| folder.as_path() == cwd.as_path())))
            .collect()
    }

    #[test]
    fn may_exec_climbs_same_binary_ancestors_and_ends_in_a_pid_circle() {
        let mut first = claude_proc(1, "/proj");
        first.binary = "codex".to_string();
        let mut second = claude_proc(2, "/proj");
        second.binary = "codex".to_string();
        let mut leaf = claude_proc(3, "/proj");
        leaf.binary = "codex".to_string();
        leaf.may_exec = true;
        let mut candidates = vec![(first, Some(2)), (second, Some(1)), (leaf, Some(2))];
        let by_pid: HashMap<u32, (String, Option<PathBuf>)> = candidates
            .iter()
            .map(|(info, _)| (info.pid, (info.binary.clone(), info.cwd.clone())))
            .collect();
        pass_may_exec_to_same_binary_ancestors(&mut candidates, &by_pid);
        assert!(candidates[0].0.may_exec);
        assert!(candidates[1].0.may_exec);
        assert!(candidates[2].0.may_exec);
    }

    /// A window in folder A runs an npm-installed `codex exec` for folder B. The node row in B takes
    /// the mark, because the exec is its dropped child. The window in A never does: it stands on the
    /// other side of a link the filter does not drop, so no killed exec of A counts it as an exec.
    #[test]
    fn may_exec_never_climbs_into_a_window_in_another_folder() {
        let mut window = claude_proc(1, "/folder-a");
        window.binary = "codex".to_string();
        let mut node = claude_proc(2, "/folder-b");
        node.binary = "codex".to_string();
        let mut leaf = claude_proc(3, "/folder-b");
        leaf.binary = "codex".to_string();
        leaf.may_exec = true;
        let mut candidates = vec![(window, None), (node, Some(1)), (leaf, Some(2))];
        let by_pid: HashMap<u32, (String, Option<PathBuf>)> = candidates
            .iter()
            .map(|(info, _)| (info.pid, (info.binary.clone(), info.cwd.clone())))
            .collect();
        pass_may_exec_to_same_binary_ancestors(&mut candidates, &by_pid);
        assert!(!candidates[0].0.may_exec, "the window in folder A is never marked");
        assert!(candidates[1].0.may_exec, "the node in folder B is marked");
        assert!(candidates[2].0.may_exec);
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_moves_exec_evidence_to_same_agent_ancestors() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let other = dir.path().join("other");
        for folder in [&project, &other] {
            fs::create_dir(folder).unwrap();
        }
        let project = project.canonicalize().unwrap();
        let other = other.canonicalize().unwrap();
        let leaf_dir = dir.path().join("leaf");
        fs::create_dir(&leaf_dir).unwrap();
        let leaf = compile_sleep_program(&leaf_dir, "codex");
        let parent = compile_tree_parent_program(&dir.path().join("parent-bin"), "codex");
        let node = compile_tree_parent_program(&dir.path().join("node-bin"), "node");
        let middle = compile_tree_parent_program(&dir.path().join("middle-bin"), "codex");
        let script = write_npm_script(dir.path(), "@openai/codex", "bin/codex.js");
        let rule = npm_process_rule("codex", "@openai/codex");
        let scanner = SysinfoProcessScanner::new();
        let folders = [project.clone(), other.clone()];
        let leaf_command = format!("{}\nexec\na\nprompt", leaf.display());
        let mut wrong = Vec::new();

        // A direct child in the same folder is dropped, so the parent is the one row and carries the mark.
        let child_pid_file = dir.path().join("same-child.pid");
        let same_parent = std::process::Command::new(&parent)
            .current_dir(&project)
            .env("ARM_PID_FILE", &child_pid_file)
            .env("ARM_CHILD", &leaf_command)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let same_parent = ChildGuard(same_parent);
        let same_child_pid = written_pid(&child_pid_file);
        let mut same_found = Vec::new();
        for _ in 0..40 {
            same_found = scan_only_folders(&scanner, &rule, &folders);
            if same_found.len() == 1 && same_found[0].pid == same_parent.id() && same_found[0].may_exec {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let same_shape = same_found.len() == 1 && same_found[0].pid == same_parent.id();
        let same_marked = same_shape && same_found[0].may_exec;
        unsafe { libc::kill(same_child_pid, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(50));
        same_parent.end();
        if !same_shape {
            wrong.push("same folder list");
        }
        if !same_marked {
            wrong.push("same folder mark");
        }

        // In another folder the child is a second entry. Nothing moves to the parent.
        let other_pid_file = dir.path().join("other-child.pid");
        let other_parent = std::process::Command::new(&parent)
            .current_dir(&project)
            .env("ARM_PID_FILE", &other_pid_file)
            .env("ARM_CHILD", &leaf_command)
            .env("ARM_CHILD_CWD", &other)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let other_parent = ChildGuard(other_parent);
        let other_child_pid = written_pid(&other_pid_file);
        let mut other_found = Vec::new();
        for _ in 0..40 {
            other_found = scan_only_folders(&scanner, &rule, &folders);
            if other_found.len() == 2 {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let other_shape = other_found.len() == 2
            && other_found.iter().any(|p| p.pid == other_parent.id())
            && other_found.iter().any(|p| p.pid == other_child_pid as u32);
        let other_parent_unmarked = other_found.iter().find(|p| p.pid == other_parent.id()).is_some_and(|p| !p.may_exec);
        let other_child_marked = other_found.iter().find(|p| p.pid == other_child_pid as u32).is_some_and(|p| p.may_exec);
        unsafe { libc::kill(other_child_pid, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(50));
        other_parent.end();
        if !other_shape {
            wrong.push("other folder list");
        }
        if !other_parent_unmarked {
            wrong.push("other folder parent mark");
        }
        if !other_child_marked {
            wrong.push("other folder child mark");
        }

        // node codex.js, its native child, and the exec form a chain of three codex candidates.
        let middle_pid_file = dir.path().join("chain-middle.pid");
        let chain_leaf_pid_file = dir.path().join("chain-leaf.pid");
        let chain_outer = std::process::Command::new(&node)
            .arg(&script)
            .current_dir(&project)
            .env("ARM_PID_FILE", &middle_pid_file)
            .env("ARM_CHILD", middle.display().to_string())
            .env("ARM_CHILD_CWD", &project)
            .env("ARM_NEXT", &leaf_command)
            .env("ARM_NEXT_CWD", &project)
            .env("ARM_NEXT_PID_FILE", &chain_leaf_pid_file)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let chain_outer = ChildGuard(chain_outer);
        let chain_middle_pid = written_pid(&middle_pid_file);
        let chain_leaf_pid = written_pid(&chain_leaf_pid_file);
        let mut chain_found = Vec::new();
        for _ in 0..40 {
            chain_found = scan_only_folders(&scanner, &rule, &folders);
            if chain_found.len() == 1 && chain_found[0].pid == chain_outer.id() && chain_found[0].may_exec {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let chain_shape = chain_found.len() == 1 && chain_found[0].pid == chain_outer.id();
        let chain_marked = chain_shape && chain_found[0].may_exec;
        unsafe { libc::kill(chain_leaf_pid, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(50));
        unsafe { libc::kill(chain_middle_pid, libc::SIGKILL) };
        std::thread::sleep(Duration::from_millis(50));
        chain_outer.end();
        if !chain_shape {
            wrong.push("chain list");
        }
        if !chain_marked {
            wrong.push("chain mark");
        }

        assert!(wrong.is_empty(), "unmarked or wrongly marked ancestors: {}", wrong.join("; "));
    }

    /// The command lines are those of Codex 0.180.0, seen after its window had ended.
    #[cfg(unix)]
    #[test]
    fn a_finished_codex_chat_is_not_held_open_by_the_background_server() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let history = dir.path().join("history");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&history).unwrap();
        let project = project.canonicalize().unwrap();
        let program = compile_sleep_program(dir.path(), "codex");
        let server = spawn_codex(&program, &project, &["app-server", "--listen", "unix://", "--analytics-default-enabled", "--managed-daemon"]);
        let updater = spawn_codex(&program, &project, &["app-server", "daemon", "pid-update-loop"]);
        let own_server = spawn_codex(&program, &project, &["app-server"]);
        let scanner = SysinfoProcessScanner::new();
        assert!(scan_for_pid(&scanner, "codex", own_server.id()).is_some(), "the server of another program still counts");
        own_server.end();
        for (name, id) in [("one.jsonl", "one"), ("two.jsonl", "two")] {
            write_codex_session(&history, name, id, project.to_str().unwrap(), SystemTime::now());
        }
        let mut detector = codex_claim_detector(&history, Vec::new());
        detector.scanner = Box::new(SysinfoProcessScanner::new());
        // A process can be looked at between fork and exec, so look for a while.
        for _ in 0..10 {
            std::thread::sleep(Duration::from_millis(50));
            let list = detector.scan(now_unix_ms());
            assert_eq!(list.len(), 2, "{list:?}");
            assert!(list.iter().all(|live| live.state == LiveState::Done), "no window is open: {list:?}");
        }
        let window = spawn_codex(&program, &project, &[]);
        assert!(scan_for_pid(&scanner, "codex", window.id()).is_some(), "an open window still counts");
        for child in [server, updater, window] {
            child.end();
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_codex_chat_in_the_folder_its_command_line_names_is_not_done() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (start, other, history) = (root.join("start"), root.join("other"), root.join("history"));
        for folder in [&start, &other, &history] {
            fs::create_dir(folder).unwrap();
        }
        std::os::unix::fs::symlink(&other, root.join("link")).unwrap();
        let program = compile_sleep_program(&root, "codex");
        let (other_text, link_text) = (other.to_str().unwrap(), root.join("link").to_str().unwrap().to_string());
        let equals = format!("--cd={other_text}");
        // The arguments, the folder in the chat, and whether the window has this chat open.
        // Codex can write the folder down as it was given, so one chat names the link.
        let cases: [(&[&str], &str, bool); 9] = [
            (&["-C", other_text], other_text, true),
            (&["--cd", other_text, "a prompt"], other_text, true),
            (&["-m", "some-model", &equals], other_text, true),
            (&["-C", "../other"], other_text, true),
            (&["-C", &link_text], other_text, true),
            (&["-C", &link_text], &link_text, true),
            (&["exec", "--cd", "../link", "a prompt"], other_text, true),
            (&["-m", "-C", other_text], other_text, false),
            (&["--", "-C", other_text], other_text, false),
        ];
        let now = SystemTime::now();
        let started = write_codex_session(&history, "started.jsonl", "started", start.to_str().unwrap(), now);
        for (args, folder, open) in cases {
            let named = write_codex_session(&history, "named.jsonl", "named", folder, now);
            let window = spawn_codex(&program, &start, args);
            let process = scan_for_pid(&SysinfoProcessScanner::new(), "codex", window.id()).expect("the window is found");
            window.end();
            let mut detector = codex_claim_detector(&history, vec![process]);
            let wanted = [(&named, "named", open), (&started, "started", !open)].map(|(path, id, open)| {
                (expected_codex_session_id(&detector, path, id), if open { LiveState::Working } else { LiveState::Done })
            });
            // On a busy computer the real place of a link can take more than one look.
            let deadline = Instant::now() + Duration::from_secs(5);
            let states = loop {
                let list = detector.scan(now_unix_ms());
                let states = wanted.clone().map(|(id, _)| {
                    let state = list.iter().find(|live| live.session_id == id).unwrap().state;
                    (id, state)
                });
                if states == wanted || Instant::now() > deadline {
                    break states;
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            assert_eq!(states, wanted, "{args:?}");
        }
    }

    /// Adds records of a turn to a chat, and sets the time of its last write.
    fn add_codex_events(path: &Path, events: &[&str], mtime: SystemTime) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        for event in events {
            writeln!(file, "{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"{event}\"}}}}").unwrap();
        }
        file.set_modified(mtime).unwrap();
    }

    fn codex_server(home: &Path, start: SystemTime) -> ProcessInfo {
        let mut server = started_process(77, home.canonicalize().unwrap().to_str().unwrap(), start);
        server.binary = CODEX_SERVER.to_string();
        server
    }

    const EXEC_START: &str = concat!(
        r#"{"type":"event_msg","payload":{"type":"task_started","turn_attribution":{"turn_trigger":"exec"}}}"#, "\n",
    );

    fn codex_spawn(home: &Path, id: &str, parent: &str, depth: u32, at: SystemTime) -> PathBuf {
        let path = home.join("sessions").join(format!("rollout-{id}.jsonl"));
        // Codex 0.102.0 names the parent under source. 0.180.0 also records the root
        // session and can name the agent. The immediate parent need not be the root.
        let mut meta = serde_json::json!({
            "id": id, "cwd": "/proj",
            "source": {"subagent": {"thread_spawn": {"parent_thread_id": parent, "depth": depth}}}
        });
        if depth > 1 {
            meta["session_id"] = "root".into();
            meta["parent_thread_id"] = parent.into();
            meta["source"]["subagent"]["thread_spawn"]["agent_role"] = "worker".into();
        }
        fs::write(&path, format!("{{\"type\":\"session_meta\",\"payload\":{meta}}}\n")).unwrap();
        add_codex_events(&path, &["task_started"], at);
        path
    }

    fn check_codex_owner(detector: &mut LiveDetector, now: SystemTime, path: &Path, id: &str) {
        let expected = expected_codex_session_id(detector, path, id);
        let rows = detector.scan(ms(now));
        let owner = rows.iter().find(|row| row.process.as_ref().is_some_and(|p| p.pid == 78)).unwrap();
        assert_eq!(owner.session_id, expected, "expected {id} in the window, got {rows:?}");
        assert_eq!(owner.state, LiveState::Working);
    }

    fn check_finished_helper(exec: bool, server: bool) {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let mut window = codex_window("/proj", before(now, 600));
        window.may_exec = exec;
        let mut processes = vec![window];
        if server {
            processes.push(codex_server(dir.path(), before(now, 600)));
        }
        let mut detector = codex_claim_detector(dir.path(), processes);
        let root = codex_home(dir.path(), "sessions", "root", "/proj", 30, &[]);
        if exec {
            add_text(&root, EXEC_START, before(now, 30));
        } else {
            add_codex_events(&root, &["task_started"], before(now, 30));
        }
        add_text(&root, &codex_call("function_call", "run"), before(now, 25));
        let child = codex_spawn(dir.path(), "child", "root", 1, before(now, 20));
        check_codex_owner(&mut detector, now, &child, "child");
        add_codex_events(&child, &["task_complete"], before(now, 10));
        check_codex_owner(&mut detector, now, &root, "root");
        let child_id = expected_codex_session_id(&detector, &child, "child");
        assert!(!detector.scan(ms(now)).iter().any(|r| r.session_id == child_id && r.state == LiveState::Working));

        // The child still sorts first, but its parent has ended too.
        add_codex_events(&root, &["task_complete"], before(now, 10));
        let rows = detector.scan(ms(now));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id, child_id);
        assert_eq!(rows[0].state, LiveState::Idle);
    }

    #[test]
    fn a_finished_helper_returns_the_window_to_its_parent() {
        check_finished_helper(false, false);
        check_finished_helper(false, true);
    }

    #[test]
    fn a_finished_helper_returns_the_window_to_exec() {
        check_finished_helper(true, false);
    }

    #[test]
    fn a_finished_helper_returns_the_window_to_exec_beside_a_server() {
        check_finished_helper(true, true);
    }

    #[test]
    fn a_finished_helper_returns_the_window_to_its_immediate_parent() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        let root = codex_home(dir.path(), "sessions", "root", "/proj", 50, &["task_started"]);
        let child = codex_spawn(dir.path(), "child", "root", 1, before(now, 40));
        let nested = codex_spawn(dir.path(), "nested", "child", 2, before(now, 30));
        add_codex_events(&nested, &["task_complete"], before(now, 20));
        check_codex_owner(&mut detector, now, &child, "child");
        add_codex_events(&child, &["task_complete"], before(now, 10));
        check_codex_owner(&mut detector, now, &root, "root");
    }

    #[test]
    fn a_finished_helper_leaves_a_busy_sibling_visible() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        let root = codex_home(dir.path(), "sessions", "root", "/proj", 50, &["task_started"]);
        let first = codex_spawn(dir.path(), "first", "root", 1, before(now, 40));
        let second = codex_spawn(dir.path(), "second", "root", 1, before(now, 30));
        add_codex_events(&first, &["task_complete"], before(now, 20));
        check_codex_owner(&mut detector, now, &second, "second");
        add_codex_events(&second, &["task_complete"], before(now, 10));
        check_codex_owner(&mut detector, now, &root, "root");
    }

    #[test]
    fn a_finished_chat_without_a_spawn_keeps_its_window() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        codex_home(dir.path(), "sessions", "root", "/proj", 30, &["task_started"]);
        let other = codex_home(dir.path(), "sessions", "other", "/proj", 10, &["task_complete"]);
        let rows = detector.scan(ms(now));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].session_id, expected_codex_session_id(&detector, &other, "other"));
        assert_eq!(rows[0].state, LiveState::Idle);
    }

    #[test]
    fn an_exec_in_a_subfolder_does_not_keep_a_stopped_exec_working() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let mut exec = codex_window("/proj/sub", before(now, 600));
        exec.may_exec = true;
        let mut window = codex_window("/proj", before(now, 600));
        window.pid = 79;
        let mut detector = codex_claim_detector(dir.path(), vec![window, exec]);
        let old = codex_home(dir.path(), "sessions", "old", "/proj", 150, &[]);
        add_text(&old, EXEC_START, before(now, 150));
        let new = codex_home(dir.path(), "sessions", "new", "/proj/sub", 140, &[]);
        add_text(&new, EXEC_START, before(now, 140));
        let old_id = expected_codex_session_id(&detector, &old, "old");
        check_codex_owner(&mut detector, now, &new, "new");
        let rows = detector.scan(ms(now));
        assert_eq!(rows.iter().find(|r| r.session_id == old_id).unwrap().state, LiveState::Idle);

        // A transcript older than the process cannot claim it for the subfolder.
        add_codex_events(&new, &["task_complete"], before(now, 700));
        let rows = detector.scan(ms(now));
        assert_eq!(rows.iter().find(|r| r.session_id == old_id).unwrap().state, LiveState::Working);
    }

    /// A window that stays open in the folder of a killed `codex exec` never ran its turn.
    #[test]
    fn a_killed_codex_exec_does_not_work_on_in_another_window_of_its_folder() {
        let dir = tempdir().unwrap();
        let history = dir.path().join("sessions");
        fs::create_dir(&history).unwrap();
        let now = SystemTime::now();
        let open = now - Duration::from_secs(600);
        let codex = |pid, args: &[&str], start| {
            let mut process = codex_window("/proj", start);
            process.pid = pid;
            let argv = args.iter().map(OsString::from).collect::<Vec<_>>();
            process.resume = codex_resume_target(&argv);
            process.may_exec = codex_may_exec(&argv);
            process
        };
        let window = codex(41, &[], open);
        let exec = |args: &[&str]| codex(42, args, now - Duration::from_secs(200));
        let working = |pid| (LiveState::Working, Some(pid));
        let mut resumed_elsewhere = exec(&["exec", "resume", "anywhere"]);
        resumed_elsewhere.pid = 44;
        resumed_elsewhere.cwd = Some(PathBuf::from("/elsewhere"));
        let mut wrong = Vec::new();
        for (row, (case, trigger, processes, expected)) in [
            ("killed", "exec", vec![window.clone()], (LiveState::Idle, Some(41))),
            ("at work", "exec", vec![window.clone(), exec(&["-C", "/proj", "exec", "a prompt"])], working(42)),
            ("resumed", "exec", vec![window.clone(), exec(&["exec", "resume", "resumed"])], working(42)),
            ("unknown-option", "exec", vec![exec(&["--enable", "x", "exec", "a prompt"])], working(42)),
            ("named-resume", "exec", vec![exec(&["exec", "resume", "some-name", "a prompt"])], working(42)),
            ("anywhere", "exec", vec![window.clone(), resumed_elsewhere], working(41)),
            ("tool-call", "exec", vec![window.clone(), exec(&["exec", "a prompt"])], (LiveState::Unknown, Some(42))),
            ("parent-marked", "exec", vec![{
                let mut parent = codex(45, &[], open);
                parent.may_exec = true;
                parent
            }], working(45)),
            ("automatic-resume", "exec", vec![codex(46, &["resume", "--last"], open)], working(46)),
            // The newer window takes the chat, but the exec is still there.
            ("newer window", "exec", vec![codex(43, &[], now - Duration::from_secs(160)), exec(&["e", "a prompt"])], working(43)),
            ("own turn", "user", vec![window.clone()], working(41)),
        ].into_iter().enumerate() {
            let path = write_codex_session(&history, &format!("{case}.jsonl"), case, "/proj", now);
            let mut text = fs::read_to_string(&path).unwrap();
            text.push_str(&format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"task_started\",\"turn_attribution\":{{\"turn_trigger\":\"{trigger}\"}}}}}}\n"));
            fs::write(&path, text).unwrap();
            let write = now - Duration::from_secs(150);
            if case == "tool-call" {
                add_text(&path, &codex_call("function_call", "open-call"), write);
            }
            fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(write).unwrap();
            let mut detector = codex_claim_detector(&history, processes);
            let wanted = expected_codex_session_id(&detector, &path, case);
            let list = detector.scan(ms(now));
            let Some(live) = list.iter().find(|live| live.session_id == wanted) else {
                wrong.push(format!("row {row} missing"));
                fs::remove_file(&path).unwrap();
                continue;
            };
            let first = (live.state, live.process.as_ref().map(|p| p.pid));
            if first != expected {
                wrong.push(format!("row {row} first was {first:?}, not {expected:?}"));
            }
            if case == "tool-call" {
                detector.scanner = Box::new(FakeProcessScanner::new(vec![window.clone()]));
                let list = detector.scan(ms(now));
                let live = list.iter().find(|live| live.session_id == wanted).unwrap();
                let gone = (live.state, live.process.as_ref().map(|p| p.pid));
                let expected_gone = (LiveState::Idle, Some(41));
                if gone != expected_gone {
                    wrong.push(format!("row {row} after removal was {gone:?}, not {expected_gone:?}"));
                }
            }
            fs::remove_file(&path).unwrap();
        }
        assert!(wrong.is_empty(), "wrong rows: {}", wrong.join("; "));
    }

    #[test]
    fn a_killed_codex_exec_is_not_held_open_by_the_server() {
        let dir = tempdir().unwrap();
        let history = dir.path().join("sessions");
        fs::create_dir(&history).unwrap();
        let now = SystemTime::now();
        let write = now - Duration::from_secs(20);
        let start = now - Duration::from_secs(300);
        // The line Codex 0.180.0 writes: a turn of `codex exec` says so, one of a window says "user".
        for (trigger, without_process) in [("exec", (LiveState::Done, None)), ("user", (LiveState::Working, Some(77)))] {
            let path = write_codex_session(&history, &format!("{trigger}.jsonl"), trigger, "/proj", write);
            let mut text = fs::read_to_string(&path).unwrap();
            text.push_str(&format!(r#"{{"type":"event_msg","payload":{{"type":"task_started","turn_attribution":{{"turn_trigger":"{trigger}"}}}}}}"#));
            text.push('\n');
            fs::write(&path, text).unwrap();
            fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(write).unwrap();
            let mut process = started_process(41, "/proj", start);
            process.binary = "codex".to_string();
            let server = codex_server(dir.path(), start);
            // The first look is without the killed process, so the turn is read before the file grows.
            let mut detector = codex_claim_detector(&history, vec![server.clone()]);
            let wanted = expected_codex_session_id(&detector, &path, trigger);
            let mut state = |detector: &mut LiveDetector| {
                let list = detector.scan(ms(now));
                let live = list.iter().find(|live| live.session_id == wanted).unwrap();
                (live.state, live.process.as_ref().map(|p| p.pid))
            };
            assert_eq!(state(&mut detector), without_process, "{trigger} before the file grows");
            // These records are inside the same turn. The next read must remember that it was an exec turn.
            add_codex_events(&path, &["item_completed", "token_count"], write);
            detector.scanner = Box::new(FakeProcessScanner::new(vec![process, server.clone()]));
            assert_eq!(state(&mut detector), (LiveState::Working, Some(41)), "{trigger} after the file grows");
            detector.scanner = Box::new(FakeProcessScanner::new(vec![server]));
            assert_eq!(state(&mut detector), without_process, "{trigger} after the process is gone");
            fs::remove_file(&path).unwrap();
        }

        // Reopening the transcript in a window is not a new turn. The server must not keep an exec turn open.
        let write = now - Duration::from_secs(150);
        for (trigger, expected) in [("exec", LiveState::Idle), ("user", LiveState::Working)] {
            let native = format!("reopened-{trigger}");
            let path = write_codex_session(&history, &format!("{native}.jsonl"), &native, "/proj", write);
            let mut text = fs::read_to_string(&path).unwrap();
            text.push_str(&format!(r#"{{"type":"event_msg","payload":{{"type":"task_started","turn_attribution":{{"turn_trigger":"{trigger}"}}}}}}"#));
            text.push('\n');
            fs::write(&path, text).unwrap();
            fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(write).unwrap();
            let mut process = started_process(41, "/proj", now - Duration::from_secs(10));
            process.binary = "codex".to_string();
            process.resume = Some(ResumeTarget::Session(native.clone()));
            let server = codex_server(dir.path(), start);
            let mut detector = codex_claim_detector(&history, vec![process, server]);
            let wanted = expected_codex_session_id(&detector, &path, &native);
            let list = detector.scan(ms(now));
            let live = list.iter().find(|live| live.session_id == wanted).unwrap_or_else(|| panic!("reopened {trigger} missing: {list:?}"));
            assert_eq!(
                (live.state, live.process.as_ref().map(|p| p.pid)),
                (expected, Some(41)),
                "reopened {trigger}"
            );
            fs::remove_file(&path).unwrap();
        }
    }

    #[test]
    fn a_codex_turn_that_goes_on_without_its_window_is_not_done() {
        let dir = tempdir().unwrap();
        let history = dir.path().join("sessions");
        fs::create_dir(&history).unwrap();
        let now = SystemTime::now();
        let write = now - Duration::from_secs(20);
        let chats: [(&str, &[&str]); 5] = [
            ("open", &["task_started", "item_completed"]),
            ("second-turn", &["task_started", "task_complete", "task_started"]),
            ("finished", &["task_started", "task_complete", "token_count"]),
            ("stopped", &["task_started", "turn_aborted"]),
            ("no-turn", &[]),
        ];
        let mut paths = Vec::new();
        for (id, events) in chats {
            let path = write_codex_session(&history, &format!("{id}.jsonl"), id, "/proj", write);
            add_codex_events(&path, events, write);
            paths.push((id, path));
        }
        let state_of = |detector: &mut LiveDetector, id: &str| {
            let path = &paths.iter().find(|(name, _)| *name == id).unwrap().1;
            let wanted = expected_codex_session_id(detector, path, id);
            let list = detector.scan(ms(now));
            let live = list.iter().find(|live| live.session_id == wanted).unwrap();
            (live.state, live.process.as_ref().map(|p| p.pid))
        };
        let mut detector = codex_claim_detector(&history, vec![codex_server(dir.path(), now - Duration::from_secs(600))]);
        assert_eq!(state_of(&mut detector, "open"), (LiveState::Working, Some(77)));
        assert_eq!(state_of(&mut detector, "second-turn"), (LiveState::Working, Some(77)));
        for id in ["finished", "stopped", "no-turn"] {
            assert_eq!(state_of(&mut detector, id), (LiveState::Done, None), "{id}");
        }
        // A server that started after the last write cannot be the one that had this turn.
        let mut detector = codex_claim_detector(&history, vec![codex_server(dir.path(), now)]);
        assert_eq!(state_of(&mut detector, "open"), (LiveState::Done, None));
        // The server of another Codex home runs other chats.
        let other = tempdir().unwrap();
        let mut detector = codex_claim_detector(&history, vec![codex_server(other.path(), now - Duration::from_secs(600))]);
        assert_eq!(state_of(&mut detector, "open"), (LiveState::Done, None));
        // The window comes first where there is one.
        let mut window = started_process(78, "/proj", now - Duration::from_secs(300));
        window.binary = "codex".to_string();
        let server = codex_server(dir.path(), now - Duration::from_secs(600));
        let mut detector = codex_claim_detector(&history, vec![server, window]);
        let list = detector.scan(ms(now));
        assert!(list.iter().any(|live| live.process.as_ref().is_some_and(|p| p.pid == 78)), "{list:?}");
    }

    /// A Codex home with its server, and how to add a chat of so many seconds ago.
    fn codex_home(dir: &Path, folder: &str, id: &str, cwd: &str, ago: u64, events: &[&str]) -> PathBuf {
        fs::create_dir_all(dir.join(folder)).unwrap();
        let wrote = SystemTime::now() - Duration::from_secs(ago);
        let path = write_codex_session(&dir.join(folder), &format!("rollout-{id}.jsonl"), id, cwd, wrote);
        add_codex_events(&path, events, wrote);
        path
    }

    #[test]
    fn a_newer_window_does_not_hide_a_codex_turn_in_the_server() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let turn = codex_home(dir.path(), "sessions", "turn", "/proj", 40, &["task_started"]);
        let ended = codex_home(dir.path(), "sessions", "ended", "/proj", 30, &["task_started", "task_complete"]);
        let open = codex_home(dir.path(), "sessions", "open", "/proj", 10, &["task_started", "task_complete"]);
        let mut window = started_process(78, "/proj", now - Duration::from_secs(300));
        window.binary = "codex".to_string();
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), now - Duration::from_secs(600)), window]);
        let id = |path: &Path, id: &str| expected_codex_session_id(&codex_claim_detector(dir.path(), vec![]), path, id);
        let list = detector.scan(ms(now));
        let state = |wanted: String| list.iter().find(|live| live.session_id == wanted).map(|live| (live.state, live.process.as_ref().unwrap().pid));
        // The window's own chat has an end written down, so it reads idle within one look now.
        // What this test watches is that the window keeps it, and the server keeps its own turns.
        assert_eq!(state(id(&open, "open")), Some((LiveState::Idle, 78)));
        assert_eq!(state(id(&turn, "turn")), Some((LiveState::Working, 77)));
        assert_eq!(state(id(&ended, "ended")), None, "nothing says that it runs or which window it had");
    }

    #[test]
    fn a_codex_turn_without_an_end_is_not_working_for_ever_and_not_done() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        codex_home(dir.path(), "sessions", "turn", "/elsewhere", 0, &["task_started"]);
        let server = codex_server(dir.path(), now - Duration::from_secs(86_400));
        let mut detector = codex_claim_detector(dir.path(), vec![server.clone()]);
        detector.config.active_window_secs = 900;
        let states = [0, 119_000, 121_000, 899_000, 902_000, 86_400_000]
            .map(|later| detector.scan(ms(now) + later).first().map(|live| live.state));
        let (working, unknown) = (Some(LiveState::Working), Some(LiveState::Unknown));
        assert_eq!(states, [working, working, unknown, unknown, None, None]);
        // An archived chat does not run.
        let other = tempdir().unwrap();
        codex_home(other.path(), "sessions", "ended", "/elsewhere", 30, &["task_started", "task_complete"]);
        codex_home(other.path(), "archived_sessions", "archived", "/elsewhere", 30, &["task_started"]);
        let mut detector = codex_claim_detector(other.path(), vec![codex_server(other.path(), now - Duration::from_secs(600))]);
        let list = detector.scan(ms(now));
        assert_eq!(list.len(), 2);
        assert!(list.iter().all(|live| live.state == LiveState::Done), "{list:?}");
    }

    #[test]
    fn a_quiet_codex_turn_in_an_open_window_is_working_and_then_unknown() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let window = |ago: u64| {
            let mut window = started_process(78, "/proj", now - Duration::from_secs(ago));
            window.binary = "codex".to_string();
            window.resume = Some(ResumeTarget::Any);
            window
        };
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 150, &["task_started"]);
        let states = |processes: Vec<ProcessInfo>| {
            let mut detector = codex_claim_detector(dir.path(), processes);
            detector.config.active_window_secs = 900;
            // 150 s, 899 s, 901 s and a day after the last write.
            [0, 749_000, 751_000, 86_400_000].map(|later| detector.scan(ms(now) + later).first().unwrap().state)
        };
        use LiveState::{Idle, Unknown, Working};
        assert_eq!(states(vec![window(600)]), [Working, Working, Unknown, Unknown]);
        // The turn crashed, and the chat was opened again after that.
        assert_eq!(states(vec![window(100)]), [Idle; 4]);
        // The window was closed and opened again while the server went on with the turn.
        let server = |ago: u64| codex_server(dir.path(), now - Duration::from_secs(ago));
        assert_eq!(states(vec![window(100), server(600)]), [Working, Working, Unknown, Unknown]);
        assert_eq!(states(vec![window(100), server(100)]), [Idle; 4]);
        add_codex_events(&path, &["task_complete"], now - Duration::from_secs(150));
        assert_eq!(states(vec![window(600), server(600)]), [Idle; 4]);
    }

    #[test]
    fn a_chat_without_a_folder_yet_is_not_called_done_while_an_agent_is_open() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = dir.path().join("chat.jsonl");
        fs::write(&path, "{\"type\":\"mode\",\"sessionId\":\"chat\"}\n").unwrap();
        let process = started_process(41, "/proj", now - Duration::from_secs(60));
        let mut detector = claim_detector(dir.path(), vec![process.clone()]);
        assert!(detector.scan(ms(now)).is_empty());
        write_claude_session(dir.path(), "chat.jsonl", "chat", "/proj", false, now);
        assert_eq!(seen(&mut detector, &path, "chat", now), Some((LiveState::Working, Some(41))));
        // With no agent open there is nothing that could have it.
        fs::write(&path, "{\"type\":\"mode\",\"sessionId\":\"chat\"}\n").unwrap();
        let mut detector = claim_detector(dir.path(), Vec::new());
        assert_eq!(seen(&mut detector, &path, "chat", now), Some((LiveState::Done, None)));
    }

    #[test]
    fn an_open_chat_is_not_done_after_the_clock_was_set_back() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let hour = Duration::from_secs(3600);
        let mut window = started_process(78, "/proj", now - Duration::from_secs(600));
        window.binary = "codex".to_string();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 3605, &["task_started", "task_complete"]);
        codex_home(dir.path(), "sessions", "ended", "/other", 9000, &["task_started", "task_complete"]);
        let mut detector = codex_claim_detector(dir.path(), vec![window]);
        let wanted = expected_codex_session_id(&detector, &path, "chat");
        // The chat stays when the clock has caught up with the start of the window. Its turn has an
        // end, so it is idle as soon as the end is written, the clock wrong or right. What counts
        // here is that it is in the list, never done by the setback.
        for at in [now - hour, now] {
            let list = detector.scan(ms(at));
            assert_eq!(list.len(), 1, "{list:?}");
            assert_eq!((&list[0].session_id, list[0].state), (&wanted, LiveState::Idle));
        }
        // An old chat of the folder is not woken by it.
        let old = now - Duration::from_secs(9000);
        fs::OpenOptions::new().append(true).open(&path).unwrap().set_modified(old).unwrap();
        let mut window = started_process(78, "/proj", now - Duration::from_secs(600));
        window.binary = "codex".to_string();
        assert!(codex_claim_detector(dir.path(), vec![window]).scan(ms(now - hour)).is_empty());
    }

    #[test]
    fn a_codex_turn_that_began_before_the_part_that_is_read_is_unknown() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "long", "/elsewhere", 5, &["task_started"]);
        let long = "x".repeat(1 << 20);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), now - Duration::from_secs(600))]);
        // The start was seen, so more output changes nothing.
        for _ in 0..3 {
            assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
            add_codex_events(&path, &[long.as_str(); 9], now);
        }
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
        // A detector that begins now does not see it.
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), now - Duration::from_secs(600))]);
        let live = detector.scan(ms(now)).remove(0);
        assert_eq!(live.state, LiveState::Unknown);
        assert!(live.evidence[0].detail.contains("unknown"), "{live:?}");
        add_codex_events(&path, &["task_complete"], now);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Done);
    }

    #[test]
    fn a_stop_is_looked_at_before_each_codex_turn_is_read() {
        static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let dir = tempdir().unwrap();
        for i in 0..50 {
            codex_home(dir.path(), "sessions", &format!("{i}"), "/elsewhere", 30, &["task_started"]);
        }
        let server = codex_server(dir.path(), SystemTime::now() - Duration::from_secs(600));
        let mut detector = codex_claim_detector(dir.path(), vec![server]);
        // The flag is set when the first tail is opened, after the 50 headers.
        let before = OPENED.with(|opened| opened.get());
        STOP_AT.with(|at| at.set(Some((before + 51, &STOP))));
        assert!(detector.scan_until(now_unix_ms(), &|| STOP.load(std::sync::atomic::Ordering::SeqCst)).is_none());
        STOP_AT.with(|at| at.set(None));
        assert_eq!(OPENED.with(|opened| opened.get()) - before, 51, "no file is opened after the stop");
    }

    #[test]
    fn a_long_output_does_not_hide_that_a_codex_turn_is_open() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = write_codex_session(dir.path(), "long.jsonl", "long", "/proj", now);
        add_codex_events(&path, &["task_complete", "task_started"], now);
        let long = "x".repeat(3 << 20);
        add_codex_events(&path, &["item_completed", &long], now);
        let first = CodexTurn::read(&path, None).unwrap();
        assert_eq!(first.turn, Turn::Open);
        add_codex_events(&path, &["task_complete", &long], now);
        assert_eq!(CodexTurn::read(&path, None).unwrap().turn, Turn::Ended);
        assert_eq!(CodexTurn::read(&path, Some(first)).unwrap().turn, Turn::Ended);
    }

    fn codex_call(kind: &str, id: &str) -> String {
        format!("{{\"type\":\"response_item\",\"payload\":{{\"type\":\"{kind}\",\"call_id\":\"{id}\"}}}}\n")
    }

    /// A finished chat in an open window reads idle within one look, not working for two minutes.
    /// A turn broken off by the person is the same. Before the repair both read working here.
    #[test]
    fn a_finished_codex_chat_in_an_open_window_is_idle_within_one_look() {
        for events in [&["task_started", "task_complete"][..], &["task_started", "turn_aborted"][..]] {
            let dir = tempdir().unwrap();
            let now = SystemTime::now();
            codex_home(dir.path(), "sessions", "chat", "/proj", 0, events);
            let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
            assert_eq!(detector.scan(ms(now))[0].state, LiveState::Idle, "{events:?}");
        }
    }

    /// What must never read idle: a turn that goes on, a new turn that began after one ended, a
    /// compaction, and a `codex exec` turn still at work beside a finished chat.
    #[test]
    fn a_codex_chat_at_work_never_reads_idle() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        // A turn that goes on, written a second ago.
        codex_home(dir.path(), "sessions", "open", "/proj", 1, &["task_started"]);
        // A turn that ended, and a new turn that began.
        codex_home(dir.path(), "sessions", "again", "/proj", 1, &["task_started", "task_complete", "task_started"]);
        // A compaction, as openai/codex writes it (tag rust-v0.180.0, codex-rs/rollout/src/recorder.rs):
        // the end of the turn, a compacted record with the replacement history, and the turn that
        // goes on after it.
        let compacted = codex_home(dir.path(), "sessions", "compacted", "/proj", 1, &["task_started", "task_complete"]);
        add_text(&compacted, "{\"type\":\"compacted\",\"payload\":{\"replacement_history\":[]}}\n", before(now, 1));
        add_codex_events(&compacted, &["task_started"], before(now, 1));
        // A turn of `codex exec`, open while it runs beside a finished chat.
        let exec_turn = codex_home(dir.path(), "sessions", "helper", "/proj", 0, &["task_started"]);
        let mut text = fs::read_to_string(&exec_turn).unwrap();
        text = text.replace(
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\"}}",
            "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_started\",\"turn_attribution\":{\"turn_trigger\":\"exec\"}}}",
        );
        fs::write(&exec_turn, text).unwrap();
        // The newest of the four, also where a file time is only as fine as a clock tick.
        fs::OpenOptions::new().write(true).open(&exec_turn).unwrap().set_modified(now).unwrap();
        let window = codex_window("/proj", before(now, 600));
        // The helper runs while its exec process runs: without one there is nothing at work.
        let mut exec_process = started_process(79, "/proj", before(now, 120));
        exec_process.binary = "codex".to_string();
        exec_process.may_exec = true;
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), before(now, 600)), window, exec_process]);
        let list = detector.scan(ms(now));
        let id_of = |name: &str| format!("{name}");
        let by_name = |name: &str| {
            let path = dir.path().join("sessions").join(format!("rollout-{name}.jsonl"));
            let wanted = expected_codex_session_id(&detector, &path, id_of(name).as_str());
            list.iter().find(|live| live.session_id == wanted).map(|live| live.state)
        };
        assert_eq!(by_name("open"), Some(LiveState::Working), "a turn that goes on");
        assert_eq!(by_name("again"), Some(LiveState::Working), "a new turn after one ended");
        assert_eq!(by_name("compacted"), Some(LiveState::Working), "a compaction");
        assert_eq!(by_name("helper"), Some(LiveState::Working), "a `codex exec` turn still at work");
    }

    /// The two-second look with 300 invented chats: how long the first look and the next ones take.
    /// The numbers are printed for the report of the repair; the bound is a wide one so a slow machine
    /// is not a failure. Half the chats are open turns the server can have, half are finished.
    #[test]
    fn three_hundred_codex_chats_are_looked_at_cheaply() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let mut file_bytes = 0;
        for i in 0..300 {
            let events: &[&str] = if i % 2 == 0 { &["task_started"] } else { &["task_started", "task_complete"] };
            let path = codex_home(dir.path(), "sessions", &format!("chat{i}"), "/proj", 0, events);
            add_text(&path, &format!("{}\n", "x".repeat(150_000)), now);
            file_bytes += fs::metadata(&path).unwrap().len() as usize;
        }
        let server = codex_server(dir.path(), before(now, 600));
        let mut detector = codex_claim_detector(dir.path(), vec![server]);
        let first_start = std::time::Instant::now();
        let first = detector.scan(ms(now));
        let first_took = first_start.elapsed();
        let second_start = std::time::Instant::now();
        let second = detector.scan(ms(now));
        let second_took = second_start.elapsed();
        // One chat of the 300 grows, the others are unchanged.
        let one = dir.path().join("sessions").join("rollout-chat0.jsonl");
        add_codex_events(&one, &["token_count"], now);
        let third_start = std::time::Instant::now();
        detector.scan(ms(now));
        let third_took = third_start.elapsed();
        eprintln!(
            "scan of 300 invented chats: first {first_took:?}, unchanged {second_took:?}, one grown {third_took:?}, rows {}, file MB {:.1}",
            first.len(),
            file_bytes as f64 / 1_000_000.0
        );
        assert_eq!(first.len(), second.len());
        assert!(second_took < Duration::from_secs(2), "a look that reads nothing new took {second_took:?}");
    }

    /// The records Codex 0.50 to 0.99 write when a turn goes on after one Esc: no start or end
    /// event is persisted there, only the input, the context of the model request and its items.
    fn old_codex_records_after_a_breakoff() -> String {
        [
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"go on"}}"#,
            r#"{"type":"turn_context","payload":{"cwd":"/proj","approval_policy":"on-request","sandbox_policy":{"mode":"workspace-write"},"model":"gpt-5","summary":"auto"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call","call_id":"after-esc"}}"#,
            r#"{"type":"response_item","payload":{"type":"function_call_output","call_id":"after-esc"}}"#,
        ]
        .join("\n")
            + "\n"
    }

    /// Codex 0.50 to 0.99 write no start of the new turn after one Esc. The written break-off
    /// must not hide the lines of the turn that goes on, here at the first look in the middle of it.
    #[test]
    fn an_old_codex_turn_after_a_breakoff_reads_working_at_first_look() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 0, &["turn_aborted"]);
        add_text(&path, &old_codex_records_after_a_breakoff(), now);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
    }

    /// The same when the detector first knew the break-off as an end and the records of the new
    /// turn come between two looks.
    #[test]
    fn an_old_codex_turn_after_a_breakoff_reads_working_between_two_looks() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 0, &["turn_aborted"]);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Idle);
        add_text(&path, &old_codex_records_after_a_breakoff(), now);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
    }

    /// A large write can put the input after a break-off far in front of the end of the file.
    #[test]
    fn a_long_old_codex_turn_after_a_breakoff_reads_working() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 0, &["turn_aborted"]);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Idle);
        add_text(&path, &format!("{}{}\n", old_codex_records_after_a_breakoff(), "x".repeat(70_000)), now);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
    }

    /// The scanner-level fact behind both: input or context after the break-off means that the
    /// break-off is not the written end of the last turn.
    #[test]
    fn an_old_codex_breakoff_before_new_work_is_no_written_end() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 0, &["turn_aborted"]);
        add_text(&path, &old_codex_records_after_a_breakoff(), now);
        let read = CodexTurn::read(&path, None).unwrap();
        assert!(!read.end_written);
    }

    /// A turn in Codex's server writes more than 64 KB within one look, and the file is then looked at
    /// again unchanged. The start of the turn is found, and stays known.
    #[test]
    fn a_long_codex_turn_in_the_server_reads_working_at_every_look() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let long = format!("{}\n", "x".repeat(70_000));
        let server = || codex_server(dir.path(), before(now, 600));
        let path = codex_home(dir.path(), "sessions", "chat", "/elsewhere", 0, &["task_started"]);
        add_text(&path, &long, now);
        let mut detector = codex_claim_detector(dir.path(), vec![server()]);
        for look in 0..3 {
            assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working, "look {look}");
        }
        // The same for a new turn in a chat that was known as ended.
        add_codex_events(&path, &["task_complete"], now);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Done);
        add_codex_events(&path, &["task_started"], now);
        add_text(&path, &long, now);
        for look in 0..3 {
            assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working, "second turn, look {look}");
        }
    }

    /// An unchanged file that is still fresh is not read from the front of its tail again.
    #[test]
    fn a_fresh_unchanged_codex_file_keeps_its_place() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 0, &["task_started"]);
        add_text(&path, &format!("{}\n", "x".repeat(70_000)), now);
        let stamp = Stamp::of(&fs::metadata(&path).unwrap());
        let mut first = Learned::look("codex-cli", &path, &stamp, ms(now), None);
        assert!(first.fresh);
        assert_eq!(first.codex_turn(&path), Turn::Open);
        let read_to = first.turn.as_ref().unwrap().read_to;
        let mut again = Learned::look("codex-cli", &path, &stamp, ms(now), Some(first));
        assert_eq!(again.turn.as_ref().map(|turn| turn.read_to), Some(read_to), "the next look goes on from here");
        assert_eq!(again.codex_turn(&path), Turn::Open);
        // Once the stamp is old, one look reads the tail without trusting the place.
        fs::OpenOptions::new().write(true).open(&path).unwrap().set_modified(now - Duration::from_secs(4)).unwrap();
        let old = Stamp::of(&fs::metadata(&path).unwrap());
        let mut old_look = Learned::look("codex-cli", &path, &old, ms(now), Some(again));
        assert!(!old_look.fresh && old_look.turn.is_none());
        assert_eq!(old_look.codex_turn(&path), Turn::Open);
    }

    fn add_text(path: &Path, text: &str, mtime: SystemTime) {
        use std::io::Write;
        let mut file = fs::OpenOptions::new().append(true).open(path).unwrap();
        file.write_all(text.as_bytes()).unwrap();
        file.set_modified(mtime).unwrap();
    }

    fn codex_window(cwd: &str, start: SystemTime) -> ProcessInfo {
        let mut window = started_process(78, cwd, start);
        window.binary = "codex".to_string();
        window
    }

    fn before(now: SystemTime, secs: u64) -> SystemTime {
        now - Duration::from_secs(secs)
    }

    /// The last turn is changed, and the lines after it are the same. What a detector that knew the
    /// chat says is what one says that never saw it.
    #[test]
    fn a_codex_chat_that_did_more_than_grow_is_read_from_its_end_again() {
        let now = SystemTime::now();
        let event = |kind: &str| format!("{:80}\n", format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"{kind}\"}}}}"));
        for (old, new) in [("task_started", "task_complete"), ("task_complete", "task_started")] {
            for another_file in [false, true] {
                let dir = tempdir().unwrap();
                let path = codex_home(dir.path(), "sessions", "chat", "/elsewhere", 30, &[]);
                let first_line = fs::read_to_string(&path).unwrap();
                let detector = || codex_claim_detector(dir.path(), vec![codex_server(dir.path(), before(now, 600))]);
                let mut knew = detector();
                fs::write(&path, format!("{first_line}{}{}", event(old), event("token_count"))).unwrap();
                add_text(&path, "", before(now, 30));
                let first = knew.scan(ms(now))[0].state;
                let place = if another_file { dir.path().join("restored") } else { path.clone() };
                fs::write(&place, format!("{first_line}{}{}", event(new), event("token_count"))).unwrap();
                if another_file {
                    add_text(&place, &event("token_count"), before(now, 30));
                    fs::rename(&place, &path).unwrap();
                }
                add_text(&path, "", before(now, 30));
                let (after, fresh) = (knew.scan(ms(now))[0].state, detector().scan(ms(now))[0].state);
                assert_ne!(first, fresh);
                assert_eq!(after, fresh, "{old} became {new}, another file: {another_file}");
            }
        }
    }

    #[test]
    fn a_half_written_line_is_no_place_to_go_on_from() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/elsewhere", 30, &["task_started"]);
        let whole = fs::read_to_string(&path).unwrap();
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), before(now, 600))]);
        add_text(&path, "{\"type\":\"event_msg\",\"payload\":{\"type\":\"task_complete\"}}", before(now, 30));
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working, "the line has no end yet");
        fs::write(&path, format!("{whole}{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"token_count\",\"more\":1}}}}\n")).unwrap();
        add_text(&path, "", before(now, 30));
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
        // One line that is longer than what is read: nothing to go on from, and then its end comes.
        fs::write(&path, "x".repeat(17 << 20)).unwrap();
        let read = CodexTurn::read(&path, None).unwrap();
        assert!(read.turn == Turn::NotKnown && read.mark.is_empty());
        let stamp = Stamp::of(&fs::metadata(&path).unwrap());
        let mut known = Learned::look("codex-cli", &path, &stamp, ms(now), None);
        assert_eq!(known.codex_turn(&path), Turn::NotKnown);
        add_text(&path, "\n", before(now, 30));
        let stamp = Stamp::of(&fs::metadata(&path).unwrap());
        assert!(Learned::look("codex-cli", &path, &stamp, ms(now), Some(known)).turn.is_none());
    }

    #[test]
    fn a_read_that_failed_is_tried_again_at_the_next_look() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/elsewhere", 30, &["task_started", "request_approval"]);
        let stamp = Stamp::of(&fs::metadata(&path).unwrap());
        let away = dir.path().join("away");
        let mut known = Learned::look("codex-cli", &path, &stamp, ms(now), None);
        assert_eq!(known.codex_turn(&away), Turn::NotKnown);
        assert!(!known.is_waiting("codex-cli", &away));
        let mut next = Learned::look("codex-cli", &path, &stamp, ms(now) + 2_000, Some(known));
        assert_eq!(next.codex_turn(&path), Turn::Open);
        assert!(next.is_waiting("codex-cli", &path));
        let known = Learned::look("codex-cli", &away, &stamp, ms(now), None);
        let next = Learned::look("codex-cli", &path, &stamp, ms(now) + 2_000, Some(known));
        assert!(format!("{:?}", next.header).contains("/elsewhere"), "{:?}", next.header);
        // A part that is shorter than it was said to be is no answer.
        let mut file = fs::File::open(&path).unwrap();
        assert_eq!(read_part(&mut file, 0, stamp.len + 1), None);
    }

    #[test]
    fn a_codex_call_without_an_output_may_wait_for_the_person() {
        let now = SystemTime::now();
        let state = |calls: &str, later: i64| {
            let dir = tempdir().unwrap();
            let path = codex_home(dir.path(), "sessions", "chat", "/proj", 150, &["task_started"]);
            add_text(&path, calls, before(now, 150));
            add_codex_events(&path, &["token_count"], before(now, 150));
            let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
            let live = detector.scan(ms(now) + later).remove(0);
            (live.state, live.evidence[0].detail.contains("waiting for you or running a tool"))
        };
        let (open, done) = (|id| codex_call("function_call", id), |id| codex_call("function_call_output", id));
        let turn = |kind: &str| format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"{kind}\"}}}}\n");
        let (maybe, works) = ((LiveState::Unknown, true), (LiveState::Working, false));
        assert_eq!(state(&open("a"), 0), maybe);
        assert_eq!(state(&open("a"), -40_000), works, "110 s are not quiet yet");
        assert_eq!(state(&(open("a") + &done("a")), 0), works, "it thinks");
        assert_eq!(state(&(open("a") + &done("a") + &open("b")), 0), maybe);
        assert_eq!(state(&(open("a") + &open("b") + &done("b")), 0), maybe, "b is answered, a is not");
        assert_eq!(state(&(codex_call("custom_tool_call", "c")), 0), maybe);
        assert_eq!(state(&(codex_call("custom_tool_call", "c") + &codex_call("custom_tool_call_output", "c")), 0), works);
        assert_eq!(state(&(open("a") + &turn("turn_aborted") + &turn("task_started")), 0), works, "a was in another turn");
        assert_eq!(state(&(open("a") + &turn("task_complete")), 0), (LiveState::Idle, false));
    }

    #[test]
    fn a_clock_that_was_set_back_ends_no_codex_turn() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let hour = 3_600;
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 30, &["task_started"]);
        let server = codex_server(dir.path(), before(now, 600));
        let mut detector = codex_claim_detector(dir.path(), vec![server]);
        assert_eq!(detector.scan(ms(now))[0].state, LiveState::Working);
        add_codex_events(&path, &["token_count"], before(now, hour + 5));
        let live = detector.scan(ms(now) - 3_600_000).remove(0);
        assert_eq!((live.state, live.process.map(|p| p.pid)), (LiveState::Unknown, Some(77)));
        // The same turn in a window, quiet for more than two minutes.
        add_codex_events(&path, &["token_count"], before(now, hour + 150));
        let mut detector = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 600))]);
        let live = detector.scan(ms(now) - 3_600_000).remove(0);
        assert_eq!((live.state, live.process.map(|p| p.pid)), (LiveState::Unknown, Some(78)));
    }

    #[test]
    fn a_file_time_in_the_future_is_fresh_for_two_minutes_only() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "chat", "/proj", 10, &["task_started"]);
        let claude = claude_folder(&dir.path().join("claude"), &[("chat", 10)], now);
        let mut codex = codex_claim_detector(dir.path(), vec![codex_window("/proj", before(now, 7_200))]);
        let mut claude = claim_detector(claude[0].parent().unwrap(), vec![started_process(41, "/proj", before(now, 7_200))]);
        let back = ms(now) - 3_600_000;
        for detector in [&mut codex, &mut claude] {
            let states = [0, 60_000, 119_000, 121_000, 1_200_000].map(|later| detector.scan(back + later)[0].state);
            use LiveState::{Unknown, Working};
            assert_eq!(states, [Working, Working, Working, Unknown, Unknown]);
        }
        // A new write is fresh again, also with a time in the future.
        add_codex_events(&path, &["token_count"], before(now, 5));
        assert_eq!(codex.scan(back + 1_202_000)[0].state, LiveState::Working);
    }

    #[test]
    fn an_archived_codex_chat_has_no_window_and_hides_none() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let open = codex_home(dir.path(), "sessions", "open", "/proj", 50, &["task_started"]);
        let archived = codex_home(dir.path(), "archived_sessions", "archived", "/proj", 10, &["task_started"]);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), before(now, 600)), codex_window("/proj", before(now, 300))]);
        let (open, archived) = (expected_codex_session_id(&detector, &open, "open"), expected_codex_session_id(&detector, &archived, "archived"));
        let list = detector.scan(ms(now));
        let of = |id: &str| list.iter().find(|live| live.session_id == id).map(|live| (live.state, live.process.as_ref().map(|p| p.pid)));
        assert_eq!(of(&open), Some((LiveState::Working, Some(78))));
        assert_eq!(of(&archived), Some((LiveState::Done, None)));
    }

    #[test]
    fn an_old_prompt_says_nothing_when_two_claude_processes_have_the_chat() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let start = before(now, 300);
        claude_folder(dir.path(), &[], now);
        let project = dir.path().join("projects/-proj");
        let path = write_claude_session(&project, "chat.jsonl", "chat", "/proj", true, before(now, 20));
        for (second, state) in [("unknown", LiveState::Working), ("busy", LiveState::Working), ("idle", LiveState::Idle), ("waiting", LiveState::Waiting)] {
            claude_status(dir.path(), 41, "chat", start, "unknown");
            claude_status(dir.path(), 42, "chat", start, second);
            let mut detector = claim_detector(&project, vec![started_process(41, "/proj", start), started_process(42, "/proj", start)]);
            assert_eq!(seen(&mut detector, &path, "chat", now).unwrap().0, state, "{second}");
        }
    }

    #[test]
    fn a_codex_chat_behind_a_window_is_unknown_when_its_turn_is_not_found() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = codex_home(dir.path(), "sessions", "long", "/proj", 55, &["task_started"]);
        let long = "x".repeat(1 << 20);
        add_codex_events(&path, &[long.as_str(); 17], before(now, 50));
        codex_home(dir.path(), "sessions", "window", "/proj", 5, &["task_started", "task_complete"]);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), before(now, 600)), codex_window("/proj", before(now, 300))]);
        let wanted = expected_codex_session_id(&detector, &path, "long");
        let list = detector.scan(ms(now));
        assert_eq!(list.iter().find(|live| live.session_id == wanted).map(|live| live.state), Some(LiveState::Unknown), "{list:?}");
    }

    #[test]
    fn a_stop_during_the_first_look_reads_and_keeps_nothing() {
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        static STOP: AtomicBool = AtomicBool::new(false);
        struct Declined(PathBuf);
        impl ProcessScanner for Declined {
            fn scan(&self, _: &[ProcessMatchRule]) -> Vec<ProcessInfo> {
                crate::archive_api::testkit::write_declined(&self.0);
                STOP.store(true, SeqCst);
                vec![started_process(81, "/proj", SystemTime::now() - Duration::from_secs(300))]
            }
        }
        let (data, home) = (tempdir().unwrap(), tempdir().unwrap());
        crate::archive_api::testkit::write_consented(data.path());
        claude_folder(home.path(), &[("a", 12), ("b", 20)], SystemTime::now());
        let mut detector = claim_detector(&home.path().join("projects"), vec![]);
        detector.scanner = Box::new(Declined(data.path().to_path_buf()));
        let detector = Mutex::new(detector);
        let archive = orrery_archive::Archive::in_memory().unwrap();
        let opened = opened_by(|| {
            assert!(live_list_in(data.path(), &detector, &archive, &|| STOP.load(SeqCst)).unwrap().is_empty());
        });
        assert_eq!(opened, 0);
        assert!(!remember_live_scan(&[], &|| true));
    }

    #[test]
    fn a_stop_at_the_second_agent_forgets_the_first_one_too() {
        static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        claude_folder(dir.path(), &[("first", 30)], now);
        codex_home(dir.path(), "sessions", "other", "/elsewhere", 25, &["task_started"]);
        let mut detector = codex_claim_detector(dir.path(), vec![codex_server(dir.path(), before(now, 600))]);
        detector.config.history_roots.insert("claude-code".into(), dir.path().join("projects"));
        detector.config.history_roots.insert("codex-cli".into(), dir.path().join("sessions"));
        let opened = OPENED.with(|opened| opened.get());
        STOP_AT.with(|at| at.set(Some((opened + 2, &STOP))));
        assert!(detector.scan_until(ms(now), &|| STOP.load(std::sync::atomic::Ordering::SeqCst)).is_none());
        STOP_AT.with(|at| at.set(None));
        assert!(detector.learned.is_empty());
    }

    /// The asker is the main thread, or the one that serves other commands. The archive is held.
    #[test]
    fn a_title_lookup_gives_its_thread_back_while_the_archive_is_busy() {
        use std::future::Future;
        let RemovedLiveFixture { archive, archive_path, removed_id, _dir, .. } = one_removed_live_fixture();
        let archive = std::sync::Arc::new(archive);
        let outside = rusqlite::Connection::open(&archive_path).unwrap();
        outside.execute_batch("BEGIN IMMEDIATE").unwrap();
        let writer = archive.clone();
        let removal = std::thread::spawn(move || writer.remove_session(&"b".repeat(64)));
        std::thread::sleep(Duration::from_millis(250));
        let asked = Instant::now();
        let mut answer = Box::pin(crate::archive_api::session_get_away(archive, removed_id.clone()));
        let first = answer.as_mut().poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        assert!(first.is_pending(), "the archive was not busy");
        assert!(asked.elapsed() < Duration::from_millis(100), "{:?}", asked.elapsed());
        outside.execute_batch("ROLLBACK").unwrap();
        assert_eq!(tauri::async_runtime::block_on(answer).unwrap().session.id, removed_id);
        removal.join().unwrap().unwrap();
    }

    thread_local! {
        /// How many history files this test opened.
        static OPENED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static DIRECTORIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static FILE_LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn an_empty_live_window_does_not_walk_old_history_on_every_tick() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        for i in 0..64 {
            write_claude_session(dir.path(), &format!("{i}.jsonl"), &format!("chat-{i}"), "/old", false, before(now, 9000));
        }
        let mut detector = claim_detector(dir.path(), vec![]);
        let mut look = |at| {
            DIRECTORIES.with(|n| n.set(0));
            FILE_LOOKS.with(|n| n.set(0));
            let opens = opened_by(|| assert!(detector.scan(at).is_empty()));
            (DIRECTORIES.with(|n| n.get()), FILE_LOOKS.with(|n| n.get()), opens)
        };
        let first = look(ms(now));
        let second = look(ms(now) + 2000);
        assert_eq!((first.0, first.1), (1, 64));
        assert_eq!(second, (0, 0, 0), "(directories, file looks, opens) first {first:?}, second {second:?}");
    }

    /// The shortcut also applies through the agents' real glob patterns, not only through a
    /// test history root. Two old files are enough: the second look must not stat or open either.
    #[test]
    fn an_empty_live_window_uses_the_real_history_globs() {
        let dir = tempdir().unwrap();
        let home = dir.path().canonicalize().unwrap();
        let now = SystemTime::now();
        let old = before(now, 9000);
        let project = home.join("projects/-proj");
        let month = home.join("sessions/2026/10");
        fs::create_dir_all(&project).unwrap();
        fs::create_dir_all(&month).unwrap();
        write_claude_session(&project, "quiet.jsonl", "quiet-claude", "/proj", false, old);
        write_codex_session(&month, "rollout-quiet.jsonl", "quiet-codex", "/proj", old);
        let mut detector = LiveDetector::new(Default::default(), Box::new(FakeProcessScanner::new(vec![])));
        for agent in &mut detector.known_agents {
            let patterns: &[&str] = match agent.agent_id.as_str() {
                "claude-code" => &["projects/*/*.jsonl", "projects/*/*/subagents/agent-*.jsonl"],
                "codex-cli" => &["sessions/**/rollout-*.jsonl", "sessions/**/rollout-*.jsonl.zst", "archived_sessions/rollout-*.jsonl"],
                _ => panic!("unexpected live agent"),
            };
            agent.history_patterns = patterns.iter().map(|p| home.join(p).to_string_lossy().into_owned()).collect();
        }
        assert!(detector.scan(ms(now)).is_empty());
        assert_eq!(detector.learned.len(), 2);
        DIRECTORIES.with(|n| n.set(0));
        FILE_LOOKS.with(|n| n.set(0));
        let opens = opened_by(|| assert!(detector.scan(ms(now) + 2000).is_empty()));
        assert_eq!((DIRECTORIES.with(|n| n.get()), FILE_LOOKS.with(|n| n.get()), opens), (0, 0, 0));
    }

    #[test]
    fn a_process_wakes_an_old_history_even_without_a_folder_change() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let path = write_claude_session(dir.path(), "chat.jsonl", "chat", "/proj", false, before(now, 9000));
        let mut detector = claim_detector(dir.path(), vec![]);
        assert!(detector.scan(ms(now)).is_empty());
        let folder_time = fs::metadata(dir.path()).unwrap().modified().unwrap();
        add_text(&path, "{\"type\":\"user\"}\n", now);
        assert_eq!(fs::metadata(dir.path()).unwrap().modified().unwrap(), folder_time);
        detector.scanner = Box::new(FakeProcessScanner::new(vec![claude_proc(42, "/proj")]));
        let list = detector.scan(ms(now) + 2000);
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].session_id, expected_session_id(&detector, &path, "chat"));
        assert_eq!(list[0].state, LiveState::Working);
        assert_eq!(list[0].process.as_ref().unwrap().pid, 42);
    }

    #[test]
    fn new_entries_a_clock_step_and_an_unseen_append_end_an_empty_window() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let old = before(now, 9000);
        let path = write_claude_session(dir.path(), "chat.jsonl", "chat", "/proj", false, old);
        let mut detector = claim_detector(dir.path(), vec![]);
        assert!(detector.scan(ms(now)).is_empty());
        assert_eq!(detector.scan(ms(old)).len(), 1, "the old write is recent again");
        assert!(detector.scan(ms(now)).is_empty());
        let new = write_claude_session(dir.path(), "new.jsonl", "new", "/proj", false, now);
        assert_eq!(detector.scan(ms(now) + 2000).len(), 1);
        fs::remove_file(new).unwrap();
        assert!(detector.scan(ms(now) + 4000).is_empty());
        add_text(&path, "{}\n", now);
        assert_eq!(detector.scan(ms(now) + 14_000).len(), 1, "even with no process to wake the detector");
    }


    thread_local! {
        /// Sets a stop flag when this many files were opened.
        static STOP_AT: std::cell::Cell<Option<(usize, &'static std::sync::atomic::AtomicBool)>> = const { std::cell::Cell::new(None) };
    }

    pub(super) fn count_open() {
        let opened = OPENED.with(|opened| { opened.set(opened.get() + 1); opened.get() });
        if let Some((at, stop)) = STOP_AT.with(|stop| stop.get()) {
            if opened >= at {
                stop.store(true, std::sync::atomic::Ordering::SeqCst);
            }
        }
    }

    fn opened_by(look: impl FnOnce()) -> usize {
        let before = OPENED.with(|opened| opened.get());
        look();
        OPENED.with(|opened| opened.get()) - before
    }


    /// Runs itself again with an invented home folder, because the default patterns are built from it.
    #[test]
    fn the_default_claude_folder_named_twice_is_read_once_per_look() {
        const AGAIN: &str = "ARMILLARY_TEST_CLAUDE_DEFAULT_TWICE";
        const REVERSE: &str = "ARMILLARY_TEST_CLAUDE_REVERSE_PATTERNS";
        let test_name = "live::tests::the_default_claude_folder_named_twice_is_read_once_per_look";
        if std::env::var_os(AGAIN).is_none() {
            let dir = tempdir().unwrap();
            let home = dir.path().canonicalize().unwrap();
            let real = home.join(".claude");
            fs::create_dir_all(&real).unwrap();
            let mut values = vec![
                ("plain", real.to_string_lossy().to_string()),
                ("trailing", format!("{}/", real.to_string_lossy())),
                ("tilde", "~/.claude".to_string()),
            ];
            #[cfg(unix)]
            {
                let link = home.join(".aa-link");
                std::os::unix::fs::symlink(&real, &link).unwrap();
                values.push(("link", link.to_string_lossy().to_string()));
            }
            for (mode, value) in values {
                for reverse in ["0", "1"] {
                    let run = std::process::Command::new(std::env::current_exe().unwrap())
                        .args(["--nocapture", "--exact", test_name])
                        .env(AGAIN, "1")
                        .env(REVERSE, reverse)
                        .env("HOME", &home)
                        .env("CLAUDE_CONFIG_DIR", &value)
                        .output()
                        .unwrap();
                    assert!(
                        run.status.success(),
                        "{mode} reverse={reverse}\nstdout:\n{}\nstderr:\n{}",
                        String::from_utf8_lossy(&run.stdout),
                        String::from_utf8_lossy(&run.stderr)
                    );
                    let stdout = String::from_utf8_lossy(&run.stdout);
                    assert!(stdout.contains("1 passed"), "{mode} reverse={reverse} did not run: {stdout}");
                }
            }
            return;
        }

        let home = PathBuf::from(std::env::var_os("HOME").unwrap());
        let root = home.join(".claude");
        let now = SystemTime::now();
        let written = claude_folder(&root, &[("chat", 60)], now);
        assert_eq!(written.len(), 1);
        let real_file = written[0].canonicalize().unwrap();
        let mut detector = LiveDetector::new(Default::default(), Box::new(FakeProcessScanner::new(vec![])));
        detector.reads_claude_status = true;
        if std::env::var(REVERSE).ok().as_deref() == Some("1") {
            let agent = detector.known_agents.iter_mut().find(|agent| agent.agent_id == "claude-code").unwrap();
            agent.history_patterns.reverse();
        }
        let mut first = Vec::new();
        let first_opens = opened_by(|| {
            first = detector.scan(ms(now));
        });
        let mut second = Vec::new();
        let second_opens = opened_by(|| {
            second = detector.scan(ms(now) + 2000);
        });
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(second.len(), 1, "{second:?}");
        assert_eq!(first[0].session_id, second[0].session_id);
        let kept = detector.learned.keys().map(|(_, path)| path.clone()).collect::<Vec<_>>();
        assert_eq!(kept.len(), 1, "{kept:?}");
        assert_eq!(kept[0], real_file, "the real path is kept when it is one of the two names");
        // Every run has the same home folder, so each one compares its answer with the run before.
        let answer = home.join("answer-of-the-run-before");
        if let Ok(before) = fs::read_to_string(&answer) {
            assert!(before == first[0].session_id, "the folder form or pattern order changed the session id");
        }
        fs::write(&answer, &first[0].session_id).unwrap();
        assert_eq!((first_opens, second_opens), (1, 0), "one file may be opened once, then not again while unchanged");
    }

    #[test]
    fn a_look_reads_only_new_and_changed_files() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let old = now - Duration::from_secs(9000);
        for i in 0..30 {
            write_claude_session(dir.path(), &format!("{i}.jsonl"), &format!("chat-{i}"), "/old", false, old);
        }
        let open = write_claude_session(dir.path(), "open.jsonl", "open", "/proj", false, now - Duration::from_secs(60));
        let mut detector = claim_detector(dir.path(), vec![claude_proc(41, "/proj")]);
        let states = |list: Vec<Live>| list.into_iter().map(|live| (live.session_id, live.state)).collect::<Vec<_>>();
        let first = states(detector.scan(ms(now)));
        assert_eq!(first.len(), 1);
        assert_eq!(opened_by(|| assert_eq!(states(detector.scan(ms(now))), first)), 0, "nothing changed");
        write_claude_session(dir.path(), "new.jsonl", "new", "/old", false, old);
        assert_eq!(opened_by(|| assert_eq!(states(detector.scan(ms(now))), first)), 1, "one file is new");
        // What was read while the last write is only a moment old is read once more.
        let file = fs::OpenOptions::new().append(true).open(&open).unwrap();
        file.set_modified(SystemTime::now()).unwrap();
        assert!(opened_by(|| { detector.scan(now_unix_ms()); }) > 0);
        assert!(opened_by(|| { detector.scan(now_unix_ms()); }) > 0);
        // A file that is gone is forgotten.
        fs::remove_file(dir.path().join("0.jsonl")).unwrap();
        detector.scan(ms(now));
        assert_eq!(detector.learned.len(), 31);
    }

    /// Each change leaves the time of the last write, and most of them the size, as they were.
    #[test]
    fn a_changed_file_never_gets_the_old_answer() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        let wrote = now - Duration::from_secs(60);
        let path = write_claude_session(dir.path(), "chat.jsonl", "chat-a", "/proj-a", false, wrote);
        let mut detector = claim_detector(dir.path(), vec![claude_proc(41, "/proj-a"), claude_proc(42, "/proj-b")]);
        let pid = |detector: &mut LiveDetector, id: &str| seen(detector, &path, id, now).and_then(|(_, pid)| pid);
        assert_eq!(pid(&mut detector, "chat-a"), Some(41));
        // Written over in place.
        write_claude_session(dir.path(), "chat.jsonl", "chat-b", "/proj-b", false, wrote);
        assert_eq!(pid(&mut detector, "chat-b"), Some(42));
        // Another file under the same name.
        let other = write_claude_session(dir.path(), "other.txt", "chat-c", "/proj-a", false, wrote);
        fs::rename(other, &path).unwrap();
        assert_eq!(pid(&mut detector, "chat-c"), Some(41));
        // A waiting signal at the end, and then an answer.
        let add = |line: &str| {
            use std::io::Write;
            let mut file = fs::OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(file, "{line}").unwrap();
            file.set_modified(wrote).unwrap();
        };
        add("{\"type\":\"permission_prompt\"}");
        assert_eq!(seen(&mut detector, &path, "chat-c", now).unwrap().0, LiveState::Waiting);
        add("{\"type\":\"user\"}");
        assert_eq!(seen(&mut detector, &path, "chat-c", now).unwrap().0, LiveState::Working);
    }

    #[test]
    fn a_codex_turn_read_in_parts_is_the_same_as_read_at_once() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("chat.jsonl");
        fs::write(&path, "").unwrap();
        let event = |kind: &str| format!("{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"{kind}\"}}}}\n");
        let mut text = String::new();
        let mut known = None;
        let mut seed = 7u32;
        for step in 0..400 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            match (seed >> 16) % 10 {
                8 => text += &codex_call("function_call", &format!("call-{}", step % 7)),
                9 => text += &codex_call("function_call_output", &format!("call-{}", step % 5)),
                0 => text += &event("task_started"),
                1 => text += &event("task_complete"),
                // Half of a line now, the other half at the next step.
                2 => {
                    let line = event("task_started");
                    fs::write(&path, format!("{text}{}", &line[..line.len() / 2])).unwrap();
                    known = CodexTurn::read(&path, known);
                    text += &line;
                }
                3 => text += &event(&"x".repeat(70_000)),
                // The chat is taken back, so the file is shorter, and then other text follows.
                4 => text.truncate(text[..text.len() / 2].rfind('\n').map_or(0, |at| at + 1)),
                _ => text += &event(&format!("token_count {step}")),
            }
            fs::write(&path, &text).unwrap();
            known = CodexTurn::read(&path, known);
            let at_once = CodexTurn::read(&path, None).unwrap();
            let in_parts = known.as_ref().unwrap();
            assert_eq!(in_parts.turn, at_once.turn, "step {step}");
            let sorted = |read: &CodexTurn| { let mut calls = read.calls.clone(); calls.sort(); calls };
            assert_eq!(sorted(in_parts), sorted(&at_once), "step {step}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn the_scanner_names_the_home_of_the_codex_server() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let bin = root.join("codex-home/packages/app-server-daemon/releases/0.180.0/bin");
        fs::create_dir_all(&bin).unwrap();
        let program = compile_sleep_program(&bin, "codex");
        let server = spawn_codex(&program, &root, &["app-server", "--listen", "unix://", "--managed-daemon"]);
        let updater = spawn_codex(&program, &root, &["app-server", "daemon", "pid-update-loop"]);
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "codex", server.id()).expect("the server is listed");
        assert_eq!((found.binary.as_str(), found.cwd), (CODEX_SERVER, Some(root.join("codex-home"))));
        assert!(scanner.scan(&process_rules(&["codex"])).iter().all(|p| p.pid != updater.id()));
        server.end();
        updater.end();
    }

    /// Codex starts its server by a fork and an exec, and a look can fall in between.
    #[cfg(unix)]
    #[test]
    fn a_codex_server_first_seen_before_its_program_is_found_later() {
        let dir = tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let bin = root.join("codex-home/packages/app-server-daemon/releases/0.180.0/bin");
        fs::create_dir_all(&bin).unwrap();
        let program = compile_sleep_program(&bin, "codex");
        let go = root.join("go");
        let script = format!("while [ ! -e '{}' ]; do sleep 0.05; done; exec '{}' app-server --managed-daemon", go.display(), program.display());
        let server = spawn_codex(Path::new("/bin/sh"), &root, &["-c", &script]);
        let scanner = SysinfoProcessScanner::new();
        let rules = process_rules(&["codex"]);
        assert!(scanner.scan(&rules).iter().all(|p| p.pid != server.id()));
        fs::write(&go, "").unwrap();
        let found = scan_for_pid(&scanner, "codex", server.id()).map(|p| (p.binary, p.cwd));
        server.end();
        assert_eq!(found, Some((CODEX_SERVER.to_string(), Some(root.join("codex-home")))));
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_uses_argv0_for_an_installer_versioned_binary() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let versions = dir.path().join("versions");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&versions).unwrap();
        let versioned = compile_sleep_program(&versions, "2.1.358");
        let link = dir.path().join("claude");
        std::os::unix::fs::symlink(&versioned, &link).unwrap();
        let child = std::process::Command::new(&link)
            .arg("30")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("installer-link", child.id());
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "claude", child.id())
            .expect("the claude link shape must identify the versioned executable");
        assert!(found.cwd.is_some());
        child.end();

        use std::os::unix::process::CommandExt;
        let child = std::process::Command::new(&versioned)
            .arg0("claude")
            .arg("30")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("installer-arg0", child.id());
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "claude", child.id())
            .expect("argv[0] alone must identify the versioned executable");
        assert!(found.cwd.is_some());
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_uses_a_python_script_but_not_its_later_arguments() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let entry_dir = dir.path().join("entry");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&entry_dir).unwrap();
        let positive = entry_dir.join("claude");
        fs::write(&positive, b"import time\ntime.sleep(30)\n").unwrap();
        let python = python3_program();
        let child = std::process::Command::new(&python)
            .arg(&positive)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("python-positive", child.id());
        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "claude", child.id())
            .expect("a Python interpreter running a script named claude must match");
        assert!(found.cwd.is_some());
        child.end();

        let server = entry_dir.join("server.py");
        fs::write(&server, b"import time\ntime.sleep(30)\n").unwrap();
        let child = std::process::Command::new(&python)
            .arg(&server)
            .arg(&positive)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("python-negative", child.id());
        let scanner = SysinfoProcessScanner::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(&process_rules(&["claude"])).into_iter().all(|p| p.pid != child.id()),
                "a path ending in claude later in Python's arguments is not the script"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_does_not_use_a_later_node_argument_as_the_script() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let entry_dir = dir.path().join("entry");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&entry_dir).unwrap();
        let server = entry_dir.join("server.js");
        let decoy = entry_dir.join("claude");
        fs::write(&server, b"").unwrap();
        fs::write(&decoy, b"").unwrap();
        let node = compile_sleep_program(dir.path(), "node");
        let child = std::process::Command::new(node)
            .arg(&server)
            .arg(&decoy)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        print_real_process_shape("node-negative", child.id());
        let scanner = SysinfoProcessScanner::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(&process_rules(&["claude"])).into_iter().all(|p| p.pid != child.id()),
                "a path ending in claude later in node's arguments is not the script"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_does_not_use_a_data_path_in_a_non_node_command() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let entry_dir = dir.path().join("entry");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&entry_dir).unwrap();
        let entry = entry_dir.join("claude");
        fs::write(&entry, b"").unwrap();
        let tailcopy = compile_sleep_program(dir.path(), "tailcopy");
        let child = std::process::Command::new(tailcopy)
            .arg("-f")
            .arg(&entry)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        let scanner = SysinfoProcessScanner::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(&process_rules(&["claude"])).into_iter().all(|p| p.pid != child.id()),
                "a file named claude in another command's arguments is not the agent"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn sysinfo_scanner_never_counts_a_desktop_app_bundle_as_the_cli() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let bundle_bin = dir.path().join("Claude.app/Contents/MacOS");
        fs::create_dir(&project).unwrap();
        fs::create_dir_all(&bundle_bin).unwrap();
        let source = [PathBuf::from("/bin/sleep"), PathBuf::from("/usr/bin/sleep")]
            .into_iter()
            .find(|p| p.is_file())
            .unwrap();
        fs::copy(source, bundle_bin.join("Claude")).unwrap();
        let child = std::process::Command::new(bundle_bin.join("Claude"))
            .arg("30")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        let scanner = SysinfoProcessScanner::new();
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            assert!(
                scanner.scan(&process_rules(&["claude"])).into_iter().all(|p| p.pid != child.id()),
                "a desktop app bundle is not the command line agent"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        child.end();
    }



    #[cfg(target_os = "macos")]
    #[test]
    fn sysinfo_scanner_never_counts_a_process_of_another_user() {
        let scanner = SysinfoProcessScanner::new();
        assert!(
            scanner.scan(&process_rules(&["launchd"])).into_iter().all(|p| p.pid != 1),
            "launchd belongs to root and must not be evidence for this person's agent"
        );
    }

    #[cfg(unix)]
    #[test]
    fn old_transcript_stays_live_while_its_real_process_runs_and_leaves_with_it() {
        let dir = tempdir().unwrap();
        let history = dir.path().join("history");
        let project = dir.path().join("project");
        fs::create_dir(&history).unwrap();
        fs::create_dir(&project).unwrap();
        let project_real = fs::canonicalize(&project).unwrap();
        let project_text = project_real.to_string_lossy().into_owned();
        let cwd_json = serde_json::to_string(&project_text).unwrap();
        let session_file = history.join("session.jsonl");
        fs::write(
            &session_file,
            format!(
                "{{\"type\":\"user\",\"sessionId\":\"real-live\",\"cwd\":{cwd_json},\"timestamp\":\"2026-10-12T15:00:00Z\"}}\n{{\"type\":\"assistant\",\"sessionId\":\"real-live\",\"cwd\":{cwd_json},\"timestamp\":\"2026-10-12T15:00:05Z\"}}\n"
            ),
        ).unwrap();
        let old = SystemTime::now() - Duration::from_secs(20 * 60);
        fs::OpenOptions::new()
            .write(true)
            .open(&session_file)
            .unwrap()
            .set_modified(old)
            .unwrap();

        let claude = compile_sleep_program(dir.path(), "claude");
        let child = std::process::Command::new(claude)
            .arg("--continue")
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let child = ChildGuard(child);
        let mut roots = HashMap::new();
        roots.insert("claude-code".to_string(), history.clone());
        let config = LiveDetectorConfig {
            history_roots: roots,
            active_window_secs: 900,
            idle_threshold_secs: 120,
            min_emit_interval: Duration::from_millis(250),
        };
        let mut detector = LiveDetector::new(config, Box::new(SysinfoProcessScanner::new()));
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut found = None;
        while Instant::now() < deadline {
            let list = detector.scan(now_unix_ms());
            if list.iter().any(|l| l.process.as_ref().map(|p| p.pid) == Some(child.id())) {
                found = Some(list);
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let list = found.expect("the old transcript must stay live while its real process runs");
        assert_eq!(list.len(), 1, "{list:?}");
        assert_eq!(list[0].state, LiveState::Idle);
        assert_eq!(list[0].process.as_ref().map(|p| p.pid), Some(child.id()));

        child.end();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let list = detector.scan(now_unix_ms());
            if list.is_empty() {
                break;
            }
            assert!(Instant::now() < deadline, "the finished process must not keep the old chat live: {list:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_project_root_matches_the_real_process_folder() {
        let dir = tempdir().unwrap();
        let real_project = dir.path().join("real-project");
        let real_src = real_project.join("src");
        fs::create_dir_all(&real_src).unwrap();
        let link_project = dir.path().join("linked-project");
        std::os::unix::fs::symlink(&real_project, &link_project).unwrap();

        let real_cwd = fs::canonicalize(&real_src).unwrap().to_string_lossy().into_owned();
        let linked_cwd = link_project.join("src").to_string_lossy().into_owned();
        let linked_root = link_project.to_string_lossy().into_owned();
        let real_root = real_project.to_string_lossy().into_owned();

        let procs = vec![proc_at(19, Some(&real_cwd))];
        let cache = RefCell::new(CanonicalPathCache::default());
        let mut found = None;
        for _ in 0..30 {
            found = matching_processes_cached(&claude_agent(), Some(&linked_root), &procs, 0, &cache)
                .into_iter()
                .next()
                .map(|p| p.pid);
            if found.is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(found, Some(19));

        let procs = vec![proc_at(20, Some(&linked_cwd))];
        let found = find_matching_process(&claude_agent(), Some(&real_root), &procs);
        assert_eq!(
            found.map(|p| p.pid),
            None,
            "a real scan already reports the target folder, so a linked process spelling is not resolved"
        );
    }

    #[test]
    fn filesystem_root_never_contains_every_process() {
        let procs = vec![proc_at(21, Some("/Users/example/project"))];
        assert!(find_matching_process(&claude_agent(), Some("/"), &procs).is_none());
    }


    #[cfg(unix)]
    #[test]
    #[ignore = "spawns 800 processes; run explicitly for scan timing"]
    fn sysinfo_scanner_measurement_800_processes() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let script_dir = dir.path().join("scripts");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&script_dir).unwrap();
        let script = script_dir.join("cli.js");
        fs::write(&script, b"").unwrap();
        let node = compile_sleep_program(dir.path(), "node");
        let mut children = Vec::new();
        for _ in 0..800 {
            let child = std::process::Command::new(&node)
                .arg(&script)
                .current_dir(&project)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .spawn()
                .expect("an invented scan benchmark process must start");
            children.push(ChildGuard(child));
        }

        let scanner = SysinfoProcessScanner::new();
        let rules = vec![
            npm_process_rule("claude", "@anthropic-ai/claude-code"),
            npm_process_rule("codex", "@openai/codex"),
        ];
        let _ = scanner.scan(&rules);
        let scans = 5;
        let started = Instant::now();
        for _ in 0..scans {
            let _ = scanner.scan(&rules);
        }
        let total_ms = started.elapsed().as_secs_f64() * 1000.0;
        eprintln!(
            "process_scan_benchmark processes=800 scans={scans} total_ms={total_ms:.3} average_ms={:.3}",
            total_ms / scans as f64,
        );
        for child in children {
            child.end();
        }
    }

    #[cfg(unix)]
    #[test]
    fn sysinfo_scanner_treats_a_same_name_child_as_a_helper() {
        let dir = tempdir().unwrap();
        let project = dir.path().join("project");
        let parent_dir = dir.path().join("parent");
        let child_dir = dir.path().join("child");
        fs::create_dir(&project).unwrap();
        fs::create_dir(&parent_dir).unwrap();
        fs::create_dir(&child_dir).unwrap();
        let child_bin = compile_sleep_program(&child_dir, "claude");
        let parent_bin = parent_dir.join("claude");
        let parent_source = dir.path().join("parent.rs");
        let pid_file = dir.path().join("helper.pid");
        fs::write(
            &parent_source,
            r#"use std::process::Command;

fn main() {
    let mut args = std::env::args().skip(1);
    let child = args.next().expect("child path");
    let pid_file = args.next().expect("pid file");
    let mut command = Command::new(child);
    command.arg("300");
    if let Some(cwd) = args.next() {
        command.current_dir(cwd);
    }
    let mut child = command.spawn().expect("spawn child");
    std::fs::write(pid_file, child.id().to_string()).expect("write pid");
    let _ = child.wait();
}
"#,
        ).unwrap();
        let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".to_string());
        let output = std::process::Command::new(rustc)
            .arg("--edition=2021")
            .arg("-o")
            .arg(&parent_bin)
            .arg(&parent_source)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "helper parent did not compile: {}",
            String::from_utf8_lossy(&output.stderr)
        );

        let parent = std::process::Command::new(&parent_bin)
            .arg(&child_bin)
            .arg(&pid_file)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let parent = ChildGuard(parent);
        let deadline = Instant::now() + Duration::from_secs(5);
        let helper_pid: i32 = loop {
            if let Ok(text) = fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse() {
                    break pid;
                }
            }
            assert!(Instant::now() < deadline, "the helper parent never wrote its child pid");
            std::thread::sleep(Duration::from_millis(30));
        };

        let scanner = SysinfoProcessScanner::new();
        let found = scan_for_pid(&scanner, "claude", parent.id())
            .expect("the parent agent process must appear in the scan");
        assert!(found.cwd.is_some());
        assert!(
            scanner.scan(&process_rules(&["claude"])).into_iter().all(|p| p.pid != helper_pid as u32),
            "a same-name child must not become independent evidence for another chat"
        );

        unsafe {
            libc::kill(helper_pid, libc::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(100));
        parent.end();

        let other_project = dir.path().join("other-project");
        fs::create_dir(&other_project).unwrap();
        let parent = std::process::Command::new(&parent_bin)
            .arg(&child_bin)
            .arg(&pid_file)
            .arg(&other_project)
            .current_dir(&project)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let parent = ChildGuard(parent);
        let deadline = Instant::now() + Duration::from_secs(5);
        let other_pid: i32 = loop {
            if let Ok(text) = fs::read_to_string(&pid_file) {
                if let Ok(pid) = text.trim().parse() {
                    if pid != helper_pid {
                        break pid;
                    }
                }
            }
            assert!(Instant::now() < deadline, "the second helper parent never wrote its child pid");
            std::thread::sleep(Duration::from_millis(30));
        };
        let scanner = SysinfoProcessScanner::new();
        assert!(
            scan_for_pid(&scanner, "claude", parent.id()).is_some(),
            "the parent in its own folder must count"
        );
        assert!(
            scan_for_pid(&scanner, "claude", other_pid as u32).is_some(),
            "a same-name child in another folder is a separate possible chat and must count"
        );
        unsafe {
            libc::kill(other_pid, libc::SIGKILL);
        }
        std::thread::sleep(Duration::from_millis(100));
        parent.end();
    }

    #[test]
    fn npm_package_paths_match_whole_package_segments() {
        assert!(path_inside_npm_package(
            OsStr::new("/Users/runner/work/_temp/arm-next-codex/npm-global/lib/node_modules/@openai/codex/bin/codex.js"),
            "@openai/codex",
        ));
        assert!(path_inside_npm_package(
            OsStr::new("/Users/runner/work/_temp/arm-next-gemini/npm-global/lib/node_modules/@google/gemini-cli/bundle/gemini.js"),
            "@google/gemini-cli",
        ));
        assert!(path_inside_npm_package(
            OsStr::new("/Users/runner/work/_temp/arm-next-opencode/npm-global/lib/node_modules/@opencode/cli/bin/opencode.exe"),
            "@opencode/cli",
        ));
        assert!(path_inside_npm_package(
            OsStr::new("/Users/runner/work/_temp/arm-next-codex/npm-global/lib/node_modules/@openai/codex/node_modules/@openai/codex-darwin-arm64/vendor/aarch64-apple-darwin/bin/codex"),
            "@openai/codex",
        ));
        assert!(path_inside_npm_package(
            OsStr::new("/Users/runner/work/_temp/arm-next-claude/npm-global/lib/node_modules/@anthropic-ai/claude-code/cli-wrapper.cjs"),
            "@anthropic-ai/claude-code",
        ));

        assert!(!path_inside_npm_package(OsStr::new("/Users/runner/project/cli.js"), "@anthropic-ai/claude-code"));
        assert!(!path_inside_npm_package(OsStr::new("/Users/runner/project/codex.js"), "@openai/codex"));
        assert!(!path_inside_npm_package(
            OsStr::new("/Users/runner/project/node_modules/@openai/codex-cli/bin/codex.js"),
            "@openai/codex",
        ));
        assert!(!path_inside_npm_package(
            OsStr::new("/Users/runner/project/other_modules/@openai/codex/bin/codex.js"),
            "@openai/codex",
        ));
        assert!(!path_inside_npm_package(
            OsStr::new("/Users/runner/project/node_modules/@openai/codex"),
            "@openai/codex",
        ));
        assert!(path_inside_npm_package(
            OsStr::new("/Users/runner/project/node_modules/@openai/codex/../codex/bin/codex.js"),
            "@openai/codex",
        ));
        assert!(!path_inside_npm_package(
            OsStr::new("/Users/runner/project/node_modules/@openai/codex/../../codex/bin/codex.js"),
            "@openai/codex",
        ));

        assert!(npm_exec_title_matches(OsStr::new("npm exec @openai/codex"), "@openai/codex"));
        assert!(npm_exec_title_matches(OsStr::new("npm exec @openai/codex -- resume"), "@openai/codex"));
        assert!(!npm_exec_title_matches(OsStr::new("npm exec @openai/codex-cli"), "@openai/codex"));
        assert!(!npm_exec_title_matches(OsStr::new("node npm exec @openai/codex"), "@openai/codex"));
        assert!(path_tail_matches_packaged_agent(OsStr::new("/x/bin/codex-aarch64-apple-darwin"), "codex"));
        assert!(!path_tail_matches_packaged_agent(OsStr::new("/x/bin/rg"), "codex"));
        assert!(path_inside_install_path(
            OsStr::new("/Users/runner/.local/share/claude/versions/2.1.358"),
            ".local/share/claude/versions",
        ));
        assert!(!path_inside_install_path(
            OsStr::new("/Users/runner/project/versions/2.1.358"),
            ".local/share/claude/versions",
        ));
    }

    #[test]
    fn interpreter_script_uses_only_the_script_position() {
        let cmd = |parts: &[&str]| parts.iter().map(|part| OsString::from(*part)).collect::<Vec<_>>();
        assert_eq!(
            interpreter_script(&cmd(&["node", "server.js", "/tmp/claude"]), "node"),
            Some(OsStr::new("server.js")),
        );
        assert_eq!(
            interpreter_script(&cmd(&["node", "--require", "setup.js", "/tmp/claude"]), "node"),
            Some(OsStr::new("/tmp/claude")),
        );
        for options in [&["--inspect"][..], &["--inspect-brk"], &["--inspect-port", "9229"], &["--inspect-publish-uid", "http"]] {
            let line = [&["node"][..], options, &["/tmp/claude"]].concat();
            assert_eq!(interpreter_script(&cmd(&line), "node"), Some(OsStr::new("/tmp/claude")), "{line:?}");
        }
        assert_eq!(
            interpreter_script(&cmd(&["deno", "run", "/tmp/claude"]), "deno"),
            Some(OsStr::new("/tmp/claude")),
        );
        assert_eq!(
            interpreter_script(&cmd(&["bun", "run", "/tmp/claude"]), "bun"),
            Some(OsStr::new("/tmp/claude")),
        );
        assert_eq!(
            interpreter_script(&cmd(&["node", "run", "/tmp/claude"]), "node"),
            Some(OsStr::new("run")),
        );
        assert_eq!(interpreter_script(&cmd(&["python3", "-m", "claude"]), "python3"), None);
        assert_eq!(interpreter_script(&cmd(&["python3", "-c", "pass", "claude"]), "python3"), None);
        assert!(is_interpreter_name("node"));
        assert!(is_interpreter_name("bun"));
        assert!(is_interpreter_name("deno"));
        assert!(is_interpreter_name("python3.12"));
        assert!(is_interpreter_name("Python"));
        assert!(is_interpreter_name("Python3.12"));
    }

    #[test]
    fn canonical_cache_remembers_results_and_retries_failures_after_a_minute() {
        let dir = tempdir().unwrap();
        let existing = dir.path().join("project");
        fs::create_dir(&existing).unwrap();
        let missing = dir.path().join("missing");
        let cache = RefCell::new(CanonicalPathCache::default());
        let existing_text = existing.to_string_lossy().into_owned();
        let missing_text = missing.to_string_lossy().into_owned();

        assert!(canonical_path_cached(&cache, &existing_text, 10_000).is_some());
        assert!(canonical_path_cached(&cache, &existing_text, 20_000).is_some());
        assert_eq!(cache.borrow().attempts, 1);

        assert!(canonical_path_cached(&cache, &missing_text, 20_000).is_none());
        assert!(canonical_path_cached(&cache, &missing_text, 30_000).is_none());
        assert_eq!(cache.borrow().attempts, 2);
        assert!(canonical_path_cached(&cache, &missing_text, 81_000).is_none());
        assert_eq!(cache.borrow().attempts, 3, "a failure may be tried again after one minute");
    }

    fn hanging_scan_resolver(path: &str) -> Option<String> {
        if normalize_path_str(path) == "/slow-linked-project" {
            std::thread::sleep(Duration::from_millis(1_200));
            Some("/real-slow-project".to_string())
        } else {
            Some(normalize_path_str(path))
        }
    }

    #[test]
    fn one_hanging_folder_does_not_freeze_a_scan_of_200_chats() {
        let dir = tempdir().unwrap();
        let now = SystemTime::now();
        write_claude_session(dir.path(), "text.jsonl", "text", "/proj-text", false, now);
        write_claude_session(dir.path(), "000-slow.jsonl", "slow", "/slow-linked-project", false, now);
        for index in 0..198 {
            write_claude_session(
                dir.path(),
                &format!("filler-{index:03}.jsonl"),
                &format!("filler-{index}"),
                &format!("/missing-project-{index:03}"),
                false,
                now,
            );
        }
        let processes = vec![claude_proc(41, "/proj-text"), claude_proc(42, "/real-slow-project")];
        let mut detector = claim_detector(dir.path(), processes);
        detector.path_cache = RefCell::new(CanonicalPathCache::with_resolver(hanging_scan_resolver));

        let started = Instant::now();
        let first = detector.scan(ms(now) + 1_000);
        let first_ms = started.elapsed().as_secs_f64() * 1000.0;
        eprintln!("hanging_canonical_scan_ms={first_ms:.3}");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "one hanging folder froze the scan for {first_ms:.3} ms"
        );
        assert!(
            first.iter().any(|live| live.process.as_ref().is_some_and(|p| p.pid == 41)),
            "a textual folder match must still be found while another folder hangs: {first:?}"
        );
        assert!(
            first.iter().all(|live| live.process.as_ref().is_none_or(|p| p.pid != 42)),
            "the slow folder must wait for its real-path answer: {first:?}"
        );

        std::thread::sleep(Duration::from_millis(1_300));
        let second = detector.scan(ms(now) + 3_000);
        assert!(
            second.iter().any(|live| live.process.as_ref().is_some_and(|p| p.pid == 42)),
            "the next scan must use the completed real-path answer: {second:?}"
        );
    }

    #[cfg(unix)]
    fn uncached_project_path_match_for_benchmark(root: &str, cwd: &str) -> bool {
        if path_is_within(root, cwd) {
            return true;
        }
        let Some(real_root) = canonical_path_text(root) else {
            return false;
        };
        let real_cwd = canonical_path_text(cwd).unwrap_or_else(|| cwd.to_string());
        path_is_within(&real_root, &real_cwd)
    }

    #[cfg(unix)]
    #[test]
    fn canonicalization_measurement_200_chats_and_20_processes() {
        let dir = tempdir().unwrap();
        let real = dir.path().join("real");
        let link = dir.path().join("linked");
        fs::create_dir(&real).unwrap();
        let mut roots = Vec::new();
        for index in 0..200 {
            let project = real.join(format!("project-{index}"));
            fs::create_dir(&project).unwrap();
            if index < 20 {
                fs::create_dir(project.join("work")).unwrap();
            }
            roots.push(link.join(format!("project-{index}")).to_string_lossy().into_owned());
        }
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let cwds = (0..20)
            .map(|index| {
                fs::canonicalize(real.join(format!("project-{index}")).join("work"))
                    .unwrap()
                    .to_string_lossy()
                    .into_owned()
            })
            .collect::<Vec<_>>();

        let before_start = Instant::now();
        let mut before_hits = 0;
        for root in &roots {
            for cwd in &cwds {
                if uncached_project_path_match_for_benchmark(root, cwd) {
                    before_hits += 1;
                }
            }
        }
        let before_ms = before_start.elapsed().as_secs_f64() * 1000.0;

        let cache = RefCell::new(CanonicalPathCache::default());
        for root in &roots {
            for cwd in &cwds {
                let _ = project_path_matches_cached(root, cwd, None, 100_000, &cache);
            }
        }
        let warm_deadline = Instant::now() + Duration::from_secs(5);
        while cache.borrow().entries.values().any(|entry| matches!(entry, CachedCanonicalPath::Pending)) {
            assert!(Instant::now() < warm_deadline, "canonical cache answers never arrived");
            std::thread::sleep(Duration::from_millis(10));
            cache.borrow_mut().drain_answers(100_000);
        }

        let after_start = Instant::now();
        let mut after_hits = 0;
        for root in &roots {
            for cwd in &cwds {
                if project_path_matches_cached(root, cwd, None, 100_000, &cache) {
                    after_hits += 1;
                }
            }
        }
        let after_ms = after_start.elapsed().as_secs_f64() * 1000.0;
        let attempts = cache.borrow().attempts;
        eprintln!(
            "canonicalization_benchmark chats=200 processes=20 before_ms={before_ms:.3} after_ms={after_ms:.3} cached_attempts={attempts} before_hits={before_hits} after_hits={after_hits}"
        );
        assert_eq!(before_hits, after_hits);
        assert!(attempts <= 200, "200 chat folders may each resolve once; process folders are already real");
    }

    #[test]
    fn home_project_matches_only_the_home_folder_itself() {
        let home = "/tmp/armillary-invented-home";
        assert!(project_path_matches(home, home, Some(home)));
        assert!(project_path_matches(&format!("{home}/"), home, Some(home)));
        assert!(!project_path_matches(home, &format!("{home}/other-project"), Some(home)));
        assert!(project_path_matches(
            &format!("{home}/project"),
            &format!("{home}/project/src"),
            Some(home),
        ));
    }

}
