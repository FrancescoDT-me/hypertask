//! Phase 2, second part: the compatibility test of this fork's changes with a new release of the original.
//!
//! The test runs on GitHub, in the fork's own workflow `.github/workflows/fork-compat.yml`: it merges the
//! original's tag into the fork, then runs clippy, the tests and a release build. HyperTask starts it and reads its
//! result through the GitHub CLI (`gh`), so it keeps no token of its own. Only an
//! account that may write to the fork can start it: on any other PC the test is not shown (`Compat::NotOurs`).
//!
//! Every function here waits on `gh` (a network call): run them on a thread of their own (`crate::blocking::run`).

use std::process::Command;
use std::sync::{LazyLock, RwLock};

/// The fork on GitHub, as `gh -R` takes it.
pub const REPO: &str = "FrancescoDT-me/hypertask";
const WORKFLOW: &str = "fork-compat.yml";
/// The branch with the fork's changes, the one the workflow merges into (and the fork's default branch on GitHub).
const BRANCH: &str = "custom";

/// The workflow's run name for a tag (its `run-name`): how a run is found again.
fn run_title(tag: &str) -> String {
    format!("Compatibility with {tag}")
}

/// What is known of the test for one tag.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Compat {
    /// Not looked up yet.
    Unknown,
    /// Looked up: no run for this tag.
    NotRun,
    /// This PC's `gh` may not write to the fork (or there is none, or nobody is signed in): the test and the fork's
    /// move are for who maintains it, and are not shown.
    NotOurs,
    /// Asked for; GitHub has not listed the run yet.
    Starting,
    Running { url: String },
    Passed { url: String },
    /// The tag does not merge into the fork: these files conflict.
    Conflict { files: String, url: String },
    /// Clippy, the tests or the build failed: which, and the first error line.
    Failed { step: String, line: String, url: String },
    /// `gh` itself failed (network, GitHub).
    Error(String),
}

impl Compat {
    /// Still on its way: worth asking GitHub again.
    pub fn pending(&self) -> bool {
        matches!(self, Compat::Starting | Compat::Running { .. })
    }

    pub fn url(&self) -> Option<&str> {
        match self {
            Compat::Running { url } | Compat::Passed { url } | Compat::Conflict { url, .. } | Compat::Failed { url, .. } => {
                Some(url)
            }
            _ => None,
        }
    }
}

static STATE: LazyLock<RwLock<(String, Compat)>> = LazyLock::new(|| RwLock::new((String::new(), Compat::Unknown)));

/// The test's state for `tag`; `Unknown` for any other tag than the last one asked about.
pub fn status(tag: &str) -> Compat {
    match STATE.read() {
        Ok(s) if s.0 == tag => s.1.clone(),
        _ => Compat::Unknown,
    }
}

pub fn set(tag: &str, compat: Compat) {
    let mut s = match STATE.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    };
    *s = (tag.to_string(), compat);
}

/// Runs `gh` without a console window; its output when it ends well, else the first line it wrote on stderr.
pub fn gh(args: &[&str]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("gh")
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("gh: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        let err = String::from_utf8_lossy(&out.stderr);
        Err(err.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("gh failed").to_string())
    }
}

/// Where the test for `tag` stands, for who maintains the fork; `NotOurs` for everyone else.
pub fn lookup_ours(tag: &str) -> Compat {
    match maintains(gh(&["api", &format!("repos/{REPO}"), "--jq", ".permissions.push"])) {
        Ok(true) => lookup(tag),
        Ok(false) => Compat::NotOurs,
        Err(e) => Compat::Error(e),
    }
}

/// Reads `gh`'s answer. No `gh`, or nobody signed in to it, is a no; any other failure (the network, a sign-in that
/// ran out) is not an answer. "gh: " starts both this file's word that there is no `gh` and what `gh` says of a refusal
/// by GitHub, which has its status in it: "gh: Bad credentials (HTTP 401)".
fn maintains(answer: Result<String, String>) -> Result<bool, String> {
    match answer {
        Ok(push) => Ok(push.trim() == "true"),
        Err(e) if (e.starts_with("gh: ") && !e.contains("(HTTP ")) || e.contains("gh auth login") => Ok(false),
        Err(e) => Err(e),
    }
}

/// Asks GitHub to run the test for `tag`.
pub fn start(tag: &str) -> Result<(), String> {
    let input = format!("tag={tag}");
    gh(&["workflow", "run", WORKFLOW, "-R", REPO, "--ref", BRANCH, "-f", &input]).map(|_| ())
}

/// One entry of `gh run list --json`.
#[derive(serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct Run {
    database_id: u64,
    display_title: String,
    status: String,
    #[serde(default)]
    conclusion: String,
    url: String,
    /// The commit of `custom` the run tested.
    #[serde(default)]
    head_sha: String,
}

/// The newest run for `tag` in `gh run list`'s answer (newest first).
fn newest_run(json: &str, tag: &str) -> Result<Option<Run>, String> {
    let runs: Vec<Run> = serde_json::from_str(json).map_err(|e| format!("gh run list: {e}"))?;
    let title = run_title(tag);
    Ok(runs.into_iter().find(|r| r.display_title == title))
}

/// One step of a job in `gh run view --json jobs`.
#[derive(serde::Deserialize, Clone, Debug)]
struct Step {
    name: String,
    #[serde(default)]
    conclusion: String,
}

#[derive(serde::Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
struct Job {
    database_id: u64,
    #[serde(default)]
    steps: Vec<Step>,
}

#[derive(serde::Deserialize, Clone, Debug)]
struct Jobs {
    jobs: Vec<Job>,
}

/// An annotation of a job (GitHub's check-run annotations).
#[derive(serde::Deserialize, Clone, Debug)]
struct Annotation {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    message: String,
}

/// A failed run, read from the workflow's own "FORK-COMPAT <what>" annotation; without one, from the failed step.
fn failure(annotations: &[Annotation], steps: &[Step], url: &str) -> Compat {
    let ours = annotations.iter().find_map(|a| {
        let what = a.title.as_deref()?.strip_prefix("FORK-COMPAT")?.trim();
        Some((what.to_string(), a.message.trim().to_string()))
    });
    match ours {
        Some((what, files)) if what == "conflict" => Compat::Conflict { files, url: url.into() },
        Some((what, line)) => Compat::Failed { step: what, line, url: url.into() },
        None => {
            let step = steps.iter().find(|s| s.conclusion == "failure").map(|s| s.name.clone()).unwrap_or_default();
            Compat::Failed { step, line: String::new(), url: url.into() }
        }
    }
}

/// The newest run for `tag`, from GitHub.
fn find_run(tag: &str) -> Result<Option<Run>, String> {
    let json = gh(&[
        "run", "list", "-R", REPO, "--workflow", WORKFLOW, "--limit", "30", "--json",
        "databaseId,displayTitle,status,conclusion,url,headSha",
    ])?;
    newest_run(&json, tag)
}

/// The newest test for `tag`, which must have passed: its run, and the commit of `custom` it merged the tag into.
pub fn passed(tag: &str) -> Result<(u64, String), String> {
    match find_run(tag)? {
        Some(run) if run.status == "completed" && run.conclusion == "success" && !run.head_sha.is_empty() => {
            Ok((run.database_id, run.head_sha))
        }
        _ => Err(format!("no passed compatibility test for {tag}")),
    }
}

/// Puts the merge that run made and tested into `dir`: a git bundle, `merge.bundle`.
pub fn download_merge(run: u64, dir: &std::path::Path) -> Result<std::path::PathBuf, String> {
    let into = dir.to_string_lossy();
    gh(&["run", "download", &run.to_string(), "-R", REPO, "-n", "merge", "-D", &into])
        // GitHub keeps it for some months
        .map_err(|e| format!("the tested merge is not on GitHub ({e}): run the test again"))?;
    Ok(dir.join("merge.bundle"))
}

/// Asks GitHub where the test for `tag` stands.
pub fn lookup(tag: &str) -> Compat {
    let run = match find_run(tag) {
        Ok(Some(run)) => run,
        Ok(None) => return Compat::NotRun,
        Err(e) => return Compat::Error(e),
    };
    if run.status != "completed" {
        return Compat::Running { url: run.url };
    }
    if run.conclusion == "success" {
        return Compat::Passed { url: run.url };
    }
    let id = run.database_id.to_string();
    let jobs = gh(&["run", "view", &id, "-R", REPO, "--json", "jobs"])
        .ok()
        .and_then(|json| serde_json::from_str::<Jobs>(&json).ok())
        .map(|j| j.jobs)
        .unwrap_or_default();
    let Some(job) = jobs.first() else {
        return failure(&[], &[], &run.url);
    };
    let path = format!("repos/{REPO}/check-runs/{}/annotations", job.database_id);
    let annotations: Vec<Annotation> =
        gh(&["api", &path]).ok().and_then(|json| serde_json::from_str(&json).ok()).unwrap_or_default();
    failure(&annotations, &job.steps, &run.url)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_run_of_the_tag_is_found() {
        let json = r#"[
            {"databaseId":3,"displayTitle":"Compatibility with v0.5.0","status":"completed","conclusion":"success","url":"u3"},
            {"databaseId":2,"displayTitle":"Compatibility with v0.4.0","status":"in_progress","conclusion":"","url":"u2"},
            {"databaseId":1,"displayTitle":"Compatibility with v0.4.0","status":"completed","conclusion":"failure","url":"u1"}
        ]"#;
        let run = newest_run(json, "v0.4.0").unwrap().unwrap();
        assert_eq!(run.database_id, 2);
        assert!(newest_run(json, "v0.4").unwrap().is_none());
        assert!(newest_run("[]", "v0.4.0").unwrap().is_none());
        assert!(newest_run("not json", "v0.4.0").is_err());
    }

    #[test]
    fn a_conflict_names_its_files() {
        let a = [Annotation { title: Some("FORK-COMPAT conflict".into()), message: "src/app.rs, src/text.rs".into() }];
        assert_eq!(failure(&a, &[], "u"), Compat::Conflict { files: "src/app.rs, src/text.rs".into(), url: "u".into() });
    }

    #[test]
    fn a_failed_step_gives_its_first_error() {
        let a = [
            Annotation { title: None, message: "Process completed with exit code 1.".into() },
            Annotation { title: Some("FORK-COMPAT test".into()), message: "thread 'x' panicked at src/a.rs:1:1".into() },
        ];
        let Compat::Failed { step, line, .. } = failure(&a, &[], "u") else { panic!() };
        assert_eq!((step.as_str(), line.as_str()), ("test", "thread 'x' panicked at src/a.rs:1:1"));
    }

    #[test]
    fn without_our_annotation_the_failed_step_is_named() {
        let steps = [
            Step { name: "Tag".into(), conclusion: "success".into() },
            Step { name: "Run actions/checkout@v4".into(), conclusion: "failure".into() },
        ];
        let Compat::Failed { step, line, .. } = failure(&[], &steps, "u") else { panic!() };
        assert_eq!(step, "Run actions/checkout@v4");
        assert!(line.is_empty());
    }

    #[test]
    fn githubs_jobs_and_annotations_parse() {
        let jobs: Jobs = serde_json::from_str(r#"{"jobs":[{"databaseId":9,"name":"compat","steps":[{"name":"Tag","conclusion":"success","number":1}]}]}"#).unwrap();
        assert_eq!(jobs.jobs[0].database_id, 9);
        let a: Vec<Annotation> = serde_json::from_str(r#"[{"title":"FORK-COMPAT build","message":"error: x","path":".github"}]"#).unwrap();
        assert_eq!(a[0].title.as_deref(), Some("FORK-COMPAT build"));
    }

    /// Calls GitHub through gh: `cargo test the_test_of_the_base_passed -- --ignored`. Needs the workflow's runs for v0.3.0 and
    /// "bad-tag".
    #[test]
    #[ignore]
    fn the_test_of_the_base_passed() {
        assert_ne!(lookup_ours("v0.3.0"), Compat::NotOurs, "gh must be signed in as who maintains the fork");
        assert!(matches!(lookup("v0.3.0"), Compat::Passed { .. }), "{:?}", lookup("v0.3.0"));
        assert_eq!(lookup("v0.0.1"), Compat::NotRun);
        // a run with a tag that is not a version: the workflow's own annotation is read
        let Compat::Failed { step, line, .. } = lookup("bad-tag") else { panic!("{:?}", lookup("bad-tag")) };
        assert_eq!(step, "tag");
        assert!(line.contains("is not a version tag"), "{line}");
    }

    #[test]
    fn only_who_may_write_to_the_fork_maintains_it() {
        assert_eq!(maintains(Ok("true\n".into())), Ok(true));
        assert_eq!(maintains(Ok("false\n".into())), Ok(false));
        assert_eq!(maintains(Err("gh: program not found".into())), Ok(false));
        assert_eq!(maintains(Err("To get started with GitHub CLI, please run:  gh auth login".into())), Ok(false));
        assert!(maintains(Err("error connecting to api.github.com".into())).is_err());
        // a sign-in that ran out, too many requests: GitHub refused, it did not say no
        assert!(maintains(Err("gh: Bad credentials (HTTP 401)".into())).is_err());
        assert!(maintains(Err("gh: API rate limit exceeded (HTTP 403)".into())).is_err());
    }

    #[test]
    fn the_state_belongs_to_its_tag() {
        set("v9.9.9", Compat::Starting);
        assert_eq!(status("v9.9.9"), Compat::Starting);
        assert_eq!(status("v9.9.8"), Compat::Unknown);
        assert!(status("v9.9.9").pending());
    }
}
