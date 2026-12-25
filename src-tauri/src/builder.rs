//! Turns a recipe into a list of steps, then installs tools, builds and tests.

use crate::ledger::Ledger;
use crate::recipes::{Recipe, Target, Tool};
use crate::runner::{self, Cancel, Env};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum ToolState {
    Installed,
    /// Missing, and the app can install it with winget.
    WillInstall,
    /// Missing, and the user has to install it by hand.
    Manual,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ToolPlan {
    pub tool: Tool,
    pub state: ToolState,
    /// When this app installed the tool itself (seconds since 1970). None for a tool that
    /// was on the computer before, or isn't installed.
    pub installed_by_app: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum StepKind {
    Install,
    AfterInstall,
    Setup,
    Build,
    Test,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Step {
    pub kind: StepKind,
    /// Short heading, e.g. "Install Rust" or "Server: build".
    pub label: String,
    pub command: String,
    /// The tool this step installs or configures.
    pub tool: Option<String>,
    /// The build target this step belongs to.
    pub target: Option<String>,
    /// Folder inside the repo where it runs.
    pub dir: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Plan {
    pub tools: Vec<ToolPlan>,
    pub steps: Vec<Step>,
}

/// The chosen targets, in recipe order. Unknown ids are an error.
fn chosen<'a>(recipe: &'a Recipe, target_ids: &[String]) -> Result<Vec<&'a Target>, String> {
    if let Some(unknown) = target_ids
        .iter()
        .find(|id| !recipe.targets.iter().any(|t| &t.id == *id))
    {
        return Err(format!("The recipe has no part called \"{unknown}\"."));
    }
    let targets: Vec<&Target> = recipe
        .targets
        .iter()
        .filter(|t| target_ids.contains(&t.id))
        .collect();
    if targets.is_empty() {
        return Err("Tick at least one part to build.".into());
    }
    Ok(targets)
}

/// The parts of a recipe whose folder exists in this pull request. A recipe learned from one
/// branch can list parts (say "web") that another branch doesn't have yet.
pub fn present_targets(recipe: &Recipe, folder: &Path) -> Vec<String> {
    recipe
        .targets
        .iter()
        .filter(|t| {
            t.working_dir == "."
                || (folder.join(&t.working_dir).is_dir() && has_repo_files(folder, &t.working_dir))
        })
        .map(|t| t.id.clone())
        .collect()
}

/// Folders that hold build output or downloaded packages, not a part's own source.
const OUTPUT_FOLDERS: [&str; 6] = ["target", "node_modules", "build", "dist", "out", ".gradle"];

/// Whether a folder holds source files that belong to the repo. A folder with only build
/// output in it doesn't make a part present, whether that output is a leftover on disk or
/// was committed to the repo by mistake. Outside a git download this can't be told, so the
/// folder existing is enough there.
fn has_repo_files(folder: &Path, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    let mut args = vec!["ls-files".to_string(), "--".to_string(), dir.to_string()];
    args.extend(
        OUTPUT_FOLDERS
            .iter()
            .map(|output| format!(":(exclude){dir}/{output}")),
    );
    let listed = crate::proc::hidden("git")
        .current_dir(folder)
        .args(&args)
        .output();
    match listed {
        Ok(output) if output.status.success() => !output.stdout.trim_ascii().is_empty(),
        _ => true,
    }
}

/// Adds the settings a recipe's tools need (such as ANDROID_HOME) to the settings its
/// commands run with. A setting already present with a value is left as it is, so what the
/// user set on the computer wins. `%NAME%` in a value is replaced with that setting's value.
pub fn apply_tool_env<'a>(env: &mut Env, tools: impl IntoIterator<Item = &'a Tool>) {
    for tool in tools {
        for (name, value) in &tool.env {
            let existing = env
                .iter()
                .position(|(key, _)| key.eq_ignore_ascii_case(name));
            if existing.is_some_and(|at| !env[at].1.trim().is_empty()) {
                continue;
            }
            let value = expand_settings(value, env);
            match existing {
                Some(at) => env[at].1 = value,
                None => env.push((name.clone(), value)),
            }
        }
    }
}

/// Replaces each `%NAME%` with that setting's value. Unknown names are left as written.
fn expand_settings(value: &str, env: &Env) -> String {
    let mut out = String::new();
    let mut rest = value;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let found = after.find('%').and_then(|end| {
            let name = &after[..end];
            env.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, v)| (v, end))
        });
        match found {
            Some((v, end)) => {
                out.push_str(v);
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// How many lines are kept from the place a command first reported a problem.
pub const FIRST_ERROR_LINES: usize = 15;

/// Whether a line of output looks like the start of an error report. Tools print the real
/// cause here, often far above the last lines of their output.
pub fn looks_like_an_error(line: &str) -> bool {
    let line = line.trim_start().to_lowercase();
    const STARTS: [&str; 9] = [
        "error:",
        "error[",
        "error ",
        "fatal:",
        "failure:",
        "* what went wrong",
        "npm err",
        "npm error",
        "exception",
    ];
    STARTS.iter().any(|start| line.starts_with(start))
        || line.contains("panicked at")
        || line.contains(": error:")
        || line.contains("): error ")
}

/// What to tell the user when a tool was installed (or already was) but still doesn't pass
/// its check. `already_there` is true when winget said the package was installed before.
fn not_ready_message(tool: &Tool, installed_now: bool, already_there: bool) -> String {
    let hint = tool
        .setup_hint
        .as_deref()
        .map(str::trim)
        .filter(|hint| !hint.is_empty());
    if already_there {
        format!(
            "{} is already installed on this computer, but it isn't ready to use: its check (`{}`) still fails. Nothing needs removing. {}",
            tool.name,
            tool.check,
            hint.unwrap_or("It probably needs a one-time setup: open it once, finish any setup it asks for, then build again.")
        )
    } else if installed_now {
        match hint {
            Some(hint) => format!(
                "{} was installed, but it isn't ready to use yet. {hint} Then build again.",
                tool.name
            ),
            None => format!(
                "{} was installed but isn't detected yet. Restart this app (or the computer) and try again.",
                tool.name
            ),
        }
    } else {
        format!(
            "{} could not be installed. winget's own message is in the lines above.",
            tool.name
        )
    }
}

/// The winget command that installs a tool. Ids and options were validated when the recipe
/// was saved, so they are safe to put on a command line.
fn winget_install(winget_id: &str, installer_options: Option<&str>) -> String {
    let mut command = format!(
        "winget install --id {winget_id} --exact --source winget --accept-source-agreements --accept-package-agreements --disable-interactivity"
    );
    if let Some(options) = installer_options.filter(|o| !o.trim().is_empty()) {
        command.push_str(&format!(" --override \"{options}\""));
    }
    command
}

/// Works out what needs doing. `is_installed` answers "is this tool already here?".
pub fn make_plan(
    recipe: &Recipe,
    target_ids: &[String],
    is_installed: &dyn Fn(&Tool) -> bool,
) -> Result<Plan, String> {
    let targets = chosen(recipe, target_ids)?;
    let tools: Vec<ToolPlan> = recipe
        .tools
        .iter()
        .filter(|tool| targets.iter().any(|t| t.tools.contains(&tool.id)))
        .map(|tool| ToolPlan {
            tool: tool.clone(),
            state: if is_installed(tool) {
                ToolState::Installed
            } else if tool.winget_id.is_some() {
                ToolState::WillInstall
            } else {
                ToolState::Manual
            },
            installed_by_app: None,
        })
        .collect();

    let mut steps = Vec::new();
    for plan in tools.iter().filter(|p| p.state == ToolState::WillInstall) {
        let tool = &plan.tool;
        let winget_id = tool
            .winget_id
            .as_deref()
            .expect("WillInstall implies a winget id");
        steps.push(Step {
            kind: StepKind::Install,
            label: format!("Install {}", tool.name),
            command: winget_install(winget_id, tool.winget_override.as_deref()),
            tool: Some(tool.id.clone()),
            target: None,
            dir: ".".into(),
        });
        for command in &tool.after_install {
            steps.push(Step {
                kind: StepKind::AfterInstall,
                label: format!("Finish setting up {}", tool.name),
                command: command.clone(),
                tool: Some(tool.id.clone()),
                target: None,
                dir: ".".into(),
            });
        }
    }
    for target in targets {
        let phases = [
            (StepKind::Setup, "set up", &target.setup),
            (StepKind::Build, "build", &target.build),
            (StepKind::Test, "test", &target.test),
        ];
        for (kind, word, commands) in phases {
            for command in commands {
                steps.push(Step {
                    kind,
                    label: format!("{}: {word}", target.name),
                    command: command.clone(),
                    tool: None,
                    target: Some(target.id.clone()),
                    dir: target.working_dir.clone(),
                });
            }
        }
    }
    Ok(Plan { tools, steps })
}

/// Checks each tool for real and builds the plan.
pub fn plan_for(recipe: &Recipe, target_ids: &[String], ledger: &Ledger) -> Result<Plan, String> {
    let env = runner::fresh_env();
    let mut plan = make_plan(recipe, target_ids, &|tool| {
        runner::succeeds(&tool.check, &env)
    })?;
    mark_installed_by_app(&mut plan, &ledger.list());
    Ok(plan)
}

/// Notes which of the tools already in place were installed by this app, and when.
fn mark_installed_by_app(plan: &mut Plan, installed: &[crate::ledger::InstalledTool]) {
    for item in &mut plan.tools {
        item.installed_by_app = (item.state == ToolState::Installed)
            .then(|| {
                let winget_id = item.tool.winget_id.as_deref()?;
                installed.iter().find(|t| t.winget_id == winget_id)
            })
            .flatten()
            .map(|t| t.installed_at);
    }
}

/// Lines for the top of a build log saying what was already in place, so it is clear
/// afterwards that nothing was installed again.
pub fn in_place_summary(plan: &Plan) -> Vec<String> {
    let mut lines = Vec::new();
    for item in &plan.tools {
        lines.push(match (item.state, item.installed_by_app) {
            (ToolState::Installed, Some(_)) => format!(
                "{}: already in place (installed earlier by this app), not installed again",
                item.tool.name
            ),
            (ToolState::Installed, None) => format!(
                "{}: already in place (it was on this computer before this app), not installed",
                item.tool.name
            ),
            (ToolState::WillInstall, _) => {
                format!("{}: missing, will be installed now", item.tool.name)
            }
            (ToolState::Manual, _) => {
                format!("{}: missing, has to be installed by hand", item.tool.name)
            }
        });
    }
    lines
}

/// Points Rust builds at the build output a repo's pull requests share, so a second pull
/// request reuses what the first already compiled. A folder the user chose wins.
pub fn apply_shared_build(env: &mut Env, shared: Option<&Path>) {
    const NAME: &str = "CARGO_TARGET_DIR";
    let Some(shared) = shared else { return };
    let existing = env
        .iter()
        .position(|(key, _)| key.eq_ignore_ascii_case(NAME));
    let value = shared.to_string_lossy().into_owned();
    match existing {
        Some(at) if !env[at].1.trim().is_empty() => {}
        Some(at) => env[at].1 = value,
        None => env.push((NAME.to_string(), value)),
    }
}

// ---------- running ----------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum BuildEvent {
    StepStarted { index: usize },
    StepFinished { index: usize, ok: bool },
    StepSkipped { index: usize, reason: String },
    Log { index: usize, line: String },
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Passed,
    Failed,
    /// Not attempted, because a tool it needs is missing.
    Skipped,
    /// The user pressed Stop.
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TargetResult {
    pub id: String,
    pub name: String,
    pub outcome: Outcome,
    /// Why it didn't pass, in plain words. Empty when it passed.
    pub detail: String,
    /// Whether its automated tests ran (some parts have none).
    pub tests_ran: bool,
    /// The command that went wrong and what it printed, when one did.
    #[serde(default)]
    pub failure: Option<Failure>,
}

/// How many of a failed command's last lines are kept with the result.
pub const FAILURE_LINES: usize = 40;

/// Everything needed to look into a failed command without the app.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Failure {
    /// What the step was for, e.g. "Server: set up" or "Install Java 17".
    pub step: String,
    pub command: String,
    /// The folder the command ran in.
    pub folder: String,
    /// The number the command ended with. None when it could not be started at all.
    pub exit_code: Option<i32>,
    /// The lines from where it first reported a problem, when that is above `last_lines`.
    #[serde(default)]
    pub first_error: Vec<String>,
    /// The last lines it printed, oldest first.
    pub last_lines: Vec<String>,
}

/// A plain-text report of one failed part, ready to paste to a person or an agent.
/// `computer` holds lines describing this computer (Windows and tool versions).
pub fn failure_report(
    result: &BuildResult,
    target: &TargetResult,
    computer: &[String],
    log_file: &str,
) -> String {
    let mut out = vec![
        format!(
            "Build failure: {} in {} pull request #{}",
            target.name, result.repo, result.number
        ),
        format!("Commit: {}", result.head_sha),
        format!("Result: {:?}. {}", target.outcome, target.detail)
            .trim_end()
            .to_string(),
    ];
    if let Some(failure) = &target.failure {
        out.push(String::new());
        out.push(format!("Step: {}", failure.step));
        out.push(format!("Command: {}", failure.command));
        out.push(format!("Folder: {}", failure.folder));
        out.push(match failure.exit_code {
            Some(code) => format!("Exit code: {code}"),
            None => "Exit code: none (the command could not be started)".to_string(),
        });
        if !failure.first_error.is_empty() {
            out.push(String::new());
            out.push("Where it first went wrong:".to_string());
            out.extend(failure.first_error.iter().cloned());
        }
        out.push(String::new());
        out.push(format!(
            "Last {} lines of output:",
            failure.last_lines.len()
        ));
        out.extend(failure.last_lines.iter().cloned());
    }
    if !computer.is_empty() {
        out.push(String::new());
        out.push("This computer:".to_string());
        out.extend(computer.iter().cloned());
    }
    out.push(String::new());
    out.push(format!("Full log: {log_file}"));
    out.join("\n")
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BuildResult {
    pub repo: String,
    pub number: u64,
    /// The commit that was built.
    pub head_sha: String,
    /// Seconds since 1970.
    pub finished_at: u64,
    /// True when every part that was built passed, and at least one was.
    pub all_passed: bool,
    pub targets: Vec<TargetResult>,
}

pub struct Job<'a> {
    pub folder: &'a Path,
    /// The user's home folder, where tools keep their leftover folders.
    pub home: &'a Path,
    pub repo: &'a str,
    pub number: u64,
    pub head_sha: &'a str,
    pub recipe: &'a Recipe,
    pub plan: &'a Plan,
    pub ledger: &'a Ledger,
    pub cancel: &'a Cancel,
    /// Where Rust build output shared with the repo's other pull requests goes, if used.
    pub shared_build: Option<&'a Path>,
}

/// The pieces of running a job that touch the real computer, so tests can replace them.
pub trait Machine {
    fn fresh_env(&mut self) -> Env;
    fn run(
        &mut self,
        dir: &Path,
        command: &str,
        env: &Env,
        cancel: &Cancel,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<bool, String>;
    fn succeeds(&mut self, command: &str, env: &Env) -> bool;
    /// The number the most recent `run` command ended with, if it started.
    fn last_exit_code(&self) -> Option<i32> {
        None
    }
}

#[derive(Default)]
pub struct RealMachine {
    last_code: Option<i32>,
}
impl Machine for RealMachine {
    fn last_exit_code(&self) -> Option<i32> {
        self.last_code
    }
    fn fresh_env(&mut self) -> Env {
        runner::fresh_env()
    }
    fn run(
        &mut self,
        dir: &Path,
        command: &str,
        env: &Env,
        cancel: &Cancel,
        on_line: &mut dyn FnMut(&str),
    ) -> Result<bool, String> {
        self.last_code = None;
        let (ok, code) = runner::run_with_code(dir, command, env, cancel, on_line)?;
        self.last_code = code;
        Ok(ok)
    }
    fn succeeds(&mut self, command: &str, env: &Env) -> bool {
        runner::succeeds(command, env)
    }
}

/// Turns build events into the lines of a saved log, the same way the screen shows them.
pub fn log_lines(plan: &Plan, event: &BuildEvent) -> Vec<String> {
    let label = |index: &usize| plan.steps.get(*index).map_or("Step", |s| s.label.as_str());
    match event {
        BuildEvent::StepStarted { index } => {
            vec![String::new(), format!("── {} ──", label(index))]
        }
        BuildEvent::Log { line, .. } => vec![line.clone()],
        BuildEvent::StepSkipped { index, reason } => {
            vec![
                String::new(),
                format!("── {}: skipped ──", label(index)),
                reason.clone(),
            ]
        }
        BuildEvent::StepFinished { index, ok: false } => {
            vec![format!("✗ {} failed", label(index))]
        }
        BuildEvent::StepFinished { .. } => Vec::new(),
    }
}

/// Tracks where a command's output first reported a problem.
#[derive(Default)]
struct FirstError {
    /// Lines printed so far.
    count: usize,
    /// The number of the line where the first problem was reported.
    error_at: Option<usize>,
    error: Vec<String>,
}

impl FirstError {
    /// The first-error lines, unless the kept last lines already show them.
    fn above_the_tail(&self) -> Vec<String> {
        match self.error_at {
            Some(at) if at + FAILURE_LINES <= self.count => self.error.clone(),
            _ => Vec::new(),
        }
    }
}

/// Runs every step of the plan and reports how each chosen part did.
pub fn run_job(job: &Job, machine: &mut dyn Machine, emit: &dyn Fn(BuildEvent)) -> BuildResult {
    let recipe = job.recipe;
    let tool_by_id = |id: &str| recipe.tools.iter().find(|t| t.id == id);
    let mut env = machine.fresh_env();
    apply_tool_env(&mut env, &recipe.tools);
    apply_shared_build(&mut env, job.shared_build);

    // Tools that can't be used, with the reason. Starts with the ones needing a manual install.
    let mut unusable: BTreeMap<String, String> = job
        .plan
        .tools
        .iter()
        .filter(|p| p.state == ToolState::Manual)
        .map(|p| {
            let how = p.tool.manual_install.clone().unwrap_or_default();
            (
                p.tool.id.clone(),
                format!("{} has to be installed by hand first. {how}", p.tool.name),
            )
        })
        .collect();
    // Parts that have stopped, with the outcome and reason.
    let mut ended: BTreeMap<String, (Outcome, String)> = BTreeMap::new();
    let mut tests_ran: Vec<String> = Vec::new();
    // What went wrong, per part, and per tool that could not be installed or set up.
    let mut failures: BTreeMap<String, Failure> = BTreeMap::new();
    let mut tool_failures: BTreeMap<String, Failure> = BTreeMap::new();
    // Per tool: leftover folders that were already there before the app installed it.
    let mut leftovers_before: BTreeMap<String, Vec<String>> = BTreeMap::new();

    for (index, step) in job.plan.steps.iter().enumerate() {
        if job.cancel.is_stopped() {
            emit(BuildEvent::StepSkipped {
                index,
                reason: "Stopped.".into(),
            });
            continue;
        }

        // Decide whether this step should run at all.
        let skip_reason = match (&step.tool, &step.target) {
            (Some(tool), _) if step.kind == StepKind::AfterInstall => unusable.get(tool).cloned(),
            (_, Some(target_id)) => {
                let target = recipe
                    .targets
                    .iter()
                    .find(|t| &t.id == target_id)
                    .expect("plan matches recipe");
                if let Some((_, reason)) = ended.get(target_id) {
                    Some(format!("Skipped because an earlier step failed: {reason}"))
                } else if let Some(reason) = target.tools.iter().find_map(|id| unusable.get(id)) {
                    ended.insert(target_id.clone(), (Outcome::Skipped, reason.clone()));
                    // Carry the tool's own failure over, so the part shows why it was skipped.
                    if let Some(failure) = target.tools.iter().find_map(|id| tool_failures.get(id))
                    {
                        failures.insert(target_id.clone(), failure.clone());
                    }
                    Some(reason.clone())
                } else {
                    None
                }
            }
            _ => None,
        };
        if let Some(reason) = skip_reason {
            emit(BuildEvent::StepSkipped { index, reason });
            continue;
        }

        emit(BuildEvent::StepStarted { index });
        let tail: RefCell<VecDeque<String>> = RefCell::new(VecDeque::new());
        let seen = RefCell::new(FirstError::default());
        let mut log = |line: &str| {
            let mut tail = tail.borrow_mut();
            if tail.len() == FAILURE_LINES {
                tail.pop_front();
            }
            tail.push_back(line.to_string());
            // Remember where the command first reported a problem, and a few lines after.
            let mut seen = seen.borrow_mut();
            seen.count += 1;
            if seen.error_at.is_none() && looks_like_an_error(line) {
                seen.error_at = Some(seen.count);
            }
            if seen.error_at.is_some() && seen.error.len() < FIRST_ERROR_LINES {
                seen.error.push(line.to_string());
            }
            emit(BuildEvent::Log {
                index,
                line: line.to_string(),
            })
        };
        log(&format!("> {}", step.command));
        if step.kind == StepKind::Install
            && let Some(tool) = step.tool.as_deref().and_then(tool_by_id)
        {
            leftovers_before.insert(
                tool.id.clone(),
                crate::cleanup::existing_leftovers(&tool.leftovers, job.home),
            );
        }
        let dir = if step.dir == "." {
            job.folder.to_path_buf()
        } else {
            job.folder.join(&step.dir)
        };
        let ran = machine.run(&dir, &step.command, &env, job.cancel, &mut log);
        let started = ran.is_ok();
        let mut ok = match ran {
            Ok(ok) => ok,
            Err(problem) => {
                log(&problem);
                false
            }
        };
        // Kept only if the step turns out to have really failed (see below).
        let failure = (!ok).then(|| Failure {
            step: step.label.clone(),
            command: step.command.clone(),
            folder: dir.to_string_lossy().into_owned(),
            exit_code: if started {
                machine.last_exit_code()
            } else {
                None
            },
            // The first line is the command itself, which has its own field.
            first_error: seen.borrow().above_the_tail(),
            last_lines: tail.borrow().iter().skip(1).cloned().collect(),
        });

        match step.kind {
            StepKind::Install => {
                let tool = step
                    .tool
                    .as_deref()
                    .and_then(tool_by_id)
                    .expect("install step has a tool");
                // Pick up the PATH changes the installer just made, then check it really works.
                env = machine.fresh_env();
                apply_tool_env(&mut env, &recipe.tools);
                apply_shared_build(&mut env, job.shared_build);
                let works = machine.succeeds(&tool.check, &env);
                if ok && works {
                    let existed = leftovers_before.remove(&tool.id).unwrap_or_default();
                    if let Err(problem) = job.ledger.record_install(tool, job.repo, &existed) {
                        log(&format!("Warning: {problem}"));
                    }
                } else if works {
                    // winget reported a problem (often "already installed"), but the tool works.
                    // The app didn't install it, so it is not recorded as ours.
                    log(
                        "winget reported a problem, but the tool is working, so the build will continue.",
                    );
                    ok = true;
                } else if !job.cancel.is_stopped() {
                    // winget says so in words when the package was on the computer already.
                    let already_there = tail
                        .borrow()
                        .iter()
                        .any(|line| line.to_lowercase().contains("already installed"));
                    let reason = not_ready_message(tool, ok, already_there);
                    log(&reason);
                    unusable.insert(tool.id.clone(), reason);
                    ok = false;
                }
            }
            StepKind::AfterInstall => {
                if !ok && !job.cancel.is_stopped() {
                    let tool = step.tool.clone().expect("after-install step has a tool");
                    unusable.insert(tool, format!("\"{}\" failed.", step.command));
                }
            }
            StepKind::Setup | StepKind::Build | StepKind::Test => {
                let target = step.target.clone().expect("build step has a target");
                if ok && step.kind == StepKind::Test && !tests_ran.contains(&target) {
                    tests_ran.push(target.clone());
                }
                if !ok {
                    let stopped = job.cancel.is_stopped();
                    let outcome = if stopped {
                        Outcome::Stopped
                    } else {
                        Outcome::Failed
                    };
                    let detail = if stopped {
                        format!("Stopped during \"{}\".", step.command)
                    } else {
                        format!("\"{}\" failed.", step.command)
                    };
                    ended.insert(target, (outcome, detail));
                }
            }
        }
        if let Some(failure) = failure
            && !job.cancel.is_stopped()
        {
            match (&step.tool, &step.target) {
                // A tool only counts as failed if it ended up unusable.
                (Some(tool), _) if unusable.contains_key(tool) => {
                    tool_failures.insert(tool.clone(), failure);
                }
                (_, Some(target)) => {
                    failures.insert(target.clone(), failure);
                }
                _ => {}
            }
        }
        emit(BuildEvent::StepFinished { index, ok });
    }

    // Remember which repos rely on tools the app installed (used later by cleanup).
    for plan in &job.plan.tools {
        let _ = job.ledger.record_use(&plan.tool, job.repo);
    }

    let chosen_ids: Vec<&String> = job
        .plan
        .steps
        .iter()
        .filter_map(|s| s.target.as_ref())
        .collect();
    let targets = recipe
        .targets
        .iter()
        .filter(|t| chosen_ids.contains(&&t.id))
        .map(|target| {
            let (outcome, detail) = match ended.get(&target.id) {
                Some((outcome, detail)) => (*outcome, detail.clone()),
                None if job.cancel.is_stopped() => {
                    (Outcome::Stopped, "Stopped before it finished.".into())
                }
                None => (Outcome::Passed, String::new()),
            };
            TargetResult {
                id: target.id.clone(),
                name: target.name.clone(),
                outcome,
                detail,
                tests_ran: tests_ran.contains(&target.id),
                failure: failures.get(&target.id).cloned(),
            }
        })
        .collect();

    let targets: Vec<TargetResult> = targets;
    BuildResult {
        all_passed: !targets.is_empty() && targets.iter().all(|t| t.outcome == Outcome::Passed),
        repo: job.repo.to_string(),
        number: job.number,
        head_sha: job.head_sha.to_string(),
        finished_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        targets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recipes::Target;
    use crate::recipes::tests::{TempDir, sample};
    use std::cell::RefCell;

    /// A recipe with two parts: "app" needs rust, "web" needs node (no winget id).
    fn two_part_recipe() -> Recipe {
        let mut recipe = sample();
        recipe.tools[0].after_install = vec!["rustup default stable".into()];
        recipe.tools.push(Tool {
            id: "node".into(),
            name: "Node".into(),
            check: "node --version".into(),
            manual_install: Some("Get it from nodejs.org.".into()),
            ..Tool::default()
        });
        recipe.targets[0].setup = vec!["cargo fetch".into()];
        recipe.targets.push(Target {
            id: "web".into(),
            name: "Web".into(),
            working_dir: "web".into(),
            tools: vec!["node".into()],
            build: vec!["npm run build".into()],
            ..Target::default()
        });
        recipe
    }

    #[test]
    fn results_saved_before_failure_details_still_load() {
        let old = r#"{"repo":"me/app","number":7,"head_sha":"abc","finished_at":1,"all_passed":false,
          "targets":[{"id":"app","name":"App","outcome":"failed","detail":"x failed.","tests_ran":false}]}"#;
        let result: BuildResult = serde_json::from_str(old).unwrap();
        assert_eq!(result.targets[0].failure, None);
    }

    #[test]
    fn the_saved_log_reads_like_the_one_on_screen() {
        let recipe = two_part_recipe();
        let plan = make_plan(&recipe, &ids(&["app"]), &|_| true).unwrap();
        let lines: Vec<String> = [
            BuildEvent::StepStarted { index: 0 },
            BuildEvent::Log {
                index: 0,
                line: "> cargo fetch".into(),
            },
            BuildEvent::StepFinished {
                index: 0,
                ok: false,
            },
            BuildEvent::StepSkipped {
                index: 1,
                reason: "An earlier step failed.".into(),
            },
        ]
        .iter()
        .flat_map(|event| log_lines(&plan, event))
        .collect();
        assert_eq!(
            lines,
            vec![
                "",
                "── App: set up ──",
                "> cargo fetch",
                "✗ App: set up failed",
                "",
                "── App: build: skipped ──",
                "An earlier step failed.",
            ]
        );
    }

    fn ids(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    /// A pretend computer: records commands, fails the ones listed, and treats tools as
    /// installed once their install command has run.
    #[derive(Default)]
    struct FakeMachine {
        ran: Vec<String>,
        failing: Vec<&'static str>,
        installed_checks: Vec<&'static str>,
        install_makes_it_work: bool,
        stop_after: Option<(&'static str, Cancel)>,
    }
    impl Machine for FakeMachine {
        fn fresh_env(&mut self) -> Env {
            Vec::new()
        }
        fn run(
            &mut self,
            dir: &Path,
            command: &str,
            _: &Env,
            _: &Cancel,
            on_line: &mut dyn FnMut(&str),
        ) -> Result<bool, String> {
            self.ran.push(format!(
                "{}|{command}",
                dir.file_name().unwrap().to_string_lossy()
            ));
            on_line("some output");
            if let Some((trigger, cancel)) = &self.stop_after
                && command.contains(trigger)
            {
                cancel.stop();
                return Ok(false);
            }
            if command.starts_with("winget install") && self.install_makes_it_work {
                self.installed_checks.push("cargo --version");
            }
            Ok(!self.failing.iter().any(|f| command.contains(f)))
        }
        fn succeeds(&mut self, command: &str, _: &Env) -> bool {
            self.installed_checks.contains(&command)
        }
        fn last_exit_code(&self) -> Option<i32> {
            Some(7)
        }
    }

    struct Run {
        result: BuildResult,
        events: Vec<BuildEvent>,
        ran: Vec<String>,
        recorded: Vec<String>,
    }

    fn run(
        recipe: &Recipe,
        targets: &[&str],
        installed: &[&str],
        mut machine: FakeMachine,
        cancel: Cancel,
    ) -> Run {
        let data = TempDir::new(
            &format!("builder-{:?}", std::thread::current().id()).replace(['(', ')'], ""),
        );
        let ledger = Ledger::new(&data.0);
        let plan = make_plan(recipe, &ids(targets), &|tool| {
            installed.contains(&tool.id.as_str())
        })
        .unwrap();
        let events = RefCell::new(Vec::new());
        let job = Job {
            folder: Path::new("repo"),
            home: &data.0,
            repo: "me/app",
            number: 7,
            head_sha: "abc",
            recipe,
            plan: &plan,
            ledger: &ledger,
            cancel: &cancel,
            shared_build: None,
        };
        let result = run_job(&job, &mut machine, &|event| events.borrow_mut().push(event));
        Run {
            result,
            events: events.into_inner(),
            ran: machine.ran,
            recorded: ledger.list().into_iter().map(|t| t.winget_id).collect(),
        }
    }

    fn outcome(run: &Run, id: &str) -> Outcome {
        run.result
            .targets
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .outcome
    }

    #[test]
    fn parts_whose_folder_is_missing_are_not_present() {
        let dir = TempDir::new("builder-present");
        let mut recipe = two_part_recipe();
        recipe.targets[0].working_dir = ".".into();
        // "web" lives in a "web" folder, which this pull request doesn't have.
        assert_eq!(
            present_targets(&recipe, &dir.0),
            vec![recipe.targets[0].id.clone()]
        );
        std::fs::create_dir_all(dir.0.join("web")).unwrap();
        assert_eq!(present_targets(&recipe, &dir.0).len(), 2);
    }

    #[test]
    fn a_folder_with_only_leftovers_does_not_make_a_part_present() {
        let dir = TempDir::new("builder-present-git");
        let git = |args: &[&str]| {
            assert!(
                crate::proc::hidden("git")
                    .current_dir(&dir.0)
                    .args(args)
                    .output()
                    .unwrap()
                    .status
                    .success()
            );
        };
        let mut recipe = two_part_recipe();
        recipe.targets[0].working_dir = "cli".into();
        std::fs::create_dir_all(dir.0.join("web")).unwrap();
        std::fs::write(dir.0.join("web").join("package.json"), "{}").unwrap();
        // "cli" holds nothing but build output that isn't part of the repo.
        std::fs::create_dir_all(dir.0.join("cli").join("target")).unwrap();
        std::fs::write(dir.0.join("cli").join("target").join("junk"), "x").unwrap();
        git(&["init", "-q"]);
        git(&["add", "web"]);
        assert_eq!(present_targets(&recipe, &dir.0), vec!["web".to_string()]);
        // The same holds when that build output was committed to the repo by mistake.
        git(&["add", "cli"]);
        assert_eq!(present_targets(&recipe, &dir.0), vec!["web".to_string()]);
        // Real source in the folder makes the part present.
        std::fs::write(dir.0.join("cli").join("Cargo.toml"), "[package]").unwrap();
        git(&["add", "cli"]);
        assert_eq!(present_targets(&recipe, &dir.0).len(), 2);
    }

    #[test]
    fn tool_settings_reach_the_build_without_replacing_the_users_own() {
        let mut sdk = Tool::default();
        sdk.env
            .insert("ANDROID_HOME".into(), "%LOCALAPPDATA%\\Android\\Sdk".into());
        sdk.env.insert("JAVA_HOME".into(), "C:\\recipe-java".into());
        sdk.env.insert("ODD".into(), "100% of %NOPE% stays".into());
        let mut env: Env = vec![
            (
                "LocalAppData".into(),
                "C:\\Users\\me\\AppData\\Local".into(),
            ),
            ("java_home".into(), "C:\\my-own-java".into()),
            ("ANDROID_HOME".into(), "".into()),
        ];
        apply_tool_env(&mut env, [&sdk]);
        let get = |name: &str| {
            env.iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        // Filled in from another setting, even though it was present but empty.
        assert_eq!(
            get("ANDROID_HOME"),
            Some("C:\\Users\\me\\AppData\\Local\\Android\\Sdk")
        );
        // The user's own value wins.
        assert_eq!(get("JAVA_HOME"), Some("C:\\my-own-java"));
        assert_eq!(get("ODD"), Some("100% of %NOPE% stays"));
        assert_eq!(env.len(), 4);
    }

    #[test]
    fn shared_build_output_is_used_unless_the_user_chose_a_folder() {
        let shared = Path::new("C:\\work\\me\\app\\.shared\\cargo-target");
        let mut env: Env = vec![("PATH".into(), "x".into())];
        apply_shared_build(&mut env, None);
        assert_eq!(env.len(), 1);
        apply_shared_build(&mut env, Some(shared));
        assert_eq!(
            env[1],
            (
                "CARGO_TARGET_DIR".into(),
                shared.to_string_lossy().into_owned()
            )
        );

        let mut own: Env = vec![("cargo_target_dir".into(), "D:\\mine".into())];
        apply_shared_build(&mut own, Some(shared));
        assert_eq!(own, vec![("cargo_target_dir".into(), "D:\\mine".into())]);
    }

    #[test]
    fn the_log_says_which_tools_were_already_in_place() {
        let recipe = two_part_recipe();
        let all: Vec<String> = recipe.targets.iter().map(|t| t.id.clone()).collect();
        let first = recipe.tools[0].id.clone();
        let mut plan = make_plan(&recipe, &all, &|tool| tool.id == first).unwrap();
        let mine = crate::ledger::InstalledTool {
            winget_id: recipe.tools[0].winget_id.clone().unwrap(),
            name: recipe.tools[0].name.clone(),
            check: String::new(),
            installed_at: 1234,
            before_uninstall: Vec::new(),
            leftovers: Vec::new(),
            leftovers_existed: Vec::new(),
            used_by: Vec::new(),
        };
        // Nothing recorded: it was on the computer before this app.
        mark_installed_by_app(&mut plan, &[]);
        assert_eq!(plan.tools[0].installed_by_app, None);
        assert!(in_place_summary(&plan)[0].contains("before this app"));
        // Recorded: this app installed it earlier.
        mark_installed_by_app(&mut plan, &[mine]);
        assert_eq!(plan.tools[0].installed_by_app, Some(1234));
        let lines = in_place_summary(&plan);
        assert_eq!(lines.len(), plan.tools.len());
        assert!(lines[0].contains("installed earlier by this app"));
        assert!(lines[0].contains("not installed again"));
        for (line, item) in lines.iter().zip(&plan.tools).skip(1) {
            assert!(line.contains("missing"), "{line}");
            assert_eq!(item.installed_by_app, None);
        }
    }

    #[test]
    fn the_first_error_is_kept_when_it_is_above_the_last_lines() {
        assert!(looks_like_an_error("* What went wrong:"));
        assert!(looks_like_an_error("error: could not find `Cargo.toml`"));
        assert!(looks_like_an_error(
            "src/a.ts(3,1): error TS2304: Cannot find name"
        ));
        assert!(looks_like_an_error("npm error code EPERM"));
        assert!(!looks_like_an_error("ℹ fail 0"));
        assert!(!looks_like_an_error("test result: ok. 12 passed; 0 failed"));
        assert!(!looks_like_an_error("> tsc --noEmit"));

        let mut seen = FirstError::default();
        let feed = |seen: &mut FirstError, line: &str| {
            seen.count += 1;
            if seen.error_at.is_none() && looks_like_an_error(line) {
                seen.error_at = Some(seen.count);
            }
            if seen.error_at.is_some() && seen.error.len() < FIRST_ERROR_LINES {
                seen.error.push(line.to_string());
            }
        };
        feed(&mut seen, "> gradlew assembleDebug");
        feed(&mut seen, "* What went wrong:");
        feed(&mut seen, "SDK location not found.");
        // Still within the last lines, so repeating it would add nothing.
        assert!(seen.above_the_tail().is_empty());
        for n in 0..FAILURE_LINES {
            feed(&mut seen, &format!("boilerplate {n}"));
        }
        let kept = seen.above_the_tail();
        assert_eq!(kept.len(), FIRST_ERROR_LINES);
        assert_eq!(kept[0], "* What went wrong:");
        assert_eq!(kept[1], "SDK location not found.");
    }

    #[test]
    fn a_tool_that_is_installed_but_not_ready_says_what_to_do() {
        let mut tool = Tool {
            name: "Android SDK (via Android Studio)".into(),
            check: "check-sdk".into(),
            ..Tool::default()
        };
        // Already on the computer: nothing to remove, and a general pointer.
        let message = not_ready_message(&tool, false, true);
        assert!(message.contains("already installed"));
        assert!(message.contains("Nothing needs removing"));
        assert!(message.contains("check-sdk"));
        assert!(message.contains("open it once"));
        // With a hint from the recipe, the hint is what the user is told.
        tool.setup_hint = Some("Open Android Studio once and finish its setup wizard.".into());
        let message = not_ready_message(&tool, false, true);
        assert!(message.contains("finish its setup wizard"));
        assert!(!message.contains("open it once"));
        assert!(not_ready_message(&tool, true, false).contains("finish its setup wizard"));
        // A real install failure still says so.
        assert!(not_ready_message(&tool, false, false).contains("could not be installed"));
    }

    #[test]
    fn plan_lists_only_what_the_ticked_parts_need() {
        let recipe = two_part_recipe();
        let plan = make_plan(&recipe, &ids(&["app"]), &|_| true).unwrap();
        assert_eq!(plan.tools.len(), 1);
        assert_eq!(plan.tools[0].state, ToolState::Installed);
        let commands: Vec<&str> = plan.steps.iter().map(|s| s.command.as_str()).collect();
        assert_eq!(commands, vec!["cargo fetch", "cargo build", "cargo test"]);
        assert_eq!(plan.steps[1].label, "App: build");
    }

    #[test]
    fn plan_adds_install_steps_for_missing_tools() {
        let recipe = two_part_recipe();
        let plan = make_plan(&recipe, &ids(&["app", "web"]), &|_| false).unwrap();
        assert_eq!(plan.tools[0].state, ToolState::WillInstall);
        assert_eq!(plan.tools[1].state, ToolState::Manual);
        assert_eq!(plan.steps[0].kind, StepKind::Install);
        assert!(
            plan.steps[0]
                .command
                .starts_with("winget install --id Rustlang.Rustup --exact")
        );
        assert_eq!(plan.steps[1].command, "rustup default stable");
        assert_eq!(plan.steps.last().unwrap().dir, "web");
    }

    #[test]
    fn installer_options_are_passed_through() {
        let command = winget_install(
            "Microsoft.VisualStudio.2022.BuildTools",
            Some("--wait --passive"),
        );
        assert!(command.ends_with("--override \"--wait --passive\""));
        assert!(!winget_install("A.B", Some("  ")).contains("--override"));
    }

    #[test]
    fn plan_rejects_nothing_ticked_and_unknown_parts() {
        let recipe = two_part_recipe();
        assert!(
            make_plan(&recipe, &[], &|_| true)
                .unwrap_err()
                .contains("at least one")
        );
        assert!(
            make_plan(&recipe, &ids(&["nope"]), &|_| true)
                .unwrap_err()
                .contains("nope")
        );
    }

    #[test]
    fn everything_passing_gives_a_pass() {
        let recipe = two_part_recipe();
        let run = run(
            &recipe,
            &["app", "web"],
            &["rust", "node"],
            FakeMachine::default(),
            Cancel::default(),
        );
        assert!(run.result.all_passed);
        assert_eq!(
            run.ran,
            vec![
                "repo|cargo fetch",
                "repo|cargo build",
                "repo|cargo test",
                "web|npm run build"
            ]
        );
        assert!(run.result.targets[0].tests_ran);
        assert!(!run.result.targets[1].tests_ran, "web has no tests");
        assert!(
            run.recorded.is_empty(),
            "nothing was installed, so nothing is recorded"
        );
        assert_eq!(run.result.head_sha, "abc");
    }

    #[test]
    fn a_failed_build_skips_its_tests_but_other_parts_still_run() {
        let recipe = two_part_recipe();
        let machine = FakeMachine {
            failing: vec!["cargo build"],
            ..FakeMachine::default()
        };
        let run = run(
            &recipe,
            &["app", "web"],
            &["rust", "node"],
            machine,
            Cancel::default(),
        );
        assert_eq!(outcome(&run, "app"), Outcome::Failed);
        assert_eq!(outcome(&run, "web"), Outcome::Passed);
        assert!(!run.result.all_passed);
        assert!(!run.ran.contains(&"repo|cargo test".to_string()));
        assert!(run.result.targets[0].detail.contains("cargo build"));

        // The failed part says exactly what went wrong; the passing one has nothing to say.
        let failure = run.result.targets[0]
            .failure
            .clone()
            .expect("failure recorded");
        assert_eq!(failure.command, "cargo build");
        assert_eq!(failure.step, "App: build");
        assert!(failure.folder.ends_with("repo"));
        assert_eq!(failure.exit_code, Some(7));
        assert_eq!(failure.last_lines, vec!["some output"]);
        assert_eq!(run.result.targets[1].failure, None);

        let report = failure_report(
            &run.result,
            &run.result.targets[0],
            &["Windows 11".to_string()],
            "C:/logs/pr-7.log.txt",
        );
        for expected in [
            "me/app pull request #7",
            "Command: cargo build",
            "Exit code: 7",
            "some output",
            "Windows 11",
            "Full log: C:/logs/pr-7.log.txt",
        ] {
            assert!(
                report.contains(expected),
                "missing {expected:?} in:\n{report}"
            );
        }
        assert!(run.events.iter().any(|e| matches!(e, BuildEvent::StepSkipped { reason, .. } if reason.contains("earlier step failed"))));
    }

    #[test]
    fn a_missing_tool_is_installed_recorded_and_then_used() {
        let recipe = two_part_recipe();
        let machine = FakeMachine {
            install_makes_it_work: true,
            ..FakeMachine::default()
        };
        let run = run(&recipe, &["app"], &[], machine, Cancel::default());
        assert!(run.ran[0].contains("winget install --id Rustlang.Rustup"));
        assert_eq!(run.ran[1], "repo|rustup default stable");
        assert_eq!(outcome(&run, "app"), Outcome::Passed);
        assert_eq!(run.recorded, vec!["Rustlang.Rustup"]);
    }

    #[test]
    fn a_failed_install_skips_the_parts_that_need_it() {
        let recipe = two_part_recipe();
        let machine = FakeMachine {
            failing: vec!["winget install"],
            ..FakeMachine::default()
        };
        let run = run(&recipe, &["app"], &[], machine, Cancel::default());
        assert_eq!(outcome(&run, "app"), Outcome::Skipped);
        assert!(
            run.result.targets[0]
                .detail
                .contains("could not be installed")
        );
        // The skipped part carries winget's own failure, so the reason isn't lost.
        let failure = run.result.targets[0]
            .failure
            .clone()
            .expect("failure recorded");
        assert!(failure.command.starts_with("winget install"));
        assert_eq!(failure.last_lines, vec!["some output"]);
        assert_eq!(run.ran.len(), 1, "only the install was attempted");
        assert!(run.recorded.is_empty());
    }

    #[test]
    fn a_tool_winget_says_is_already_there_is_used_but_not_claimed() {
        let recipe = two_part_recipe();
        // winget fails, yet the tool check passes afterwards (it was installed all along).
        let machine = FakeMachine {
            failing: vec!["winget install"],
            install_makes_it_work: true,
            ..FakeMachine::default()
        };
        let run = run(&recipe, &["app"], &[], machine, Cancel::default());
        assert_eq!(outcome(&run, "app"), Outcome::Passed);
        assert!(
            run.recorded.is_empty(),
            "the app didn't install it, so cleanup must never remove it"
        );
    }

    #[test]
    fn a_tool_needing_manual_install_skips_only_its_part() {
        let recipe = two_part_recipe();
        let run = run(
            &recipe,
            &["app", "web"],
            &["rust"],
            FakeMachine::default(),
            Cancel::default(),
        );
        assert_eq!(outcome(&run, "app"), Outcome::Passed);
        assert_eq!(outcome(&run, "web"), Outcome::Skipped);
        assert!(run.result.targets[1].detail.contains("nodejs.org"));
        assert!(!run.ran.iter().any(|c| c.contains("npm")));
    }

    #[test]
    fn stop_ends_the_job_and_nothing_passes_by_accident() {
        let recipe = two_part_recipe();
        let cancel = Cancel::default();
        let machine = FakeMachine {
            stop_after: Some(("cargo build", cancel.clone())),
            ..FakeMachine::default()
        };
        let run = run(&recipe, &["app", "web"], &["rust", "node"], machine, cancel);
        assert_eq!(outcome(&run, "app"), Outcome::Stopped);
        assert_eq!(outcome(&run, "web"), Outcome::Stopped);
        assert_eq!(run.ran.len(), 2, "nothing runs after Stop");
        assert_eq!(
            run.result.targets[0].detail,
            "Stopped during \"cargo build\"."
        );
        assert!(!run.result.all_passed);
    }
}
