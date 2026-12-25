//! Everything the app asks GitHub, done through the GitHub CLI (`gh`).
//!
//! The CLI owns the sign-in, so this app never sees or stores a password or token.

use crate::proc::hidden;
use serde::{Deserialize, Serialize};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Stdio;

const HOST: &str = "github.com";

// ---------- finding gh ----------

/// Finds the GitHub CLI, including a fresh install that isn't on PATH yet.
fn gh_program() -> Option<PathBuf> {
    let on_path = hidden("gh")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    if on_path {
        return Some(PathBuf::from("gh"));
    }
    #[cfg(windows)]
    for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
        if let Some(base) = std::env::var_os(var) {
            let candidate = PathBuf::from(base).join("GitHub CLI").join("gh.exe");
            if candidate.exists() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Runs `gh` and returns what it printed, or its error message.
pub(crate) fn gh(args: &[&str]) -> Result<String, String> {
    gh_in(None, args)
}

/// Runs `gh` inside a folder (for commands that act on a downloaded repo).
pub fn gh_in(dir: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let program = gh_program().ok_or("The GitHub CLI is not installed.")?;
    let mut command = hidden(program);
    if let Some(dir) = dir {
        command.current_dir(dir);
    }
    let output = command
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not start the GitHub CLI: {e}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_string())
    }
}

// ---------- sign-in ----------

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum AuthState {
    /// The GitHub CLI isn't installed yet.
    GhMissing,
    SignedOut,
    SignedIn {
        login: String,
    },
    /// Signed in, but GitHub could not be reached (offline, outage).
    Unreachable {
        message: String,
    },
}

pub fn auth_state() -> AuthState {
    if gh_program().is_none() {
        return AuthState::GhMissing;
    }
    if gh(&["auth", "token", "--hostname", HOST]).is_err() {
        return AuthState::SignedOut;
    }
    match gh(&["api", "user", "--jq", ".login"]) {
        Ok(login) => AuthState::SignedIn {
            login: login.trim().to_string(),
        },
        Err(message) if message.contains("401") => AuthState::SignedOut,
        Err(message) => AuthState::Unreachable { message },
    }
}

/// Installs the GitHub CLI with winget.
#[cfg(windows)]
pub fn install_gh() -> Result<(), String> {
    let output = hidden("winget")
        .args([
            "install",
            "--id",
            "GitHub.cli",
            "--exact",
            "--source",
            "winget",
            "--silent",
            "--accept-source-agreements",
            "--accept-package-agreements",
        ])
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("Could not start winget: {e}"))?;
    if output.status.success() && gh_program().is_some() {
        Ok(())
    } else {
        Err(format!(
            "winget could not install the GitHub CLI.\n{}",
            String::from_utf8_lossy(&output.stdout).trim()
        ))
    }
}

#[cfg(not(windows))]
pub fn install_gh() -> Result<(), String> {
    Err(
        "Install the GitHub CLI with your package manager (for example: sudo apt install gh)."
            .into(),
    )
}

/// Finds a one-time code such as `AB12-CD34` in a line printed by `gh auth login`.
pub fn parse_device_code(line: &str) -> Option<String> {
    line.split_whitespace()
        .map(|word| word.trim_matches(|c: char| !c.is_ascii_alphanumeric()))
        .find(|word| {
            let parts: Vec<&str> = word.split('-').collect();
            parts.len() == 2
                && parts.iter().all(|p| {
                    p.len() == 4
                        && p.chars()
                            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
                })
        })
        .map(str::to_string)
}

/// Starts GitHub's browser sign-in. Calls `on_code` with the one-time code to type in,
/// then waits until the user has approved it in the browser.
pub fn sign_in(on_code: impl Fn(&str)) -> Result<(), String> {
    let program = gh_program().ok_or("The GitHub CLI is not installed.")?;
    let mut child = hidden(program)
        .args([
            "auth",
            "login",
            "--hostname",
            HOST,
            "--git-protocol",
            "https",
            "--web",
            "--scopes",
            "repo,workflow",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Could not start the GitHub CLI: {e}"))?;

    let mut log = String::new();
    if let Some(stderr) = child.stderr.take() {
        for line in BufReader::new(stderr).lines().map_while(Result::ok) {
            if let Some(code) = parse_device_code(&line) {
                on_code(&code);
            }
            log.push_str(&line);
            log.push('\n');
        }
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("Sign-in did not finish.\n{}", log.trim()))
    }
}

// ---------- repos ----------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Repo {
    /// "owner/name"
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub description: Option<String>,
    pub is_private: bool,
    pub is_archived: bool,
    pub is_fork: bool,
    pub default_branch: Option<String>,
    pub pushed_at: Option<String>,
    pub open_prs: u32,
    pub url: String,
}

const REPOS_QUERY: &str = "query($cursor: String) {
  viewer {
    repositories(first: 100, after: $cursor,
                 ownerAffiliations: [OWNER, COLLABORATOR, ORGANIZATION_MEMBER],
                 orderBy: {field: PUSHED_AT, direction: DESC}) {
      pageInfo { hasNextPage endCursor }
      nodes {
        nameWithOwner name url description isPrivate isArchived isFork pushedAt
        owner { login }
        defaultBranchRef { name }
        pullRequests(states: OPEN) { totalCount }
      }
    }
  }
}";

#[derive(Deserialize)]
struct Named {
    name: String,
}
#[derive(Deserialize)]
struct Login {
    login: String,
}
#[derive(Deserialize)]
struct Count {
    #[serde(rename = "totalCount")]
    total_count: u32,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoNode {
    name_with_owner: String,
    name: String,
    url: String,
    description: Option<String>,
    is_private: bool,
    is_archived: bool,
    is_fork: bool,
    pushed_at: Option<String>,
    owner: Login,
    default_branch_ref: Option<Named>,
    pull_requests: Count,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
    end_cursor: Option<String>,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct RepoConnection {
    page_info: PageInfo,
    nodes: Vec<RepoNode>,
}
#[derive(Deserialize)]
struct Viewer {
    repositories: RepoConnection,
}
#[derive(Deserialize)]
struct ViewerData {
    viewer: Viewer,
}
#[derive(Deserialize)]
struct RepoResponse {
    data: ViewerData,
}

/// Reads one page of the repo list. Returns the repos and the cursor for the next page, if any.
pub fn parse_repos_page(json: &str) -> Result<(Vec<Repo>, Option<String>), String> {
    let response: RepoResponse =
        serde_json::from_str(json).map_err(|e| format!("Unexpected reply from GitHub: {e}"))?;
    let connection = response.data.viewer.repositories;
    let repos = connection
        .nodes
        .into_iter()
        .map(|n| Repo {
            full_name: n.name_with_owner,
            owner: n.owner.login,
            name: n.name,
            description: n.description.filter(|d| !d.trim().is_empty()),
            is_private: n.is_private,
            is_archived: n.is_archived,
            is_fork: n.is_fork,
            default_branch: n.default_branch_ref.map(|b| b.name),
            pushed_at: n.pushed_at,
            open_prs: n.pull_requests.total_count,
            url: n.url,
        })
        .collect();
    let next = connection
        .page_info
        .end_cursor
        .filter(|_| connection.page_info.has_next_page);
    Ok((repos, next))
}

/// Every repo the signed-in user can work on, most recently active first.
pub fn list_repos() -> Result<Vec<Repo>, String> {
    let query = format!("query={REPOS_QUERY}");
    let mut all = Vec::new();
    let mut cursor: Option<String> = None;
    // 50 pages = 5,000 repos; a guard against looping forever on a bad reply.
    for _ in 0..50 {
        let cursor_arg = cursor.as_ref().map(|c| format!("cursor={c}"));
        let mut args = vec!["api", "graphql", "-f", &query];
        if let Some(arg) = &cursor_arg {
            args.extend(["-f", arg.as_str()]);
        }
        let (repos, next) = parse_repos_page(&gh(&args)?)?;
        all.extend(repos);
        match next {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }
    Ok(all)
}

// ---------- pull requests ----------

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct PullRequest {
    pub number: u64,
    pub title: String,
    pub author: String,
    /// The branch the changes are on.
    pub head_branch: String,
    /// The branch it would merge into.
    pub base_branch: String,
    pub is_draft: bool,
    /// True when the branch lives in someone else's copy (fork) of the repo.
    pub from_fork: bool,
    pub head_owner: Option<String>,
    /// The newest commit on the pull request.
    pub head_sha: String,
    pub created_at: String,
    pub updated_at: String,
    pub url: String,
    /// "open", "merged" or "closed" (closed without merging).
    pub state: String,
    pub merged_at: Option<String>,
    pub closed_at: Option<String>,
    /// The commit on the main branch that the merge produced.
    pub merge_commit: Option<String>,
}

#[derive(Deserialize)]
struct Oid {
    oid: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PrNode {
    number: u64,
    title: String,
    author: Option<Login>,
    head_ref_name: String,
    base_ref_name: String,
    is_draft: bool,
    is_cross_repository: bool,
    head_repository_owner: Option<Login>,
    head_ref_oid: String,
    created_at: String,
    updated_at: String,
    url: String,
    state: String,
    merged_at: Option<String>,
    closed_at: Option<String>,
    merge_commit: Option<Oid>,
}

const PR_FIELDS: &str = "number,title,author,headRefName,baseRefName,isDraft,isCrossRepository,headRepositoryOwner,headRefOid,createdAt,updatedAt,url,state,mergedAt,closedAt,mergeCommit";

pub fn parse_pull_requests(json: &str) -> Result<Vec<PullRequest>, String> {
    let nodes: Vec<PrNode> =
        serde_json::from_str(json).map_err(|e| format!("Unexpected reply from GitHub: {e}"))?;
    Ok(nodes
        .into_iter()
        .map(|n| PullRequest {
            number: n.number,
            title: n.title,
            // GitHub sends no author when the account was deleted.
            author: n.author.map_or_else(|| "ghost".to_string(), |a| a.login),
            head_branch: n.head_ref_name,
            base_branch: n.base_ref_name,
            is_draft: n.is_draft,
            from_fork: n.is_cross_repository,
            head_owner: n.head_repository_owner.map(|o| o.login),
            head_sha: n.head_ref_oid,
            created_at: n.created_at,
            updated_at: n.updated_at,
            url: n.url,
            state: n.state.to_lowercase(),
            merged_at: n.merged_at,
            closed_at: n.closed_at,
            merge_commit: n.merge_commit.map(|c| c.oid),
        })
        .collect())
}

/// How many merged or closed pull requests are fetched for a repo.
const PAST_LIMIT: &str = "50";

/// The commit a download of this pull request should be taken at: the merge commit for a
/// merged pull request (the repo as it was right after the merge), otherwise None, meaning
/// the pull request's own branch.
pub fn commit_to_download(pr: &PullRequest) -> Option<&str> {
    (pr.state == "merged")
        .then_some(pr.merge_commit.as_deref())
        .flatten()
        .filter(|sha| sha.len() >= 7 && sha.chars().all(|c| c.is_ascii_hexdigit()))
}

/// One pull request, whatever its state.
pub fn pull_request(full_name: &str, number: u64) -> Result<PullRequest, String> {
    if !is_valid_repo_name(full_name) {
        return Err(format!("\"{full_name}\" is not a valid repo name."));
    }
    let json = gh(&[
        "pr",
        "view",
        &number.to_string(),
        "--repo",
        full_name,
        "--json",
        PR_FIELDS,
    ])?;
    parse_pull_requests(&format!("[{json}]"))?
        .pop()
        .ok_or_else(|| "GitHub sent no pull request.".to_string())
}

/// True for "owner/name" made only of characters GitHub allows, so it is safe to pass to gh.
pub fn is_valid_repo_name(full_name: &str) -> bool {
    let ok = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && !part.starts_with('-')
            && part
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
    };
    matches!(full_name.split('/').collect::<Vec<_>>()[..], [owner, name] if ok(owner) && ok(name))
}

/// Pull requests for one repo ("owner/name"), lowest number (oldest) first: every open one,
/// the most recent merged or closed ones, and any in `also` (those with files on this
/// computer) however old they are.
pub fn list_pull_requests(full_name: &str, also: &[u64]) -> Result<Vec<PullRequest>, String> {
    if !is_valid_repo_name(full_name) {
        return Err(format!("\"{full_name}\" is not a valid repo name."));
    }
    // Both questions are asked at once, so the answer takes as long as the slower one.
    // "closed" on GitHub covers both merged and closed without merging.
    let ask = |state: &'static str, limit: &'static str| {
        move || {
            gh(&[
                "pr", "list", "--repo", full_name, "--state", state, "--limit", limit, "--json",
                PR_FIELDS,
            ])
        }
    };
    let (open, past) = std::thread::scope(|scope| {
        let past = scope.spawn(ask("closed", PAST_LIMIT));
        let open = ask("open", "200")();
        (open, past.join())
    });
    let mut prs = parse_pull_requests(&open?)?;
    let past = past.map_err(|_| "Listing closed pull requests stopped unexpectedly.")??;
    prs.extend(parse_pull_requests(&past)?);
    for number in also {
        if !prs.iter().any(|pr| pr.number == *number) {
            // A download whose pull request can't be found is simply not listed here.
            prs.extend(pull_request(full_name, *number).ok());
        }
    }
    prs.sort_by_key(|pr| pr.number);
    prs.dedup_by_key(|pr| pr.number);
    Ok(prs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_one_time_code() {
        assert_eq!(
            parse_device_code("! First copy your one-time code: AB12-CD34").as_deref(),
            Some("AB12-CD34")
        );
        assert_eq!(
            parse_device_code(
                "Open this URL to continue in your web browser: https://github.com/login/device"
            ),
            None
        );
        assert_eq!(parse_device_code("- Waiting for sign-in"), None);
        assert_eq!(parse_device_code(""), None);
    }

    const REPOS_PAGE: &str = r#"{"data":{"viewer":{"repositories":{
      "pageInfo":{"hasNextPage":true,"endCursor":"abc"},
      "nodes":[
        {"nameWithOwner":"me/app","name":"app","url":"https://github.com/me/app","description":"An app",
         "isPrivate":true,"isArchived":false,"isFork":false,"pushedAt":"2026-12-01T10:00:00Z",
         "owner":{"login":"me"},"defaultBranchRef":{"name":"main"},"pullRequests":{"totalCount":3}},
        {"nameWithOwner":"me/empty","name":"empty","url":"https://github.com/me/empty","description":"  ",
         "isPrivate":false,"isArchived":true,"isFork":true,"pushedAt":null,
         "owner":{"login":"me"},"defaultBranchRef":null,"pullRequests":{"totalCount":0}}
      ]}}}}"#;

    #[test]
    fn reads_a_page_of_repos() {
        let (repos, next) = parse_repos_page(REPOS_PAGE).unwrap();
        assert_eq!(next.as_deref(), Some("abc"));
        assert_eq!(repos.len(), 2);
        assert_eq!(repos[0].full_name, "me/app");
        assert_eq!(repos[0].open_prs, 3);
        assert!(repos[0].is_private);
        assert_eq!(repos[0].default_branch.as_deref(), Some("main"));
        // An empty repo has no default branch, and a blank description counts as none.
        assert_eq!(repos[1].default_branch, None);
        assert_eq!(repos[1].description, None);
    }

    #[test]
    fn last_page_has_no_next_cursor() {
        let json = REPOS_PAGE.replace("\"hasNextPage\":true", "\"hasNextPage\":false");
        assert_eq!(parse_repos_page(&json).unwrap().1, None);
    }

    #[test]
    fn bad_reply_is_an_error_not_a_crash() {
        assert!(parse_repos_page("{\"message\":\"Bad credentials\"}").is_err());
        assert!(parse_pull_requests("not json").is_err());
    }

    #[test]
    fn reads_pull_requests() {
        let json = r#"[
          {"number":7,"title":"Fix crash","author":{"login":"me"},"headRefName":"fix/crash","baseRefName":"main",
           "isDraft":false,"isCrossRepository":false,"headRepositoryOwner":{"login":"me"},"headRefOid":"aaa111",
           "state":"OPEN","mergedAt":null,"closedAt":null,"mergeCommit":null,
           "createdAt":"2026-12-01T09:30:00Z","updatedAt":"2026-12-10T08:00:00Z","url":"https://github.com/me/app/pull/7"},
          {"number":9,"title":"Outside change","author":null,"headRefName":"patch-1","baseRefName":"main",
           "isDraft":true,"isCrossRepository":true,"headRepositoryOwner":null,"headRefOid":"bbb222",
           "state":"MERGED","mergedAt":"2026-12-11T08:00:00Z","closedAt":"2026-12-11T08:00:00Z",
           "mergeCommit":{"oid":"a4d7f53a4d7f53a4d7f53a4d7f53a4d7f53a4d7f"},
           "createdAt":"2026-12-05T10:00:00Z","updatedAt":"2026-12-11T08:00:00Z","url":"https://github.com/me/app/pull/9"}
        ]"#;
        let prs = parse_pull_requests(json).unwrap();
        assert_eq!(prs.len(), 2);
        assert_eq!(prs[0].head_branch, "fix/crash");
        assert_eq!(prs[0].base_branch, "main");
        assert_eq!(prs[0].created_at, "2026-12-01T09:30:00Z");
        assert_eq!(prs[0].updated_at, "2026-12-10T08:00:00Z");
        assert!(!prs[0].from_fork);
        assert_eq!(prs[1].author, "ghost");
        assert!(prs[1].from_fork && prs[1].is_draft);

        // An open pull request is downloaded as its own branch.
        assert_eq!(prs[0].state, "open");
        assert_eq!(commit_to_download(&prs[0]), None);
        // A merged one is downloaded as the repo was right after the merge.
        assert_eq!(prs[1].state, "merged");
        assert_eq!(prs[1].merged_at.as_deref(), Some("2026-12-11T08:00:00Z"));
        assert_eq!(
            commit_to_download(&prs[1]),
            Some("a4d7f53a4d7f53a4d7f53a4d7f53a4d7f53a4d7f")
        );
        // Closed without merging has no merge to go back to, and odd text is never passed on.
        let mut closed = prs[1].clone();
        closed.state = "closed".into();
        assert_eq!(commit_to_download(&closed), None);
        let mut odd = prs[1].clone();
        odd.merge_commit = Some("--upload-pack=x".into());
        assert_eq!(commit_to_download(&odd), None);
    }

    #[test]
    fn rejects_unsafe_repo_names() {
        assert!(is_valid_repo_name("kingof9x/windows-build-and-test-tool"));
        assert!(is_valid_repo_name("me/Omarchy-plugins-and-mods."));
        assert!(!is_valid_repo_name("me"));
        assert!(!is_valid_repo_name("me/app/extra"));
        assert!(!is_valid_repo_name("me/--web"));
        assert!(!is_valid_repo_name("me/app name"));
        assert!(!is_valid_repo_name("/app"));
        assert!(!is_valid_repo_name("me/.."));
        assert!(!is_valid_repo_name("../app"));
    }

    // These talk to the real GitHub account signed in on this machine.
    // Run with: cargo test -- --ignored
    #[test]
    #[ignore]
    fn live_signed_in_and_lists_repos_and_prs() {
        let AuthState::SignedIn { login } = auth_state() else {
            panic!("not signed in to the GitHub CLI");
        };
        assert!(!login.is_empty());
        let repos = list_repos().unwrap();
        assert!(!repos.is_empty());
        println!("signed in as {login}; {} repos", repos.len());
        let with_prs = repos
            .iter()
            .find(|r| r.open_prs > 0)
            .expect("no repo with open PRs");
        let prs = list_pull_requests(&with_prs.full_name, &[]).unwrap();
        println!(
            "{}: {} open PRs (repo list said {})",
            with_prs.full_name,
            prs.len(),
            with_prs.open_prs
        );
        assert_eq!(prs.len() as u32, with_prs.open_prs.min(200));
        for pr in prs.iter().take(3) {
            println!(
                "  #{} {} [{} -> {}]",
                pr.number, pr.title, pr.head_branch, pr.base_branch
            );
        }
    }
}
