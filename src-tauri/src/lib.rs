mod activity;
mod apps;
mod builder;
mod claude;
mod cleanup;
mod github;
mod ledger;
mod merge;
mod proc;
mod recipes;
mod runner;
mod storage;
mod tools;
mod workspace;

use serde::Serialize;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_opener::OpenerExt;

/// Runs slow work (starting programs, talking to GitHub) off the UI thread.
async fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
}

/// Where downloaded pull requests are kept: a "pr-test-tool" folder in the user's home folder.
/// Kept short because Windows build tools struggle with very long paths.
fn workspace_root(app: &AppHandle) -> Result<PathBuf, String> {
    let home = app.path().home_dir().map_err(|e| e.to_string())?;
    Ok(home.join("pr-test-tool"))
}

/// Where saved recipes are kept (the app's own data folder).
fn recipe_store(app: &AppHandle) -> Result<recipes::Store, String> {
    Ok(recipes::Store::new(&app_data(app)?))
}

fn app_data(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().app_data_dir().map_err(|e| e.to_string())
}

fn home(app: &AppHandle) -> Result<PathBuf, String> {
    app.path().home_dir().map_err(|e| e.to_string())
}

/// The build that is running, if any. Only one runs at a time.
#[derive(Default)]
struct RunningBuild(Mutex<Option<runner::Cancel>>);

/// Reports which helper programs (git, GitHub CLI, winget, Claude Code) are installed.
#[tauri::command]
async fn check_tools() -> Result<Vec<tools::ToolStatus>, String> {
    background(|| Ok(tools::check_all())).await
}

#[tauri::command]
async fn github_auth_state() -> Result<github::AuthState, String> {
    background(|| Ok(github::auth_state())).await
}

#[tauri::command]
async fn github_install_cli() -> Result<(), String> {
    background(github::install_gh).await
}

/// Starts browser sign-in. Sends the one-time code to the window as a "signin-code" event.
#[tauri::command]
async fn github_sign_in(app: AppHandle) -> Result<github::AuthState, String> {
    background(move || {
        github::sign_in(|code| {
            let _ = app.emit("signin-code", code);
        })?;
        Ok(github::auth_state())
    })
    .await
}

#[tauri::command]
async fn github_list_repos() -> Result<Vec<github::Repo>, String> {
    background(github::list_repos).await
}

#[tauri::command]
async fn github_list_pull_requests(
    app: AppHandle,
    repo: String,
) -> Result<Vec<github::PullRequest>, String> {
    let root = workspace_root(&app)?;
    background(move || {
        // Pull requests with files here are always listed, however long ago they were merged.
        let downloaded = workspace::downloaded_numbers(&root, &repo);
        github::list_pull_requests(&repo, &downloaded)
    })
    .await
}

/// One pull request as GitHub reports it right now, to check the list isn't out of date
/// before acting on it.
#[tauri::command]
async fn github_pull_request(repo: String, number: u64) -> Result<github::PullRequest, String> {
    background(move || github::pull_request(&repo, number)).await
}

#[derive(Clone, Serialize)]
struct PullRequestsLoaded<'a> {
    repo: &'a str,
    prs: Option<Vec<github::PullRequest>>,
    error: Option<String>,
}

/// How many repos are asked about at the same time when loading them all.
const REPOS_AT_ONCE: usize = 6;

/// Loads the pull requests of many repos, a few at a time and in the order given.
/// Each repo's answer is sent to the window as a "prs-loaded" event as soon as it is in.
#[tauri::command]
async fn github_load_pull_requests(app: AppHandle, repos: Vec<String>) -> Result<(), String> {
    let root = workspace_root(&app)?;
    background(move || {
        let next = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..REPOS_AT_ONCE.min(repos.len()) {
                scope.spawn(|| {
                    loop {
                        let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        let Some(repo) = repos.get(at) else { break };
                        let downloaded = workspace::downloaded_numbers(&root, repo);
                        let answer = github::list_pull_requests(repo, &downloaded);
                        let (prs, error) = match answer {
                            Ok(prs) => (Some(prs), None),
                            Err(problem) => (None, Some(problem)),
                        };
                        let _ = app.emit("prs-loaded", PullRequestsLoaded { repo, prs, error });
                    }
                });
            }
        });
        Ok(())
    })
    .await
}

#[derive(Clone, Serialize)]
struct DownloadProgress<'a> {
    repo: &'a str,
    number: u64,
    message: &'a str,
}

#[tauri::command]
async fn workspace_root_path(app: AppHandle) -> Result<String, String> {
    Ok(workspace_root(&app)?.to_string_lossy().into_owned())
}

#[tauri::command]
async fn workspace_list(app: AppHandle) -> Result<Vec<workspace::Workspace>, String> {
    let root = workspace_root(&app)?;
    background(move || Ok(workspace::list(&root))).await
}

/// Downloads a pull request (or updates an existing download).
/// Sends status messages to the window as "download-progress" events.
#[tauri::command]
async fn workspace_download(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<workspace::Workspace, String> {
    let root = workspace_root(&app)?;
    background(move || {
        let what = format!("Download {repo} #{number}");
        activity::note(format!("{what}: started"));
        let done = (|| {
            // A merged pull request is downloaded as the repo was right after the merge.
            let pr = github::pull_request(&repo, number)?;
            let commit = github::commit_to_download(&pr);
            workspace::download(&root, &repo, number, commit, |message| {
                activity::note(format!("{what}: {message}"));
                let _ = app.emit(
                    "download-progress",
                    DownloadProgress {
                        repo: &repo,
                        number,
                        message,
                    },
                );
            })
        })();
        if let Ok(ws) = &done {
            activity::note(format!(
                "{what}: now at commit {} on {}{}",
                ws.head_sha,
                if ws.branch.is_empty() {
                    "(no branch)"
                } else {
                    &ws.branch
                },
                if ws.after_merge { ", as merged" } else { "" }
            ));
        }
        activity::outcome(&what, done)
    })
    .await
}

#[tauri::command]
async fn workspace_remove(app: AppHandle, repo: String, number: u64) -> Result<(), String> {
    let root = workspace_root(&app)?;
    background(move || {
        activity::outcome(
            &format!("Remove the download of {repo} #{number}"),
            workspace::remove(&root, &repo, number),
        )
    })
    .await
}

/// The history and build output each repo's pull requests share on this computer.
#[tauri::command]
async fn shared_usage(app: AppHandle) -> Result<Vec<workspace::SharedUsage>, String> {
    let root = workspace_root(&app)?;
    background(move || Ok(workspace::shared_usage(&root))).await
}

/// Removes a repo's shared build output, and its shared history when no download uses it.
/// Returns a sentence saying what was removed.
#[tauri::command]
async fn shared_remove(
    app: AppHandle,
    running: State<'_, RunningBuild>,
    repo: String,
) -> Result<String, String> {
    if running.0.lock().unwrap().is_some() {
        return Err("A build or cleanup is running. Wait for it to finish first.".into());
    }
    let root = workspace_root(&app)?;
    background(move || {
        let said = activity::outcome(
            &format!("Remove the shared files of {repo}"),
            workspace::remove_shared(&root, &repo),
        )?;
        activity::note(format!("{repo}: {said}"));
        Ok(said)
    })
    .await
}

/// Everything the app did in the last few days, as text.
#[tauri::command]
async fn activity_log() -> Result<String, String> {
    background(|| Ok(activity::read_all())).await
}

/// Opens the folder that holds the activity log files.
#[tauri::command]
async fn activity_open_folder(app: AppHandle) -> Result<(), String> {
    let folder = activity::folder().ok_or("The activity log isn't available.")?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

/// Opens a downloaded pull request's folder in the file manager.
#[tauri::command]
async fn workspace_open_folder(app: AppHandle, repo: String, number: u64) -> Result<(), String> {
    let folder = workspace::folder_of(&workspace_root(&app)?, &repo, number)?;
    app.opener()
        .open_path(folder.to_string_lossy(), None::<&str>)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn recipe_list(app: AppHandle) -> Result<Vec<recipes::Recipe>, String> {
    let store = recipe_store(&app)?;
    background(move || Ok(store.list())).await
}

/// The saved recipe that applies to a downloaded pull request, if there is one.
#[tauri::command]
async fn recipe_for_workspace(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<Option<recipes::RecipeMatch>, String> {
    let store = recipe_store(&app)?;
    let folder = workspace::folder_of(&workspace_root(&app)?, &repo, number)?;
    background(move || Ok(store.find_for(&repo, &folder))).await
}

/// Asks Claude Code to read a downloaded pull request and write a recipe, then saves it.
#[tauri::command]
async fn recipe_analyze(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<recipes::Recipe, String> {
    let store = recipe_store(&app)?;
    let folder = workspace::folder_of(&workspace_root(&app)?, &repo, number)?;
    background(move || {
        let what = format!("Ask Claude for a recipe for {repo} #{number}");
        activity::note(format!("{what}: started"));
        let done = (|| {
            let first = claude::analyze(&folder, &repo, None)?;
            let problem = match store.save_from_claude(first, &repo) {
                Ok(saved) => return Ok(saved),
                Err(problem) => problem,
            };
            // Tell Claude what was wrong and let it try once more.
            activity::note(format!(
                "{what}: first recipe rejected, asking again\n{problem}"
            ));
            let second = claude::analyze(&folder, &repo, Some(&problem))?;
            store.save_from_claude(second, &repo).map_err(|problem| {
                format!("Claude wrote a recipe twice, but both were rejected: {problem}")
            })
        })();
        activity::outcome(&what, done)
    })
    .await
}

/// Saves a recipe the user edited as text.
#[tauri::command]
async fn recipe_save(app: AppHandle, json: String) -> Result<recipes::Recipe, String> {
    let store = recipe_store(&app)?;
    background(move || {
        let mut recipe: recipes::Recipe =
            serde_json::from_str(&json).map_err(|e| format!("That isn't a valid recipe: {e}"))?;
        recipe.source = "edited".into();
        activity::outcome(
            &format!("Save the edited recipe \"{}\"", recipe.id),
            store.save(recipe),
        )
    })
    .await
}

#[tauri::command]
async fn recipe_delete(app: AppHandle, id: String) -> Result<(), String> {
    let store = recipe_store(&app)?;
    background(move || activity::outcome(&format!("Delete the recipe \"{id}\""), store.delete(&id)))
        .await
}

/// The recipe for a downloaded pull request, or a plain message if there isn't one.
fn recipe_and_folder(
    app: &AppHandle,
    repo: &str,
    number: u64,
) -> Result<(recipes::Recipe, PathBuf), String> {
    let folder = workspace::folder_of(&workspace_root(app)?, repo, number)?;
    let found = recipe_store(app)?
        .find_for(repo, &folder)
        .ok_or("There is no recipe for this project yet. Ask Claude what it needs first.")?;
    Ok((found.recipe, folder))
}

/// Drops ticked parts that aren't in this pull request; an error if none are left.
fn only_present(
    recipe: &recipes::Recipe,
    folder: &std::path::Path,
    targets: Vec<String>,
) -> Result<Vec<String>, String> {
    let present = builder::present_targets(recipe, folder);
    let kept: Vec<String> = targets
        .into_iter()
        .filter(|t| present.contains(t))
        .collect();
    if kept.is_empty() {
        return Err("None of the ticked parts are in this pull request.".into());
    }
    Ok(kept)
}

/// The recipe parts whose folder exists in this downloaded pull request.
#[tauri::command]
async fn build_parts_present(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<Vec<String>, String> {
    let (recipe, folder) = recipe_and_folder(&app, &repo, number)?;
    Ok(builder::present_targets(&recipe, &folder))
}

/// Checks which tools are installed and lists the steps a build would run.
#[tauri::command]
async fn build_plan(
    app: AppHandle,
    repo: String,
    number: u64,
    targets: Vec<String>,
) -> Result<builder::Plan, String> {
    let (recipe, folder) = recipe_and_folder(&app, &repo, number)?;
    let targets = only_present(&recipe, &folder, targets)?;
    let ledger = ledger::Ledger::new(&app_data(&app)?);
    background(move || builder::plan_for(&recipe, &targets, &ledger)).await
}

#[derive(Clone, Serialize)]
struct BuildStarted<'a> {
    repo: &'a str,
    number: u64,
    plan: &'a builder::Plan,
}

#[derive(Clone, Serialize)]
struct BuildProgress<'a> {
    repo: &'a str,
    number: u64,
    event: builder::BuildEvent,
}

/// Installs missing tools, then builds and tests the chosen parts.
/// Sends "build-started" once and "build-event" as it goes; returns the result at the end.
#[tauri::command]
async fn build_start(
    app: AppHandle,
    running: State<'_, RunningBuild>,
    repo: String,
    number: u64,
    targets: Vec<String>,
    clean: Option<bool>,
) -> Result<builder::BuildResult, String> {
    let clean = clean.unwrap_or(false);
    let (recipe, folder) = recipe_and_folder(&app, &repo, number)?;
    let targets = only_present(&recipe, &folder, targets)?;
    let root = workspace_root(&app)?;
    let head_sha = workspace::head_sha_of(&root, &repo, number)?;
    let shared_build = workspace::shared_build_of(&root, &repo, number);
    let ledger = ledger::Ledger::new(&app_data(&app)?);
    let home = home(&app)?;

    let cancel = runner::Cancel::default();
    {
        let mut slot = running.0.lock().unwrap();
        if slot.is_some() {
            return Err(
                "A build or cleanup is already running. Wait for it or stop it first.".into(),
            );
        }
        *slot = Some(cancel.clone());
    }

    let events = app.clone();
    let outcome = background(move || {
        let what = format!("Build {repo} #{number}");
        activity::note(format!(
            "{what}: started at commit {head_sha}, parts: {}{}\nrecipe: {}\nfolder: {}",
            targets.join(", "),
            if clean { " (clean build)" } else { "" },
            recipe.id,
            folder.display()
        ));
        let plan = builder::plan_for(&recipe, &targets, &ledger)?;
        let _ = events.emit(
            "build-started",
            BuildStarted {
                repo: &repo,
                number,
                plan: &plan,
            },
        );
        let job = builder::Job {
            folder: &folder,
            home: &home,
            repo: &repo,
            number,
            head_sha: &head_sha,
            recipe: &recipe,
            plan: &plan,
            ledger: &ledger,
            cancel: &cancel,
            shared_build: shared_build.as_deref(),
        };
        // Everything shown in the log is also kept, and saved next to the result afterwards.
        let saved_log: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let emit = |event: builder::BuildEvent| {
            saved_log
                .lock()
                .unwrap()
                .extend(builder::log_lines(&plan, &event));
            note_build_event(&what, &plan, &event);
            let _ = events.emit(
                "build-event",
                BuildProgress {
                    repo: &repo,
                    number,
                    event,
                },
            );
        };
        // A part that is still running keeps its files locked, which would fail the build.
        let stopped = events
            .state::<apps::RunningApps>()
            .stop_pull_request(&repo, number);
        if stopped > 0 {
            emit(builder::BuildEvent::Log {
                index: 0,
                line: format!(
                    "Stopped {stopped} running part(s) of this pull request first, so their files can be rebuilt."
                ),
            });
        }
        let say = |line: String| emit(builder::BuildEvent::Log { index: 0, line });
        // Say what was already here, so it is clear afterwards that nothing was redone.
        for line in builder::in_place_summary(&plan) {
            say(line);
        }
        if clean {
            match workspace::clean(&folder) {
                Ok(count) => say(format!(
                    "Clean build: removed {count} leftover files and folders from earlier builds of this download."
                )),
                Err(problem) => say(format!(
                    "Clean build: could not clear this download's leftovers: {problem}"
                )),
            }
        }
        if let Some(shared) = &shared_build {
            if clean && shared.exists() {
                match workspace::delete_folder(shared) {
                    Ok(()) => say("Clean build: emptied the shared Rust build output.".into()),
                    Err(problem) => say(format!(
                        "Clean build: could not empty the shared Rust build output: {problem}"
                    )),
                }
            }
            say(if shared.exists() {
                format!(
                    "Rust build output from earlier builds of this repo is in place and will be reused ({}).",
                    shared.display()
                )
            } else {
                format!(
                    "Rust build output will be kept for this repo's other pull requests ({}).",
                    shared.display()
                )
            });
        }
        let result = builder::run_job(&job, &mut builder::RealMachine::default(), &emit);
        // The build added files to the download and to the shared build output.
        workspace::forget_repo_sizes(&root, &repo);
        activity::note(format!(
            "{what}: finished, {}\n{}",
            if result.all_passed { "all parts passed" } else { "NOT all parts passed" },
            result
                .targets
                .iter()
                .map(|t| {
                    let exit = t
                        .failure
                        .as_ref()
                        .map(|f| match f.exit_code {
                            Some(code) => format!(" (exit code {code})"),
                            None => " (could not be started)".to_string(),
                        })
                        .unwrap_or_default();
                    format!("{}: {:?}. {}{exit}", t.name, t.outcome, t.detail)
                })
                .collect::<Vec<_>>()
                .join("\n")
        ));
        let _ = std::fs::write(
            workspace::log_path(&folder),
            saved_log.lock().unwrap().join("\n"),
        );
        if let Ok(json) = serde_json::to_string_pretty(&result) {
            let _ = std::fs::write(workspace::result_path(&folder), json);
        }
        Ok(result)
    })
    .await;

    *running.0.lock().unwrap() = None;
    outcome
}

/// Writes a build's progress to the activity log: every step with its command and how it
/// ended. What install steps print is kept too, because it explains failed installs; what
/// builds print is not (it is in the build's own log file).
fn note_build_event(what: &str, plan: &builder::Plan, event: &builder::BuildEvent) {
    use builder::{BuildEvent, StepKind};
    let step = |index: &usize| plan.steps.get(*index);
    let label = |index: &usize| step(index).map_or("step", |s| s.label.as_str()).to_string();
    match event {
        BuildEvent::StepStarted { index } => {
            if let Some(s) = step(index) {
                activity::note(format!("{what}: {} started\n> {}", s.label, s.command));
            }
        }
        BuildEvent::StepFinished { index, ok } => activity::note(format!(
            "{what}: {} {}",
            label(index),
            if *ok { "finished" } else { "FAILED" }
        )),
        BuildEvent::StepSkipped { index, reason } => {
            activity::note(format!("{what}: {} skipped\n{reason}", label(index)))
        }
        BuildEvent::Log { index, line } => {
            let installing = step(index)
                .is_some_and(|s| matches!(s.kind, StepKind::Install | StepKind::AfterInstall));
            // Besides installs, only the app's own remarks are kept, not program output.
            if !line.trim().is_empty() && (installing || in_build_preamble(line)) {
                activity::note(format!("{what}: {line}"));
            }
        }
    }
}

/// Whether a log line is one the app itself wrote about the build, not program output.
fn in_build_preamble(line: &str) -> bool {
    line.contains("already in place")
        || line.contains(": missing, ")
        || line.starts_with("Clean build:")
        || line.starts_with("Rust build output")
        || line.starts_with("Stopped ")
        || line.starts_with("Warning:")
        || line.contains("isn't ready to use")
        || line.contains("could not be installed")
        || line.contains("isn't detected yet")
        || line.starts_with("winget reported a problem")
}

/// The full log of the latest build of a pull request, if one was saved.
#[tauri::command]
async fn build_last_log(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<Option<String>, String> {
    let folder = workspace::folder_of(&workspace_root(&app)?, &repo, number)?;
    background(move || Ok(std::fs::read_to_string(workspace::log_path(&folder)).ok())).await
}

/// A plain-text report of one failed part of the latest build, ready to paste elsewhere.
#[tauri::command]
async fn build_failure_report(
    app: AppHandle,
    repo: String,
    number: u64,
    target: String,
) -> Result<String, String> {
    let result = last_result(&app, &repo, number).ok_or("There is no saved build result.")?;
    let (recipe, folder) = recipe_and_folder(&app, &repo, number)?;
    background(move || {
        let part = result
            .targets
            .iter()
            .find(|t| t.id == target)
            .ok_or("That part isn't in the latest build.")?;
        // Describe this computer: Windows, and the version each tool the part needs reports.
        let env = runner::fresh_env();
        let first_line = |command: &str| {
            let mut lines = Vec::new();
            let _ = runner::run(
                &std::env::temp_dir(),
                command,
                &env,
                &runner::Cancel::default(),
                &mut |line| lines.push(line.trim().to_string()),
            );
            lines.into_iter().find(|line| !line.is_empty())
        };
        let mut computer = Vec::new();
        computer.extend(first_line("ver"));
        let needed = recipe
            .targets
            .iter()
            .find(|t| t.id == target)
            .map(|t| t.tools.clone())
            .unwrap_or_default();
        for tool in recipe.tools.iter().filter(|t| needed.contains(&t.id)) {
            let found = first_line(&tool.check).unwrap_or_else(|| "not found".to_string());
            computer.push(format!("{} (`{}`): {found}", tool.name, tool.check));
        }
        Ok(builder::failure_report(
            &result,
            part,
            &computer,
            &workspace::log_path(&folder).to_string_lossy(),
        ))
    })
    .await
}

/// Stops the running build, if there is one.
#[tauri::command]
fn build_stop(running: State<'_, RunningBuild>) {
    if let Some(cancel) = running.0.lock().unwrap().as_ref() {
        // Stopping can take a moment (it ends a whole tree of programs), so don't hold the UI.
        let cancel = cancel.clone();
        std::thread::spawn(move || cancel.stop());
    }
}

/// The result of the last local build of a downloaded pull request.
#[tauri::command]
async fn build_last_result(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<Option<builder::BuildResult>, String> {
    Ok(last_result(&app, &repo, number))
}

/// The saved result of the last local build, or None if there is no download or no build yet.
fn last_result(app: &AppHandle, repo: &str, number: u64) -> Option<builder::BuildResult> {
    let folder = workspace::folder_of(&workspace_root(app).ok()?, repo, number).ok()?;
    let json = std::fs::read_to_string(workspace::result_path(&folder)).ok()?;
    serde_json::from_str(&json).ok()
}

/// What the merge panel shows: whether this commit passed a local build, the merge types the
/// repo allows, and anything stopping GitHub from merging it.
#[tauri::command]
async fn merge_info(app: AppHandle, repo: String, number: u64) -> Result<merge::Info, String> {
    let result = last_result(&app, &repo, number);
    background(move || merge::info(&repo, number, result.as_ref())).await
}

/// Merges a pull request. Refused unless `expected_sha` passed a local build, or the user
/// confirmed merging anyway.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
async fn merge_pr(
    app: AppHandle,
    repo: String,
    number: u64,
    method: merge::Method,
    skip_ci: bool,
    delete_branch: bool,
    expected_sha: String,
    allow_unbuilt: bool,
) -> Result<(), String> {
    let result = last_result(&app, &repo, number);
    let request = merge::Request {
        repo,
        number,
        method,
        skip_ci,
        delete_branch,
        expected_sha,
        allow_unbuilt,
    };
    background(move || {
        let what = format!(
            "Merge {} #{} ({:?}, commit {}{}{})",
            request.repo,
            request.number,
            request.method,
            request.expected_sha,
            if request.skip_ci { ", skip CI" } else { "" },
            if request.allow_unbuilt {
                ", merged without a passing local build"
            } else {
                ""
            }
        );
        activity::outcome(&what, merge::merge(&request, result.as_ref()))
    })
    .await
}

/// Turns a draft pull request into a normal one ("ready for review").
#[tauri::command]
async fn pr_mark_ready(repo: String, number: u64) -> Result<(), String> {
    background(move || {
        activity::outcome(
            &format!("Mark {repo} #{number} ready for review"),
            merge::mark_ready(&repo, number),
        )
    })
    .await
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Counts the build artifacts each repo stores on GitHub, largest first.
/// Sends a "storage-progress" event as each repo is checked.
#[tauri::command]
async fn storage_scan(
    app: AppHandle,
    repos: Vec<String>,
) -> Result<Vec<storage::RepoUsage>, String> {
    background(move || {
        Ok(storage::scan(&repos, &|usage| {
            let _ = app.emit("storage-progress", &usage.repo);
        }))
    })
    .await
}

#[tauri::command]
async fn storage_artifacts(repo: String) -> Result<Vec<storage::Artifact>, String> {
    background(move || storage::list_artifacts(&repo)).await
}

#[derive(Clone, Serialize)]
struct DeleteProgress<'a> {
    repo: &'a str,
    done: usize,
    total: usize,
}

/// Deletes a repo's artifacts: all of them, or only those at least `older_than_days` old.
#[tauri::command]
async fn storage_delete(
    app: AppHandle,
    repo: String,
    older_than_days: Option<u32>,
) -> Result<storage::DeleteReport, String> {
    background(move || {
        activity::note(format!(
            "Delete GitHub build files of {repo}{}: started",
            older_than_days.map_or(String::new(), |d| format!(" older than {d} days"))
        ));
        storage::delete(&repo, older_than_days, now_secs(), &|done, total| {
            let _ = app.emit(
                "storage-delete-progress",
                DeleteProgress {
                    repo: &repo,
                    done,
                    total,
                },
            );
        })
    })
    .await
}

/// The files GitHub itself built for the commit of a downloaded pull request.
#[tauri::command]
async fn github_builds(
    app: AppHandle,
    repo: String,
    number: u64,
) -> Result<Vec<storage::Artifact>, String> {
    let head_sha = workspace::head_sha_of(&workspace_root(&app)?, &repo, number)?;
    background(move || storage::builds_for_commit(&repo, &head_sha)).await
}

/// Downloads one of GitHub's builds into the pull request's folder and opens that folder.
#[tauri::command]
async fn github_build_download(
    app: AppHandle,
    repo: String,
    number: u64,
    artifact_id: u64,
) -> Result<String, String> {
    let root = workspace_root(&app)?;
    let folder = workspace::folder_of(&root, &repo, number)?;
    let head_sha = workspace::head_sha_of(&root, &repo, number)?;
    let opener = app.clone();
    let target = background(move || {
        let target = storage::download_build(&repo, &head_sha, artifact_id, &folder);
        workspace::forget_sizes(&folder);
        target
    })
    .await?;
    let _ = opener
        .opener()
        .open_path(target.to_string_lossy(), None::<&str>);
    Ok(target.to_string_lossy().into_owned())
}

/// Dev tools this app installed itself.
#[tauri::command]
async fn installed_tools(app: AppHandle) -> Result<Vec<ledger::InstalledTool>, String> {
    let ledger = ledger::Ledger::new(&app_data(&app)?);
    background(move || Ok(ledger.list())).await
}

/// Shows exactly what cleaning up a project (`repo`) or removing one tool (`tool`, a winget id)
/// would remove and keep. Changes nothing.
#[tauri::command]
async fn cleanup_preview(
    app: AppHandle,
    repo: Option<String>,
    tool: Option<String>,
    tools_only: Option<bool>,
) -> Result<cleanup::Preview, String> {
    let scope = cleanup::Scope::from_parts(repo, tool, tools_only.unwrap_or(false))?;
    let ledger = ledger::Ledger::new(&app_data(&app)?);
    let root = workspace_root(&app)?;
    let home = home(&app)?;
    background(move || Ok(cleanup::preview(&scope, &ledger, &root, &home))).await
}

/// Carries out a cleanup. `tools` and `leftovers` are what the user ticked in the preview.
/// Sends live output to the window as "cleanup-log" events.
#[tauri::command]
async fn cleanup_run(
    app: AppHandle,
    running: State<'_, RunningBuild>,
    repo: Option<String>,
    tool: Option<String>,
    tools_only: Option<bool>,
    tools: Vec<String>,
    leftovers: Vec<String>,
) -> Result<cleanup::Report, String> {
    let scope = cleanup::Scope::from_parts(repo, tool, tools_only.unwrap_or(false))?;
    let ledger = ledger::Ledger::new(&app_data(&app)?);
    let root = workspace_root(&app)?;
    let home = home(&app)?;

    // Builds and cleanups share one slot, so a tool is never removed while a build uses it.
    let cancel = runner::Cancel::default();
    {
        let mut slot = running.0.lock().unwrap();
        if slot.is_some() {
            return Err("A build or cleanup is running. Wait for it to finish first.".into());
        }
        *slot = Some(cancel.clone());
    }

    let outcome = background(move || {
        let places = cleanup::Places {
            ledger: &ledger,
            root: &root,
            home: &home,
        };
        let what = match &scope {
            cleanup::Scope::Project(repo) => format!("Clean up {repo}"),
            cleanup::Scope::ProjectTools(repo) => format!("Remove the dev tools of {repo}"),
            cleanup::Scope::Tool(tool) => format!("Remove the tool {tool}"),
        };
        activity::note(format!(
            "{what}: started\nticked tools: {}\nticked leftover folders: {}",
            if tools.is_empty() {
                "none".to_string()
            } else {
                tools.join(", ")
            },
            if leftovers.is_empty() {
                "none".to_string()
            } else {
                leftovers.join(", ")
            }
        ));
        let choices = cleanup::Choices { tools, leftovers };
        let report = cleanup::run(
            &scope,
            &choices,
            &places,
            &mut builder::RealMachine::default(),
            &cancel,
            &|line| {
                // Everything a cleanup prints is kept: it is how an uninstall is explained.
                if !line.trim().is_empty() {
                    activity::note(format!("{what}: {line}"));
                }
                let _ = app.emit("cleanup-log", line);
            },
        );
        activity::note(format!(
            "{what}: finished{}",
            if report.all_ok { "" } else { " WITH PROBLEMS" }
        ));
        Ok(report)
    })
    .await;

    *running.0.lock().unwrap() = None;
    outcome
}

/// What "Run it" started.
#[derive(Serialize)]
struct Started {
    /// The page to open, when the part is a website and its page is ready.
    url: Option<String>,
}

/// How long a website gets to start answering before the app stops waiting.
const PAGE_WAIT: std::time::Duration = std::time::Duration::from_secs(90);

/// Starts a built app in its own window. For a website, waits until its page answers.
#[tauri::command]
async fn target_run(
    app: AppHandle,
    repo: String,
    number: u64,
    target: String,
) -> Result<Started, String> {
    let key = apps::key(&repo, number, &target);
    let (recipe, folder) = recipe_and_folder(&app, &repo, number)?;
    let target = recipe
        .targets
        .iter()
        .find(|t| t.id == target)
        .ok_or("The recipe has no such part.")?;
    let command = target
        .run
        .clone()
        .ok_or("The recipe doesn't say how to start this part.")?;
    let dir = if target.working_dir == "." {
        folder
    } else {
        folder.join(&target.working_dir)
    };
    let url = target.url.clone();
    let part = target.id.clone();
    // The settings this part's tools need (such as ANDROID_HOME), as during a build.
    let needed_tools: Vec<recipes::Tool> = recipe
        .tools
        .iter()
        .filter(|tool| target.tools.contains(&tool.id))
        .cloned()
        .collect();
    let address = url.as_deref().and_then(apps::local_address);
    let shared_build = workspace::shared_build_of(&workspace_root(&app)?, &repo, number);
    background(move || {
        let what = format!("Run {part} of {repo} #{number}");
        activity::note(format!("{what}: started\n> {command}\nfolder: {}", dir.display()));
        let done = (|| {
        let running = app.state::<apps::RunningApps>();
        // Testing means running the same part again and again, so a copy this app started
        // earlier (from this pull request or another one) makes way for the new one.
        let mut env = runner::fresh_env();
        builder::apply_tool_env(&mut env, &needed_tools);
        builder::apply_shared_build(&mut env, shared_build.as_deref());
        let replaced = running.stop_copies(&repo, &part);
        if replaced > 0 {
            activity::note(format!("{what}: stopped {replaced} copy(ies) started earlier"));
        }
        if let Some((host, port)) = &address {
            if replaced > 0 {
                apps::wait_until_free(host, *port, std::time::Duration::from_secs(5));
            }
            // Anything still answering was not started by this app, so it is left alone.
            if apps::is_listening(host, *port) {
                return Err(format!(
                    "Something this app didn't start is already running at {}. Close it first: it may be a command window left open from earlier.",
                    url.as_deref().unwrap_or_default()
                ));
            }
        }
        // A website has nothing to see in a window of its own, so it runs without one and
        // its output (addresses, sign-in tokens, errors) is shown in the app instead.
        let Some((host, port)) = address else {
            running.clear_output(&key);
            let child = runner::launch(&dir, &command, &env)?;
            running.add(key.clone(), child);
            return Ok(Started { url: None });
        };
        let output = running.new_output(&key);
        let child = runner::launch_captured(&dir, &command, &env, move |line| {
            output.push(line)
        })?;
        running.add(key.clone(), child);
        match apps::wait_until_listening(&host, port, PAGE_WAIT, || running.is_running(&key)) {
            apps::Waited::Ready => Ok(Started { url }),
            apps::Waited::Ended => {
                Err("It stopped before its page was ready. Its output below should say why.".into())
            }
            apps::Waited::TimedOut => Err(format!(
                "It started, but nothing answered at {} after {} seconds. Check its output below for errors.",
                url.unwrap_or_default(),
                PAGE_WAIT.as_secs()
            )),
        }
        })();
        activity::outcome(&what, done)
    })
    .await
}

/// Stops a part that was started with "Run it".
#[tauri::command]
async fn target_stop(
    app: AppHandle,
    repo: String,
    number: u64,
    target: String,
) -> Result<(), String> {
    background(move || {
        activity::note(format!("Stop {target} of {repo} #{number}"));
        app.state::<apps::RunningApps>()
            .stop(&apps::key(&repo, number, &target));
        Ok(())
    })
    .await
}

/// One part that "Run it" started.
#[derive(Serialize)]
struct PartStatus {
    id: String,
    running: bool,
    /// What it has printed, for parts that run without a window of their own.
    output: Vec<String>,
}

/// The parts of this pull request that "Run it" started: those still running, and those
/// that have ended but left output worth reading.
#[tauri::command]
fn targets_status(
    app: AppHandle,
    running: State<'_, apps::RunningApps>,
    repo: String,
    number: u64,
) -> Vec<PartStatus> {
    let Ok((recipe, _)) = recipe_and_folder(&app, &repo, number) else {
        return Vec::new();
    };
    recipe
        .targets
        .iter()
        .map(|t| {
            let key = apps::key(&repo, number, &t.id);
            PartStatus {
                id: t.id.clone(),
                running: running.is_running(&key),
                output: running.output(&key),
            }
        })
        .filter(|part| part.running || !part.output.is_empty())
        .collect()
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .manage(RunningBuild::default())
        .manage(apps::RunningApps::default())
        .invoke_handler(tauri::generate_handler![
            check_tools,
            github_auth_state,
            github_install_cli,
            github_sign_in,
            github_list_repos,
            github_list_pull_requests,
            github_load_pull_requests,
            github_pull_request,
            workspace_root_path,
            workspace_list,
            workspace_download,
            workspace_remove,
            shared_usage,
            shared_remove,
            activity_log,
            activity_open_folder,
            workspace_open_folder,
            recipe_list,
            recipe_for_workspace,
            recipe_analyze,
            recipe_save,
            recipe_delete,
            build_parts_present,
            build_plan,
            build_start,
            build_stop,
            build_last_result,
            build_last_log,
            build_failure_report,
            target_run,
            target_stop,
            targets_status,
            installed_tools,
            cleanup_preview,
            cleanup_run,
            merge_info,
            merge_pr,
            pr_mark_ready,
            storage_scan,
            storage_artifacts,
            storage_delete,
            github_builds,
            github_build_download,
        ])
        .setup(|app| {
            if let Ok(folder) = app.path().app_data_dir() {
                activity::start(&folder);
            }
            activity::note(format!(
                "App started (version {})",
                app.package_info().version
            ));
            Ok(())
        })
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                activity::note("App closed");
                app.state::<apps::RunningApps>().stop_all();
            }
        });
}
