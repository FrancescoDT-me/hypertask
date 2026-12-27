//! Phase 2, third part: moving the fork to a new release of the original, once its compatibility test has passed.
//!
//! Done from this PC with `git` and the GitHub CLI's sign-in, not by a workflow: the Actions token may not push
//! commits that touch .github/workflows, and the fork has some. In a temporary clone (never the user's own checkout)
//! the merge the test made and tested is taken from GitHub (`compat::download_merge`), then one atomic push moves
//! `main` to the original's tag, `custom` to that merge, and adds two tags: `fork-<tag>-<revision>`, which starts `.github/workflows/fork-release.yml`
//! (build, zip, SHA-256, release), and `custom-before-<tag>`, the old `custom`, so nothing is lost.
//! No branch is ever rewritten: both only move forward.
//!
//! Every function here waits on the network: run them on a thread of their own (`crate::blocking::run`).

use std::path::{Path, PathBuf};
use std::process::Command;

use super::compat::{self, REPO, gh};
use super::update::Version;

const WORKFLOW: &str = "fork-release.yml";

/// A release tag of the fork: `fork-v0.3.1-2` is the fork's revision 2 on the original's v0.3.1. It does not start
/// with `v`, which would start the original's own release workflow.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkTag {
    /// The original's tag, as written.
    pub base: String,
    pub version: Version,
    pub revision: u32,
}

impl ForkTag {
    pub fn parse(tag: &str) -> Option<ForkTag> {
        let (base, revision) = tag.strip_prefix("fork-")?.rsplit_once('-')?;
        Some(ForkTag { base: base.into(), version: Version::parse(base)?, revision: revision.parse().ok()? })
    }

    /// Newer base first, then newer revision.
    pub fn order(&self) -> (&Version, u32) {
        (&self.version, self.revision)
    }

    /// As `super::fork_version` writes it: "0.3.1-fork.2".
    pub fn shown(&self) -> String {
        format!("{}-fork.{}", self.base.trim_start_matches(['v', 'V']), self.revision)
    }

    /// Its release's page.
    pub fn url(&self) -> String {
        format!("{}/releases/tag/fork-{}-{}", super::FORK_REPO, self.base, self.revision)
    }
}

/// Where the fork's move to one tag of the original stands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Promote {
    /// Not looked up yet.
    Unknown,
    /// The fork has no release tag on this version.
    NotDone,
    /// The clone, the download and the push are running.
    Working,
    /// Pushed: GitHub builds the fork's release.
    Building { url: String },
    BuildFailed { url: String },
    Released,
    Error(String),
}

impl Promote {
    pub fn url(&self) -> Option<&str> {
        match self {
            Promote::Building { url } | Promote::BuildFailed { url } => Some(url),
            _ => None,
        }
    }
}

/// One entry of `gh run list --json` for the release workflow; its branch is the tag that started it.
#[derive(serde::Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Run {
    head_branch: String,
    status: String,
    #[serde(default)]
    conclusion: String,
    url: String,
}

/// The newest fork tag on the original's `tag`, from GitHub's refs, one a line.
fn newest_fork_tag(refs: &str, tag: &str) -> Option<String> {
    refs.lines()
        .filter_map(|l| l.trim().strip_prefix("refs/tags/"))
        .filter_map(|t| ForkTag::parse(t).map(|f| (f, t)))
        .filter(|(f, _)| f.base == tag)
        .max_by_key(|(f, _)| f.revision)
        .map(|(_, t)| t.to_string())
}

fn judge(runs: &[Run], fork_tag: &str) -> Promote {
    match runs.iter().find(|r| r.head_branch == fork_tag) {
        // pushed a moment ago: GitHub has not listed the run yet
        None => Promote::Building { url: format!("https://github.com/{REPO}/actions/workflows/{WORKFLOW}") },
        Some(r) if r.status != "completed" => Promote::Building { url: r.url.clone() },
        Some(r) if r.conclusion == "success" => Promote::Released,
        Some(r) => Promote::BuildFailed { url: r.url.clone() },
    }
}

/// Asks GitHub where the fork's move to `tag` stands.
pub fn lookup(tag: &str) -> Promote {
    let path = format!("repos/{REPO}/git/matching-refs/tags/fork-{tag}-");
    let fork_tag = match gh(&["api", &path, "--jq", ".[].ref"]) {
        Ok(refs) => match newest_fork_tag(&refs, tag) {
            Some(t) => t,
            None => return Promote::NotDone,
        },
        Err(e) => return Promote::Error(e),
    };
    let runs = gh(&[
        "run", "list", "-R", REPO, "--workflow", WORKFLOW, "--limit", "30", "--json", "headBranch,status,conclusion,url",
    ]);
    match runs.and_then(|json| serde_json::from_str::<Vec<Run>>(&json).map_err(|e| format!("gh run list: {e}"))) {
        Ok(runs) => judge(&runs, &fork_tag),
        Err(e) => Promote::Error(e),
    }
}

/// Moves the fork to `tag` on GitHub. Refused when `custom` changed after the test that passed.
pub fn promote(tag: &str) -> Result<(), String> {
    let (run, tested) = compat::passed(tag)?;
    let dir = TempDir::new("hypertask-fork-promote")?;
    let (work, download) = (dir.0.join("work"), dir.0.join("download"));
    for d in [&work, &download] {
        std::fs::create_dir(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    let merge = || compat::download_merge(run, &download);
    take_and_push(&format!("{}.git", super::FORK_REPO), super::UPSTREAM_REPO, tag, &tested, merge, &work).map(|_| ())
}

/// A folder of its own under %TEMP%, removed when dropped.
pub struct TempDir(pub PathBuf);

impl TempDir {
    pub fn new(name: &str) -> Result<TempDir, String> {
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("{name}-{}-{nanos}", std::process::id()));
        // `create_dir`, not `create_dir_all`: a folder someone else made is not ours to use or remove
        std::fs::create_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
        Ok(TempDir(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_dir_all(&self.0) {
            log::warn!("could not remove {}: {e}", self.0.display());
        }
    }
}

/// Runs `git` in `dir` without a console window or a prompt; its trimmed output, or the line that says what failed.
fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = Command::new("git")
        // the GitHub CLI's sign-in, whatever helper this PC has: the empty one clears the list first
        .args(["-c", "credential.helper=", "-c", "credential.helper=!gh auth git-credential"])
        // nothing here may touch line endings
        .args(["-c", "core.autocrlf=false", "-c", "core.longpaths=true"])
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let lines = || err.lines().map(str::trim).filter(|l| !l.is_empty());
    let line = lines().find(|l| ["fatal:", "error:", "!"].iter().any(|p| l.starts_with(p))).or_else(|| lines().next());
    Err(format!("git {}: {}", args.first().unwrap_or(&""), line.unwrap_or("failed")))
}

/// The fork's revision as its source says it (`FORK_REVISION` in src/fork/mod.rs).
fn revision_in(source: &str) -> Option<u32> {
    let rest = source.split("pub const FORK_REVISION: u32 = ").nth(1)?;
    rest.split(';').next()?.trim().parse().ok()
}

/// The clone, the tested merge and the push, in the empty folder `dir`; the fork tag it pushed. `merge` gives the
/// bundle with the merge; it is not asked for when `custom` has the tag already.
fn take_and_push(
    fork: &str,
    upstream: &str,
    tag: &str,
    tested: &str,
    merge: impl FnOnce() -> Result<PathBuf, String>,
    dir: &Path,
) -> Result<String, String> {
    // the tag goes into git's arguments: only a version's characters
    if Version::parse(tag).is_none() || !tag.bytes().all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b)) || tag.starts_with('-') {
        return Err(format!("{tag:?} is not a version tag"));
    }
    git(dir, &["clone", "--quiet", "--branch", "custom", fork, "."])?;
    let old = git(dir, &["rev-parse", "HEAD"])?;
    if old != tested {
        return Err("custom changed after the compatibility test: run the test again".into());
    }
    git(dir, &["fetch", "--quiet", "--no-tags", upstream, &format!("refs/tags/{tag}:refs/upstream/{tag}")])?;
    let target = git(dir, &["rev-parse", &format!("refs/upstream/{tag}^{{commit}}")])?;
    // `main` only ever follows the original: never rewritten
    git(dir, &["merge-base", "--is-ancestor", "origin/main", &target])
        .map_err(|_| format!("main is not an ancestor of {tag}"))?;

    let new = if git(dir, &["merge-base", "--is-ancestor", &target, &old]).is_ok() {
        old.clone()
    } else {
        let bundle = merge()?;
        git(dir, &["fetch", "--quiet", "--no-tags", &bundle.to_string_lossy(), "HEAD:refs/fork/merged"])?;
        let new = git(dir, &["rev-parse", "refs/fork/merged"])?;
        // one commit, which joins exactly what was tested with exactly this tag
        if git(dir, &["log", "-1", "--format=%P", &new])? != format!("{old} {target}") {
            return Err(format!("the tested merge is not of custom and {tag}: run the test again"));
        }
        new
    };
    let revision = revision_in(&git(dir, &["show", &format!("{new}:src/fork/mod.rs")])?).ok_or("FORK_REVISION not found in src/fork/mod.rs")?;
    let fork_tag = format!("fork-{tag}-{revision}");

    // All or nothing. Not forced: a `custom` that moved on since the test refuses the push, and so does a tag that
    // exists already.
    let refs = [
        format!("{target}:refs/heads/main"),
        format!("{new}:refs/heads/custom"),
        format!("{new}:refs/tags/{fork_tag}"),
        format!("{old}:refs/tags/custom-before-{tag}"),
    ];
    let mut args = vec!["push", "--quiet", "--atomic", "origin"];
    args.extend(refs.iter().take(if new == old { 3 } else { 4 }).map(String::as_str));
    git(dir, &args)?;
    Ok(fork_tag)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fork_tags_name_their_base_and_revision() {
        let t = ForkTag::parse("fork-v0.3.1-2").unwrap();
        assert_eq!((t.base.as_str(), t.revision, t.shown().as_str()), ("v0.3.1", 2, "0.3.1-fork.2"));
        assert_eq!(ForkTag::parse("fork-v0.4.0-beta.1-3").unwrap().shown(), "0.4.0-beta.1-fork.3");
        for bad in ["v0.3.1", "fork-v0.3.1", "fork-v0.4.0-beta.1", "fork-x-1", "custom-before-v0.3.1", ""] {
            assert_eq!(ForkTag::parse(bad), None, "{bad:?}");
        }
        let newer = ForkTag::parse("fork-v0.4.0-1").unwrap();
        assert!(newer.order() > t.order());
        assert!(ForkTag::parse("fork-v0.3.1-10").unwrap().order() > t.order());
    }

    #[test]
    fn the_newest_fork_tag_of_the_version_is_found() {
        let refs = "refs/tags/fork-v0.4.0-2\nrefs/tags/fork-v0.4.0-10\nrefs/tags/fork-v0.4.0-beta.1-11\n";
        assert_eq!(newest_fork_tag(refs, "v0.4.0").as_deref(), Some("fork-v0.4.0-10"));
        assert_eq!(newest_fork_tag(refs, "v0.5.0"), None);
    }

    #[test]
    fn the_release_run_of_the_tag_decides() {
        let runs: Vec<Run> = serde_json::from_str(
            r#"[{"headBranch":"fork-v3.0-1","status":"in_progress","conclusion":"","url":"u3"},
                {"headBranch":"fork-v2.0-1","status":"completed","conclusion":"failure","url":"u2"},
                {"headBranch":"fork-v1.0-1","status":"completed","conclusion":"success","url":"u1"}]"#,
        )
        .unwrap();
        assert_eq!(judge(&runs, "fork-v3.0-1"), Promote::Building { url: "u3".into() });
        assert_eq!(judge(&runs, "fork-v2.0-1"), Promote::BuildFailed { url: "u2".into() });
        assert_eq!(judge(&runs, "fork-v1.0-1"), Promote::Released);
        assert!(matches!(judge(&runs, "fork-v4.0-1"), Promote::Building { .. }));
    }

    #[test]
    fn the_revision_is_read_from_this_very_source() {
        assert_eq!(revision_in(include_str!("mod.rs")), Some(super::super::FORK_REVISION));
        assert_eq!(revision_in("nothing"), None);
    }

    /// Commits `text` as `file` in the repository `dir`.
    fn commit(dir: &Path, file: &str, text: &str) {
        let path = dir.join(file);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
        git(dir, &["add", "."]).unwrap();
        git(dir, &["commit", "--quiet", "-m", file]).unwrap();
    }

    /// An original with a release after the fork's base, and a bare fork of it: (folder, original, fork, custom's commit).
    fn repositories(fork_file: &str) -> (TempDir, PathBuf, PathBuf, String) {
        let top = TempDir::new("hypertask-fork-test").unwrap();
        let (up, fork) = (top.0.join("up"), top.0.join("fork.git"));
        std::fs::create_dir(&up).unwrap();
        git(&up, &["init", "--quiet", "-b", "main"]).unwrap();
        for (k, v) in [("user.name", "T"), ("user.email", "t@example.com"), ("commit.gpgsign", "false"), ("tag.gpgsign", "false")] {
            git(&up, &["config", k, v]).unwrap();
        }
        commit(&up, "a.txt", "one\n");
        git(&up, &["checkout", "--quiet", "-b", "custom"]).unwrap();
        commit(&up, "src/fork/mod.rs", "pub const FORK_REVISION: u32 = 4;\n");
        commit(&up, fork_file, "fork\n");
        let custom = git(&up, &["rev-parse", "HEAD"]).unwrap();
        git(&top.0, &["clone", "--quiet", "--bare", "up", "fork.git"]).unwrap();
        git(&up, &["checkout", "--quiet", "main"]).unwrap();
        commit(&up, "a.txt", "two\n");
        git(&up, &["tag", "-a", "v9.1.0", "-m", "release"]).unwrap();
        (top, up, fork, custom)
    }

    /// What the workflow leaves: the original's release merged into `custom`, as a bundle.
    fn merge_bundle(top: &TempDir, up: &Path) -> PathBuf {
        git(up, &["checkout", "--quiet", "custom"]).unwrap();
        git(up, &["merge", "--quiet", "--no-ff", "-m", "Merge", "v9.1.0"]).unwrap();
        let bundle = top.0.join("merge.bundle");
        git(up, &["bundle", "create", "--quiet", bundle.to_str().unwrap(), "HEAD", "^HEAD^1", "^HEAD^2"]).unwrap();
        bundle
    }

    #[test]
    fn a_promotion_moves_the_branches_and_keeps_the_old_one() {
        let (top, up, fork, old) = repositories("b.txt");
        let bundle = merge_bundle(&top, &up);
        let work = top.0.join("work");
        std::fs::create_dir(&work).unwrap();
        let pushed = take_and_push(fork.to_str().unwrap(), up.to_str().unwrap(), "v9.1.0", &old, || Ok(bundle), &work).unwrap();
        assert_eq!(pushed, "fork-v9.1.0-4");
        let at = |r: &str| git(&fork, &["rev-parse", &format!("{r}^{{commit}}")]).unwrap();
        assert_eq!(at("main"), git(&up, &["rev-parse", "main"]).unwrap());
        assert_eq!((at("custom^1"), at("custom^2")), (old.clone(), at("main")));
        assert_eq!(at("fork-v9.1.0-4"), at("custom"));
        assert_eq!(at("custom-before-v9.1.0"), old);
        assert_eq!(git(&fork, &["show", "custom:a.txt"]).unwrap(), "two");
        assert_eq!(git(&fork, &["show", "custom:b.txt"]).unwrap(), "fork");
    }

    #[test]
    fn a_refused_promotion_pushes_nothing() {
        // another commit was tested; the merge is gone from GitHub; `custom` alone, not a merge
        for case in ["tested", "gone", "not a merge"] {
            let (top, up, fork, old) = repositories("b.txt");
            let mut bundle = merge_bundle(&top, &up);
            if case == "not a merge" {
                git(&up, &["checkout", "--quiet", "--detach", &old]).unwrap();
                commit(&up, "c.txt", "x\n");
                bundle = top.0.join("other.bundle");
                git(&up, &["bundle", "create", "--quiet", bundle.to_str().unwrap(), "HEAD", "^HEAD^1"]).unwrap();
            }
            let work = top.0.join("work");
            std::fs::create_dir(&work).unwrap();
            let before = git(&fork, &["show-ref"]).unwrap();
            let tested = if case == "tested" { "0000" } else { old.as_str() };
            let merge = || if case == "gone" { Err("gone".to_string()) } else { Ok(bundle) };
            let pushed = take_and_push(fork.to_str().unwrap(), up.to_str().unwrap(), "v9.1.0", tested, merge, &work);
            let why = pushed.expect_err(case);
            assert!(why.contains(match case { "tested" => "custom changed", "gone" => "gone", _ => "not of custom" }), "{why}");
            assert_eq!(git(&fork, &["show-ref"]).unwrap(), before);
        }
    }

    #[test]
    fn only_a_version_reaches_git() {
        for bad in ["--upload-pack=x", "v1.0-a b", "main", "v1.0-x:y"] {
            assert!(take_and_push("f", "u", bad, "0", || Err(String::new()), Path::new(".")).unwrap_err().contains("not a version tag"));
        }
    }
}
