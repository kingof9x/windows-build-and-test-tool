mod github;
mod proc;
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
