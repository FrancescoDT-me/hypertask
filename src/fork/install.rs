//! Phase 2, third part: installing the fork's own releases (built by .github/workflows/fork-release.yml).
//!
//! The newest `fork-...` release is read from GitHub without a token. Its zip is downloaded and checked against the
//! SHA-256 published beside it; then an elevated start of this same exe (`--fork-install`, one UAC prompt) puts
//! hypertask.exe in `C:\Program Files\HyperTask`, and the installed copy takes over from this one.
//!
//! The elevated helper takes no destination from its command line, and checks the SHA-256 of the bytes it writes: the
//! downloaded file lies in %TEMP%, where any program of the user could swap it while the prompt is open.

use std::path::{Path, PathBuf};
use std::process::Command;

use super::compat::REPO;
use super::promote::{ForkTag, TempDir};
use super::update::{self, Version};

const HELPER_ARG: &str = "--fork-install";
const EXE: &str = "hypertask.exe";
const DONE: i32 = 0;
/// `win::elevate::wait_exit_code`'s own answer when it cannot wait, so not used for a failed job.
const FAILED: i32 = 2;
/// The zip is about 15 MB.
const MAX_ZIP: usize = 200 * 1024 * 1024;

#[cfg(target_arch = "aarch64")]
const ARCH: &str = "arm64";
#[cfg(not(target_arch = "aarch64"))]
const ARCH: &str = "x64";

#[derive(serde::Deserialize)]
struct ApiAsset {
    name: String,
    browser_download_url: String,
}

#[derive(serde::Deserialize)]
struct ApiRelease {
    tag_name: String,
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

/// A release of the fork that can be installed here.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ForkRelease {
    pub tag: ForkTag,
    /// What is new since the running build: each newer release's version and its notes, newest first.
    pub notes: String,
    /// The zip and its .sha256, as paths on github.com.
    zip: String,
    sha: String,
}

/// The path on github.com of one of the fork's own release files; any other address is refused.
fn asset_path(url: &str) -> Option<String> {
    let path = url.strip_prefix("https://github.com")?;
    path.starts_with(&format!("/{REPO}/releases/download/")).then(|| path.to_string())
}

/// The newest release of the fork with this processor's zip and its SHA-256.
fn newest(list: &[ApiRelease]) -> Option<ForkRelease> {
    list.iter()
        .filter(|r| !r.draft)
        .filter_map(|r| {
            let tag = ForkTag::parse(&r.tag_name)?;
            let name = format!("hypertask-{}-{ARCH}.zip", tag.shown());
            let find = |name: &str| r.assets.iter().find(|a| a.name == name).and_then(|a| asset_path(&a.browser_download_url));
            Some(ForkRelease { zip: find(&name)?, sha: find(&format!("{name}.sha256"))?, notes: String::new(), tag })
        })
        .max_by(|a, b| a.tag.order().cmp(&b.tag.order()))
}

/// The notes of every release after `running` up to `newest`, each under its version, newest first; `newest`'s own also
/// when it is the running build's.
fn notes_since(list: &[ApiRelease], running: (&Version, u32), newest: &ForkTag) -> String {
    let mut found: Vec<(ForkTag, &str)> = list
        .iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Some((ForkTag::parse(&r.tag_name)?, r.body.as_deref()?.trim())))
        .filter(|(tag, body)| !body.is_empty() && (tag == newest || (tag.order() > running && tag.order() < newest.order())))
        .collect();
    found.sort_by(|a, b| b.0.order().cmp(&a.0.order()));
    found.iter().map(|(tag, body)| format!("## {}\n{body}", tag.shown())).collect::<Vec<_>>().join("\n\n")
}

/// Worth offering: newer than the running build, or the same one while no HyperTask is installed. `installed`: there is
/// one, whether or not it is the copy that runs; a build with the release's own number is not an older one.
fn offered(release: &ForkRelease, base: &Version, revision: u32, installed: bool) -> bool {
    match release.tag.order().cmp(&(base, revision)) {
        std::cmp::Ordering::Greater => true,
        std::cmp::Ordering::Equal => !installed,
        std::cmp::Ordering::Less => false,
    }
}

/// Asks GitHub for a release of the fork to install. Waits on the network.
pub fn check() -> Result<Option<ForkRelease>, String> {
    let body = update::http_get("api.github.com", &format!("/repos/{REPO}/releases?per_page=30"), &[
        "Accept: application/vnd.github+json",
        "X-GitHub-Api-Version: 2022-11-28",
    ])?;
    let list: Vec<ApiRelease> = serde_json::from_slice(&body).map_err(|e| format!("GitHub's reply: {e}"))?;
    let base = Version::parse(super::base_version()).ok_or("this build's version")?;
    let installed = target_dir().is_some_and(|dir| dir.join(EXE).is_file());
    let release = newest(&list).filter(|r| offered(r, &base, super::FORK_REVISION, installed));
    Ok(release.map(|r| ForkRelease { notes: notes_since(&list, (&base, super::FORK_REVISION), &r.tag), ..r }))
}

/// `C:\Program Files\HyperTask`, from Windows and not from an environment variable, which the user's programs can set.
fn target_dir() -> Option<PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_ProgramFiles, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const core::ffi::c_void));
        text.map(|t| Path::new(&t).join("HyperTask"))
    }
}

/// What the Start menu shortcut and its key start: the installed copy when there is one, so a test build that sets the
/// key does not take it over. `exe`, a file of another name (the tests) or without an installed copy, stays as it is.
pub fn shortcut_target(exe: &Path) -> PathBuf {
    let ours = exe.file_name().is_some_and(|n| n.eq_ignore_ascii_case(EXE));
    target_dir().map(|dir| dir.join(EXE)).filter(|installed| ours && installed.is_file()).unwrap_or_else(|| exe.to_path_buf())
}

/// The folder of the copy that runs, and the installed copy's when that is another one. Looked up once: the page asks
/// at every frame it draws.
pub fn folders() -> Option<&'static (PathBuf, Option<PathBuf>)> {
    static FOLDERS: std::sync::LazyLock<Option<(PathBuf, Option<PathBuf>)>> = std::sync::LazyLock::new(|| {
        let running = std::env::current_exe().ok()?.parent()?.to_path_buf();
        let installed = target_dir().filter(|dir| dir.join(EXE).is_file() && !same_folder(dir, &running));
        Some((running, installed))
    });
    FOLDERS.as_ref()
}

fn same_folder(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(b.to_string_lossy().trim_end_matches('\\'))
}

fn sha256(bytes: &[u8]) -> Result<String, String> {
    use windows::Win32::Security::Cryptography::{BCRYPT_SHA256_ALG_HANDLE, BCryptHash};
    let mut hash = [0u8; 32];
    unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, bytes, &mut hash) }.ok().map_err(|e| format!("SHA-256: {}", e.message()))?;
    Ok(hash.iter().map(|b| format!("{b:02x}")).collect())
}

/// The hash in a `.sha256` file: "<64 hex digits>  <name>".
fn published_hash(text: &str) -> Option<String> {
    let hash = text.split_whitespace().next()?;
    (hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit())).then(|| hash.to_ascii_lowercase())
}

/// hypertask.exe out of the zip, through Windows' own tar.exe (it reads zips), so no zip library is needed.
fn unpack(zip: &[u8], dir: &Path) -> Result<PathBuf, String> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let file = dir.join("fork.zip");
    std::fs::write(&file, zip).map_err(|e| format!("{}: {e}", file.display()))?;
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into());
    let out = Command::new(Path::new(&root).join(r"System32\tar.exe"))
        .args(["-xf", "fork.zip", EXE])
        .current_dir(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("tar: {e}"))?;
    if !out.status.success() {
        return Err(format!("tar: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(dir.join(EXE))
}

/// Downloads and checks the release's exe into `dir`: its path and SHA-256.
fn fetch(release: &ForkRelease, dir: &Path) -> Result<(PathBuf, String), String> {
    let sums = update::http_get("github.com", &release.sha, &[])?;
    let expected = published_hash(&String::from_utf8_lossy(&sums)).ok_or("the release's .sha256 file is not readable")?;
    let zip = update::http_get_limited("github.com", &release.zip, &[], MAX_ZIP)?;
    if sha256(&zip)? != expected {
        return Err("the download does not match its SHA-256".into());
    }
    let exe = unpack(&zip, dir)?;
    let bytes = std::fs::read(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    Ok((exe, sha256(&bytes)?))
}

/// Downloads, checks and installs `release` (one UAC prompt). Then `start_installed`.
pub fn install(release: &ForkRelease) -> Result<(), String> {
    let dir = TempDir::new("hypertask-fork-install")?;
    let (exe, hash) = fetch(release, &dir.0)?;
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let args = [HELPER_ARG.to_string(), exe.display().to_string(), hash];
    let handle = crate::win::elevate::spawn_elevated(&me, &crate::win::elevate::quote_args(&args))
        .ok_or("the administrator prompt was declined")?;
    match crate::win::elevate::wait_exit_code(handle) as i32 {
        DONE => Ok(()),
        code => Err(format!("could not write to Program Files (code {code})")),
    }
}

/// Starts the installed copy, which waits for this one to exit; the caller quits next.
pub fn start_installed() -> Result<(), String> {
    let exe = target_dir().ok_or("Program Files not found")?.join(EXE);
    let args = crate::args::parse(std::env::args().skip(1)).restart_args(std::process::id());
    Command::new(&exe).args(args).spawn().map(|_| ()).map_err(|e| format!("{}: {e}", exe.display()))
}

/// The elevated helper's job, when this start is one: its exit code. Called first thing in `main`.
pub fn helper() -> Option<i32> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [flag, exe, hash] = args.as_slice() else { return None };
    if flag != HELPER_ARG {
        return None;
    }
    if !crate::win::shell::is_elevated() {
        log::warn!("the install helper was started without administrator rights; refusing");
        return Some(FAILED);
    }
    let result = target_dir().ok_or_else(|| "Program Files not found".to_string()).and_then(|dir| replace(Path::new(exe), hash, &dir));
    Some(match result {
        Ok(()) => DONE,
        Err(e) => {
            log::warn!("install: {e}");
            FAILED
        }
    })
}

/// Puts `exe` in `dir` when its bytes have the SHA-256 `hash`. A running exe can be renamed but not written, so the
/// old one steps aside first, and comes back if the new one cannot take its place.
fn replace(exe: &Path, hash: &str, dir: &Path) -> Result<(), String> {
    let bytes = std::fs::read(exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    if sha256(&bytes)? != hash {
        return Err("the file changed after it was checked".into());
    }
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // what earlier updates left behind because it was still running
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with("hypertask.old-") && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let (new, now, old) = (dir.join("hypertask.new.exe"), dir.join(EXE), dir.join(format!("hypertask.old-{}.exe", std::process::id())));
    std::fs::write(&new, &bytes).map_err(|e| format!("{}: {e}", new.display()))?;
    let had_one = now.exists();
    if had_one && let Err(e) = std::fs::rename(&now, &old) {
        let _ = std::fs::remove_file(&new);
        return Err(format!("{}: {e}", now.display()));
    }
    if let Err(e) = std::fs::rename(&new, &now) {
        if had_one {
            let _ = std::fs::rename(&old, &now);
        }
        let _ = std::fs::remove_file(&new);
        return Err(format!("{}: {e}", now.display()));
    }
    // refused while the old one runs: the next update removes it
    let _ = std::fs::remove_file(&old);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, draft: bool, with_hash: bool) -> ApiRelease {
        let shown = ForkTag::parse(tag).map(|t| t.shown()).unwrap_or_default();
        let name = format!("hypertask-{shown}-{ARCH}.zip");
        let asset = |name: String| ApiAsset {
            browser_download_url: format!("https://github.com/{REPO}/releases/download/{tag}/{name}"),
            name,
        };
        let mut assets = vec![asset(name.clone())];
        if with_hash {
            assets.push(asset(format!("{name}.sha256")));
        }
        ApiRelease { tag_name: tag.into(), body: Some(format!("- in {shown}\r\n")), draft, assets }
    }

    #[test]
    fn the_newest_complete_release_of_the_fork_is_found() {
        let list = [
            release("fork-v0.3.0-1", false, true),
            release("fork-v0.3.1-2", false, true),
            release("fork-v0.3.1-1", false, true),
            release("fork-v0.5.0-1", true, true),
            release("fork-v0.4.0-1", false, false),
            release("v0.9.0", false, true),
        ];
        let r = newest(&list).unwrap();
        assert_eq!(r.tag.shown(), "0.3.1-fork.2");
        assert!(r.sha.ends_with(".zip.sha256") && r.zip.starts_with("/FrancescoDT-me/hypertask/releases/download/"));
        assert_eq!(newest(&[]), None);
    }

    #[test]
    fn the_notes_cover_every_release_that_was_skipped() {
        let list = [
            release("fork-v0.3.1-4", false, true),
            release("fork-v0.3.2-4", false, true),
            release("fork-v0.3.2-6", false, true),
            release("fork-v0.3.2-5", false, true),
            release("fork-v0.3.2-7", true, true),
        ];
        let base = Version::parse("0.3.1").unwrap();
        let tag = newest(&list).unwrap().tag;
        let expected = "## 0.3.2-fork.6\n- in 0.3.2-fork.6\n\n## 0.3.2-fork.5\n- in 0.3.2-fork.5\n\n## 0.3.2-fork.4\n- in 0.3.2-fork.4";
        assert_eq!(notes_since(&list, (&base, 4), &tag), expected);
        // the same build, offered because none is installed
        assert_eq!(notes_since(&list, (&tag.version, 6), &tag), "## 0.3.2-fork.6\n- in 0.3.2-fork.6");
    }

    /// The release's workflow takes its notes from there, and stops without them.
    #[test]
    fn the_changelog_names_this_revision() {
        let changelog = include_str!("../../FORK_CHANGELOG.md");
        assert!(changelog.is_ascii(), "the workflow's console would garble it");
        let ending = format!("-fork.{}", super::super::FORK_REVISION);
        assert!(changelog.lines().filter_map(|l| l.strip_prefix("## ")?.split(' ').next()).any(|version| version.ends_with(&ending)), "{ending} is not in FORK_CHANGELOG.md");
    }

    #[test]
    fn a_file_from_elsewhere_is_refused() {
        for bad in ["https://github.com/other/hypertask/releases/download/x/y.zip", "https://github.com.evil.test/x", "http://github.com/x"] {
            assert_eq!(asset_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_same_build_is_offered_only_until_it_is_installed() {
        let r = newest(&[release("fork-v0.3.1-2", false, true)]).unwrap();
        let v = |s: &str| Version::parse(s).unwrap();
        assert!(offered(&r, &v("0.3.0"), 9, true));
        assert!(offered(&r, &v("0.3.1"), 1, true));
        assert!(offered(&r, &v("0.3.1"), 2, false));
        assert!(!offered(&r, &v("0.3.1"), 2, true));
        assert!(!offered(&r, &v("0.3.1"), 3, false));
        assert!(!offered(&r, &v("0.4.0"), 1, false));
    }

    #[test]
    fn hashes_are_computed_and_read() {
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256(b"abc").unwrap(), abc);
        assert_eq!(published_hash(&format!("{}  hypertask.zip\r\n", abc.to_uppercase())).as_deref(), Some(abc));
        assert_eq!(published_hash("Not Found"), None);
        assert_eq!(published_hash(""), None);
    }

    #[test]
    fn the_exe_is_replaced_only_by_the_checked_bytes() {
        let top = TempDir::new("hypertask-fork-test").unwrap();
        let (src, dir) = (top.0.join("staged.exe"), top.0.join("HyperTask"));
        let names = || {
            let mut v: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into()).collect();
            v.sort();
            v
        };
        std::fs::write(&src, b"abc").unwrap();
        replace(&src, &sha256(b"abc").unwrap(), &dir).unwrap();
        assert_eq!(std::fs::read(dir.join(EXE)).unwrap(), b"abc");
        std::fs::write(&src, b"def").unwrap();
        assert!(replace(&src, &sha256(b"abc").unwrap(), &dir).is_err());
        assert_eq!(std::fs::read(dir.join(EXE)).unwrap(), b"abc");
        replace(&src, &sha256(b"def").unwrap(), &dir).unwrap();
        assert_eq!(std::fs::read(dir.join(EXE)).unwrap(), b"def");
        assert_eq!(names(), [EXE]);
    }

    #[test]
    fn a_folder_is_the_same_whatever_its_case() {
        let installed = Path::new(r"C:\Program Files\HyperTask");
        assert!(same_folder(installed, Path::new(r"c:\program files\hypertask\")));
        assert!(!same_folder(installed, Path::new(r"D:\build\release")));
    }

    #[test]
    fn the_shortcut_starts_the_installed_copy() {
        let build = Path::new(r"D:\build\release\hypertask.exe");
        let installed = target_dir().unwrap().join(EXE);
        assert_eq!(shortcut_target(build), if installed.is_file() { installed } else { build.to_path_buf() });
        let other = Path::new(r"D:\build\debug\deps\hypertask-1234.exe");
        assert_eq!(shortcut_target(other), other);
    }

    /// A program that runs from the installed place does not stop its own update.
    #[test]
    fn a_running_exe_is_replaced() {
        let top = TempDir::new("hypertask-fork-test").unwrap();
        let (src, dir) = (top.0.join("staged.exe"), top.0.join("HyperTask"));
        std::fs::create_dir(&dir).unwrap();
        let root = std::env::var_os("SystemRoot").unwrap();
        std::fs::copy(Path::new(&root).join(r"System32\ping.exe"), dir.join(EXE)).unwrap();
        let mut running =
            Command::new(dir.join(EXE)).args(["-n", "30", "127.0.0.1"]).stdout(std::process::Stdio::null()).spawn().unwrap();
        std::fs::write(&src, b"new").unwrap();
        let replaced = replace(&src, &sha256(b"new").unwrap(), &dir);
        let _ = running.kill();
        let _ = running.wait();
        replaced.unwrap();
        assert_eq!(std::fs::read(dir.join(EXE)).unwrap(), b"new");
    }

    /// Calls GitHub: `cargo test the_forks_release_downloads -- --ignored`. Needs a published release of the fork.
    #[test]
    #[ignore]
    fn the_forks_release_downloads() {
        let body = update::http_get("api.github.com", &format!("/repos/{REPO}/releases?per_page=30"), &[]).unwrap();
        let release = newest(&serde_json::from_slice::<Vec<ApiRelease>>(&body).unwrap()).expect("a release of the fork");
        let dir = TempDir::new("hypertask-fork-test").unwrap();
        let (exe, hash) = fetch(&release, &dir.0).unwrap();
        assert!(std::fs::metadata(exe).unwrap().len() > 1_000_000);
        assert_eq!(hash.len(), 64);
    }
}
