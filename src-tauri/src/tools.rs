//! Detects the helper programs this app relies on (git, GitHub CLI, winget, Claude Code).

use serde::Serialize;
use std::process::Command;

/// One helper program and whether it was found on this machine.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ToolStatus {
    pub id: &'static str,
    pub name: &'static str,
    pub purpose: &'static str,
    pub installed: bool,
    pub version: Option<String>,
}

struct ToolSpec {
    id: &'static str,
    name: &'static str,
    purpose: &'static str,
    command: &'static str,
}

/// Programs the app needs. The Linux port will swap winget for apt/dnf here.
const TOOLS: &[ToolSpec] = &[
    ToolSpec {
        id: "git",
        name: "Git",
        purpose: "Downloads pull requests",
        command: "git",
    },
    ToolSpec {
        id: "gh",
        name: "GitHub CLI",
        purpose: "Signs in to GitHub",
        command: "gh",
    },
    #[cfg(windows)]
    ToolSpec {
        id: "winget",
        name: "winget",
        purpose: "Installs and removes dev tools",
        command: "winget",
    },
    ToolSpec {
        id: "claude",
        name: "Claude Code",
        purpose: "Works out what each project needs",
        command: "claude",
    },
];

/// Pulls a version number like "2.56.1" out of a program's `--version` output.
pub fn parse_version(output: &str) -> Option<String> {
    output
        .lines()
        .next()?
        .split(|c: char| c.is_whitespace() || c == '(' || c == ')')
        .map(|word| word.trim_start_matches('v'))
        .find(|word| word.contains('.') && word.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

fn run_version(command: &str) -> Option<String> {
    #[cfg(windows)]
    let output = {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        // Through cmd so .cmd/.bat launchers (npm-installed tools) are found too.
        Command::new("cmd")
            .args(["/C", command, "--version"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
    };
    #[cfg(not(windows))]
    let output = Command::new(command).arg("--version").output();

    let output = output.ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    Some(parse_version(&text).unwrap_or_else(|| text.trim().to_string()))
}

/// Checks every helper program and reports what was found.
pub fn check_all() -> Vec<ToolStatus> {
    TOOLS
        .iter()
        .map(|spec| {
            let version = run_version(spec.command);
            ToolStatus {
                id: spec.id,
                name: spec.name,
                purpose: spec.purpose,
                installed: version.is_some(),
                version,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_common_version_formats() {
        assert_eq!(
            parse_version("git version 2.56.1.windows.1").as_deref(),
            Some("2.56.1.windows.1")
        );
        assert_eq!(
            parse_version("gh version 2.103.3 (2026-10-26)\nhttps://x").as_deref(),
            Some("2.103.3")
        );
        assert_eq!(parse_version("v1.30.320").as_deref(), Some("1.30.320"));
        assert_eq!(
            parse_version("2.1.334 (Claude Code)").as_deref(),
            Some("2.1.334")
        );
    }

    #[test]
    fn no_version_in_unrelated_text() {
        assert_eq!(parse_version("command not found"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn missing_program_is_reported_as_not_installed() {
        assert_eq!(run_version("definitely-not-a-real-program-xyz"), None);
    }

    #[test]
    fn every_tool_is_checked() {
        let statuses = check_all();
        assert_eq!(statuses.len(), TOOLS.len());
        assert!(statuses.iter().all(|s| s.installed == s.version.is_some()));
    }
}
