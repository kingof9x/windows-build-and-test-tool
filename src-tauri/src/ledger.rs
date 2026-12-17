//! The record of dev tools this app installed itself.
//!
//! Cleanup must only ever remove what is written here, so a tool is recorded only when the app
//! saw it missing, installed it, and then saw it working.

use crate::recipes::Tool;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstalledTool {
    pub winget_id: String,
    pub name: String,
    /// Seconds since 1970.
    pub installed_at: u64,
    /// Commands to run before uninstalling.
    #[serde(default)]
    pub before_uninstall: Vec<String>,
    /// Folders the tool leaves behind after uninstalling.
    #[serde(default)]
    pub leftovers: Vec<String>,
    /// Repos ("owner/name") whose builds used this tool.
    #[serde(default)]
    pub used_by: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct File {
    /// Keyed by winget package id.
    #[serde(default)]
    tools: BTreeMap<String, InstalledTool>,
}

pub struct Ledger {
    path: PathBuf,
}

impl Ledger {
    pub fn new(app_data: &Path) -> Self {
        Self {
            path: app_data.join("installed-tools.json"),
        }
    }

    fn read(&self) -> File {
        fs::read_to_string(&self.path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write(&self, file: &File) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = serde_json::to_string_pretty(file).map_err(|e| e.to_string())?;
        fs::write(&self.path, json).map_err(|e| format!("Could not save the install record: {e}"))
    }

    pub fn list(&self) -> Vec<InstalledTool> {
        self.read().tools.into_values().collect()
    }

    /// Records that the app just installed `tool` for `repo`.
    pub fn record_install(&self, tool: &Tool, repo: &str) -> Result<(), String> {
        let Some(winget_id) = &tool.winget_id else {
            return Ok(());
        };
        let mut file = self.read();
        let entry = file
            .tools
            .entry(winget_id.clone())
            .or_insert_with(|| InstalledTool {
                winget_id: winget_id.clone(),
                name: tool.name.clone(),
                installed_at: SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs()),
                before_uninstall: tool.before_uninstall.clone(),
                leftovers: tool.leftovers.clone(),
                used_by: Vec::new(),
            });
        if !entry.used_by.iter().any(|r| r == repo) {
            entry.used_by.push(repo.to_string());
        }
        self.write(&file)
    }

    /// Notes that `repo` uses a tool, but only if the app installed that tool.
    /// Tools the user already had are never added here.
    pub fn record_use(&self, tool: &Tool, repo: &str) -> Result<(), String> {
        let Some(winget_id) = &tool.winget_id else {
            return Ok(());
        };
        let mut file = self.read();
        match file.tools.get_mut(winget_id) {
            Some(entry) if !entry.used_by.iter().any(|r| r == repo) => {
                entry.used_by.push(repo.to_string());
                self.write(&file)
            }
            _ => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::tests::{TempDir, sample};

    #[test]
    fn records_installs_and_who_uses_them() {
        let dir = TempDir::new("ledger");
        let ledger = Ledger::new(&dir.0);
        assert!(ledger.list().is_empty());
        let tool = &sample().tools[0];

        ledger.record_install(tool, "me/app").unwrap();
        ledger.record_use(tool, "me/other").unwrap();
        ledger.record_use(tool, "me/other").unwrap();

        let listed = ledger.list();
        assert_eq!(listed.len(), 1);
        assert_eq!(listed[0].winget_id, "Rustlang.Rustup");
        assert_eq!(listed[0].used_by, vec!["me/app", "me/other"]);
        assert_eq!(listed[0].leftovers, vec!["~/.cargo", "~/.rustup"]);
    }

    #[test]
    fn tools_the_user_already_had_are_never_recorded() {
        let dir = TempDir::new("ledger-preexisting");
        let ledger = Ledger::new(&dir.0);
        ledger.record_use(&sample().tools[0], "me/app").unwrap();
        assert!(ledger.list().is_empty());
    }

    #[test]
    fn installing_again_keeps_the_original_date() {
        let dir = TempDir::new("ledger-again");
        let ledger = Ledger::new(&dir.0);
        let tool = &sample().tools[0];
        ledger.record_install(tool, "me/app").unwrap();
        let first = ledger.list()[0].installed_at;
        ledger.record_install(tool, "me/two").unwrap();
        assert_eq!(ledger.list()[0].installed_at, first);
        assert_eq!(ledger.list()[0].used_by.len(), 2);
    }
}
