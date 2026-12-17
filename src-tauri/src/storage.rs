//! Build artifacts stored on GitHub: how much each repo holds, bulk delete, and downloading
//! the files GitHub built for a pull request.

use crate::github::{gh, is_valid_repo_name};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Artifact {
    pub id: u64,
    pub name: String,
    pub size_bytes: u64,
    /// When it was made, in seconds since 1970 (0 if GitHub's date couldn't be read).
    pub created_secs: u64,
    /// Expired artifacts are already deleted by GitHub and no longer count against the quota.
    pub expired: bool,
    pub branch: Option<String>,
    pub head_sha: Option<String>,
    /// The GitHub build that produced it.
    pub run_id: Option<u64>,
}

#[derive(Deserialize)]
struct RawArtifact {
    id: u64,
    name: String,
    #[serde(default)]
    size_in_bytes: u64,
    #[serde(default)]
    created_at: Option<String>,
    #[serde(default)]
    expired: bool,
    #[serde(default)]
    workflow_run: Option<RawRun>,
}

#[derive(Deserialize)]
struct RawRun {
    id: Option<u64>,
    head_branch: Option<String>,
    head_sha: Option<String>,
}

/// Seconds since 1970 for a GitHub timestamp such as "2026-12-01T00:56:24Z".
pub fn parse_timestamp(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    if bytes.len() < 19 || bytes[4] != b'-' || bytes[7] != b'-' || bytes[10] != b'T' {
        return None;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    // Days since 1970-01-01 (the standard "days from civil" calculation).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let year_of_era = y.rem_euclid(400);
    let shifted_month = (month + 9) % 12;
    let day_of_year = (153 * shifted_month + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second).ok()
}

/// Reads the artifact list GitHub sends: one JSON object per line.
pub fn parse_artifacts(lines: &str) -> Result<Vec<Artifact>, String> {
    lines
        .lines()
        .filter(|line| !line.trim().is_empty())
        .map(|line| {
            let raw: RawArtifact = serde_json::from_str(line)
                .map_err(|e| format!("Unexpected reply from GitHub: {e}"))?;
            let run = raw.workflow_run;
            Ok(Artifact {
                id: raw.id,
                name: raw.name,
                size_bytes: raw.size_in_bytes,
                created_secs: raw
                    .created_at
                    .as_deref()
                    .and_then(parse_timestamp)
                    .unwrap_or(0),
                expired: raw.expired,
                branch: run.as_ref().and_then(|r| r.head_branch.clone()),
                head_sha: run.as_ref().and_then(|r| r.head_sha.clone()),
                run_id: run.as_ref().and_then(|r| r.id),
            })
        })
        .collect()
}

fn check_repo(repo: &str) -> Result<(), String> {
    if is_valid_repo_name(repo) {
        Ok(())
    } else {
        Err(format!("\"{repo}\" is not a valid repo name."))
    }
}

/// Every artifact a repo holds, newest first.
pub fn list_artifacts(repo: &str) -> Result<Vec<Artifact>, String> {
    check_repo(repo)?;
    let lines = gh(&[
        "api",
        &format!("repos/{repo}/actions/artifacts?per_page=100"),
        "--paginate",
        "--jq",
        ".artifacts[]",
    ])?;
    let mut artifacts = parse_artifacts(&lines)?;
    artifacts.sort_by_key(|a| std::cmp::Reverse(a.created_secs));
    Ok(artifacts)
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RepoUsage {
    pub repo: String,
    /// Artifacts still taking up space.
    pub count: usize,
    pub size_bytes: u64,
    /// Seconds since 1970; 0 when there are none.
    pub oldest_secs: u64,
    pub newest_secs: u64,
    /// Set when the repo couldn't be checked.
    pub error: Option<String>,
}

pub fn summarize(repo: &str, artifacts: &[Artifact]) -> RepoUsage {
    let live: Vec<&Artifact> = artifacts.iter().filter(|a| !a.expired).collect();
    RepoUsage {
        repo: repo.to_string(),
        count: live.len(),
        size_bytes: live.iter().map(|a| a.size_bytes).sum(),
        oldest_secs: live.iter().map(|a| a.created_secs).min().unwrap_or(0),
        newest_secs: live.iter().map(|a| a.created_secs).max().unwrap_or(0),
        error: None,
    }
}

/// Checks several repos at once (a few at a time, so GitHub isn't flooded).
/// `on_done` is called as each repo finishes.
pub fn scan(repos: &[String], on_done: &(dyn Fn(&RepoUsage) + Sync)) -> Vec<RepoUsage> {
    let mut all = Vec::new();
    for batch in repos.chunks(6) {
        let results: Vec<RepoUsage> = std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|repo| {
                    scope.spawn(move || {
                        let usage = match list_artifacts(repo) {
                            Ok(artifacts) => summarize(repo, &artifacts),
                            Err(problem) => RepoUsage {
                                error: Some(problem),
                                ..summarize(repo, &[])
                            },
                        };
                        on_done(&usage);
                        usage
                    })
                })
                .collect();
            handles
                .into_iter()
                .filter_map(|handle| handle.join().ok())
                .collect()
        });
        all.extend(results);
    }
    all.sort_by_key(|u| std::cmp::Reverse(u.size_bytes));
    all
}

/// The artifacts a delete would remove: every live one, or only those at least
/// `older_than_days` old.
pub fn select_for_delete(
    artifacts: &[Artifact],
    older_than_days: Option<u32>,
    now_secs: u64,
) -> Vec<&Artifact> {
    let cutoff = older_than_days.map(|days| now_secs.saturating_sub(u64::from(days) * 86_400));
    artifacts
        .iter()
        .filter(|a| !a.expired)
        .filter(|a| match cutoff {
            // An artifact with an unreadable date is never treated as old.
            Some(cutoff) => a.created_secs > 0 && a.created_secs <= cutoff,
            None => true,
        })
        .collect()
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DeleteReport {
    pub deleted: usize,
    pub freed_bytes: u64,
    /// One message per artifact that couldn't be deleted.
    pub failed: Vec<String>,
}

/// Deletes a repo's artifacts (all, or only old ones). The list is read fresh from GitHub,
/// so only artifacts that really belong to this repo can be deleted.
pub fn delete(
    repo: &str,
    older_than_days: Option<u32>,
    now_secs: u64,
    on_progress: &dyn Fn(usize, usize),
) -> Result<DeleteReport, String> {
    let artifacts = list_artifacts(repo)?;
    let chosen = select_for_delete(&artifacts, older_than_days, now_secs);
    let mut report = DeleteReport {
        deleted: 0,
        freed_bytes: 0,
        failed: Vec::new(),
    };
    for (index, artifact) in chosen.iter().enumerate() {
        on_progress(index, chosen.len());
        let path = format!("repos/{repo}/actions/artifacts/{}", artifact.id);
        match gh(&["api", "--method", "DELETE", &path]) {
            Ok(_) => {
                report.deleted += 1;
                report.freed_bytes += artifact.size_bytes;
            }
            Err(problem) => report.failed.push(format!("{}: {problem}", artifact.name)),
        }
    }
    on_progress(chosen.len(), chosen.len());
    Ok(report)
}

// ---------- GitHub's own builds of a pull request ----------

/// The files GitHub built for one commit, newest first.
pub fn builds_for_commit(repo: &str, head_sha: &str) -> Result<Vec<Artifact>, String> {
    Ok(list_artifacts(repo)?
        .into_iter()
        .filter(|a| !a.expired && a.head_sha.as_deref() == Some(head_sha))
        .collect())
}

/// A folder name that is safe on every system, made from an artifact name.
pub fn safe_folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('.');
    if trimmed.is_empty() {
        "build".to_string()
    } else {
        trimmed.to_string()
    }
}

/// Where GitHub's builds are kept inside a downloaded pull request.
pub const BUILDS_FOLDER: &str = ".github-builds";

/// Downloads one of GitHub's builds into the pull request's folder and returns where it went.
pub fn download_build(
    repo: &str,
    head_sha: &str,
    artifact_id: u64,
    pr_folder: &Path,
) -> Result<PathBuf, String> {
    let artifact = builds_for_commit(repo, head_sha)?
        .into_iter()
        .find(|a| a.id == artifact_id)
        .ok_or("That build is no longer available on GitHub.")?;
    let run_id = artifact
        .run_id
        .ok_or("GitHub didn't say which build produced this file.")?;
    let target = pr_folder
        .join(BUILDS_FOLDER)
        .join(safe_folder_name(&artifact.name));
    // Start clean so files from an older download of the same build don't linger.
    let _ = std::fs::remove_dir_all(&target);
    std::fs::create_dir_all(&target).map_err(|e| format!("Could not create the folder: {e}"))?;
    gh(&[
        "run",
        "download",
        &run_id.to_string(),
        "--repo",
        repo,
        "--name",
        &artifact.name,
        "--dir",
        &target.to_string_lossy(),
    ])?;
    Ok(target)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;

    fn artifact(id: u64, age_days: u64, size: u64, now: u64) -> Artifact {
        Artifact {
            id,
            name: format!("build-{id}"),
            size_bytes: size,
            created_secs: now - age_days * DAY,
            expired: false,
            branch: None,
            head_sha: None,
            run_id: None,
        }
    }

    #[test]
    fn reads_github_timestamps() {
        assert_eq!(parse_timestamp("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_timestamp("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(parse_timestamp("2024-02-29T12:30:15Z"), Some(1_709_209_815));
        assert_eq!(parse_timestamp("2026-12-01T00:56:24Z"), Some(1_796_086_584));
        for bad in [
            "",
            "yesterday",
            "2026-13-01T00:00:00Z",
            "2026/12/01 00:00:00",
        ] {
            assert_eq!(parse_timestamp(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn reads_the_artifact_list() {
        let lines = concat!(
            r#"{"id":11,"name":"app-windows","size_in_bytes":2048,"created_at":"2026-12-01T00:56:24Z","expired":false,"workflow_run":{"id":99,"head_branch":"main","head_sha":"abc123"}}"#,
            "\n",
            r#"{"id":12,"name":"old","size_in_bytes":5,"created_at":"2026-01-01T00:00:00Z","expired":true,"workflow_run":null}"#,
            "\n"
        );
        let artifacts = parse_artifacts(lines).unwrap();
        assert_eq!(artifacts.len(), 2);
        assert_eq!(artifacts[0].id, 11);
        assert_eq!(artifacts[0].size_bytes, 2048);
        assert_eq!(artifacts[0].created_secs, 1_796_086_584);
        assert_eq!(artifacts[0].head_sha.as_deref(), Some("abc123"));
        assert_eq!(artifacts[0].run_id, Some(99));
        assert!(artifacts[1].expired);
        assert_eq!(artifacts[1].run_id, None);
        assert!(parse_artifacts("").unwrap().is_empty());
        assert!(parse_artifacts("not json").is_err());
    }

    #[test]
    fn usage_counts_only_artifacts_that_still_take_space() {
        let now = 2_000_000_000;
        let mut gone = artifact(3, 90, 1000, now);
        gone.expired = true;
        let usage = summarize(
            "me/app",
            &[artifact(1, 2, 100, now), artifact(2, 30, 50, now), gone],
        );
        assert_eq!(usage.count, 2);
        assert_eq!(usage.size_bytes, 150);
        assert_eq!(usage.oldest_secs, now - 30 * DAY);
        assert_eq!(usage.newest_secs, now - 2 * DAY);
        assert_eq!(summarize("me/app", &[]).count, 0);
    }

    #[test]
    fn delete_by_age_keeps_recent_artifacts() {
        let now = 2_000_000_000;
        let mut expired = artifact(4, 400, 1, now);
        expired.expired = true;
        let mut undated = artifact(5, 0, 1, now);
        undated.created_secs = 0;
        let artifacts = vec![
            artifact(1, 1, 10, now),
            artifact(2, 7, 10, now),
            artifact(3, 30, 10, now),
            expired,
            undated,
        ];
        let ids = |days| -> Vec<u64> {
            select_for_delete(&artifacts, days, now)
                .iter()
                .map(|a| a.id)
                .collect()
        };
        // Exactly 7 days old counts as "older than 7 days"; 1 day old does not.
        assert_eq!(ids(Some(7)), vec![2, 3]);
        assert_eq!(ids(Some(60)), Vec::<u64>::new());
        // "Delete all" takes everything that still exists, including the undated one.
        assert_eq!(ids(None), vec![1, 2, 3, 5]);
        assert_eq!(ids(Some(0)), vec![1, 2, 3]);
    }

    #[test]
    fn artifact_names_become_safe_folder_names() {
        assert_eq!(
            safe_folder_name("app-windows_x64.zip"),
            "app-windows_x64.zip"
        );
        assert_eq!(
            safe_folder_name("me~app~YM3UDU.dockerbuild"),
            "me_app_YM3UDU.dockerbuild"
        );
        assert_eq!(safe_folder_name("../../evil"), "_.._evil");
        assert_eq!(safe_folder_name(".."), "build");
        assert_eq!(safe_folder_name("a b/c\\d:e"), "a_b_c_d_e");
    }

    #[test]
    fn bad_repo_names_never_reach_github() {
        assert!(list_artifacts("me/app --paginate").is_err());
        assert!(delete("../x", None, 0, &|_, _| {}).is_err());
    }
}
