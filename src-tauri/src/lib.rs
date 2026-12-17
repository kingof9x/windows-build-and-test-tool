mod claude;
mod github;
mod proc;
mod recipes;
mod tools;
mod workspace;

use serde::Serialize;
use std::path::PathBuf;
use tauri::{AppHandle, Emitter, Manager};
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
    let data = app.path().app_data_dir().map_err(|e| e.to_string())?;
    Ok(recipes::Store::new(&data))
}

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
async fn github_list_pull_requests(repo: String) -> Result<Vec<github::PullRequest>, String> {
    background(move || github::list_pull_requests(&repo)).await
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
        workspace::download(&root, &repo, number, |message| {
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
