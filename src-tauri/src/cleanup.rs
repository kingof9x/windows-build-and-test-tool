//! Removes what the app put on the computer: downloaded pull requests and the dev tools it
//! installed itself. Tools the user already had are not in the install record, so they can
//! never be removed from here.

use crate::builder::Machine;
use crate::ledger::{InstalledTool, Ledger};
use crate::recipes::wildcard_match;
use crate::runner::Cancel;
use crate::workspace::{self, Workspace};
use serde::Serialize;
use std::fs;
use std::path::{Path, PathBuf};

// ---------- leftover folders ----------

/// Folders that must never be deleted as a "leftover", whatever a recipe says.
fn is_protected(parts: &[&str]) -> bool {
    let lower: Vec<String> = parts.iter().map(|p| p.to_lowercase()).collect();
    let lower: Vec<&str> = lower.iter().map(String::as_str).collect();
    match lower.as_slice() {
        [one] => matches!(
            *one,
            "desktop"
                | "documents"
                | "downloads"
                | "pictures"
                | "music"
                | "videos"
                | "appdata"
                | "onedrive"
                | "pr-test-tool"
        ),
        ["appdata", inner] => matches!(*inner, "local" | "roaming" | "locallow"),
        _ => false,
    }
}

/// The real folders a leftover pattern such as "~/.cargo" or "~/AppData/Local/Tool*" refers to.
/// Only the last part may contain `*`. Anything unsafe or missing resolves to nothing.
pub fn resolve_leftover(pattern: &str, home: &Path) -> Vec<PathBuf> {
    let Some(relative) = pattern.strip_prefix("~/") else {
        return Vec::new();
    };
    let parts: Vec<&str> = relative.split('/').collect();
    let unsafe_part = |p: &&str| p.is_empty() || *p == "." || *p == ".." || p.contains(['\\', ':']);
    if parts.iter().any(unsafe_part) || is_protected(&parts) {
        return Vec::new();
    }
    let (last, parents) = parts.split_last().expect("split always gives one part");
    if parents.iter().any(|p| p.contains('*')) {
        return Vec::new();
    }
    let parent = parents
        .iter()
        .fold(home.to_path_buf(), |dir, p| dir.join(p));

    let candidates: Vec<PathBuf> = if last.contains('*') {
        // A pattern that is nearly all wildcard could match far too much.
        if last.chars().filter(|c| *c != '*').count() < 3 {
            return Vec::new();
        }
        let Ok(entries) = fs::read_dir(&parent) else {
            return Vec::new();
        };
        let mut found: Vec<PathBuf> = entries
            .flatten()
            .filter(|e| wildcard_match(last, &e.file_name().to_string_lossy()))
            .filter(|e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let mut full: Vec<&str> = parents.to_vec();
                full.push(&name);
                !is_protected(&full)
            })
            .map(|e| e.path())
            .collect();
        found.sort();
        found
    } else {
        vec![parent.join(last)]
    };
    candidates
        .into_iter()
        // Links are skipped: deleting through one could reach outside the home folder.
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|meta| !meta.file_type().is_symlink()))
        .collect()
}

/// Which of these leftover patterns already have something on disk.
pub fn existing_leftovers(patterns: &[String], home: &Path) -> Vec<String> {
    patterns
        .iter()
        .filter(|pattern| !resolve_leftover(pattern, home).is_empty())
        .cloned()
        .collect()
}

// ---------- preview ----------

/// What to clean up: a whole project, only the dev tools a project uses, or one tool.
#[derive(Debug, Clone, PartialEq)]
pub enum Scope {
    Project(String),
    /// The tools only this project uses. Its downloads and shared files stay.
    ProjectTools(String),
    Tool(String),
}

impl Scope {
    pub fn from_parts(
        repo: Option<String>,
        tool: Option<String>,
        tools_only: bool,
    ) -> Result<Self, String> {
        match (repo, tool) {
            (Some(repo), None) if tools_only => Ok(Self::ProjectTools(repo)),
            (Some(repo), None) => Ok(Self::Project(repo)),
            (None, Some(tool)) => Ok(Self::Tool(tool)),
            _ => Err("Choose either a project or a tool to clean up.".into()),
        }
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct LeftoverPreview {
    pub path: String,
    pub size_bytes: u64,
    /// True if this folder was already there before the app installed the tool.
    pub existed_before: bool,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ToolPreview {
    pub winget_id: String,
    pub name: String,
    /// False when the tool has to stay (another project still uses it).
    pub remove: bool,
    /// Why it will be removed or kept, in plain words.
    pub reason: String,
    pub before_uninstall: Vec<String>,
    pub leftovers: Vec<LeftoverPreview>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Preview {
    /// Downloaded pull requests that will be deleted (project cleanup only).
    pub downloads: Vec<Workspace>,
    /// Size of the history and build output the project's pull requests share, which will
    /// be deleted (project cleanup only).
    pub shared_bytes: u64,
    pub tools: Vec<ToolPreview>,
}

fn size_of(path: &Path) -> u64 {
    match fs::metadata(path) {
        Ok(meta) if meta.is_file() => meta.len(),
        _ => workspace::folder_size(path),
    }
}

fn list_names(names: &[&String]) -> String {
    names
        .iter()
        .map(|n| n.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

fn tool_preview(tool: &InstalledTool, scope: &Scope, home: &Path) -> ToolPreview {
    let (remove, reason) = match scope {
        Scope::Project(repo) | Scope::ProjectTools(repo) => {
            let others: Vec<&String> = tool.used_by.iter().filter(|r| *r != repo).collect();
            if others.is_empty() && matches!(scope, Scope::ProjectTools(_)) {
                (
                    true,
                    format!(
                        "This app installed it and no other project uses it. The next build of {repo} will install it again."
                    ),
                )
            } else if others.is_empty() {
                (
                    true,
                    "This app installed it and no other project uses it.".to_string(),
                )
            } else {
                (false, format!("Still used by {}.", list_names(&others)))
            }
        }
        Scope::Tool(_) if tool.used_by.is_empty() => (
            true,
            "This app installed it and no project uses it.".to_string(),
        ),
        Scope::Tool(_) => (
            true,
            format!(
                "This app installed it. Builds of {} will need it installed again.",
                list_names(&tool.used_by.iter().collect::<Vec<_>>())
            ),
        ),
    };
    let leftovers = tool
        .leftovers
        .iter()
        .flat_map(|pattern| {
            let existed_before = tool.leftovers_existed.contains(pattern);
            resolve_leftover(pattern, home)
                .into_iter()
                .map(move |path| LeftoverPreview {
                    size_bytes: size_of(&path),
                    path: path.to_string_lossy().into_owned(),
                    existed_before,
                })
        })
        .collect();
    ToolPreview {
        winget_id: tool.winget_id.clone(),
        name: tool.name.clone(),
        remove,
        reason,
        before_uninstall: tool.before_uninstall.clone(),
        leftovers,
    }
}

/// Works out exactly what a cleanup would remove and keep. Changes nothing.
pub fn preview(scope: &Scope, ledger: &Ledger, root: &Path, home: &Path) -> Preview {
    let installed = ledger.list();
    match scope {
        Scope::Project(repo) => Preview {
            downloads: workspace::list(root)
                .into_iter()
                .filter(|w| &w.repo == repo)
                .collect(),
            shared_bytes: workspace::shared_usage(root)
                .iter()
                .filter(|s| &s.repo == repo)
                .map(|s| s.history_bytes + s.build_bytes)
                .sum(),
            tools: installed
                .iter()
                .filter(|t| t.used_by.contains(repo))
                .map(|t| tool_preview(t, scope, home))
                .collect(),
        },
        Scope::ProjectTools(repo) => Preview {
            downloads: Vec::new(),
            shared_bytes: 0,
            tools: installed
                .iter()
                .filter(|t| t.used_by.contains(repo))
                .map(|t| tool_preview(t, scope, home))
                .collect(),
        },
        Scope::Tool(winget_id) => Preview {
            downloads: Vec::new(),
            shared_bytes: 0,
            tools: installed
                .iter()
                .filter(|t| &t.winget_id == winget_id)
                .map(|t| tool_preview(t, scope, home))
                .collect(),
        },
    }
}

// ---------- doing it ----------

/// What the user ticked in the preview.
#[derive(Debug, Clone, Default)]
pub struct Choices {
    /// winget ids of the tools to uninstall.
    pub tools: Vec<String>,
    /// Leftover folders to delete, exactly as the preview listed them.
    pub leftovers: Vec<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Line {
    pub ok: bool,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Report {
    pub all_ok: bool,
    pub lines: Vec<Line>,
}

pub struct Places<'a> {
    pub ledger: &'a Ledger,
    /// Where downloaded pull requests are kept.
    pub root: &'a Path,
    pub home: &'a Path,
}

/// Not run with winget's --silent option: a silent uninstall can't show the Windows permission
/// prompt, so removing anything installed for all users would fail (msiexec error 1603).
fn winget_uninstall(winget_id: &str) -> String {
    format!(
        "winget uninstall --id {winget_id} --exact --accept-source-agreements --disable-interactivity"
    )
}

fn delete_path(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => workspace::delete_folder(path),
        Ok(_) => fs::remove_file(path).map_err(|e| format!("Could not remove it: {e}")),
        Err(_) => Ok(()),
    }
}

/// Carries out a cleanup. Only things the fresh preview lists can be removed, so a stale or
/// tampered request can't delete anything else. `log` receives live output lines.
pub fn run(
    scope: &Scope,
    choices: &Choices,
    places: &Places,
    machine: &mut dyn Machine,
    cancel: &Cancel,
    log: &dyn Fn(&str),
) -> Report {
    let plan = preview(scope, places.ledger, places.root, places.home);
    let mut lines: Vec<Line> = Vec::new();
    let mut note = |ok: bool, text: String| {
        log(&text);
        lines.push(Line { ok, text });
    };

    let mut downloads_gone = true;
    for download in &plan.downloads {
        let label = format!("{} #{}", download.repo, download.number);
        match workspace::remove(places.root, &download.repo, download.number) {
            Ok(()) => note(true, format!("Removed the download of {label}.")),
            Err(problem) => {
                downloads_gone = false;
                note(
                    false,
                    format!("Could not remove the download of {label}: {problem}"),
                );
            }
        }
    }

    // With every download gone, nothing borrows from the shared history any more.
    if let Scope::Project(repo) = scope
        && downloads_gone
        && plan.shared_bytes > 0
    {
        match workspace::remove_shared(places.root, repo) {
            Ok(said) => note(true, said),
            Err(problem) => note(
                false,
                format!("Could not remove the shared files: {problem}"),
            ),
        }
    }

    for tool in &plan.tools {
        if !tool.remove {
            note(true, format!("Kept {}. {}", tool.name, tool.reason));
            continue;
        }
        if !choices.tools.contains(&tool.winget_id) {
            note(
                true,
                format!("Kept {} because it wasn't ticked.", tool.name),
            );
            continue;
        }
        if cancel.is_stopped() {
            note(false, format!("Stopped before removing {}.", tool.name));
            continue;
        }

        let mut env = machine.fresh_env();
        let mut forward = |line: &str| log(line);
        for command in &tool.before_uninstall {
            forward(&format!("> {command}"));
            if !matches!(
                machine.run(places.home, command, &env, cancel, &mut forward),
                Ok(true)
            ) {
                forward("That step failed; carrying on with the uninstall.");
            }
        }
        let command = winget_uninstall(&tool.winget_id);
        forward(&format!("> {command}"));
        let uninstalled = matches!(
            machine.run(places.home, &command, &env, cancel, &mut forward),
            Ok(true)
        );
        env = machine.fresh_env();
        let check = places
            .ledger
            .list()
            .into_iter()
            .find(|t| t.winget_id == tool.winget_id)
            .map(|t| t.check)
            .unwrap_or_default();
        let still_works = !check.trim().is_empty() && machine.succeeds(&check, &env);

        if !uninstalled && still_works {
            note(
                false,
                format!(
                    "{} could not be uninstalled and is still on this computer. If Windows asked for permission, choose Yes and try again. Otherwise see the log for winget's message.",
                    tool.name
                ),
            );
            continue;
        }
        note(
            true,
            match (uninstalled, still_works) {
                (true, false) => format!("Uninstalled {}.", tool.name),
                (true, true) => format!(
                    "Uninstalled {}, but another copy of it is still found on this computer. That copy wasn't installed by this app, so it was left alone.",
                    tool.name
                ),
                _ => format!(
                    "{} was already gone, so it was taken off the list.",
                    tool.name
                ),
            },
        );

        for leftover in &tool.leftovers {
            if !choices.leftovers.contains(&leftover.path) {
                continue;
            }
            match delete_path(Path::new(&leftover.path)) {
                Ok(()) => note(true, format!("Deleted {}.", leftover.path)),
                Err(problem) => note(
                    false,
                    format!("Could not delete {}: {problem}", leftover.path),
                ),
            }
        }
        if let Err(problem) = places.ledger.forget_tool(&tool.winget_id) {
            note(false, problem);
        }
    }

    // A project with nothing left on disk no longer counts as using any tool.
    if let Scope::Project(repo) = scope
        && downloads_gone
        && let Err(problem) = places.ledger.forget_repo(repo)
    {
        note(false, problem);
    }

    Report {
        all_ok: lines.iter().all(|line| line.ok),
        lines,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::Tool;
    use crate::recipes::tests::TempDir;
    use crate::runner::Env;

    /// A pretend computer. Tools "work" until their uninstall command runs.
    #[derive(Default)]
    struct FakeMachine {
        ran: Vec<String>,
        working_checks: Vec<String>,
        uninstall_fails: bool,
    }
    impl Machine for FakeMachine {
        fn fresh_env(&mut self) -> Env {
            Vec::new()
        }
        fn run(
            &mut self,
            _: &Path,
            command: &str,
            _: &Env,
            _: &Cancel,
            on_line: &mut dyn FnMut(&str),
        ) -> Result<bool, String> {
            self.ran.push(command.to_string());
            on_line("some output");
            if command.starts_with("winget uninstall") {
                if self.uninstall_fails {
                    return Ok(false);
                }
                if command.contains("Rustlang.Rustup") {
                    self.working_checks.retain(|c| c != "cargo --version");
                }
                if command.contains("Temurin") {
                    self.working_checks.retain(|c| c != "java -version");
                }
            }
            Ok(true)
        }
        fn succeeds(&mut self, command: &str, _: &Env) -> bool {
            self.working_checks.iter().any(|c| c == command)
        }
    }

    fn tool(id: &str, winget_id: &str, check: &str, leftovers: &[&str]) -> Tool {
        Tool {
            id: id.into(),
            name: id.to_uppercase(),
            check: check.into(),
            winget_id: Some(winget_id.into()),
            leftovers: leftovers.iter().map(|s| s.to_string()).collect(),
            before_uninstall: vec![format!("{id} self-clean")],
            ..Tool::default()
        }
    }

    struct World {
        dir: TempDir,
        ledger: Ledger,
        machine: FakeMachine,
    }
    impl World {
        fn new(name: &str) -> Self {
            let dir = TempDir::new(&format!("cleanup-{name}"));
            for sub in ["home", "root", "data"] {
                fs::create_dir_all(dir.0.join(sub)).unwrap();
            }
            let ledger = Ledger::new(&dir.0.join("data"));
            Self {
                dir,
                ledger,
                machine: FakeMachine {
                    working_checks: vec!["cargo --version".into(), "java -version".into()],
                    ..FakeMachine::default()
                },
            }
        }
        fn home(&self) -> PathBuf {
            self.dir.0.join("home")
        }
        fn root(&self) -> PathBuf {
            self.dir.0.join("root")
        }
        fn make(&self, relative: &str) -> PathBuf {
            let folder = self.home().join(relative);
            fs::create_dir_all(&folder).unwrap();
            fs::write(folder.join("file.txt"), "12345").unwrap();
            folder
        }
        fn preview(&self, scope: &Scope) -> Preview {
            preview(scope, &self.ledger, &self.root(), &self.home())
        }
        /// Runs a cleanup with everything the preview offers ticked the way the screen would.
        fn clean(&mut self, scope: &Scope) -> Report {
            let plan = self.preview(scope);
            let choices = Choices {
                tools: plan.tools.iter().map(|t| t.winget_id.clone()).collect(),
                leftovers: plan
                    .tools
                    .iter()
                    .flat_map(|t| &t.leftovers)
                    .filter(|l| !l.existed_before)
                    .map(|l| l.path.clone())
                    .collect(),
            };
            let (home, root) = (self.home(), self.root());
            let places = Places {
                ledger: &self.ledger,
                root: &root,
                home: &home,
            };
            run(
                scope,
                &choices,
                &places,
                &mut self.machine,
                &Cancel::default(),
                &|_| {},
            )
        }
        fn recorded(&self) -> Vec<String> {
            self.ledger
                .list()
                .into_iter()
                .map(|t| t.winget_id)
                .collect()
        }
    }

    fn project(repo: &str) -> Scope {
        Scope::Project(repo.into())
    }

    #[test]
    fn leftover_patterns_resolve_only_to_safe_existing_folders() {
        let world = World::new("resolve");
        let home = world.home();
        let gradle = world.make(".gradle");
        let studio = world.make("AppData/Local/Google/AndroidStudio2025.1");
        world.make("AppData/Local/Google/Chrome");
        world.make("Documents");

        assert_eq!(resolve_leftover("~/.gradle", &home), vec![gradle]);
        assert_eq!(
            resolve_leftover("~/AppData/Local/Google/AndroidStudio*", &home),
            vec![studio]
        );
        assert!(resolve_leftover("~/.missing", &home).is_empty());
        for unsafe_pattern in [
            "~/Documents",
            "~/documents",
            "~/AppData",
            "~/AppData/Local",
            "~/*",
            "~/AppData/*",
            "~/../home/.gradle",
            "~/./.gradle",
            ".gradle",
            "/home/.gradle",
            "~/*/Google",
            "~/C:/x",
        ] {
            assert!(
                resolve_leftover(unsafe_pattern, &home).is_empty(),
                "{unsafe_pattern} should resolve to nothing"
            );
        }
    }

    #[test]
    fn the_uninstall_can_ask_windows_for_permission() {
        let command = winget_uninstall("EclipseAdoptium.Temurin.17.JDK");
        assert!(command.contains("--id EclipseAdoptium.Temurin.17.JDK --exact"));
        assert!(
            !command.contains("--silent"),
            "silent uninstalls fail with 1603"
        );
    }

    #[test]
    fn a_wildcard_never_matches_a_protected_folder() {
        let world = World::new("wild-protected");
        world.make("Documents");
        let docker = world.make("Docker");
        assert_eq!(resolve_leftover("~/Doc*", &world.home()), vec![docker]);
        assert!(resolve_leftover("~/Docu*", &world.home()).is_empty());
    }

    #[test]
    fn project_cleanup_removes_its_tools_and_ticked_leftovers() {
        let mut world = World::new("project");
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &["~/.gradle"],
        );
        world.ledger.record_install(&java, "me/app", &[]).unwrap();
        let gradle = world.make(".gradle");

        let plan = world.preview(&project("me/app"));
        assert_eq!(plan.tools.len(), 1);
        assert!(plan.tools[0].remove);
        assert_eq!(plan.tools[0].leftovers[0].size_bytes, 5);
        assert!(!plan.tools[0].leftovers[0].existed_before);

        let report = world.clean(&project("me/app"));
        assert!(report.all_ok, "{report:?}");
        assert_eq!(
            world.machine.ran,
            vec![
                "java self-clean".to_string(),
                winget_uninstall("EclipseAdoptium.Temurin.17.JDK")
            ]
        );
        assert!(!gradle.exists());
        assert!(world.recorded().is_empty());
    }

    #[test]
    fn removing_only_a_projects_tools_keeps_its_downloads_and_shared_tools() {
        let mut world = World::new("tools-only");
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &["~/.gradle"],
        );
        let rust = tool("rust", "Rustlang.Rustup", "cargo --version", &["~/.cargo"]);
        world.ledger.record_install(&java, "me/app", &[]).unwrap();
        world.ledger.record_install(&rust, "me/app", &[]).unwrap();
        world.ledger.record_use(&rust, "me/other").unwrap();
        // A download of the project, with its note, and files its pull requests share.
        let download = world.root().join("me").join("app").join("pr-1");
        fs::create_dir_all(&download).unwrap();
        fs::write(
            download.with_extension("json"),
            r#"{"repo":"me/app","number":1,"branch":"b","head_sha":"abc","downloaded_at":1}"#,
        )
        .unwrap();
        let shared = world
            .root()
            .join("me")
            .join("app")
            .join(".shared")
            .join("cargo-target");
        fs::create_dir_all(&shared).unwrap();
        fs::write(shared.join("x.o"), "123").unwrap();

        let scope = Scope::from_parts(Some("me/app".into()), None, true).unwrap();
        assert_eq!(scope, Scope::ProjectTools("me/app".into()));
        let plan = world.preview(&scope);
        assert!(plan.downloads.is_empty());
        assert_eq!(plan.shared_bytes, 0);
        let by_name = |name: &str| plan.tools.iter().find(|t| t.name == name).unwrap();
        assert!(by_name("JAVA").remove);
        assert!(by_name("JAVA").reason.contains("will install it again"));
        assert!(!by_name("RUST").remove);

        let report = world.clean(&scope);
        assert!(report.all_ok, "{report:?}");
        assert!(download.exists() && shared.exists());
        // Only Java went; the project still counts as using Rust.
        let left = world.ledger.list();
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].used_by, vec!["me/app", "me/other"]);

        // A full cleanup of the project takes the download and the shared files too.
        let full = world.preview(&project("me/app"));
        assert_eq!(full.downloads.len(), 1);
        assert_eq!(full.shared_bytes, 3);
        assert!(world.clean(&project("me/app")).all_ok);
        assert!(!world.root().join("me").exists());
    }

    #[test]
    fn a_tool_another_project_uses_is_kept() {
        let mut world = World::new("shared");
        let rust = tool("rust", "Rustlang.Rustup", "cargo --version", &["~/.cargo"]);
        world.ledger.record_install(&rust, "me/app", &[]).unwrap();
        world.ledger.record_use(&rust, "me/other").unwrap();
        let cargo = world.make(".cargo");

        let plan = world.preview(&project("me/app"));
        assert!(!plan.tools[0].remove);
        assert_eq!(plan.tools[0].reason, "Still used by me/other.");

        let report = world.clean(&project("me/app"));
        assert!(report.all_ok);
        assert!(
            world.machine.ran.is_empty(),
            "nothing should be uninstalled"
        );
        assert!(cargo.exists());
        // The tool stays recorded, now used only by the other project...
        assert_eq!(world.ledger.list()[0].used_by, vec!["me/other"]);
        // ...so cleaning that project up removes it.
        let report = world.clean(&project("me/other"));
        assert!(report.all_ok);
        assert!(world.recorded().is_empty());
        assert!(!cargo.exists());
    }

    #[test]
    fn tools_the_user_already_had_are_never_touched() {
        let mut world = World::new("preexisting");
        let rust = tool("rust", "Rustlang.Rustup", "cargo --version", &["~/.cargo"]);
        // The project used Rust, but the app didn't install it, so nothing is recorded.
        world.ledger.record_use(&rust, "me/app").unwrap();
        let cargo = world.make(".cargo");

        assert!(world.preview(&project("me/app")).tools.is_empty());
        let report = world.clean(&project("me/app"));
        assert!(report.all_ok);
        assert!(world.machine.ran.is_empty());
        assert!(cargo.exists());

        // Even a request that names it directly does nothing.
        let (home, root) = (world.home(), world.root());
        let places = Places {
            ledger: &world.ledger,
            root: &root,
            home: &home,
        };
        let choices = Choices {
            tools: vec!["Rustlang.Rustup".into()],
            leftovers: vec![cargo.to_string_lossy().into_owned()],
        };
        run(
            &Scope::Tool("Rustlang.Rustup".into()),
            &choices,
            &places,
            &mut world.machine,
            &Cancel::default(),
            &|_| {},
        );
        assert!(world.machine.ran.is_empty());
        assert!(cargo.exists());
    }

    #[test]
    fn a_leftover_folder_that_was_there_before_is_not_ticked() {
        let mut world = World::new("leftover-before");
        let rust = tool(
            "rust",
            "Rustlang.Rustup",
            "cargo --version",
            &["~/.cargo", "~/.rustup"],
        );
        world
            .ledger
            .record_install(&rust, "me/app", &["~/.cargo".to_string()])
            .unwrap();
        let cargo = world.make(".cargo");
        let rustup = world.make(".rustup");

        let plan = world.preview(&project("me/app"));
        let before: Vec<bool> = plan.tools[0]
            .leftovers
            .iter()
            .map(|l| l.existed_before)
            .collect();
        assert_eq!(before, vec![true, false]);

        world.clean(&project("me/app"));
        assert!(cargo.exists(), "a folder from before the install is kept");
        assert!(!rustup.exists());
    }

    #[test]
    fn only_folders_the_preview_lists_can_be_deleted() {
        let mut world = World::new("tamper");
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &["~/.gradle"],
        );
        world.ledger.record_install(&java, "me/app", &[]).unwrap();
        let precious = world.make("precious");
        let (home, root) = (world.home(), world.root());
        let places = Places {
            ledger: &world.ledger,
            root: &root,
            home: &home,
        };
        let choices = Choices {
            tools: vec!["EclipseAdoptium.Temurin.17.JDK".into()],
            leftovers: vec![precious.to_string_lossy().into_owned()],
        };
        run(
            &project("me/app"),
            &choices,
            &places,
            &mut world.machine,
            &Cancel::default(),
            &|_| {},
        );
        assert!(precious.exists());
    }

    #[test]
    fn an_unticked_tool_is_kept() {
        let mut world = World::new("unticked");
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &[],
        );
        world.ledger.record_install(&java, "me/app", &[]).unwrap();
        let (home, root) = (world.home(), world.root());
        let places = Places {
            ledger: &world.ledger,
            root: &root,
            home: &home,
        };
        let report = run(
            &project("me/app"),
            &Choices::default(),
            &places,
            &mut world.machine,
            &Cancel::default(),
            &|_| {},
        );
        assert!(report.all_ok);
        assert!(world.machine.ran.is_empty());
        assert_eq!(world.recorded().len(), 1);
    }

    #[test]
    fn a_failed_uninstall_keeps_the_record_and_the_leftovers() {
        let mut world = World::new("failed");
        world.machine.uninstall_fails = true;
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &["~/.gradle"],
        );
        world.ledger.record_install(&java, "me/app", &[]).unwrap();
        let gradle = world.make(".gradle");

        let report = world.clean(&project("me/app"));
        assert!(!report.all_ok);
        assert!(report.lines[0].text.contains("could not be uninstalled"));
        assert!(gradle.exists());
        assert_eq!(world.recorded().len(), 1);
    }

    #[test]
    fn a_tool_removed_by_hand_is_just_taken_off_the_list() {
        let mut world = World::new("by-hand");
        world.machine.uninstall_fails = true;
        world.machine.working_checks.clear();
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &[],
        );
        world.ledger.record_install(&java, "me/app", &[]).unwrap();

        let report = world.clean(&Scope::Tool("EclipseAdoptium.Temurin.17.JDK".into()));
        assert!(report.all_ok);
        assert!(report.lines[0].text.contains("already gone"));
        assert!(world.recorded().is_empty());
    }

    #[test]
    fn removing_one_tool_warns_which_projects_need_it() {
        let world = World::new("single");
        let java = tool(
            "java",
            "EclipseAdoptium.Temurin.17.JDK",
            "java -version",
            &[],
        );
        world.ledger.record_install(&java, "me/app", &[]).unwrap();
        let plan = world.preview(&Scope::Tool("EclipseAdoptium.Temurin.17.JDK".into()));
        assert!(plan.tools[0].remove);
        assert!(plan.tools[0].reason.contains("me/app"));
        assert!(plan.downloads.is_empty());
    }
}
