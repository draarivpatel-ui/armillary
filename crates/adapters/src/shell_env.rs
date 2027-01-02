//! The documented folder variables of the agents, when a Mac app does not inherit the user's shell.
//!
//! A terminal-started Armillary already has the exported ones of these variables; variables set
//! in a startup file without `export` stay invisible there too. A Finder or Dock start normally
//! has none. After consent, and only after consent, one login-shell lookup at a time asks for the
//! names in [`NAMES`]; a stop clears the answer, so a later consent can start a fresh lookup. The
//! lookup runs on its own thread, callers use only what is already cached, and bounded waits exist
//! for the first discovery and the user-started first scan. No other environment variable is kept,
//! shown or logged.

use crate::env::{Environment, TargetOs};
use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Documented variables that move an agent's history folder. Only these names are ever asked for.
pub const NAMES: [&str; crate::path_expansion::MOVED_HOME_VARS.len()] = crate::path_expansion::MOVED_HOME_VARS;

const SHELL_LIMIT: Duration = Duration::from_secs(5);
const MAX_OUTPUT: usize = 1 << 20;
#[cfg(test)]
const MARK: &str = "__ARMILLARY_ENV__";

type Found = Vec<(&'static str, String)>;

enum State {
    New,
    Running,
    Done(Found),
}

struct Shared {
    state: Mutex<State>,
    ready: Condvar,
    child: Mutex<Option<u32>>,
    generation: AtomicU64,
    cancelled: AtomicBool,
}

fn shared_state() -> &'static Shared {
    static SHARED: OnceLock<Shared> = OnceLock::new();
    SHARED.get_or_init(|| Shared {
        state: Mutex::new(State::New),
        ready: Condvar::new(),
        child: Mutex::new(None),
        generation: AtomicU64::new(0),
        cancelled: AtomicBool::new(false),
    })
}

fn lock_state(shared: &Shared) -> MutexGuard<'_, State> {
    shared.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Start the one shell lookup. It is the caller's duty to call this only after consent.
/// Calling it more than once is cheap and never starts a second shell at the same time.
pub fn prepare() {
    let shared = shared_state();
    let generation = {
        let mut state = lock_state(shared);
        match *state {
            State::New => {
                let generation = shared.generation.fetch_add(1, Ordering::SeqCst) + 1;
                shared.cancelled.store(false, Ordering::SeqCst);
                *state = State::Running;
                generation
            }
            _ => return,
        }
    };
    let spawned = std::thread::Builder::new()
        .name("agent-folder-env".into())
        .spawn(move || {
            let found = found_in_login_shell(generation);
            let shared = shared_state();
            let mut state = lock_state(shared);
            if generation == shared.generation.load(Ordering::SeqCst)
                && !shared.cancelled.load(Ordering::SeqCst)
            {
                *state = State::Done(found);
                drop(state);
                shared.ready.notify_all();
            }
        });
    if spawned.is_err() {
        let shared = shared_state();
        let mut state = lock_state(shared);
        *state = if generation == shared.generation.load(Ordering::SeqCst)
            && !shared.cancelled.load(Ordering::SeqCst)
        {
            State::Done(Vec::new())
        } else {
            State::New
        };
        drop(state);
        shared.ready.notify_all();
    }
}

/// End the running login shell, as when consent is withdrawn. A later accepted first screen may
/// start a fresh lookup; the cancelled lookup never publishes partial values.
pub fn cancel() {
    let shared = shared_state();
    shared.cancelled.store(true, Ordering::SeqCst);
    shared.generation.fetch_add(1, Ordering::SeqCst);
    if let Some(pid) = *shared.child.lock().unwrap_or_else(|e| e.into_inner()) {
        kill_process_group(pid);
    }
    *lock_state(shared) = State::New;
    shared.ready.notify_all();
}

/// Wait for the shell answer by at most `limit`. This never starts the shell by itself.
pub fn wait_ready(limit: Duration) -> bool {
    let shared = shared_state();
    let deadline = Instant::now() + limit;
    let mut state = lock_state(shared);
    loop {
        match &*state {
            State::Done(_) => return true,
            State::New => return false,
            State::Running => {
                let now = Instant::now();
                if now >= deadline {
                    return false;
                }
                let (next, timeout) = shared
                    .ready
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(|e| e.into_inner());
                state = next;
                if timeout.timed_out() && matches!(&*state, State::Running) {
                    return false;
                }
            }
        }
    }
}

/// A variable already found by the finished lookup. This function never waits or starts a shell.
fn cached_var(name: &str) -> Option<String> {
    let shared = shared_state();
    match &*lock_state(shared) {
        State::Done(found) => found
            .iter()
            .find(|(n, _)| *n == name)
            .map(|(_, value)| value.clone()),
        _ => None,
    }
}

/// Environment wrapper used by detection, import and live store resolution. Process variables win;
/// the shell answer is only a fallback for the documented moved-home variables.
pub struct ShellPathEnvironment<E> {
    inner: E,
}

impl<E> ShellPathEnvironment<E> {
    pub fn new(inner: E) -> Self {
        Self { inner }
    }
}

impl<E: Environment> Environment for ShellPathEnvironment<E> {
    fn home_dir(&self) -> Option<PathBuf> {
        self.inner.home_dir()
    }

    fn var(&self, key: &str) -> Option<String> {
        if NAMES.contains(&key) {
            self.inner
                .var(key)
                .and_then(|value| path_value_under(&value, self.inner.home_dir().as_deref()))
                .or_else(|| cached_var(key))
        } else {
            self.inner.var(key)
        }
    }

    fn os(&self) -> TargetOs {
        self.inner.os()
    }
}

/// Only an app started without a terminal can be missing shell variables: a shell sets TERM for what it starts.
fn must_ask(macos: bool, get: &dyn Fn(&str) -> Option<OsString>) -> bool {
    macos && get("TERM").is_none() && NAMES.iter().any(|n| get(n).is_none())
}

fn found_in_login_shell(generation: u64) -> Found {
    if shared_state().cancelled.load(Ordering::SeqCst)
        || generation != shared_state().generation.load(Ordering::SeqCst)
    {
        return Vec::new();
    }
    if !must_ask(cfg!(target_os = "macos"), &|key| std::env::var_os(key)) {
        return Vec::new();
    }
    let shell = std::env::var_os("SHELL")
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .unwrap_or_else(|| PathBuf::from("/bin/zsh"));
    ask(&shell, SHELL_LIMIT)
}

/// A path value worth using: never empty, never relative. A leading ~/ is expanded when home is known.
fn path_value_under(value: &str, home: Option<&Path>) -> Option<String> {
    let text = value.trim_end_matches(['\r', '\n']);
    if text.is_empty() {
        return None;
    }
    let mut expanded = text.to_string();
    if expanded == "~" || expanded.starts_with("~/") || expanded.starts_with("~\\") {
        let home = home?;
        let rest = if expanded == "~" { "" } else { &expanded[2..] };
        let home = home.to_string_lossy();
        expanded = if rest.is_empty() {
            home.to_string()
        } else {
            format!("{}/{}", home.trim_end_matches(['/', '\\']), rest)
        };
    }
    Path::new(&expanded).is_absolute().then_some(expanded)
}

fn path_value(value: &str) -> Option<String> {
    let home = std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    path_value_under(value, home.as_deref())
}

/// Read the answer. Anything that does not have exactly the expected number of marks in the
/// expected places is discarded whole: a shifted or partial answer must never move a folder into
/// another variable's field.
fn parse_with(text: &str, marker: &str) -> Found {
    let parts: Vec<&str> = text.split(marker).collect();
    if parts.len() != NAMES.len() + 2 {
        return Vec::new();
    }
    NAMES
        .iter()
        .enumerate()
        .filter_map(|(i, name)| path_value(parts[i + 1]).map(|value| (*name, value)))
        .collect()
}

/// A marker that is different for every question, so startup text or a folder name can never
/// carry it by accident. The random part mixes the kernel's random source with the time and the
/// process id, so a missing or broken random source still never repeats the fixed shape startup
/// noise could know.
fn fresh_marker() -> String {
    let mut bytes = [0_u8; 8];
    if let Ok(mut file) = std::fs::File::open("/dev/urandom") {
        let _ = file.read_exact(&mut bytes);
    }
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos() as u64 ^ d.as_secs())
        .unwrap_or(0);
    let entropy = u64::from_ne_bytes(bytes) ^ nanos ^ ((std::process::id() as u64) << 17);
    format!("__ARMILLARY_ENV_{entropy:016x}__")
}

fn printenv_script() -> String {
    printenv_script_with(&fresh_marker())
}

fn printenv_script_with(marker: &str) -> String {
    let mut script = String::new();
    for name in NAMES {
        // `|| true`: one variable that is not set must only leave its own field empty, also in a
        // shell whose startup files use `set -e`. This works in zsh, bash and fish.
        script.push_str(&format!("printf '{marker}'; /usr/bin/printenv '{name}' || true; "));
    }
    script.push_str(&format!("printf '{marker}'"));
    script
}

fn kill_process_group(pid: u32) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(pid as i32), libc::SIGKILL);
    }
    #[cfg(not(unix))]
    let _ = pid;
}

fn set_shell_child(pid: Option<u32>) {
    *shared_state()
        .child
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = pid;
}

/// Ask the user's login shell for the named variables and stop it after `limit`.
/// Interactive startup output is discarded. Only values between the exact marks are read.
fn ask(shell: &Path, limit: Duration) -> Found {
    ask_with(shell, limit, &fresh_marker())
}

fn clear_shell_child_if(pid: u32) {
    let shared = shared_state();
    let mut slot = shared.child.lock().unwrap_or_else(|e| e.into_inner());
    if *slot == Some(pid) {
        *slot = None;
    }
}

fn ask_with(shell: &Path, limit: Duration, marker: &str) -> Found {
    let script = printenv_script_with(marker);
    let mut command = Command::new(shell);
    command.env_clear();
    for key in ["HOME", "USER", "LOGNAME", "TMPDIR", "ZDOTDIR"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command
        .arg("-ilc")
        .arg(&script)
        .env("TERM", "dumb")
        .env("GIT_EDITOR", "true")
        .env("EDITOR", "true")
        .env("VISUAL", "true")
        .env("PAGER", "cat")
        .env("GIT_ASKPASS", "/usr/bin/false")
        .env("SSH_ASKPASS", "/usr/bin/false")
        .env("SUDO_ASKPASS", "/usr/bin/false")
        .env("ZSH_DISABLE_COMPFIX", "true")
        .env("DISABLE_AUTO_UPDATE", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(unix)]
    unsafe {
        use std::os::unix::process::CommandExt;
        command.pre_exec(|| {
            libc::setpgid(0, 0);
            Ok(())
        });
    }
    let mut child = match command.spawn() {
        Ok(child) => child,
        Err(_) => return Vec::new(),
    };
    let child_id = child.id();
    set_shell_child(Some(child_id));
    if shared_state().cancelled.load(Ordering::SeqCst) {
        kill_process_group(child_id);
    }
    let Some(mut stdout) = child.stdout.take() else {
        let _ = child.kill();
        let _ = child.wait();
        set_shell_child(None);
        return Vec::new();
    };

    let (tx, rx) = mpsc::channel::<String>();
    let reader_marker = marker.to_string();
    std::thread::spawn(move || {
        let mut all: Vec<u8> = Vec::new();
        let mut buf = [0_u8; 8192];
        loop {
            match stdout.read(&mut buf) {
                Ok(0) => {
                    let _ = tx.send(String::from_utf8_lossy(&all).to_string());
                    break;
                }
                Ok(n) => {
                    let room = MAX_OUTPUT.saturating_sub(all.len());
                    all.extend_from_slice(&buf[..n.min(room)]);
                    let done = all
                        .windows(reader_marker.len())
                        .filter(|w| *w == reader_marker.as_bytes())
                        .count()
                        >= NAMES.len() + 1;
                    if done || all.len() >= MAX_OUTPUT {
                        let _ = tx.send(String::from_utf8_lossy(&all).to_string());
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let started = Instant::now();
    let text = rx.recv_timeout(limit).unwrap_or_default();
    // A shell that already printed every mark has answered: publish now and let the shell end
    // by itself. Nothing waits for it meanwhile. It is killed only at the limit or at a stop,
    // so a background job its startup files left running is not cut in half.
    let answered = text
        .as_bytes()
        .windows(marker.len())
        .filter(|w| *w == marker.as_bytes())
        .count()
        >= NAMES.len() + 1;
    if answered {
        std::thread::spawn(move || {
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) => {
                        if started.elapsed() >= limit {
                            kill_process_group(child_id);
                            let _ = child.kill();
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                    Err(_) => break,
                }
            }
            let _ = child.wait();
            clear_shell_child_if(child_id);
        });
        return if shared_state().cancelled.load(Ordering::SeqCst) {
            Vec::new()
        } else {
            parse_with(&text, marker)
        };
    }
    while started.elapsed() < limit {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => break,
        }
    }
    if matches!(child.try_wait(), Ok(None)) {
        kill_process_group(child_id);
        let _ = child.kill();
    }
    let _ = child.wait();
    set_shell_child(None);
    if shared_state().cancelled.load(Ordering::SeqCst) {
        Vec::new()
    } else {
        parse_with(&text, marker)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The marker the generated script prints, whatever shape it has. The script carries it
    /// inside single quotes in each printf.
    fn marker_inside(script: &str) -> String {
        let start = script.find("printf '").map(|i| i + "printf '".len()).expect("a printf");
        let end = script[start..].find('\'').map(|i| start + i).expect("quoted marker");
        script[start..end].to_string()
    }

    fn startup_file(home: &Path, name: &str, text: &str) {
        std::fs::create_dir_all(home).unwrap();
        std::fs::write(home.join(name), text).unwrap();
    }

    /// Run the generated question through a real zsh whose startup files come from `home`.
    /// Returns the raw stdout and the script that ran, so the test can read the marker the
    /// question really used. Skips nothing: zsh exists on every supported Mac.
    fn run_question_through_zsh(home: &Path) -> (String, String) {
        let script = printenv_script();
        let output = Command::new("/bin/zsh")
            .arg("-ilc")
            .arg(&script)
            .env_clear()
            .env("HOME", home)
            .env("ZDOTDIR", home)
            .env("TERM", "dumb")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .expect("zsh runs");
        (String::from_utf8_lossy(&output.stdout).to_string(), script)
    }


    #[test]
    fn a_terminal_start_never_runs_the_shell() {
        let env = |set: &'static [&'static str]| {
            move |k: &str| set.contains(&k).then(|| OsString::from("/x"))
        };
        assert!(must_ask(true, &env(&[])));
        assert!(
            must_ask(true, &env(&["CODEX_HOME"])),
            "one moved folder variable is still unknown"
        );
        assert!(!must_ask(true, &env(&["TERM"])));
        assert!(!must_ask(true, &env(&NAMES[..])));
        assert!(!must_ask(false, &env(&[])));
    }

    #[test]
    fn only_absolute_paths_between_the_marks_count() {
        let root = if cfg!(windows) { "C:/" } else { "/" };
        let mut text = "noise\n".to_string();
        for i in 0..NAMES.len() {
            text.push_str(MARK);
            match i {
                0 => text.push_str(&format!("{root}cfg/claude code\n")),
                1 => text.push_str(&format!("{root}cfg/codex\n")),
                _ => {}
            }
        }
        text.push_str(MARK);
        text.push_str("bye");
        assert_eq!(
            parse_with(&text, MARK),
            vec![
                ("CLAUDE_CONFIG_DIR", format!("{root}cfg/claude code")),
                ("CODEX_HOME", format!("{root}cfg/codex")),
            ]
        );
        assert!(parse_with("", MARK).is_empty());
    }

    #[test]
    fn invalid_shell_values_are_rejected() {
        assert_eq!(path_value(""), None);
        assert_eq!(path_value("relative/path"), None);
        let root = if cfg!(windows) { "C:/x" } else { "/x" };
        assert_eq!(path_value(root).as_deref(), Some(root));
    }

    #[test]
    fn shell_values_are_only_a_fallback_for_documented_variables() {
        let base = crate::env::MockEnvironment::new(TargetOs::Macos, "/home/test")
            .with_var("CLAUDE_CONFIG_DIR", "relative")
            .with_var("PATH", "/bin");
        let env = ShellPathEnvironment::new(base);
        assert_eq!(env.var("PATH").as_deref(), Some("/bin"));
        assert_eq!(
            env.var("CLAUDE_CONFIG_DIR"),
            None,
            "no cache means a relative value is ignored"
        );
    }

    #[cfg(unix)]
    fn executable(path: &Path, text: &str) {
        use std::os::unix::fs::PermissionsExt;
        std::fs::write(path, text).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn ask_reads_the_named_variables_and_nothing_else() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("fake-shell");
        let mut output = String::new();
        for i in 0..NAMES.len() {
            output.push_str(MARK);
            match i {
                0 => output.push_str("/moved/claude\n"),
                1 => output.push_str("/moved/codex\n"),
                2 => output.push_str("relative\n"),
                _ => {}
            }
        }
        output.push_str(MARK);
        executable(&shell, &format!("#!/bin/sh\nprintf '%s' '{output}'\n"));
        assert_eq!(
            ask_with(&shell, Duration::from_secs(2), MARK),
            vec![
                ("CLAUDE_CONFIG_DIR", "/moved/claude".to_string()),
                ("CODEX_HOME", "/moved/codex".to_string()),
            ]
        );
    }


    #[cfg(unix)]
    #[test]
    fn an_unset_variable_leaves_only_its_own_field_empty_under_errexit() {
        let tmp = tempfile::tempdir().unwrap();
        startup_file(
            tmp.path(),
            ".zshrc",
            "set -e\nexport GOOSE_PATH_ROOT=/moved/goose\n",
        );
        let (out, script) = run_question_through_zsh(tmp.path());
        assert!(
            out.contains("/moved/goose"),
            "one unset variable must not end the whole question: {out:?}"
        );
        let marker = marker_inside(&script);
        let marks = out.matches(&marker).count();
        assert_eq!(
            marks,
            NAMES.len() + 1,
            "every field is still asked, the unset one simply empty"
        );
    }

    #[test]
    fn startup_text_shaped_like_the_old_marker_does_not_shift_the_answer() {
        // The fixed marker once in the output was enough to move every value one field on.
        let tmp = tempfile::tempdir().unwrap();
        startup_file(
            tmp.path(),
            ".zshrc",
            "echo noise __ARMILLARY_ENV__ noise\nexport CLAUDE_CONFIG_DIR=/moved/claude\n",
        );
        let (out, script) = run_question_through_zsh(tmp.path());
        let marker = marker_inside(&script);
        let fields: Vec<&str> = out.split(marker.as_str()).collect();
        assert_eq!(
            fields.len(),
            NAMES.len() + 2,
            "startup noise must not add to the answer's marks"
        );
        assert_eq!(
            fields.get(1).map(|f| f.trim()),
            Some("/moved/claude"),
            "startup noise must never move a value into another variable's field: {out:?}"
        );
    }

    #[test]
    fn an_answer_with_more_marks_than_expected_is_discarded() {
        let mut text = String::new();
        for _ in 0..(NAMES.len() + 1) * 2 {
            text.push_str(MARK);
            text.push_str("/some/folder\n");
        }
        assert!(
            parse_with(&text, MARK).is_empty(),
            "an answer that does not have exactly the expected marks is discarded"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_that_answered_ends_by_itself_after_publishing() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("finishing-shell");
        let witness = tmp.path().join("finished");
        let mut output = String::new();
        for i in 0..NAMES.len() {
            output.push_str(MARK);
            if i == 0 {
                output.push_str("/moved/claude\n");
            }
        }
        output.push_str(MARK);
        executable(
            &shell,
            &format!(
                "#!/bin/sh\nprintf '%s' '{output}'\n/bin/sleep 1\n/usr/bin/touch '{}'\n",
                witness.display()
            ),
        );
        let found = ask_with(&shell, Duration::from_secs(4), MARK);
        assert_eq!(
            found,
            vec![("CLAUDE_CONFIG_DIR", "/moved/claude".to_string())],
            "the answer is complete"
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        while !witness.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(
            witness.exists(),
            "a shell that answered in full is left to end by itself"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_that_answered_but_lingers_is_killed_at_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("lingering-answered-shell");
        let witness = tmp.path().join("linger-finished");
        let mut output = String::new();
        for i in 0..NAMES.len() {
            output.push_str(MARK);
            if i == 0 {
                output.push_str("/moved/claude\n");
            }
        }
        output.push_str(MARK);
        executable(
            &shell,
            &format!(
                "#!/bin/sh\nprintf '%s' '{output}'\n/bin/sleep 3\n/usr/bin/touch '{}'\n",
                witness.display()
            ),
        );
        let started = Instant::now();
        let found = ask_with(&shell, Duration::from_millis(1200), MARK);
        assert_eq!(
            found,
            vec![("CLAUDE_CONFIG_DIR", "/moved/claude".to_string())],
            "the answer is published at once"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "nothing waits for the shell meanwhile: {:?}",
            started.elapsed()
        );
        std::thread::sleep(Duration::from_millis(3600 - 1200));
        assert!(
            !witness.exists(),
            "a shell that lingers past the limit is killed, not left to finish"
        );
    }

    #[test]
    fn a_shell_that_answered_is_not_awaited_while_it_lingers() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("lingering-shell");
        let mut output = String::new();
        for i in 0..NAMES.len() {
            output.push_str(MARK);
            if i == 0 {
                output.push_str("/moved/claude\n");
            }
        }
        output.push_str(MARK);
        executable(
            &shell,
            &format!("#!/bin/sh\nprintf '%s' '{output}'\n/bin/sleep 30\n"),
        );
        let started = Instant::now();
        let found = ask_with(&shell, Duration::from_secs(2), MARK);
        assert_eq!(
            found,
            vec![("CLAUDE_CONFIG_DIR", "/moved/claude".to_string())],
            "the answer is complete"
        );
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "the answer is published without waiting for the shell to end: {:?}",
            started.elapsed()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_that_hangs_is_stopped_after_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("hanging-shell");
        executable(&shell, "#!/bin/sh\n/bin/sleep 30\n");
        let started = Instant::now();
        assert!(ask_with(&shell, Duration::from_millis(60), MARK).is_empty());
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "the shell was not stopped: {:?}",
            started.elapsed()
        );
    }
}
