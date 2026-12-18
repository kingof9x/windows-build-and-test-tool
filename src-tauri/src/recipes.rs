//! Recipes: saved instructions for setting up, building and testing one kind of project.
//!
//! Claude Code writes a recipe the first time it looks at a project. The recipe also says which
//! files identify that kind of project, so the app can reuse it for other repos without asking
//! Claude again.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn one() -> u32 {
    1
}
fn dot() -> String {
    ".".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Recipe {
    #[serde(default = "one")]
    pub schema: u32,
    /// Short lowercase name used as the file name, e.g. "rust-tauri-app".
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub summary: String,
    /// Which files identify this kind of project.
    #[serde(default, rename = "match")]
    pub matches: Match,
    #[serde(default)]
    pub tools: Vec<Tool>,
    pub targets: Vec<Target>,
    #[serde(default)]
    pub notes: String,
    /// "claude" or "edited".
    #[serde(default)]
    pub source: String,
    /// The repo ("owner/name") Claude was looking at when it wrote this.
    #[serde(default)]
    pub created_from: Option<String>,
    #[serde(default)]
    pub updated_at: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Match {
    /// Every one of these must exist. Paths from the repo root; `*` matches within one name.
    #[serde(default)]
    pub all_files: Vec<String>,
    /// If not empty, at least one of these must exist too.
    #[serde(default)]
    pub any_files: Vec<String>,
}

/// A program that must be installed before the project can be built.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Tool {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub purpose: String,
    /// A command that succeeds when the tool is already installed, e.g. "cargo --version".
    pub check: String,
    /// The winget package to install, e.g. "Rustlang.Rustup".
    #[serde(default)]
    pub winget_id: Option<String>,
    /// Extra options passed through to the tool's own installer.
    #[serde(default)]
    pub winget_override: Option<String>,
    /// What to tell the user when the tool can't be installed automatically.
    #[serde(default)]
    pub manual_install: Option<String>,
    /// What the user has to do once by hand after installing before the tool is ready,
    /// e.g. "Open Android Studio once and finish its setup wizard".
    #[serde(default)]
    pub setup_hint: Option<String>,
    /// Settings (environment variables) this recipe's commands need to find the tool, e.g.
    /// ANDROID_HOME. Values may refer to others as %NAME%. One the user has already set on
    /// the computer is never replaced.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Commands to run once after installing.
    #[serde(default)]
    pub after_install: Vec<String>,
    /// Commands to run before uninstalling.
    #[serde(default)]
    pub before_uninstall: Vec<String>,
    /// Folders the tool leaves behind after uninstalling (may start with ~ for the home folder).
    #[serde(default)]
    pub leftovers: Vec<String>,
}

/// One thing that can be built from the project (a desktop app, an Android app, a library…).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Target {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Folder inside the repo where the commands run.
    #[serde(default = "dot")]
    pub working_dir: String,
    /// Ids of the tools this target needs.
    #[serde(default)]
    pub tools: Vec<String>,
    /// Commands that fetch dependencies.
    #[serde(default)]
    pub setup: Vec<String>,
    /// May be empty for projects that need no build step (scripts, test-only parts).
    #[serde(default)]
    pub build: Vec<String>,
    #[serde(default)]
    pub test: Vec<String>,
    /// Command that starts the built app, if there is one.
    #[serde(default)]
    pub run: Option<String>,
    /// For a part that is a website: the address on this computer to open once it is running.
    #[serde(default)]
    pub url: Option<String>,
    /// A short note on how to use the running app (where to sign in, what to look at).
    #[serde(default)]
    pub run_note: Option<String>,
    /// Where the built app ends up, relative to the repo root.
    #[serde(default)]
    pub output: Option<String>,
    /// Whether this target is ticked by default.
    #[serde(default)]
    pub default: bool,
}

// ---------- checking a recipe makes sense ----------

/// Settings a recipe may not touch: Windows and every program rely on them.
const RESERVED_SETTINGS: [&str; 14] = [
    "PATH",
    "PATHEXT",
    "COMSPEC",
    "SYSTEMROOT",
    "SYSTEMDRIVE",
    "WINDIR",
    "TEMP",
    "TMP",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "APPDATA",
    "LOCALAPPDATA",
    "PROGRAMDATA",
];

fn is_slug(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 60
        && !text.starts_with('-')
        && text
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn is_winget_id(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphanumeric())
        && text.len() <= 120
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_' | '+'))
}

/// True for a path that stays inside the repo: relative, forward slashes, no "..".
fn is_safe_relative(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && !path.contains(':')
        && path.split('/').all(|part| !part.is_empty() && part != "..")
}

fn check_commands(what: &str, commands: &[String]) -> Result<(), String> {
    for command in commands {
        if command.trim().is_empty() {
            return Err(format!("{what} has an empty command."));
        }
        if command.contains('\n') || command.contains('\r') {
            return Err(format!("{what} has a command that spans several lines."));
        }
    }
    Ok(())
}

/// Explains what is wrong with a recipe, in plain words, or returns Ok.
pub fn validate(recipe: &Recipe) -> Result<(), String> {
    if recipe.schema != 1 {
        return Err(format!(
            "This recipe uses format version {}, which this app doesn't understand.",
            recipe.schema
        ));
    }
    if !is_slug(&recipe.id) {
        return Err("The recipe id must be lowercase letters, numbers and dashes (for example \"rust-tauri-app\").".into());
    }
    if recipe.name.trim().is_empty() {
        return Err("The recipe needs a name.".into());
    }
    for pattern in recipe
        .matches
        .all_files
        .iter()
        .chain(&recipe.matches.any_files)
    {
        if !is_safe_relative(pattern) {
            return Err(format!(
                "\"{pattern}\" is not a valid file pattern. Use paths inside the repo, like \"src/Cargo.toml\"."
            ));
        }
    }

    let mut tool_ids = Vec::new();
    for tool in &recipe.tools {
        if !is_slug(&tool.id) {
            return Err(format!(
                "Tool id \"{}\" must be lowercase letters, numbers and dashes.",
                tool.id
            ));
        }
        if tool_ids.contains(&&tool.id) {
            return Err(format!("Two tools share the id \"{}\".", tool.id));
        }
        tool_ids.push(&tool.id);
        let what = format!("Tool \"{}\"", tool.id);
        if tool.name.trim().is_empty() {
            return Err(format!("{what} needs a name."));
        }
        check_commands(&what, std::slice::from_ref(&tool.check))?;
        check_commands(&what, &tool.after_install)?;
        check_commands(&what, &tool.before_uninstall)?;
        match &tool.winget_id {
            Some(id) if !is_winget_id(id) => {
                return Err(format!(
                    "{what}: \"{id}\" is not a valid winget package id."
                ));
            }
            None if tool
                .manual_install
                .as_deref()
                .unwrap_or("")
                .trim()
                .is_empty() =>
            {
                return Err(format!(
                    "{what} needs either a winget package id or manual install instructions."
                ));
            }
            _ => {}
        }
        if tool
            .winget_override
            .as_deref()
            .is_some_and(|o| o.contains('\n') || o.contains('"'))
        {
            return Err(format!(
                "{what}: installer options can't contain quotes or line breaks."
            ));
        }
        for (name, value) in &tool.env {
            let plain_name = !name.is_empty()
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
            if !plain_name {
                return Err(format!(
                    "{what}: the setting name \"{name}\" must be letters, numbers and underscores."
                ));
            }
            if RESERVED_SETTINGS.contains(&name.to_uppercase().as_str()) {
                return Err(format!(
                    "{what}: the setting \"{name}\" belongs to Windows and can't be changed by a recipe."
                ));
            }
            if value.trim().is_empty()
                || value.chars().count() > 500
                || value.chars().any(|c| c.is_control())
            {
                return Err(format!(
                    "{what}: the setting \"{name}\" needs a value on one line."
                ));
            }
        }
        for leftover in &tool.leftovers {
            let inside_home = leftover.strip_prefix("~/").is_some_and(is_safe_relative);
            if !inside_home {
                return Err(format!(
                    "{what}: leftover folder \"{leftover}\" must be inside the home folder, written like \"~/.cargo\"."
                ));
            }
        }
    }

    if recipe.targets.is_empty() {
        return Err("The recipe needs at least one thing to build.".into());
    }
    let mut target_ids = Vec::new();
    for target in &recipe.targets {
        if !is_slug(&target.id) {
            return Err(format!(
                "Build target id \"{}\" must be lowercase letters, numbers and dashes.",
                target.id
            ));
        }
        if target_ids.contains(&&target.id) {
            return Err(format!("Two build targets share the id \"{}\".", target.id));
        }
        target_ids.push(&target.id);
        let what = format!("Build target \"{}\"", target.id);
        if target.name.trim().is_empty() {
            return Err(format!("{what} needs a name."));
        }
        if target.working_dir != "." && !is_safe_relative(&target.working_dir) {
            return Err(format!(
                "{what}: the folder \"{}\" must be inside the repo.",
                target.working_dir
            ));
        }
        if target.build.is_empty() && target.test.is_empty() {
            return Err(format!("{what} needs at least one build or test command."));
        }
        check_commands(&what, &target.setup)?;
        check_commands(&what, &target.build)?;
        check_commands(&what, &target.test)?;
        if let Some(run) = &target.run {
            check_commands(&what, std::slice::from_ref(run))?;
        }
        if let Some(url) = &target.url {
            if target.run.is_none() {
                return Err(format!(
                    "{what} has an address to open but no command that starts it."
                ));
            }
            if crate::apps::local_address(url).is_none() {
                return Err(format!(
                    "{what}: the address \"{url}\" must be on this computer, written like \"http://127.0.0.1:3000/\"."
                ));
            }
        }
        if target
            .run_note
            .as_ref()
            .is_some_and(|n| n.chars().count() > 600)
        {
            return Err(format!("{what}: the note on how to use it is too long."));
        }
        if let Some(missing) = target.tools.iter().find(|id| !tool_ids.contains(id)) {
            return Err(format!(
                "{what} needs a tool \"{missing}\" that isn't listed in the recipe."
            ));
        }
    }
    Ok(())
}

// ---------- matching a recipe to a project folder ----------

/// Matches a name against a pattern where `*` stands for any run of characters. Ignores case.
pub(crate) fn wildcard_match(pattern: &str, name: &str) -> bool {
    let pattern = pattern.to_lowercase();
    let name = name.to_lowercase();
    let pieces: Vec<&str> = pattern.split('*').collect();
    if pieces.len() == 1 {
        return pattern == name;
    }
    let (first, last) = (pieces[0], pieces[pieces.len() - 1]);
    if !name.starts_with(first) || name.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &name[first.len()..name.len() - last.len()];
    if !name[first.len()..].ends_with(last) {
        return false;
    }
    for piece in &pieces[1..pieces.len() - 1] {
        match rest.find(piece) {
            Some(at) => rest = &rest[at + piece.len()..],
            None => return false,
        }
    }
    true
}

/// True if something in `folder` matches the pattern (e.g. "src-tauri/Cargo.toml", "*.sln").
fn pattern_exists(folder: &Path, pattern: &str) -> bool {
    if !is_safe_relative(pattern) {
        return false;
    }
    let (segment, rest) = match pattern.split_once('/') {
        Some((segment, rest)) => (segment, Some(rest)),
        None => (pattern, None),
    };
    let candidates: Vec<PathBuf> = if segment.contains('*') {
        fs::read_dir(folder)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| wildcard_match(segment, &e.file_name().to_string_lossy()))
                    .map(|e| e.path())
                    .collect()
            })
            .unwrap_or_default()
    } else {
        vec![folder.join(segment)]
    };
    candidates.iter().any(|path| match rest {
        Some(rest) => path.is_dir() && pattern_exists(path, rest),
        None => path.exists(),
    })
}

/// How well a recipe fits a folder. None means it doesn't fit. Higher is more specific.
fn match_score(recipe: &Recipe, folder: &Path) -> Option<usize> {
    let rules = &recipe.matches;
    if rules.all_files.is_empty() && rules.any_files.is_empty() {
        return None;
    }
    let all = rules.all_files.iter().all(|p| pattern_exists(folder, p));
    let any =
        rules.any_files.is_empty() || rules.any_files.iter().any(|p| pattern_exists(folder, p));
    (all && any).then(|| rules.all_files.len() * 2 + usize::from(!rules.any_files.is_empty()))
}

// ---------- saving recipes ----------

/// Why a recipe was chosen for a repo.
#[derive(Debug, Clone, Copy, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum MatchReason {
    /// Claude wrote it for this repo, or the user picked it.
    Assigned,
    /// The repo contains the files the recipe looks for.
    Files,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct RecipeMatch {
    pub recipe: Recipe,
    pub reason: MatchReason,
}

/// Recipes saved on disk: one JSON file each, plus a list of which repo uses which recipe.
pub struct Store {
    dir: PathBuf,
}

impl Store {
    pub fn new(app_data: &Path) -> Self {
        Self {
            dir: app_data.join("recipes"),
        }
    }

    fn recipe_path(&self, id: &str) -> PathBuf {
        self.dir.join(format!("{id}.json"))
    }

    fn assignments_path(&self) -> PathBuf {
        self.dir.join("_assignments.json")
    }

    fn assignments(&self) -> BTreeMap<String, String> {
        fs::read_to_string(self.assignments_path())
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default()
    }

    fn write_assignments(&self, assignments: &BTreeMap<String, String>) -> Result<(), String> {
        fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let json = serde_json::to_string_pretty(assignments).map_err(|e| e.to_string())?;
        fs::write(self.assignments_path(), json).map_err(|e| format!("Could not save: {e}"))
    }

    pub fn get(&self, id: &str) -> Option<Recipe> {
        if !is_slug(id) {
            return None;
        }
        serde_json::from_str(&fs::read_to_string(self.recipe_path(id)).ok()?).ok()
    }

    /// Every saved recipe, by name.
    pub fn list(&self) -> Vec<Recipe> {
        let mut recipes: Vec<Recipe> = fs::read_dir(&self.dir)
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|e| !e.file_name().to_string_lossy().starts_with('_'))
                    .filter_map(|e| serde_json::from_str(&fs::read_to_string(e.path()).ok()?).ok())
                    .collect()
            })
            .unwrap_or_default();
        recipes.sort_by_key(|r| r.name.to_lowercase());
        recipes
    }

    /// Checks and saves a recipe, replacing any recipe with the same id.
    pub fn save(&self, mut recipe: Recipe) -> Result<Recipe, String> {
        validate(&recipe)?;
        recipe.updated_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        fs::create_dir_all(&self.dir)
            .map_err(|e| format!("Could not create {}: {e}", self.dir.display()))?;
        let json = serde_json::to_string_pretty(&recipe).map_err(|e| e.to_string())?;
        fs::write(self.recipe_path(&recipe.id), json)
            .map_err(|e| format!("Could not save the recipe: {e}"))?;
        Ok(recipe)
    }

    /// Saves a recipe Claude just wrote for `repo` and makes that repo use it.
    /// If another repo's recipe already has the same id, this one gets a new id instead of
    /// overwriting it.
    pub fn save_from_claude(&self, mut recipe: Recipe, repo: &str) -> Result<Recipe, String> {
        recipe.source = "claude".into();
        recipe.created_from = Some(repo.to_string());
        validate(&recipe)?;
        let base = recipe.id.clone();
        let mut attempt = 1;
        while self
            .get(&recipe.id)
            .is_some_and(|existing| existing.created_from.as_deref() != Some(repo))
        {
            attempt += 1;
            recipe.id = format!("{base}-{attempt}");
        }
        let saved = self.save(recipe)?;
        self.assign(repo, &saved.id)?;
        Ok(saved)
    }

    pub fn assign(&self, repo: &str, id: &str) -> Result<(), String> {
        let mut assignments = self.assignments();
        assignments.insert(repo.to_string(), id.to_string());
        self.write_assignments(&assignments)
    }

    pub fn delete(&self, id: &str) -> Result<(), String> {
        if !is_slug(id) {
            return Err("That is not a valid recipe id.".into());
        }
        match fs::remove_file(self.recipe_path(id)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("Could not delete the recipe: {e}")),
        }
        let mut assignments = self.assignments();
        let before = assignments.len();
        assignments.retain(|_, assigned| assigned != id);
        if assignments.len() != before {
            self.write_assignments(&assignments)?;
        }
        Ok(())
    }

    /// The recipe to use for a repo whose code is in `folder`, if any.
    pub fn find_for(&self, repo: &str, folder: &Path) -> Option<RecipeMatch> {
        if let Some(recipe) = self.assignments().get(repo).and_then(|id| self.get(id)) {
            return Some(RecipeMatch {
                recipe,
                reason: MatchReason::Assigned,
            });
        }
        self.list()
            .into_iter()
            .filter_map(|recipe| match_score(&recipe, folder).map(|score| (score, recipe)))
            // Most specific wins; on a tie, the most recently saved.
            .max_by_key(|(score, recipe)| (*score, recipe.updated_at))
            .map(|(_, recipe)| RecipeMatch {
                recipe,
                reason: MatchReason::Files,
            })
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) struct TempDir(pub PathBuf);
    impl TempDir {
        pub(crate) fn new(name: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("prtt-recipes-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn file(&self, relative: &str) {
            let path = self.0.join(relative);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_website_part_needs_a_local_address_and_a_run_command() {
        let mut recipe = sample();
        recipe.targets[0].run = Some("npm start".into());
        recipe.targets[0].url = Some("http://127.0.0.1:4747/workbench/".into());
        recipe.targets[0].run_note = Some("The token is in server/data/token.txt.".into());
        assert_eq!(validate(&recipe), Ok(()));

        recipe.targets[0].url = Some("https://example.com/".into());
        assert!(validate(&recipe).unwrap_err().contains("on this computer"));

        recipe.targets[0].url = Some("http://localhost:3000/".into());
        recipe.targets[0].run = None;
        assert!(
            validate(&recipe)
                .unwrap_err()
                .contains("no command that starts it")
        );
    }

    #[test]
    fn older_recipes_without_an_address_still_load() {
        let json = serde_json::to_string(&sample()).unwrap();
        let mut value: serde_json::Value = serde_json::from_str(&json).unwrap();
        for target in value["targets"].as_array_mut().unwrap() {
            let fields = target.as_object_mut().unwrap();
            fields.remove("url");
            fields.remove("run_note");
        }
        let recipe: Recipe = serde_json::from_value(value).unwrap();
        assert_eq!(recipe.targets[0].url, None);
        assert_eq!(validate(&recipe), Ok(()));
    }

    #[test]
    fn tool_settings_are_checked() {
        let mut recipe = sample();
        recipe.tools[0]
            .env
            .insert("ANDROID_HOME".into(), "%LOCALAPPDATA%\\Android\\Sdk".into());
        assert_eq!(validate(&recipe), Ok(()));

        recipe.tools[0].env.insert("Path".into(), "C:\\evil".into());
        assert!(
            validate(&recipe)
                .unwrap_err()
                .contains("belongs to Windows")
        );
        recipe.tools[0].env.remove("Path");

        recipe.tools[0].env.insert("BAD NAME".into(), "x".into());
        assert!(validate(&recipe).unwrap_err().contains("letters, numbers"));
        recipe.tools[0].env.remove("BAD NAME");

        recipe.tools[0].env.insert("EMPTY".into(), " ".into());
        assert!(validate(&recipe).unwrap_err().contains("needs a value"));
    }

    pub(crate) fn sample() -> Recipe {
        Recipe {
            schema: 1,
            id: "rust-app".into(),
            name: "Rust app".into(),
            matches: Match {
                all_files: vec!["Cargo.toml".into()],
                any_files: vec![],
            },
            tools: vec![Tool {
                id: "rust".into(),
                name: "Rust".into(),
                check: "cargo --version".into(),
                winget_id: Some("Rustlang.Rustup".into()),
                leftovers: vec!["~/.cargo".into(), "~/.rustup".into()],
                ..Tool::default()
            }],
            targets: vec![Target {
                id: "app".into(),
                name: "App".into(),
                working_dir: ".".into(),
                tools: vec!["rust".into()],
                build: vec!["cargo build".into()],
                test: vec!["cargo test".into()],
                default: true,
                ..Target::default()
            }],
            ..Recipe::default()
        }
    }

    fn broken(change: impl FnOnce(&mut Recipe)) -> String {
        let mut recipe = sample();
        change(&mut recipe);
        validate(&recipe).expect_err("should be rejected")
    }

    #[test]
    fn a_sensible_recipe_passes() {
        assert_eq!(validate(&sample()), Ok(()));
    }

    #[test]
    fn rejects_recipes_that_do_not_make_sense() {
        assert!(broken(|r| r.id = "Rust App".into()).contains("recipe id"));
        assert!(broken(|r| r.id = "../evil".into()).contains("recipe id"));
        assert!(broken(|r| r.schema = 2).contains("format version"));
        assert!(broken(|r| r.targets.clear()).contains("at least one thing"));
        assert!(
            broken(|r| {
                r.targets[0].build.clear();
                r.targets[0].test.clear();
            })
            .contains("build or test command")
        );
        assert!(broken(|r| r.targets[0].tools = vec!["node".into()]).contains("isn't listed"));
        assert!(broken(|r| r.targets[0].build = vec!["a\nb".into()]).contains("several lines"));
        assert!(broken(|r| r.targets.push(r.targets[0].clone())).contains("share the id"));
        assert!(broken(|r| r.tools.push(r.tools[0].clone())).contains("share the id"));
    }

    #[test]
    fn a_part_with_only_tests_is_fine() {
        // Scripted languages often have nothing to build.
        let mut recipe = sample();
        recipe.targets[0].build.clear();
        assert_eq!(validate(&recipe), Ok(()));
        let json = r#"{"id":"py","name":"Py","targets":[{"id":"tests","name":"Tests","test":["pytest"]}]}"#;
        assert_eq!(
            validate(&serde_json::from_str::<Recipe>(json).unwrap()),
            Ok(())
        );
    }

    #[test]
    fn rejects_paths_that_leave_the_repo_or_home_folder() {
        assert!(
            broken(|r| r.targets[0].working_dir = "../other".into()).contains("inside the repo")
        );
        assert!(
            broken(|r| r.targets[0].working_dir = "C:/Windows".into()).contains("inside the repo")
        );
        assert!(
            broken(|r| r.matches.all_files = vec!["/etc/passwd".into()]).contains("file pattern")
        );
        assert!(
            broken(|r| r.tools[0].leftovers = vec!["C:/Windows".into()]).contains("home folder")
        );
        assert!(
            broken(|r| r.tools[0].leftovers = vec!["~/../other".into()]).contains("home folder")
        );
        assert!(broken(|r| r.tools[0].leftovers = vec!["~".into()]).contains("home folder"));
    }

    #[test]
    fn rejects_bad_install_details() {
        assert!(
            broken(|r| r.tools[0].winget_id = Some("Rust; rm -rf".into()))
                .contains("winget package id")
        );
        assert!(
            broken(|r| r.tools[0].winget_id = Some("--source".into()))
                .contains("winget package id")
        );
        assert!(broken(|r| r.tools[0].winget_id = None).contains("manual install"));
        assert!(
            broken(|r| r.tools[0].winget_override = Some("a\" b".into()))
                .contains("installer options")
        );
        // No winget id is fine when there are manual instructions.
        let mut recipe = sample();
        recipe.tools[0].winget_id = None;
        recipe.tools[0].manual_install = Some("Download it from the vendor's site.".into());
        assert_eq!(validate(&recipe), Ok(()));
    }

    #[test]
    fn reads_a_recipe_with_only_the_required_fields() {
        let json =
            r#"{"id":"tiny","name":"Tiny","targets":[{"id":"app","name":"App","build":["make"]}]}"#;
        let recipe: Recipe = serde_json::from_str(json).unwrap();
        assert_eq!(recipe.schema, 1);
        assert_eq!(recipe.targets[0].working_dir, ".");
        assert_eq!(validate(&recipe), Ok(()));
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("*.sln", "App.sln"));
        assert!(wildcard_match("*.SLN", "app.sln"));
        assert!(wildcard_match("build.gradle*", "build.gradle.kts"));
        assert!(wildcard_match("a*b*c", "aXXbYYc"));
        assert!(wildcard_match("Cargo.toml", "cargo.toml"));
        assert!(!wildcard_match("*.sln", "App.slnx"));
        assert!(!wildcard_match("a*b*c", "acb"));
        assert!(!wildcard_match("ab*ab", "ab"));
    }

    #[test]
    fn finds_files_by_pattern() {
        let dir = TempDir::new("patterns");
        dir.file("src-tauri/Cargo.toml");
        dir.file("App.sln");
        dir.file("apps/android/build.gradle.kts");
        assert!(pattern_exists(&dir.0, "src-tauri/Cargo.toml"));
        assert!(pattern_exists(&dir.0, "*.sln"));
        assert!(pattern_exists(&dir.0, "apps/*/build.gradle*"));
        assert!(pattern_exists(&dir.0, "src-tauri"));
        assert!(!pattern_exists(&dir.0, "Cargo.toml"));
        assert!(!pattern_exists(&dir.0, "*.csproj"));
        assert!(!pattern_exists(&dir.0, "../anything"));
    }

    #[test]
    fn saves_lists_and_deletes() {
        let dir = TempDir::new("store");
        let store = Store::new(&dir.0);
        assert!(store.list().is_empty());
        let saved = store.save(sample()).unwrap();
        assert!(saved.updated_at > 0);
        assert_eq!(store.list(), vec![saved.clone()]);
        assert_eq!(store.get("rust-app"), Some(saved));
        store.assign("me/app", "rust-app").unwrap();
        store.delete("rust-app").unwrap();
        assert!(store.list().is_empty());
        assert!(store.assignments().is_empty());
        // Deleting something that's already gone is fine.
        assert_eq!(store.delete("rust-app"), Ok(()));
    }

    #[test]
    fn refuses_to_save_a_broken_recipe() {
        let dir = TempDir::new("broken");
        let store = Store::new(&dir.0);
        let mut recipe = sample();
        recipe.targets.clear();
        assert!(store.save(recipe).is_err());
        assert!(store.list().is_empty());
    }

    #[test]
    fn a_new_repo_reuses_a_recipe_when_its_files_match() {
        let data = TempDir::new("reuse-data");
        let store = Store::new(&data.0);
        store.save_from_claude(sample(), "me/first").unwrap();

        let other = TempDir::new("reuse-repo");
        other.file("Cargo.toml");
        let found = store.find_for("me/second", &other.0).unwrap();
        assert_eq!(found.reason, MatchReason::Files);
        assert_eq!(found.recipe.id, "rust-app");

        let unrelated = TempDir::new("reuse-unrelated");
        unrelated.file("package.json");
        assert_eq!(store.find_for("me/third", &unrelated.0), None);
    }

    #[test]
    fn the_more_specific_recipe_wins() {
        let data = TempDir::new("specific-data");
        let store = Store::new(&data.0);
        store.save(sample()).unwrap();
        let mut tauri = sample();
        tauri.id = "tauri-app".into();
        tauri.matches.all_files = vec!["src-tauri/Cargo.toml".into(), "package.json".into()];
        store.save(tauri).unwrap();

        let repo = TempDir::new("specific-repo");
        repo.file("Cargo.toml");
        repo.file("package.json");
        repo.file("src-tauri/Cargo.toml");
        assert_eq!(
            store.find_for("me/x", &repo.0).unwrap().recipe.id,
            "tauri-app"
        );
    }

    #[test]
    fn a_recipe_written_for_a_repo_beats_file_matching() {
        let data = TempDir::new("assigned-data");
        let store = Store::new(&data.0);
        store.save(sample()).unwrap();
        let mut special = sample();
        special.id = "special".into();
        special.matches = Match::default();
        store.save_from_claude(special, "me/app").unwrap();

        let repo = TempDir::new("assigned-repo");
        repo.file("Cargo.toml");
        let found = store.find_for("me/app", &repo.0).unwrap();
        assert_eq!(
            (found.recipe.id.as_str(), found.reason),
            ("special", MatchReason::Assigned)
        );
        // A recipe with no file rules never matches other repos by itself.
        assert_eq!(
            store.find_for("me/other", &repo.0).unwrap().recipe.id,
            "rust-app"
        );
    }

    #[test]
    fn claude_recipes_do_not_overwrite_another_repos_recipe() {
        let data = TempDir::new("collide");
        let store = Store::new(&data.0);
        let first = store.save_from_claude(sample(), "me/one").unwrap();
        let second = store.save_from_claude(sample(), "me/two").unwrap();
        assert_eq!(first.id, "rust-app");
        assert_eq!(second.id, "rust-app-2");
        // Asking again for the same repo replaces its own recipe.
        let again = store.save_from_claude(sample(), "me/two").unwrap();
        assert_eq!(again.id, "rust-app-2");
        assert_eq!(store.list().len(), 2);
    }
}
