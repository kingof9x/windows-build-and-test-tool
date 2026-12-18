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
        let downloaded: Vec<u64> = workspace::list(&root)
            .into_iter()
            .filter(|w| w.repo == repo)
            .map(|w| w.number)
            .collect();
        github::list_pull_requests(&repo, &downloaded)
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
        // A merged pull request is downloaded as the repo was right after the merge.
        let pr = github::pull_request(&repo, number)?;
        let commit = github::commit_to_download(&pr);
        workspace::download(&root, &repo, number, commit, |message| {
            let _ = app.emit(
                "download-progress",
                DownloadProgress {
                    repo: &repo,
                    number,
                    message,
                },
            );
        })
    })
    .await
}

#[tauri::command]
async fn workspace_remove(app: AppHandle, repo: String, number: u64) -> Result<(), String> {
    let root = workspace_root(&app)?;
    background(move || workspace::remove(&root, &repo, number)).await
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
        let first = claude::analyze(&folder, &repo, None)?;
        let problem = match store.save_from_claude(first, &repo) {
            Ok(saved) => return Ok(saved),
            Err(problem) => problem,
        };
        // Tell Claude what was wrong and let it try once more.
        let second = claude::analyze(&folder, &repo, Some(&problem))?;
        store.save_from_claude(second, &repo).map_err(|problem| {
            format!("Claude wrote a recipe twice, but both were rejected: {problem}")
        })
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
        store.save(recipe)
    })
    .await
}

#[tauri::command]
async fn recipe_delete(app: AppHandle, id: String) -> Result<(), String> {
    let store = recipe_store(&app)?;
    background(move || store.delete(&id)).await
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
    background(move || builder::plan_for(&recipe, &targets)).await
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
) -> Result<builder::BuildResult, String> {
    let (recipe, folder) = recipe_and_folder(&app, &repo, number)?;
    let targets = only_present(&recipe, &folder, targets)?;
    let head_sha = workspace::head_sha_of(&workspace_root(&app)?, &repo, number)?;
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
        let plan = builder::plan_for(&recipe, &targets)?;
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
        };
        // Everything shown in the log is also kept, and saved next to the result afterwards.
        let saved_log: Mutex<Vec<String>> = Mutex::new(Vec::new());
        let emit = |event: builder::BuildEvent| {
            saved_log
                .lock()
                .unwrap()
                .extend(builder::log_lines(&plan, &event));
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
        let result = builder::run_job(&job, &mut builder::RealMachine::default(), &emit);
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
    background(move || merge::merge(&request, result.as_ref())).await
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
    let target =
        background(move || storage::download_build(&repo, &head_sha, artifact_id, &folder)).await?;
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
) -> Result<cleanup::Preview, String> {
    let scope = cleanup::Scope::from_parts(repo, tool)?;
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
    tools: Vec<String>,
    leftovers: Vec<String>,
) -> Result<cleanup::Report, String> {
    let scope = cleanup::Scope::from_parts(repo, tool)?;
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
        let choices = cleanup::Choices { tools, leftovers };
        Ok(cleanup::run(
            &scope,
            &choices,
            &places,
            &mut builder::RealMachine::default(),
            &cancel,
            &|line| {
                let _ = app.emit("cleanup-log", line);
            },
        ))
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
    background(move || {
        let running = app.state::<apps::RunningApps>();
        // Testing means running the same part again and again, so a copy this app started
        // earlier (from this pull request or another one) makes way for the new one.
        let mut env = runner::fresh_env();
        builder::apply_tool_env(&mut env, &needed_tools);
        let replaced = running.stop_copies(&repo, &part);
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
            workspace_root_path,
            workspace_list,
            workspace_download,
            workspace_remove,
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
            storage_scan,
            storage_artifacts,
            storage_delete,
            github_builds,
            github_build_download,
        ])
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<apps::RunningApps>().stop_all();
            }
        });
}
