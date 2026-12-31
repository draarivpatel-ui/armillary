//! The folder variables of the agents, when a Mac app does not inherit the user's shell.
//! This red-commit file is the harness for those rules; the capture itself is filled in with the repair.

use std::ffi::OsString;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Documented variables that move an agent's history folder. Only these names are ever asked for.
pub(crate) const NAMES: [&str; 14] = [
    "CLAUDE_CONFIG_DIR",
    "CODEX_HOME",
    "GEMINI_CLI_HOME",
    "QWEN_HOME",
    "QWEN_RUNTIME_DIR",
    "XDG_DATA_HOME",
    "OPENCODE_DB",
    "GOOSE_PATH_ROOT",
    "CRUSH_DATA_DIR",
    "KIMI_CODE_HOME",
    "HERMES_HOME",
    "PI_SESSIONS_DIR",
    "INTERPRETER_HOME",
    "QODER_CONFIG_DIR",
];

const MAX_OUTPUT: usize = 1 << 20;
const MARK: &str = "__ARMILLARY_ENV__";

type Found = Vec<(&'static str, String)>;

/// Only an app started without a terminal can be missing shell variables: a shell sets TERM for what it starts.
fn must_ask(macos: bool, get: &dyn Fn(&str) -> Option<OsString>) -> bool {
    macos && get("TERM").is_none() && NAMES.iter().any(|n| get(n).is_none())
}

/// A path value worth using: never empty, never relative. A leading ~/ is expanded when the process knows home.
fn path_value(value: &str) -> Option<String> {
    let text = value.trim_end_matches(['\r', '\n']);
    if text.is_empty() {
        return None;
    }
    let mut expanded = text.to_string();
    if expanded == "~" || expanded.starts_with("~/") || expanded.starts_with("~\\") {
        let home = std::env::var("HOME")
            .or_else(|_| std::env::var("USERPROFILE"))
            .ok()?;
        let rest = if expanded == "~" { "" } else { &expanded[2..] };
        expanded = if rest.is_empty() {
            home
        } else {
            format!("{}/{}", home.trim_end_matches(['/', '\\']), rest)
        };
    }
    Path::new(&expanded).is_absolute().then_some(expanded)
}

fn parse(text: &str) -> Found {
    let parts: Vec<&str> = text.split(MARK).collect();
    if parts.len() < NAMES.len() + 2 {
        return Vec::new();
    }
    NAMES
        .iter()
        .enumerate()
        .filter_map(|(i, name)| path_value(parts[i + 1]).map(|value| (*name, value)))
        .collect()
}

/// Red-commit stub: the real implementation runs the login shell with a hard limit.
fn ask(_shell: &Path, _limit: Duration) -> Found {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_terminal_start_never_runs_the_shell() {
        let env = |set: &'static [&'static str]| move |k: &str| set.contains(&k).then(|| OsString::from("/x"));
        assert!(must_ask(true, &env(&[])));
        assert!(must_ask(true, &env(&["CODEX_HOME"])), "one moved folder variable is still unknown");
        assert!(!must_ask(true, &env(&["TERM"])));
        assert!(!must_ask(true, &env(&NAMES[..])));
        assert!(!must_ask(false, &env(&[])));
    }

    #[test]
    fn only_absolute_paths_between_the_marks_count() {
        let root = if cfg!(windows) { "C:/" } else { "/" };
        let text = format!("noise\n{0}{1}cfg/claude code\n{0}{0}{1}cfg/codex\n{0}bye", MARK, root);
        assert_eq!(
            parse(&text),
            vec![
                ("CLAUDE_CONFIG_DIR", format!("{root}cfg/claude code")),
                ("CODEX_HOME", format!("{root}cfg/codex")),
            ]
        );
        assert!(parse("").is_empty());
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
        executable(&shell, &format!("#!/bin/sh\ncat <<'ARMILLARY_TEST_OUTPUT'\n{output}\nARMILLARY_TEST_OUTPUT\n"));
        assert_eq!(
            ask(&shell, Duration::from_secs(2)),
            vec![
                ("CLAUDE_CONFIG_DIR", "/moved/claude".to_string()),
                ("CODEX_HOME", "/moved/codex".to_string()),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_shell_that_hangs_is_stopped_after_the_limit() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = tmp.path().join("hanging-shell");
        executable(&shell, "#!/bin/sh\nsleep 30\n");
        let started = Instant::now();
        assert!(ask(&shell, Duration::from_millis(60)).is_empty());
        assert!(started.elapsed() < Duration::from_secs(2), "the shell was not stopped: {:?}", started.elapsed());
    }
}
