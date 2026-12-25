//! Downloads pull requests into their own folders and removes them again.
//!
//! Layout under the workspace root:
//!   <root>/<owner>/<repo>/pr-<number>/        the downloaded code
//!   <root>/<owner>/<repo>/pr-<number>.json    a note this app writes about it
//!   <root>/<owner>/<repo>/.shared/            what the repo's pull requests share:
//!       history.git/                          one copy of the repo's history
//!       cargo-target/                         Rust build output
//!
//! The note doubles as a safety check: this app only ever deletes a folder that has one.

use crate::github::{gh_in, is_valid_repo_name};
use crate::proc::hidden;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// What this app remembers about one download.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Note {
    repo: String,
    number: u64,
    branch: String,
    head_sha: String,
    /// Seconds since 1970.
    downloaded_at: u64,
    /// True when this is the repo as it was right after the pull request was merged,
    /// not the pull request's own branch.
    #[serde(default)]
    after_merge: bool,
    /// True for downloads that share history and build output with the repo's other pull
    /// requests. Downloads from before that existed stay as they were.
    #[serde(default)]
    shared: bool,
}

/// One downloaded pull request, as shown in the app.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Workspace {
    pub repo: String,
    pub number: u64,
    pub branch: String,
    pub head_sha: String,
    pub downloaded_at: u64,
    pub after_merge: bool,
    pub shared: bool,
    pub path: String,
    pub size_bytes: u64,
}

fn folder_for(root: &Path, repo: &str, number: u64) -> Result<PathBuf, String> {
    Ok(repo_folder(root, repo)?.join(format!("pr-{number}")))
}

/// The folder that holds what a repo's pull requests share.
const SHARED: &str = ".shared";

fn repo_folder(root: &Path, repo: &str) -> Result<PathBuf, String> {
    if !is_valid_repo_name(repo) {
        return Err(format!("\"{repo}\" is not a valid repo name."));
    }
    let (owner, name) = repo.split_once('/').expect("validated above");
    Ok(root.join(owner).join(name))
}

fn history_folder(repo_folder: &Path) -> PathBuf {
    repo_folder.join(SHARED).join("history.git")
}

/// Where the Rust build output shared by a repo's pull requests is kept.
pub fn shared_build_folder(root: &Path, repo: &str) -> Result<PathBuf, String> {
    Ok(repo_folder(root, repo)?.join(SHARED).join("cargo-target"))
}

/// The shared build output folder for a download, if that download uses one.
pub fn shared_build_of(root: &Path, repo: &str, number: u64) -> Option<PathBuf> {
    let folder = folder_for(root, repo, number).ok()?;
    read_note(&folder)
        .filter(|note| note.shared)
        .and_then(|_| shared_build_folder(root, repo).ok())
}

/// Makes sure the repo's shared history exists and is up to date, so a new download only
/// has to fetch what that history doesn't hold yet. Returns None when it can't be set up;
/// the download then simply fetches everything itself.
fn prepare_history(repo_folder: &Path, repo: &str, progress: &impl Fn(&str)) -> Option<PathBuf> {
    let history = history_folder(repo_folder);
    if history.join("HEAD").is_file() {
        progress("Checking the repo's shared history for new changes…");
        let fetched = git(
            &history,
            &[
                "fetch",
                "--quiet",
                "origin",
                "+refs/heads/*:refs/heads/*",
                "+refs/pull/*/head:refs/pull/*/head",
            ],
        );
        match fetched {
            Ok(_) => crate::activity::note(format!(
                "{repo}: shared history was already in place and is up to date"
            )),
            // Still worth using: the download fetches whatever is missing.
            Err(problem) => crate::activity::note(format!(
                "{repo}: shared history could not be updated, using it as it is\n{problem}"
            )),
        }
        return Some(history);
    }
    progress("Downloading the repo's history (shared by all its pull requests)…");
    let _ = delete_folder(&history);
    let parent = history
        .parent()
        .expect("history is inside the shared folder");
    fs::create_dir_all(parent).ok()?;
    let made = gh_in(
        None,
        &[
            "repo",
            "clone",
            repo,
            &history.to_string_lossy(),
            "--",
            "--bare",
        ],
    )
    // Downloads borrow from this history, so it must never tidy anything away by itself.
    .and_then(|_| git(&history, &["config", "gc.auto", "0"]));
    match made {
        Ok(_) => {
            crate::activity::note(format!(
                "{repo}: shared history downloaded for the first time"
            ));
            Some(history)
        }
        Err(problem) => {
            crate::activity::note(format!(
                "{repo}: shared history could not be set up, downloading without it\n{problem}"
            ));
            let _ = delete_folder(&history);
            None
        }
    }
}

/// The history a download borrows from, if it does (git's "alternates").
fn borrowed_history(folder: &Path) -> Option<PathBuf> {
    let listed = fs::read_to_string(
        folder
            .join(".git")
            .join("objects")
            .join("info")
            .join("alternates"),
    )
    .ok()?;
    listed
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .map(PathBuf::from)
}

/// What a repo's pull requests share on this computer.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SharedUsage {
    pub repo: String,
    pub history_bytes: u64,
    pub build_bytes: u64,
}

/// The shared files of every repo that has any.
pub fn shared_usage(root: &Path) -> Vec<SharedUsage> {
    let subfolders = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    };
    let name = |path: &Path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    };
    let mut found: Vec<SharedUsage> = subfolders(root)
        .iter()
        .flat_map(|owner| {
            subfolders(owner)
                .into_iter()
                .map(|repo| (name(owner), repo))
        })
        .filter(|(_, repo)| repo.join(SHARED).is_dir())
        .map(|(owner, repo)| SharedUsage {
            repo: format!("{owner}/{}", name(&repo)),
            history_bytes: remembered_size(&history_folder(&repo)),
            build_bytes: remembered_size(&repo.join(SHARED).join("cargo-target")),
        })
        .collect();
    found.sort_by(|a, b| a.repo.cmp(&b.repo));
    found
}

/// Removes a repo's shared files and says what happened. The build output always goes.
/// The history only goes when no download of the repo is left, because downloads borrow
/// from it and would stop working without it.
pub fn remove_shared(root: &Path, repo: &str) -> Result<String, String> {
    let repo_folder = repo_folder(root, repo)?;
    let shared = repo_folder.join(SHARED);
    forget_sizes(&shared);
    if !shared.is_dir() {
        return Ok("There were no shared files.".to_string());
    }
    let downloads = list(root).into_iter().filter(|w| w.repo == repo).count();
    if downloads == 0 {
        delete_folder(&shared)?;
        let _ = fs::remove_dir(&repo_folder);
        if let Some(owner_folder) = repo_folder.parent() {
            let _ = fs::remove_dir(owner_folder);
        }
        return Ok("Removed the shared history and build output.".to_string());
    }
    delete_folder(&shared.join("cargo-target"))?;
    Ok(format!(
        "Removed the shared build output. The shared history was kept because {downloads} download{} of this repo still use it.",
        if downloads == 1 { "" } else { "s" }
    ))
}

/// Deletes everything in a download that isn't part of the repo: what earlier builds left
/// behind. Files GitHub built that were downloaded into it are kept. Returns how many files
/// and folders went.
pub fn clean(folder: &Path) -> Result<usize, String> {
    forget_sizes(folder);
    let removed = git(folder, &["clean", "-fdx", "-e", ".github-builds"])?;
    Ok(removed.lines().filter(|l| !l.trim().is_empty()).count())
}

fn note_path(folder: &Path) -> PathBuf {
    folder.with_extension("json")
}

/// Where the result of the last local build of a download is kept.
pub fn result_path(folder: &Path) -> PathBuf {
    folder.with_extension("result.json")
}

/// Where the full log of the latest build of a download is kept.
pub fn log_path(folder: &Path) -> PathBuf {
    folder.with_extension("log.txt")
}

fn read_note(folder: &Path) -> Option<Note> {
    serde_json::from_str(&fs::read_to_string(note_path(folder)).ok()?).ok()
}

fn write_note(folder: &Path, note: &Note) -> Result<(), String> {
    let json = serde_json::to_string_pretty(note).map_err(|e| e.to_string())?;
    fs::write(note_path(folder), json).map_err(|e| format!("Could not save the download note: {e}"))
}

/// Total size of a folder's files. Links are not followed.
pub(crate) fn folder_size(folder: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(folder) else {
        return 0;
    };
    entries
        .flatten()
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => folder_size(&entry.path()),
            Ok(meta) if meta.is_file() => meta.len(),
            _ => 0,
        })
        .sum()
}

/// Folder sizes that were already measured. Measuring walks every file, which takes seconds
/// for a built download, so a size is kept until something this app does changes the folder.
static SIZES: std::sync::Mutex<Vec<(PathBuf, u64)>> = std::sync::Mutex::new(Vec::new());

/// A folder's size, measured once and then remembered.
fn remembered_size(folder: &Path) -> u64 {
    if let Some((_, size)) = SIZES
        .lock()
        .unwrap()
        .iter()
        .find(|(path, _)| path == folder)
    {
        return *size;
    }
    let size = folder_size(folder);
    let mut sizes = SIZES.lock().unwrap();
    sizes.retain(|(path, _)| path != folder);
    sizes.push((folder.to_path_buf(), size));
    size
}

/// Forgets the remembered sizes of a folder and everything in it, so they are measured again.
pub fn forget_sizes(folder: &Path) {
    SIZES
        .lock()
        .unwrap()
        .retain(|(path, _)| !path.starts_with(folder));
}

/// Forgets the remembered sizes of a repo's downloads and shared files (after a build or
/// anything else that adds or removes files there).
pub fn forget_repo_sizes(root: &Path, repo: &str) {
    if let Ok(folder) = repo_folder(root, repo) {
        forget_sizes(&folder);
    }
}

/// The numbers of the pull requests of a repo that are downloaded. Reads only the notes, so
/// it is quick however large the downloads are.
pub fn downloaded_numbers(root: &Path, repo: &str) -> Vec<u64> {
    let Ok(folder) = repo_folder(root, repo) else {
        return Vec::new();
    };
    let mut numbers: Vec<u64> = fs::read_dir(folder)
        .map(|entries| {
            entries
                .flatten()
                .map(|entry| entry.path())
                .filter(|path| path.is_dir())
                .filter_map(|path| read_note(&path))
                .filter(|note| note.repo == repo)
                .map(|note| note.number)
                .collect()
        })
        .unwrap_or_default();
    numbers.sort_unstable();
    numbers
}

fn to_workspace(folder: &Path, note: Note) -> Workspace {
    Workspace {
        repo: note.repo,
        number: note.number,
        branch: note.branch,
        head_sha: note.head_sha,
        downloaded_at: note.downloaded_at,
        after_merge: note.after_merge,
        shared: note.shared,
        path: folder.to_string_lossy().into_owned(),
        size_bytes: remembered_size(folder),
    }
}

fn git(folder: &Path, args: &[&str]) -> Result<String, String> {
    let output = hidden("git")
        .current_dir(folder)
        .args(args)
        .output()
        .map_err(|e| format!("Could not start git: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

/// Deletes a folder, including git's read-only files (which Windows refuses to delete as-is).
pub(crate) fn delete_folder(folder: &Path) -> Result<(), String> {
    fn clear_read_only(folder: &Path) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        for entry in entries.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                clear_read_only(&entry.path());
            } else if meta.permissions().readonly() {
                let mut permissions = meta.permissions();
                #[allow(clippy::permissions_set_readonly_false)]
                permissions.set_readonly(false);
                let _ = fs::set_permissions(entry.path(), permissions);
            }
        }
    }
    if !folder.exists() {
        return Ok(());
    }
    if fs::remove_dir_all(folder).is_ok() {
        return Ok(());
    }
    clear_read_only(folder);
    fs::remove_dir_all(folder).map_err(|e| {
        format!(
            "Could not remove {}: {e}\nClose any program that has files open in that folder, then try again.",
            folder.display()
        )
    })
}

/// Downloads a pull request, or brings an existing download up to date.
/// With `merged_at_commit` (for a merged pull request) the download is the repo as it was
/// right after the merge; otherwise it is the pull request's own branch.
/// `progress` receives short status messages for the screen.
pub fn download(
    root: &Path,
    repo: &str,
    number: u64,
    merged_at_commit: Option<&str>,
    progress: impl Fn(&str),
) -> Result<Workspace, String> {
    let folder = folder_for(root, repo, number)?;
    let number_text = number.to_string();
    let existing = read_note(&folder);
    // The download and the shared history are both about to change size.
    forget_repo_sizes(root, repo);

    if folder.exists() && existing.is_none() {
        return Err(format!(
            "{} already exists but wasn't created by this app, so it was left alone.",
            folder.display()
        ));
    }

    // Switches the folder to the pull request's branch, or to the commit its merge produced.
    let switch = |force: bool| -> Result<(), String> {
        match merged_at_commit {
            Some(commit) => {
                git(&folder, &["fetch", "origin", commit])?;
                git(&folder, &["checkout", "--force", "--detach", commit]).map(|_| ())
            }
            None if force => {
                gh_in(Some(&folder), &["pr", "checkout", &number_text, "--force"]).map(|_| ())
            }
            None => gh_in(Some(&folder), &["pr", "checkout", &number_text]).map(|_| ()),
        }
    };

    if existing.is_some() && folder.exists() {
        progress(if merged_at_commit.is_some() {
            "Getting the merged version…"
        } else {
            "Getting the latest changes…"
        });
        if let Some(history) = borrowed_history(&folder)
            && !history.exists()
        {
            return Err(
                "This download relied on the repo's shared history, which is no longer on this computer. Use Remove files, then download it again."
                    .to_string(),
            );
        }
        switch(true)?;
    } else {
        let parent = folder.parent().expect("folder is always inside the root");
        fs::create_dir_all(parent)
            .map_err(|e| format!("Could not create {}: {e}", parent.display()))?;
        let history = prepare_history(parent, repo, &progress);
        let history_text = history
            .as_deref()
            .map(|h| h.to_string_lossy().into_owned())
            .unwrap_or_default();
        progress(if history.is_some() {
            "Setting up the download from the shared history…"
        } else {
            "Downloading the repo…"
        });
        let folder_text = folder.to_string_lossy();
        let mut clone = vec!["repo", "clone", repo, &folder_text];
        if history.is_some() {
            // Borrow everything the shared history already holds; fetch only the rest.
            clone.extend(["--", "--reference-if-able", &history_text]);
        }
        let fresh = gh_in(None, &clone).and_then(|_| {
            progress(if merged_at_commit.is_some() {
                "Going back to how the repo was right after the merge…"
            } else {
                "Switching to the pull request's branch…"
            });
            switch(false)
        });
        if let Err(error) = fresh {
            // Don't leave a half-finished download behind.
            let _ = delete_folder(&folder);
            return Err(error);
        }
    }

    if folder.join(".gitmodules").exists() {
        progress("Downloading linked repos (submodules)…");
        git(&folder, &["submodule", "update", "--init", "--recursive"])?;
    }

    let note = Note {
        repo: repo.to_string(),
        number,
        branch: git(&folder, &["branch", "--show-current"])?,
        head_sha: git(&folder, &["rev-parse", "HEAD"])?,
        downloaded_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs()),
        after_merge: merged_at_commit.is_some(),
        // A download keeps the way it was first set up.
        shared: existing.as_ref().is_none_or(|note| note.shared),
    };
    write_note(&folder, &note)?;
    forget_repo_sizes(root, repo);
    Ok(to_workspace(&folder, note))
}

/// Every pull request this app has downloaded, newest first.
pub fn list(root: &Path) -> Vec<Workspace> {
    let subfolders = |dir: &Path| -> Vec<PathBuf> {
        fs::read_dir(dir)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.is_dir())
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut found: Vec<Workspace> = subfolders(root)
        .iter()
        .flat_map(|owner| subfolders(owner))
        .flat_map(|repo| subfolders(&repo))
        .filter_map(|folder| read_note(&folder).map(|note| to_workspace(&folder, note)))
        .collect();
    found.sort_by_key(|w| std::cmp::Reverse(w.downloaded_at));
    found
}

/// Where a downloaded pull request lives, if this app downloaded it.
pub fn folder_of(root: &Path, repo: &str, number: u64) -> Result<PathBuf, String> {
    let folder = folder_for(root, repo, number)?;
    match read_note(&folder) {
        Some(_) if folder.exists() => Ok(folder),
        _ => Err("That pull request isn't downloaded.".to_string()),
    }
}

/// The commit a downloaded pull request is currently on.
pub fn head_sha_of(root: &Path, repo: &str, number: u64) -> Result<String, String> {
    let folder = folder_of(root, repo, number)?;
    Ok(read_note(&folder)
        .map(|note| note.head_sha)
        .unwrap_or_default())
}

/// Removes a downloaded pull request. Refuses to touch folders this app didn't create.
pub fn remove(root: &Path, repo: &str, number: u64) -> Result<(), String> {
    let folder = folder_for(root, repo, number)?;
    if read_note(&folder).is_none() {
        return Err(format!(
            "{} wasn't created by this app, so it was left alone.",
            folder.display()
        ));
    }
    forget_sizes(&folder);
    delete_folder(&folder)?;
    let _ = fs::remove_file(note_path(&folder));
    let _ = fs::remove_file(result_path(&folder));
    let _ = fs::remove_file(log_path(&folder));
    // Tidy up the repo and owner folders if they're now empty (remove_dir only removes empty ones).
    if let Some(repo_folder) = folder.parent() {
        let _ = fs::remove_dir(repo_folder);
        if let Some(owner_folder) = repo_folder.parent() {
            let _ = fs::remove_dir(owner_folder);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_from_before_merged_downloads_still_load() {
        let old =
            r#"{"repo":"me/app","number":5,"branch":"fix","head_sha":"abc","downloaded_at":1}"#;
        let note: Note = serde_json::from_str(old).unwrap();
        assert!(!note.after_merge);
    }

    /// A fresh empty folder for one test, deleted when the test ends.
    struct TempRoot(PathBuf);
    impl TempRoot {
        fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("prtt-test-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = delete_folder(&self.0);
        }
    }

    fn fake_download(root: &Path, repo: &str, number: u64, downloaded_at: u64) -> PathBuf {
        let folder = folder_for(root, repo, number).unwrap();
        fs::create_dir_all(folder.join("src")).unwrap();
        fs::write(folder.join("src").join("main.rs"), "fn main() {}").unwrap();
        let note = Note {
            repo: repo.into(),
            number,
            branch: "fix".into(),
            head_sha: "abc".into(),
            downloaded_at,
            after_merge: false,
            shared: false,
        };
        write_note(&folder, &note).unwrap();
        folder
    }

    #[test]
    fn folders_are_laid_out_by_owner_repo_and_number() {
        let folder = folder_for(Path::new("root"), "me/app", 7).unwrap();
        assert_eq!(
            folder,
            Path::new("root").join("me").join("app").join("pr-7")
        );
        assert_eq!(
            note_path(&folder),
            Path::new("root").join("me").join("app").join("pr-7.json")
        );
    }

    #[test]
    fn unsafe_repo_names_cannot_escape_the_root() {
        for bad in ["../x", "me/..", "me/app/../..", "me\\app", "C:/x", ""] {
            assert!(folder_for(Path::new("root"), bad, 1).is_err(), "{bad}");
        }
    }

    #[test]
    fn lists_downloads_newest_first_with_sizes() {
        let root = TempRoot::new("list");
        fake_download(&root.0, "me/app", 1, 100);
        fake_download(&root.0, "me/other", 5, 300);
        // A folder without a note is not ours and must not be listed.
        fs::create_dir_all(root.0.join("me").join("app").join("pr-99")).unwrap();

        let found = list(&root.0);
        assert_eq!(found.len(), 2);
        assert_eq!((found[0].repo.as_str(), found[0].number), ("me/other", 5));
        assert_eq!((found[1].repo.as_str(), found[1].number), ("me/app", 1));
        assert_eq!(found[0].size_bytes, "fn main() {}".len() as u64);
    }

    #[test]
    fn empty_or_missing_root_lists_nothing() {
        let root = TempRoot::new("empty");
        assert!(list(&root.0).is_empty());
        assert!(list(&root.0.join("does-not-exist")).is_empty());
    }

    #[test]
    fn remove_deletes_the_folder_note_and_empty_parents() {
        let root = TempRoot::new("remove");
        let folder = fake_download(&root.0, "me/app", 1, 100);
        // git marks its files read-only; removal must cope with that.
        let locked = folder.join("src").join("main.rs");
        let mut permissions = fs::metadata(&locked).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&locked, permissions).unwrap();

        fs::write(result_path(&folder), "{}").unwrap();
        assert_eq!(head_sha_of(&root.0, "me/app", 1).unwrap(), "abc");

        remove(&root.0, "me/app", 1).unwrap();
        assert!(!folder.exists());
        assert!(!note_path(&folder).exists());
        assert!(!result_path(&folder).exists());
        assert!(!root.0.join("me").exists());
        assert!(root.0.exists());
    }

    #[test]
    fn downloaded_numbers_come_from_the_notes_alone() {
        let root = TempRoot::new("numbers");
        fake_download(&root.0, "me/app", 12, 100);
        fake_download(&root.0, "me/app", 3, 200);
        fake_download(&root.0, "me/other", 9, 300);
        // A folder without a note, and the shared folder, are not downloads.
        fs::create_dir_all(root.0.join("me").join("app").join("pr-99")).unwrap();
        fs::create_dir_all(root.0.join("me").join("app").join(".shared")).unwrap();
        assert_eq!(downloaded_numbers(&root.0, "me/app"), vec![3, 12]);
        assert_eq!(downloaded_numbers(&root.0, "me/none"), Vec::<u64>::new());
        assert_eq!(downloaded_numbers(&root.0, "../bad"), Vec::<u64>::new());
    }

    #[test]
    fn sizes_are_remembered_until_the_folder_is_known_to_change() {
        let root = TempRoot::new("sizes");
        let folder = fake_download(&root.0, "me/app", 1, 100);
        let first = list(&root.0)[0].size_bytes;
        // A change this app didn't make isn't noticed...
        fs::write(folder.join("built.exe"), "12345").unwrap();
        assert_eq!(list(&root.0)[0].size_bytes, first);
        // ...until the app is told the repo's files changed (as after a build).
        forget_repo_sizes(&root.0, "me/app");
        assert_eq!(list(&root.0)[0].size_bytes, first + 5);
    }

    #[test]
    fn shared_files_are_counted_and_removed_safely() {
        let root = TempRoot::new("shared");
        let folder = fake_download(&root.0, "me/app", 1, 100);
        let repo = folder.parent().unwrap();
        let history = history_folder(repo);
        let build = shared_build_folder(&root.0, "me/app").unwrap();
        fs::create_dir_all(&history).unwrap();
        fs::create_dir_all(&build).unwrap();
        fs::write(history.join("HEAD"), "12345").unwrap();
        fs::write(build.join("thing.o"), "1234567").unwrap();

        // The shared folder is not mistaken for a download.
        assert_eq!(list(&root.0).len(), 1);
        assert_eq!(
            shared_usage(&root.0),
            vec![SharedUsage {
                repo: "me/app".into(),
                history_bytes: 5,
                build_bytes: 7
            }]
        );
        // An older download doesn't use the shared build output.
        assert_eq!(shared_build_of(&root.0, "me/app", 1), None);

        // While a download is left, the history it may borrow from stays.
        let said = remove_shared(&root.0, "me/app").unwrap();
        assert!(said.contains("1 download of this repo"), "{said}");
        assert!(history.exists() && !build.exists());

        // Removing the last download keeps the history for the next pull request.
        remove(&root.0, "me/app", 1).unwrap();
        assert!(history.exists());
        assert_eq!(shared_usage(&root.0).len(), 1);
        remove_shared(&root.0, "me/app").unwrap();
        assert!(!root.0.join("me").exists());
        assert!(shared_usage(&root.0).is_empty());
    }

    #[test]
    fn clean_removes_build_leftovers_but_not_the_repo_or_github_builds() {
        let root = TempRoot::new("clean");
        let folder = fake_download(&root.0, "me/app", 1, 100);
        git(&folder, &["init", "-q"]).unwrap();
        fs::write(folder.join(".gitignore"), "target/\n").unwrap();
        git(&folder, &["add", "src", ".gitignore"]).unwrap();
        fs::create_dir_all(folder.join("target")).unwrap();
        fs::write(folder.join("target").join("app.exe"), "x").unwrap();
        fs::write(folder.join("stray.txt"), "x").unwrap();
        fs::create_dir_all(folder.join(".github-builds")).unwrap();
        fs::write(folder.join(".github-builds").join("app.zip"), "x").unwrap();

        assert_eq!(clean(&folder).unwrap(), 2);
        assert!(!folder.join("target").exists() && !folder.join("stray.txt").exists());
        assert!(folder.join("src").join("main.rs").exists());
        assert!(folder.join(".github-builds").join("app.zip").exists());
    }

    #[test]
    fn remove_keeps_other_downloads_of_the_same_repo() {
        let root = TempRoot::new("siblings");
        fake_download(&root.0, "me/app", 1, 100);
        let other = fake_download(&root.0, "me/app", 2, 200);
        remove(&root.0, "me/app", 1).unwrap();
        assert!(other.exists());
        assert_eq!(list(&root.0).len(), 1);
    }

    #[test]
    fn refuses_to_remove_a_folder_it_did_not_create() {
        let root = TempRoot::new("foreign");
        let folder = folder_for(&root.0, "me/app", 3).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("precious.txt"), "keep me").unwrap();

        assert!(remove(&root.0, "me/app", 3).is_err());
        assert!(folder.join("precious.txt").exists());
        assert!(folder_of(&root.0, "me/app", 3).is_err());
    }

    #[test]
    fn refuses_to_download_over_a_folder_it_did_not_create() {
        let root = TempRoot::new("occupied");
        let folder = folder_for(&root.0, "me/app", 4).unwrap();
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("precious.txt"), "keep me").unwrap();

        assert!(download(&root.0, "me/app", 4, None, |_| {}).is_err());
        assert!(folder.join("precious.txt").exists());
    }

    // Downloads a real pull request, updates it, and removes it.
    // Run with: PRTT_TEST_REPO=owner/name PRTT_TEST_PR=12 cargo test -- --ignored live_download
    #[test]
    #[ignore]
    fn live_download_update_and_remove() {
        let repo = std::env::var("PRTT_TEST_REPO").expect("set PRTT_TEST_REPO");
        let number: u64 = std::env::var("PRTT_TEST_PR")
            .expect("set PRTT_TEST_PR")
            .parse()
            .unwrap();
        let root = TempRoot::new("live");

        let first = download(&root.0, &repo, number, None, |m| println!("  {m}")).unwrap();
        println!(
            "downloaded branch {} at {} ({} bytes)",
            first.branch,
            &first.head_sha[..7],
            first.size_bytes
        );
        assert!(!first.branch.is_empty() && first.head_sha.len() == 40 && first.size_bytes > 0);
        assert!(Path::new(&first.path).join(".git").exists());

        // The download borrows from the repo's shared history.
        assert!(first.shared);
        let history = borrowed_history(Path::new(&first.path)).expect("borrows history");
        assert!(history.exists());
        let usage = shared_usage(&root.0);
        assert_eq!(usage.len(), 1);
        assert!(usage[0].history_bytes > 0);
        println!("shared history: {} bytes", usage[0].history_bytes);

        let again = download(&root.0, &repo, number, None, |m| println!("  {m}")).unwrap();
        assert_eq!(again.head_sha, first.head_sha);
        assert_eq!(list(&root.0).len(), 1);
        // Git can still read everything through the borrowed history.
        git(Path::new(&first.path), &["fsck", "--connectivity-only"]).unwrap();
        // A second pull request of the repo reuses the history instead of downloading it.
        if let Ok(second) = std::env::var("PRTT_TEST_PR2") {
            let second: u64 = second.parse().unwrap();
            let said = std::cell::RefCell::new(Vec::new());
            let other = download(&root.0, &repo, second, None, |m| {
                println!("  {m}");
                said.borrow_mut().push(m.to_string());
            })
            .unwrap();
            assert!(said.borrow()[0].starts_with("Checking the repo's shared history"));
            assert_eq!(
                borrowed_history(Path::new(&other.path)),
                Some(history.clone())
            );
            let own = folder_size(&Path::new(&other.path).join(".git"));
            println!("second download keeps {own} bytes of history of its own");
            assert!(own < usage[0].history_bytes / 4);
            git(Path::new(&other.path), &["fsck", "--connectivity-only"]).unwrap();
            remove(&root.0, &repo, second).unwrap();
        }
        // While a download uses the history, only build output can be removed.
        assert!(remove_shared(&root.0, &repo).unwrap().contains("was kept"));
        assert!(history.exists());

        remove(&root.0, &repo, number).unwrap();
        assert!(!Path::new(&first.path).exists());
        assert!(list(&root.0).is_empty());
        // The history stays for the next pull request until it is removed on purpose.
        assert!(history.exists());
        remove_shared(&root.0, &repo).unwrap();
        assert!(!history.exists());
    }

    #[test]
    #[ignore]
    fn live_failed_download_leaves_nothing_behind() {
        let root = TempRoot::new("live-fail");
        let result = download(
            &root.0,
            "kingof9x/this-repo-does-not-exist-xyz",
            1,
            None,
            |_| {},
        );
        assert!(result.is_err());
        assert!(list(&root.0).is_empty());
        assert!(
            !root
                .0
                .join("kingof9x")
                .join("this-repo-does-not-exist-xyz")
                .join("pr-1")
                .exists()
        );
    }
}
