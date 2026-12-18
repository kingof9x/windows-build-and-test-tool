//! Runs shell commands with live output, a fresh view of installed programs, and a stop button.

use crate::proc::hidden;
use std::io::{BufRead, BufReader, Read};
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;

/// Environment variables as (name, value) pairs.
pub type Env = Vec<(String, String)>;

/// A command line run through the system shell (cmd.exe on Windows, sh elsewhere).
fn shell(command: &str) -> Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let mut cmd = hidden("cmd");
        // raw_arg: cmd.exe has its own quoting rules, so the line is passed through untouched.
        cmd.raw_arg(format!("/D /S /C \"{command}\""));
        cmd
    }
    #[cfg(not(windows))]
    {
        let mut cmd = hidden("sh");
        cmd.args(["-c", command]);
        cmd
    }
}

/// Windows setting that stops cmd.exe finding programs in the current folder. Build commands
/// rely on that (for example "gradlew.bat" in the project), so it is never passed on.
const NO_CURRENT_DIR: &str = "NoDefaultCurrentDirectoryInExePath";

/// The environment a newly opened terminal would get.
///
/// A running program keeps the environment it started with, so tools installed a moment ago
/// would be invisible without this.
pub fn fresh_env() -> Env {
    #[cfg(windows)]
    {
        const SCRIPT: &str = "$m=[Environment]::GetEnvironmentVariables('Machine');\
            $u=[Environment]::GetEnvironmentVariables('User');\
            foreach($k in $m.Keys){if($k -ne 'Path'){\"$k=$($m[$k])\"}};\
            foreach($k in $u.Keys){if($k -ne 'Path'){\"$k=$($u[$k])\"}};\
            \"Path=$($m['Path']);$($u['Path'])\"";
        let output = hidden("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
            .stdin(Stdio::null())
            .output();
        let Ok(output) = output else {
            return Vec::new();
        };
        let current_path = std::env::var("PATH").unwrap_or_default();
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .filter_map(|line| line.trim_end().split_once('='))
            // These describe the account running the command, not installed software.
            .filter(|(name, _)| {
                !matches!(
                    name.to_ascii_uppercase().as_str(),
                    "USERNAME" | "TEMP" | "TMP"
                )
            })
            .map(|(name, value)| {
                if name == "Path" {
                    // Keep anything the app was started with after the freshly read entries.
                    (name.to_string(), format!("{value};{current_path}"))
                } else {
                    (name.to_string(), value.to_string())
                }
            })
            .collect()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// True if the command runs and succeeds. Used for "is this tool installed?" checks.
pub fn succeeds(command: &str, env: &Env) -> bool {
    shell(command)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

/// Lets another thread stop whatever command is running.
#[derive(Clone, Default)]
pub struct Cancel {
    stopped: Arc<AtomicBool>,
    running_pid: Arc<Mutex<Option<u32>>>,
}

impl Cancel {
    pub fn is_stopped(&self) -> bool {
        self.stopped.load(Ordering::SeqCst)
    }

    /// Stops the running command and everything it started.
    pub fn stop(&self) {
        self.stopped.store(true, Ordering::SeqCst);
        if let Some(pid) = *self.running_pid.lock().unwrap() {
            kill_tree(pid);
        }
    }
}

pub(crate) fn kill_tree(pid: u32) {
    #[cfg(windows)]
    let _ = hidden("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    #[cfg(not(windows))]
    let _ = hidden("kill").args(["-9", &pid.to_string()]).status();
}

/// Reads a program's output and forwards it one line at a time.
fn forward_lines(source: impl Read + Send + 'static, lines: mpsc::Sender<String>) {
    thread::spawn(move || {
        let mut reader = BufReader::new(source);
        let mut buffer = Vec::new();
        while reader.read_until(b'\n', &mut buffer).is_ok_and(|n| n > 0) {
            let text = String::from_utf8_lossy(&buffer);
            // Progress bars redraw one line with carriage returns; keep only the final state.
            let line = text
                .trim_end_matches(['\r', '\n'])
                .rsplit('\r')
                .next()
                .unwrap_or("");
            // Colour codes would show up as stray characters in the app's logs.
            let shortened: String = strip_colour_codes(line).chars().take(2000).collect();
            if lines.send(shortened).is_err() {
                break;
            }
            buffer.clear();
        }
    });
}

/// Runs a command in `dir`, passing each line of output to `on_line` as it appears.
/// Returns Ok(true) if it succeeded, Ok(false) if it failed, Err if it couldn't start.
pub fn run(
    dir: &Path,
    command: &str,
    env: &Env,
    cancel: &Cancel,
    on_line: &mut dyn FnMut(&str),
) -> Result<bool, String> {
    run_with_code(dir, command, env, cancel, on_line).map(|(ok, _)| ok)
}

/// Like `run`, and also returns the number the command ended with (its exit code), which is
/// often the first thing to search for when something fails.
pub fn run_with_code(
    dir: &Path,
    command: &str,
    env: &Env,
    cancel: &Cancel,
    on_line: &mut dyn FnMut(&str),
) -> Result<(bool, Option<i32>), String> {
    if cancel.is_stopped() {
        return Ok((false, None));
    }
    let mut child = shell(command)
        .current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env_remove(NO_CURRENT_DIR)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the command: {e}"))?;
    *cancel.running_pid.lock().unwrap() = Some(child.id());
    // Stop may have been pressed between the check above and the pid being recorded.
    if cancel.is_stopped() {
        kill_tree(child.id());
    }

    let (sender, receiver) = mpsc::channel();
    forward_lines(
        child.stdout.take().expect("stdout was piped"),
        sender.clone(),
    );
    forward_lines(child.stderr.take().expect("stderr was piped"), sender);
    for line in receiver {
        on_line(&line);
    }

    let status = child.wait().map_err(|e| e.to_string());
    *cancel.running_pid.lock().unwrap() = None;
    let status = status?;
    Ok((status.success() && !cancel.is_stopped(), status.code()))
}

/// Starts a program in its own visible window and leaves it running.
pub fn launch(dir: &Path, command: &str, env: &Env) -> Result<Child, String> {
    #[cfg(windows)]
    let mut cmd = {
        use std::os::windows::process::CommandExt;
        const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
        let mut cmd = Command::new("cmd");
        // Without the CON redirects the program would write to this app's own (invisible)
        // output instead of the new window, leaving the window blank.
        cmd.raw_arg(format!("/D /S /C \"({command}) >CON 2>&1 <CON\""))
            .creation_flags(CREATE_NEW_CONSOLE);
        cmd
    };
    #[cfg(not(windows))]
    let mut cmd = shell(command);
    cmd.current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env_remove(NO_CURRENT_DIR)
        .spawn()
        .map_err(|e| format!("Could not start it: {e}"))
}

/// Starts a program with no window and leaves it running, passing each line it prints to
/// `on_line`. Used for servers, whose output is shown inside the app.
pub fn launch_captured(
    dir: &Path,
    command: &str,
    env: &Env,
    mut on_line: impl FnMut(&str) + Send + 'static,
) -> Result<Child, String> {
    let mut child = shell(command)
        .current_dir(dir)
        .envs(env.iter().map(|(k, v)| (k, v)))
        .env_remove(NO_CURRENT_DIR)
        // Colour codes would show up as stray characters in the app.
        .env("NO_COLOR", "1")
        .env("FORCE_COLOR", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start it: {e}"))?;
    let (sender, receiver) = mpsc::channel();
    forward_lines(
        child.stdout.take().expect("stdout was piped"),
        sender.clone(),
    );
    forward_lines(child.stderr.take().expect("stderr was piped"), sender);
    thread::spawn(move || {
        for line in receiver {
            on_line(&strip_colour_codes(&line));
        }
    });
    Ok(child)
}

/// Removes terminal colour and cursor codes (ESC [ ... letter) from a line.
fn strip_colour_codes(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for code in chars.by_ref() {
                if code.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn a_windowless_program_hands_over_what_it_prints() {
        let lines = Arc::new(Mutex::new(Vec::new()));
        let seen = lines.clone();
        let mut child = launch_captured(
            &std::env::temp_dir(),
            "echo Access token: abc123",
            &Vec::new(),
            move |line| seen.lock().unwrap().push(line.to_string()),
        )
        .unwrap();
        child.wait().unwrap();
        let started = Instant::now();
        while lines.lock().unwrap().is_empty() && started.elapsed() < Duration::from_secs(5) {
            thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(*lines.lock().unwrap(), vec!["Access token: abc123"]);
    }

    /// Opens a window for a moment, so it only runs when asked for. Run it with this test
    /// program's own output sent to a file: the marker must not turn up in that file,
    /// because it belongs in the new window.
    #[test]
    #[ignore = "opens a window"]
    fn a_windowed_program_prints_in_its_own_window() {
        let mut child = launch(
            &std::env::temp_dir(),
            "echo WINDOW_MARKER_7391",
            &Vec::new(),
        )
        .unwrap();
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn reports_the_number_a_command_ended_with() {
        let run = |command: &str| {
            run_with_code(
                &std::env::temp_dir(),
                command,
                &Vec::new(),
                &Cancel::default(),
                &mut |_| {},
            )
        };
        assert_eq!(run("exit 3"), Ok((false, Some(3))));
        assert_eq!(run("echo fine"), Ok((true, Some(0))));
    }

    #[test]
    fn build_output_has_its_colour_codes_removed() {
        let (sender, receiver) = mpsc::channel();
        let output =
            std::io::Cursor::new(b"\x1b[36mvite v8\x1b[39m building\r\nplain line\n".to_vec());
        forward_lines(output, sender);
        let lines: Vec<String> = receiver.iter().collect();
        assert_eq!(lines, vec!["vite v8 building", "plain line"]);
    }

    #[test]
    fn colour_codes_are_removed() {
        assert_eq!(
            strip_colour_codes("\u{1b}[32mready\u{1b}[0m on \u{1b}[1;4mport 3000\u{1b}[0m"),
            "ready on port 3000"
        );
        assert_eq!(strip_colour_codes("plain [text]"), "plain [text]");
    }

    fn collect(command: &str, env: &Env) -> (Result<bool, String>, Vec<String>) {
        let mut lines = Vec::new();
        let result = run(
            &std::env::temp_dir(),
            command,
            env,
            &Cancel::default(),
            &mut |line| lines.push(line.to_string()),
        );
        (result, lines)
    }

    #[test]
    fn captures_output_and_success() {
        let (result, lines) = collect("echo hello world", &Vec::new());
        assert_eq!(result, Ok(true));
        assert_eq!(lines, vec!["hello world"]);
    }

    #[test]
    fn reports_failure_and_error_output() {
        let (result, lines) = collect("echo oops 1>&2 & exit 3", &Vec::new());
        assert_eq!(result, Ok(false));
        assert_eq!(
            lines.iter().map(|l| l.trim()).collect::<Vec<_>>(),
            vec!["oops"]
        );
    }

    #[test]
    fn an_unknown_program_is_a_failure_not_a_crash() {
        let (result, lines) = collect("definitely-not-a-real-program-xyz", &Vec::new());
        assert_eq!(result, Ok(false));
        assert!(
            !lines.is_empty(),
            "the shell's error message should be shown"
        );
    }

    #[test]
    fn commands_with_quotes_work() {
        let (result, lines) = collect("echo \"a b\" && echo second", &Vec::new());
        assert_eq!(result, Ok(true));
        assert_eq!(lines.len(), 2);
        assert!(lines[0].contains("a b"));
    }

    #[test]
    fn passes_environment_variables() {
        let env = vec![("PRTT_TEST_VALUE".to_string(), "from-env".to_string())];
        let command = if cfg!(windows) {
            "echo %PRTT_TEST_VALUE%"
        } else {
            "echo $PRTT_TEST_VALUE"
        };
        assert_eq!(collect(command, &env).1, vec!["from-env"]);
    }

    #[test]
    fn checks_report_whether_a_command_succeeds() {
        assert!(succeeds("echo ok", &Vec::new()));
        assert!(!succeeds("exit 1", &Vec::new()));
        assert!(!succeeds(
            "definitely-not-a-real-program-xyz --version",
            &Vec::new()
        ));
    }

    #[test]
    fn stop_ends_a_long_command_quickly() {
        let cancel = Cancel::default();
        let stopper = cancel.clone();
        thread::spawn(move || {
            thread::sleep(Duration::from_millis(700));
            stopper.stop();
        });
        let long = if cfg!(windows) {
            "ping -n 30 127.0.0.1"
        } else {
            "sleep 30"
        };
        let started = Instant::now();
        let result = run(
            &std::env::temp_dir(),
            long,
            &Vec::new(),
            &cancel,
            &mut |_| {},
        );
        assert_eq!(result, Ok(false));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "took {:?}",
            started.elapsed()
        );
        // Once stopped, nothing else starts.
        assert_eq!(
            run(
                &std::env::temp_dir(),
                "echo no",
                &Vec::new(),
                &cancel,
                &mut |_| {}
            ),
            Ok(false)
        );
    }

    #[cfg(windows)]
    #[test]
    fn a_script_in_the_working_folder_is_found_by_name() {
        let dir = std::env::temp_dir().join(format!("prtt-runner-bat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("hello-prtt.bat"), "@echo from the script\r\n").unwrap();
        // Even when the app itself was started with the setting that hides such scripts.
        let env = vec![(NO_CURRENT_DIR.to_string(), "1".to_string())];
        let mut lines = Vec::new();
        let result = run(&dir, "hello-prtt.bat", &env, &Cancel::default(), &mut |l| {
            lines.push(l.to_string())
        });
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(result, Ok(true), "{lines:?}");
        assert_eq!(lines, vec!["from the script"]);
    }

    #[cfg(windows)]
    #[test]
    fn fresh_environment_includes_a_path() {
        let env = fresh_env();
        let path = env
            .iter()
            .find(|(name, _)| name == "Path")
            .expect("Path present");
        assert!(path.1.to_lowercase().contains("system32"));
        assert!(succeeds("where cmd", &env));
    }
}
