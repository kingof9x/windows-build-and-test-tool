//! Parts that were started with "Run it" and are still running, and waiting for a part
//! that is a website to be ready before its page is opened.

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::process::Child;
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant};

/// The programs started with "Run it", by pull request and part.
#[derive(Default)]
pub struct RunningApps(Mutex<HashMap<String, Child>>);

pub fn key(repo: &str, number: u64, target: &str) -> String {
    format!("{repo}#{number}#{target}")
}

impl RunningApps {
    pub fn add(&self, key: String, child: Child) {
        self.0.lock().unwrap().insert(key, child);
    }

    /// Whether the program is still running. Forgets it if it has ended.
    pub fn is_running(&self, key: &str) -> bool {
        let mut apps = self.0.lock().unwrap();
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
        let Some(mut child) = self.0.lock().unwrap().remove(key) else {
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
