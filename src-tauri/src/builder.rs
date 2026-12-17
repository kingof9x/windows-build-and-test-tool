//! Turns a recipe into a list of steps, then installs tools, builds and tests.

use crate::ledger::Ledger;
use crate::recipes::{Recipe, Target, Tool};
use crate::runner::{self, Cancel, Env};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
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
        .filter(|t| t.working_dir == "." || folder.join(&t.working_dir).is_dir())
        .map(|t| t.id.clone())
        .collect()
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
pub fn plan_for(recipe: &Recipe, target_ids: &[String]) -> Result<Plan, String> {
    let env = runner::fresh_env();
    make_plan(recipe, target_ids, &|tool| {
        runner::succeeds(&tool.check, &env)
    })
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
}

pub struct RealMachine;
impl Machine for RealMachine {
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
        runner::run(dir, command, env, cancel, on_line)
    }
    fn succeeds(&mut self, command: &str, env: &Env) -> bool {
        runner::succeeds(command, env)
    }
}

/// Runs every step of the plan and reports how each chosen part did.
pub fn run_job(job: &Job, machine: &mut dyn Machine, emit: &dyn Fn(BuildEvent)) -> BuildResult {
    let recipe = job.recipe;
    let tool_by_id = |id: &str| recipe.tools.iter().find(|t| t.id == id);
    let mut env = machine.fresh_env();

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
        let mut log = |line: &str| {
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
        let mut ok = match ran {
            Ok(ok) => ok,
            Err(problem) => {
                log(&problem);
                false
            }
        };

        match step.kind {
            StepKind::Install => {
                let tool = step
                    .tool
                    .as_deref()
                    .and_then(tool_by_id)
                    .expect("install step has a tool");
                // Pick up the PATH changes the installer just made, then check it really works.
                env = machine.fresh_env();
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
                    let reason = if ok {
                        format!(
                            "{} was installed but isn't detected yet. Restart this app (or the computer) and try again.",
                            tool.name
                        )
                    } else {
                        format!(
                            "{} could not be installed. See the log for winget's message.",
                            tool.name
                        )
                    };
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
