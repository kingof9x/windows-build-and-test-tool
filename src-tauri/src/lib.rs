mod github;
mod proc;
mod tools;

use tauri::{AppHandle, Emitter};

/// Runs slow work (starting programs, talking to GitHub) off the UI thread.
async fn background<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(work)
        .await
        .map_err(|e| e.to_string())?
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
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
