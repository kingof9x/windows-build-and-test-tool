//! Parts that were started with "Run it" and are still running, and waiting for a part
//! that is a website to be ready before its page is opened.

use std::collections::{HashMap, VecDeque};
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Child;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// How many lines of a program's output are kept.
const OUTPUT_LINES: usize = 500;

/// The newest lines a program has printed.
#[derive(Clone, Default)]
pub struct Output(Arc<Mutex<VecDeque<String>>>);

impl Output {
    pub fn push(&self, line: &str) {
        let mut lines = self.0.lock().unwrap();
        if lines.len() == OUTPUT_LINES {
            lines.pop_front();
        }
        lines.push_back(line.to_string());
    }

    pub fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().iter().cloned().collect()
    }
}

/// The programs started with "Run it", by pull request and part, and what they printed.
#[derive(Default)]
pub struct RunningApps {
    apps: Mutex<HashMap<String, Child>>,
    /// Kept after a program ends, so the reason it stopped can still be read.
    outputs: Mutex<HashMap<String, Output>>,
}

pub fn key(repo: &str, number: u64, target: &str) -> String {
    format!("{repo}#{number}#{target}")
}

/// Whether a running program is a copy of this part of this repo, from any pull request.
/// Copies of one part all want the same address, so only one can run at a time.
fn is_copy_of(key: &str, repo: &str, target: &str) -> bool {
    let mut pieces = key.split('#');
    pieces.next() == Some(repo) && pieces.next().is_some() && pieces.next() == Some(target)
}

impl RunningApps {
    /// Stops every part of one pull request that is running. A running program keeps its
    /// files locked on Windows, which makes a rebuild of that folder fail.
    pub fn stop_pull_request(&self, repo: &str, number: u64) -> usize {
        let prefix = format!("{repo}#{number}#");
        let keys: Vec<String> = self
            .apps
            .lock()
            .unwrap()
            .keys()
            .filter(|key| key.starts_with(&prefix))
            .cloned()
            .collect();
        keys.iter().filter(|key| self.stop(key)).count()
    }

    /// Stops every running copy of this part of this repo, whichever pull request it came
    /// from, so a new copy can take its place. Returns how many were stopped.
    pub fn stop_copies(&self, repo: &str, target: &str) -> usize {
        let keys: Vec<String> = self
            .apps
            .lock()
            .unwrap()
            .keys()
            .filter(|key| is_copy_of(key, repo, target))
            .cloned()
            .collect();
        keys.iter().filter(|key| self.stop(key)).count()
    }

    pub fn add(&self, key: String, child: Child) {
        self.apps.lock().unwrap().insert(key, child);
    }

    /// Starts a fresh, empty record of what this part prints.
    pub fn new_output(&self, key: &str) -> Output {
        let output = Output::default();
        self.outputs
            .lock()
            .unwrap()
            .insert(key.to_string(), output.clone());
        output
    }

    /// Forgets what this part printed, for parts that show their output in their own window.
    pub fn clear_output(&self, key: &str) {
        self.outputs.lock().unwrap().remove(key);
    }

    pub fn output(&self, key: &str) -> Vec<String> {
        self.outputs
            .lock()
            .unwrap()
            .get(key)
            .map(Output::lines)
            .unwrap_or_default()
    }

    /// Stops every program. Windowless ones would otherwise keep running unseen.
    pub fn stop_all(&self) {
        let apps: Vec<Child> = self.apps.lock().unwrap().drain().map(|(_, c)| c).collect();
        for mut child in apps {
            crate::runner::kill_tree(child.id());
            let _ = child.wait();
        }
    }

    /// Whether the program is still running. Forgets it if it has ended.
    pub fn is_running(&self, key: &str) -> bool {
        let mut apps = self.apps.lock().unwrap();
        let alive = match apps.get_mut(key) {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => return false,
        };
        if !alive {
            apps.remove(key);
        }
        alive
    }

    /// Stops the program and everything it started. Returns false if it wasn't running.
    pub fn stop(&self, key: &str) -> bool {
        let Some(mut child) = self.apps.lock().unwrap().remove(key) else {
            return false;
        };
        crate::runner::kill_tree(child.id());
        let _ = child.wait();
        true
    }
}

/// The host and port of an address on this computer, such as `http://127.0.0.1:4747/app/`.
/// Returns None for anything that isn't a plain http address on this computer.
pub fn local_address(url: &str) -> Option<(String, u16)> {
    let rest = url.strip_prefix("http://")?;
    if rest.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => (host, port.parse::<u16>().ok().filter(|p| *p != 0)?),
        None => (authority, 80),
    };
    matches!(host, "localhost" | "127.0.0.1").then(|| (host.to_string(), port))
}

/// Whether something is accepting connections at this address.
pub fn is_listening(host: &str, port: u16) -> bool {
    let Ok(addresses) = (host, port).to_socket_addrs() else {
        return false;
    };
    addresses
        .into_iter()
        .any(|a| TcpStream::connect_timeout(&a, Duration::from_millis(400)).is_ok())
}

/// Waits until nothing answers at the address any more, or time runs out.
pub fn wait_until_free(host: &str, port: u16, timeout: Duration) {
    let started = Instant::now();
    while is_listening(host, port) && started.elapsed() < timeout {
        thread::sleep(Duration::from_millis(150));
    }
}

#[derive(Debug, PartialEq)]
pub enum Waited {
    Ready,
    /// The program ended before its page was ready.
    Ended,
    TimedOut,
}

/// Waits until the address answers, the program ends, or time runs out.
pub fn wait_until_listening(
    host: &str,
    port: u16,
    timeout: Duration,
    mut still_running: impl FnMut() -> bool,
) -> Waited {
    let started = Instant::now();
    loop {
        if is_listening(host, port) {
            return Waited::Ready;
        }
        if !still_running() {
            return Waited::Ended;
        }
        if started.elapsed() >= timeout {
            return Waited::TimedOut;
        }
        thread::sleep(Duration::from_millis(300));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn picks_the_copies_a_new_run_replaces() {
        // The same part of the same repo, from this pull request or another one.
        assert!(is_copy_of(&key("me/app", 5, "server"), "me/app", "server"));
        assert!(is_copy_of(&key("me/app", 6, "server"), "me/app", "server"));
        // Never another part, or another repo.
        assert!(!is_copy_of(&key("me/app", 5, "web"), "me/app", "server"));
        assert!(!is_copy_of(
            &key("me/other", 5, "server"),
            "me/app",
            "server"
        ));
        assert!(!is_copy_of(
            &key("me/app-two", 5, "server"),
            "me/app",
            "server"
        ));
        assert!(!is_copy_of(
            &key("me/app", 5, "server-two"),
            "me/app",
            "server"
        ));
    }

    #[test]
    fn stopping_copies_ends_them_and_leaves_others_running() {
        let apps = RunningApps::default();
        let start = || {
            crate::runner::launch_captured(
                &std::env::temp_dir(),
                "ping -n 30 127.0.0.1",
                &Vec::new(),
                |_| {},
            )
            .unwrap()
        };
        apps.add(key("me/app", 5, "server"), start());
        apps.add(key("me/app", 6, "server"), start());
        apps.add(key("me/app", 5, "web"), start());

        // Building pull request 5 again stops its parts, and only its parts.
        apps.add(key("me/app", 50, "server"), start());
        assert_eq!(apps.stop_pull_request("me/app", 5), 2);
        assert!(apps.is_running(&key("me/app", 6, "server")));
        assert!(apps.is_running(&key("me/app", 50, "server")));
        apps.add(key("me/app", 5, "server"), start());
        apps.add(key("me/app", 5, "web"), start());
        apps.stop(&key("me/app", 50, "server"));

        assert_eq!(apps.stop_copies("me/app", "server"), 2);
        assert!(!apps.is_running(&key("me/app", 5, "server")));
        assert!(!apps.is_running(&key("me/app", 6, "server")));
        assert!(apps.is_running(&key("me/app", 5, "web")));
        apps.stop_all();
    }

    #[test]
    fn keeps_only_the_newest_output() {
        let apps = RunningApps::default();
        let output = apps.new_output("a#1#server");
        for n in 0..OUTPUT_LINES + 3 {
            output.push(&format!("line {n}"));
        }
        let lines = apps.output("a#1#server");
        assert_eq!(lines.len(), OUTPUT_LINES);
        assert_eq!(lines[0], "line 3");
        assert_eq!(lines.last().unwrap(), &format!("line {}", OUTPUT_LINES + 2));

        // Running it again starts from empty.
        apps.new_output("a#1#server");
        assert!(apps.output("a#1#server").is_empty());
        assert!(apps.output("a#1#other").is_empty());
    }

    #[test]
    fn reads_addresses_on_this_computer() {
        assert_eq!(
            local_address("http://127.0.0.1:4747/workbench/"),
            Some(("127.0.0.1".into(), 4747))
        );
        assert_eq!(
            local_address("http://localhost:5173"),
            Some(("localhost".into(), 5173))
        );
        assert_eq!(
            local_address("http://localhost/"),
            Some(("localhost".into(), 80))
        );
    }

    #[test]
    fn refuses_addresses_elsewhere() {
        for url in [
            "https://example.com/",
            "http://example.com:4747/",
            "http://127.0.0.1.example.com/",
            "http://localhost@example.com/",
            "http://user:pw@localhost:80/",
            "http://localhost:0/",
            "http://localhost:99999/",
            "http://localhost:80/a b",
            "file:///C:/Windows",
            "localhost:4747",
        ] {
            assert_eq!(local_address(url), None, "{url}");
        }
    }

    #[test]
    fn waits_for_a_page_to_answer() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        assert_eq!(
            wait_until_listening("127.0.0.1", port, Duration::from_secs(5), || true),
            Waited::Ready
        );
    }

    #[test]
    fn gives_up_when_the_program_ends_or_time_runs_out() {
        // Bind then drop, so the port is known to be free.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        assert_eq!(
            wait_until_listening("127.0.0.1", port, Duration::from_secs(5), || false),
            Waited::Ended
        );
        assert_eq!(
            wait_until_listening("127.0.0.1", port, Duration::from_millis(100), || true),
            Waited::TimedOut
        );
    }
}
