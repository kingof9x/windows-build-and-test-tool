//! Merging a pull request from the app, gated on a passing local build of the exact commit.

use crate::builder::BuildResult;
use crate::github::{gh, is_valid_repo_name};
use serde::{Deserialize, Serialize};

/// Added to the merge commit so GitHub doesn't run its own build for it.
const SKIP_CI: &str = "[skip ci]";

/// How the last local build relates to the pull request's newest commit.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum Readiness {
    /// Built and tested here, and every part passed, for exactly this commit.
    Passed,
    NeverBuilt,
    /// The last local build of this commit did not pass.
    Failed,
    /// The pull request has new commits since the last local build.
    Outdated {
        built_sha: String,
    },
}

pub fn readiness(result: Option<&BuildResult>, head_sha: &str) -> Readiness {
    match result {
        None => Readiness::NeverBuilt,
        Some(result) if result.head_sha != head_sha => Readiness::Outdated {
            built_sha: result.head_sha.clone(),
        },
        Some(result) if result.all_passed => Readiness::Passed,
        Some(_) => Readiness::Failed,
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Method {
    Merge,
    Squash,
    Rebase,
}

impl Method {
    fn flag(self) -> &'static str {
        match self {
            Self::Merge => "--merge",
            Self::Squash => "--squash",
            Self::Rebase => "--rebase",
        }
    }
    /// Rebasing keeps the original commits, so there is no new commit to mark.
    pub fn can_skip_ci(self) -> bool {
        !matches!(self, Self::Rebase)
    }
}

/// What the merge panel needs to know about a pull request.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Info {
    pub readiness: Readiness,
    /// The newest commit, as GitHub reports it right now.
    pub head_sha: String,
    /// The merge types this repo allows.
    pub allowed: Vec<Method>,
    /// Why GitHub can't merge it at the moment (conflicts, draft, closed). None when it can.
    pub blocked: Option<String>,
    pub from_fork: bool,
    /// True for an open draft, which the app can mark ready for review.
    pub is_draft: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrState {
    pub title: String,
    pub state: String,
    pub is_draft: bool,
    pub mergeable: String,
    pub head_ref_oid: String,
    pub head_ref_name: String,
    pub is_cross_repository: bool,
    pub head_repository_owner: Option<Owner>,
}

#[derive(Debug, Deserialize)]
pub struct Owner {
    pub login: String,
}

#[derive(Debug, Deserialize)]
struct RepoSettings {
    #[serde(default)]
    allow_merge_commit: bool,
    #[serde(default)]
    allow_squash_merge: bool,
    #[serde(default)]
    allow_rebase_merge: bool,
}

pub fn parse_pr_state(json: &str) -> Result<PrState, String> {
    serde_json::from_str(json).map_err(|e| format!("Unexpected reply from GitHub: {e}"))
}

/// The merge types a repo allows, in the order the app prefers them.
pub fn parse_allowed(json: &str) -> Result<Vec<Method>, String> {
    let settings: RepoSettings =
        serde_json::from_str(json).map_err(|e| format!("Unexpected reply from GitHub: {e}"))?;
    Ok([
        (settings.allow_squash_merge, Method::Squash),
        (settings.allow_merge_commit, Method::Merge),
        (settings.allow_rebase_merge, Method::Rebase),
    ]
    .into_iter()
    .filter_map(|(allowed, method)| allowed.then_some(method))
    .collect())
}

/// Why this pull request can't be merged right now, in plain words.
pub fn blocked_reason(pr: &PrState) -> Option<String> {
    if pr.state != "OPEN" {
        return Some("This pull request is no longer open.".into());
    }
    if pr.is_draft {
        return Some("This is a draft. Mark it ready for review before merging.".into());
    }
    match pr.mergeable.as_str() {
        "CONFLICTING" => {
            Some("It conflicts with the branch it merges into. Resolve the conflicts first.".into())
        }
        "UNKNOWN" => Some(
            "GitHub is still working out whether it can be merged. Try again in a moment.".into(),
        ),
        _ => None,
    }
}

const PR_STATE_FIELDS: &str =
    "title,state,isDraft,mergeable,headRefOid,headRefName,isCrossRepository,headRepositoryOwner";

fn fetch_pr_state(repo: &str, number: u64) -> Result<PrState, String> {
    if !is_valid_repo_name(repo) {
        return Err(format!("\"{repo}\" is not a valid repo name."));
    }
    let json = gh(&[
        "pr",
        "view",
        &number.to_string(),
        "--repo",
        repo,
        "--json",
        PR_STATE_FIELDS,
    ])?;
    parse_pr_state(&json)
}

/// Looks up everything the merge panel shows. `result` is the last local build, if any.
pub fn info(repo: &str, number: u64, result: Option<&BuildResult>) -> Result<Info, String> {
    let pr = fetch_pr_state(repo, number)?;
    let settings = gh(&["api", &format!("repos/{repo}")])?;
    Ok(Info {
        readiness: readiness(result, &pr.head_ref_oid),
        allowed: parse_allowed(&settings)?,
        blocked: blocked_reason(&pr),
        from_fork: pr.is_cross_repository,
        is_draft: pr.state == "OPEN" && pr.is_draft,
        head_sha: pr.head_ref_oid,
    })
}

/// The exact GitHub CLI arguments that turn a draft into a normal pull request.
pub fn ready_args(repo: &str, number: u64) -> Vec<String> {
    vec![
        "pr".to_string(),
        "ready".to_string(),
        number.to_string(),
        "--repo".to_string(),
        repo.to_string(),
    ]
}

/// What marking a draft ready should do, given the pull request as GitHub reports it now.
#[derive(Debug, PartialEq)]
pub enum ReadyStep {
    /// Ask GitHub to mark it ready.
    Convert,
    /// It already is a normal pull request; nothing to do.
    AlreadyReady,
}

pub fn ready_step(pr: &PrState) -> Result<ReadyStep, String> {
    if pr.state != "OPEN" {
        return Err("This pull request is no longer open.".into());
    }
    Ok(if pr.is_draft {
        ReadyStep::Convert
    } else {
        ReadyStep::AlreadyReady
    })
}

/// Turns a draft into a normal pull request ("ready for review").
pub fn mark_ready(repo: &str, number: u64) -> Result<(), String> {
    let pr = fetch_pr_state(repo, number)?;
    if ready_step(&pr)? == ReadyStep::AlreadyReady {
        return Ok(());
    }
    let args = ready_args(repo, number);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    gh(&args).map(|_| ()).map_err(|problem| {
        if problem.is_empty() {
            "GitHub refused to mark it ready for review.".to_string()
        } else {
            format!("GitHub refused to mark it ready for review: {problem}")
        }
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub repo: String,
    pub number: u64,
    pub method: Method,
    /// Tell GitHub not to build the merge commit, because it was built and tested here.
    pub skip_ci: bool,
    pub delete_branch: bool,
    /// The commit the user was looking at. GitHub refuses the merge if it has moved on.
    pub expected_sha: String,
    /// The user confirmed merging without a passing local build.
    pub allow_unbuilt: bool,
}

fn is_commit_id(text: &str) -> bool {
    (7..=64).contains(&text.len()) && text.chars().all(|c| c.is_ascii_hexdigit())
}

/// Checks the request against the rules, before anything is sent to GitHub.
pub fn check(request: &Request, result: Option<&BuildResult>) -> Result<(), String> {
    if !is_valid_repo_name(&request.repo) {
        return Err(format!("\"{}\" is not a valid repo name.", request.repo));
    }
    if !is_commit_id(&request.expected_sha) {
        return Err("The commit to merge is missing. Reopen the merge panel and try again.".into());
    }
    let ready = readiness(result, &request.expected_sha) == Readiness::Passed;
    if !ready && !request.allow_unbuilt {
        return Err(
            "This commit hasn't passed a build on this computer. Build and test it first, or choose Merge anyway."
                .into(),
        );
    }
    if request.skip_ci && !ready {
        return Err(
            "GitHub's build can only be skipped for a commit that passed a build on this computer."
                .into(),
        );
    }
    if request.skip_ci && !request.method.can_skip_ci() {
        return Err("GitHub's build can't be skipped with a rebase merge.".into());
    }
    Ok(())
}

/// The first line of the merge commit, with the marker that skips GitHub's build.
pub fn skip_ci_subject(method: Method, number: u64, pr: &PrState) -> String {
    let title = pr.title.replace(['\r', '\n'], " ");
    match method {
        Method::Squash | Method::Rebase => format!("{title} (#{number}) {SKIP_CI}"),
        Method::Merge => {
            let owner = pr
                .head_repository_owner
                .as_ref()
                .map_or("unknown", |o| o.login.as_str());
            format!(
                "Merge pull request #{number} from {owner}/{} {SKIP_CI}",
                pr.head_ref_name
            )
        }
    }
}

/// The arguments for `gh pr merge`.
pub fn merge_args(request: &Request, pr: &PrState) -> Vec<String> {
    let mut args = vec![
        "pr".to_string(),
        "merge".to_string(),
        request.number.to_string(),
        "--repo".to_string(),
        request.repo.clone(),
        request.method.flag().to_string(),
        "--match-head-commit".to_string(),
        request.expected_sha.clone(),
    ];
    if request.skip_ci {
        args.push("--subject".to_string());
        args.push(skip_ci_subject(request.method, request.number, pr));
    }
    // A fork's branch belongs to someone else, so it is never deleted.
    if request.delete_branch && !pr.is_cross_repository {
        args.push("--delete-branch".to_string());
    }
    args
}

/// Merges the pull request. `result` is the last local build, if any.
pub fn merge(request: &Request, result: Option<&BuildResult>) -> Result<(), String> {
    check(request, result)?;
    let pr = fetch_pr_state(&request.repo, request.number)?;
    if let Some(reason) = blocked_reason(&pr) {
        return Err(reason);
    }
    if pr.head_ref_oid != request.expected_sha {
        return Err(
            "New commits were pushed to this pull request. Update the download and build again before merging."
                .into(),
        );
    }
    let args = merge_args(request, &pr);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    gh(&args).map(|_| ()).map_err(|problem| {
        if problem.is_empty() {
            "GitHub refused the merge.".to_string()
        } else {
            format!("GitHub refused the merge: {problem}")
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_draft_is_marked_ready_only_when_it_is_an_open_draft() {
        assert_eq!(
            ready_args("me/app", 12),
            vec!["pr", "ready", "12", "--repo", "me/app"]
        );
        assert_eq!(
            ready_step(&pr(&[("isDraft", "true")])),
            Ok(ReadyStep::Convert)
        );
        assert_eq!(ready_step(&pr(&[])), Ok(ReadyStep::AlreadyReady));
        assert!(
            ready_step(&pr(&[("isDraft", "true"), ("state", "\"MERGED\"")]))
                .unwrap_err()
                .contains("no longer open")
        );
    }

    const SHA: &str = "9f9286b262396d7e95a4ae4b23a32def28c19b8b";

    fn build(head_sha: &str, all_passed: bool) -> BuildResult {
        BuildResult {
            repo: "me/app".into(),
            number: 7,
            head_sha: head_sha.into(),
            finished_at: 0,
            all_passed,
            targets: Vec::new(),
        }
    }

    fn pr(json_overrides: &[(&str, &str)]) -> PrState {
        let mut value = serde_json::json!({
            "title": "Add the thing",
            "state": "OPEN",
            "isDraft": false,
            "mergeable": "MERGEABLE",
            "headRefOid": SHA,
            "headRefName": "feature",
            "isCrossRepository": false,
            "headRepositoryOwner": {"login": "me"}
        });
        for (key, raw) in json_overrides {
            value[*key] = serde_json::from_str(raw).unwrap();
        }
        parse_pr_state(&value.to_string()).unwrap()
    }

    fn request(method: Method) -> Request {
        Request {
            repo: "me/app".into(),
            number: 7,
            method,
            skip_ci: false,
            delete_branch: false,
            expected_sha: SHA.into(),
            allow_unbuilt: false,
        }
    }

    #[test]
    fn readiness_compares_the_local_build_with_the_newest_commit() {
        assert_eq!(readiness(None, SHA), Readiness::NeverBuilt);
        assert_eq!(readiness(Some(&build(SHA, true)), SHA), Readiness::Passed);
        assert_eq!(readiness(Some(&build(SHA, false)), SHA), Readiness::Failed);
        // A pass for an older commit doesn't count, even though it passed.
        assert_eq!(
            readiness(Some(&build("0ldc0mm1t", true)), SHA),
            Readiness::Outdated {
                built_sha: "0ldc0mm1t".into()
            }
        );
    }

    #[test]
    fn merging_needs_a_passing_build_or_an_explicit_override() {
        let passed = build(SHA, true);
        let failed = build(SHA, false);
        let old = build("abcdef1", true);
        assert!(check(&request(Method::Squash), Some(&passed)).is_ok());
        for result in [None, Some(&failed), Some(&old)] {
            assert!(check(&request(Method::Squash), result).is_err());
            let anyway = Request {
                allow_unbuilt: true,
                ..request(Method::Squash)
            };
            assert!(check(&anyway, result).is_ok());
        }
    }

    #[test]
    fn skipping_githubs_build_needs_a_local_pass_and_a_new_commit() {
        let passed = build(SHA, true);
        let skip = |method, allow_unbuilt| Request {
            skip_ci: true,
            allow_unbuilt,
            ..request(method)
        };
        assert!(check(&skip(Method::Squash, false), Some(&passed)).is_ok());
        assert!(check(&skip(Method::Merge, false), Some(&passed)).is_ok());
        assert!(check(&skip(Method::Rebase, false), Some(&passed)).is_err());
        // "Merge anyway" never skips GitHub's build: nothing has checked that commit.
        assert!(check(&skip(Method::Squash, true), None).is_err());
        assert!(check(&skip(Method::Squash, true), Some(&build(SHA, false))).is_err());
    }

    #[test]
    fn bad_repo_names_and_commit_ids_are_refused() {
        let passed = build(SHA, true);
        let bad_repo = Request {
            repo: "me/app --admin".into(),
            ..request(Method::Squash)
        };
        assert!(check(&bad_repo, Some(&passed)).is_err());
        for sha in ["", "--admin", "zzzzzzz"] {
            let bad_sha = Request {
                expected_sha: sha.into(),
                allow_unbuilt: true,
                ..request(Method::Squash)
            };
            assert!(check(&bad_sha, None).is_err(), "{sha:?}");
        }
    }

    #[test]
    fn the_merge_is_pinned_to_the_commit_that_was_tested() {
        let args = merge_args(&request(Method::Squash), &pr(&[]));
        assert_eq!(
            args,
            vec![
                "pr",
                "merge",
                "7",
                "--repo",
                "me/app",
                "--squash",
                "--match-head-commit",
                SHA
            ]
        );
    }

    #[test]
    fn skip_ci_marks_the_merge_commit() {
        let skip = |method| Request {
            skip_ci: true,
            ..request(method)
        };
        let args = merge_args(&skip(Method::Squash), &pr(&[]));
        assert_eq!(args[8], "--subject");
        assert_eq!(args[9], "Add the thing (#7) [skip ci]");

        let args = merge_args(&skip(Method::Merge), &pr(&[]));
        assert!(args.contains(&"--merge".to_string()));
        assert_eq!(args[9], "Merge pull request #7 from me/feature [skip ci]");

        // Without the option there is no custom subject at all.
        assert!(!merge_args(&request(Method::Merge), &pr(&[])).contains(&"--subject".to_string()));
    }

    #[test]
    fn a_forks_branch_is_never_deleted() {
        let delete = Request {
            delete_branch: true,
            ..request(Method::Squash)
        };
        assert!(merge_args(&delete, &pr(&[])).contains(&"--delete-branch".to_string()));
        let fork = pr(&[("isCrossRepository", "true")]);
        assert!(!merge_args(&delete, &fork).contains(&"--delete-branch".to_string()));
    }

    #[test]
    fn explains_why_github_cant_merge() {
        assert_eq!(blocked_reason(&pr(&[])), None);
        assert!(
            blocked_reason(&pr(&[("isDraft", "true")]))
                .unwrap()
                .contains("draft")
        );
        assert!(
            blocked_reason(&pr(&[("mergeable", "\"CONFLICTING\"")]))
                .unwrap()
                .contains("conflicts")
        );
        assert!(
            blocked_reason(&pr(&[("state", "\"MERGED\"")]))
                .unwrap()
                .contains("no longer open")
        );
        assert!(blocked_reason(&pr(&[("mergeable", "\"UNKNOWN\"")])).is_some());
    }

    #[test]
    fn lists_only_the_merge_types_the_repo_allows() {
        let all = r#"{"allow_merge_commit":true,"allow_squash_merge":true,"allow_rebase_merge":true,"name":"x"}"#;
        assert_eq!(
            parse_allowed(all).unwrap(),
            vec![Method::Squash, Method::Merge, Method::Rebase]
        );
        let squash_only =
            r#"{"allow_merge_commit":false,"allow_squash_merge":true,"allow_rebase_merge":false}"#;
        assert_eq!(parse_allowed(squash_only).unwrap(), vec![Method::Squash]);
        assert!(parse_allowed("not json").is_err());
    }
}
