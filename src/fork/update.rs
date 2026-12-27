//! Phase 2, first part: the daily look for a new release of the original HyperTask (`gelenmedya/hypertask`).
//!
//! GitHub's public API is read over WinHTTP (in the `windows` crate already, no new dependency): no token, no account.
//! A release newer than the version this fork is built on (`super::base_version`) is offered on the Settings page and
//! by the Settings icon of the rail. Drafts are never offered; pre-releases only with their switch on.
//!
//! The check runs on a thread of its own; the interface only reads `status()`.

use std::cmp::Ordering;
use std::sync::{LazyLock, RwLock};
use std::time::{Duration, Instant};

/// The original's releases, newest first (GitHub's order), more than enough to find the newest of each kind.
const HOST: &str = "api.github.com";
const RELEASES_PATH: &str = "/repos/gelenmedya/hypertask/releases?per_page=30";
/// After a check that worked.
pub const EVERY: Duration = Duration::from_secs(24 * 60 * 60);
/// After one that did not (no network, GitHub's limit): sooner, but not every minute.
pub const RETRY: Duration = Duration::from_secs(60 * 60);
/// A reply larger than this is not GitHub's list.
const MAX_REPLY: usize = 4 * 1024 * 1024;

/// A version as the original tags it: `v0.3.0`, `0.4.0-beta.1`. A missing patch reads as 0; build metadata (`+...`)
/// is dropped. Ordered as semantic versioning orders them: a pre-release comes before its release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Version {
    core: [u64; 3],
    pre: Option<String>,
}

impl Version {
    pub fn parse(text: &str) -> Option<Version> {
        let text = text.trim();
        let text = text.strip_prefix(['v', 'V']).unwrap_or(text);
        let text = text.split('+').next().unwrap_or(text);
        let (core_text, pre) = match text.split_once('-') {
            Some((c, p)) if !p.is_empty() => (c, Some(p.to_string())),
            Some(_) => return None,
            None => (text, None),
        };
        let parts: Vec<&str> = core_text.split('.').collect();
        if parts.len() < 2 || parts.len() > 3 {
            return None;
        }
        let mut core = [0u64; 3];
        for (slot, part) in core.iter_mut().zip(&parts) {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            *slot = part.parse().ok()?;
        }
        Some(Version { core, pre })
    }

    pub fn is_prerelease(&self) -> bool {
        self.pre.is_some()
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| match (&self.pre, &other.pre) {
            (None, None) => Ordering::Equal,
            (None, Some(_)) => Ordering::Greater,
            (Some(_), None) => Ordering::Less,
            (Some(a), Some(b)) => compare_pre(a, b),
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Dot by dot: numbers as numbers and before words; more parts after equal ones come later.
fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut a = a.split('.');
    let mut b = b.split('.');
    loop {
        match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                let order = match (x.parse::<u64>(), y.parse::<u64>()) {
                    (Ok(m), Ok(n)) => m.cmp(&n),
                    (Ok(_), Err(_)) => Ordering::Less,
                    (Err(_), Ok(_)) => Ordering::Greater,
                    (Err(_), Err(_)) => x.cmp(y),
                };
                if order != Ordering::Equal {
                    return order;
                }
            }
        }
    }
}

/// One entry of GitHub's list, only the fields used.
#[derive(serde::Deserialize, Clone, Debug)]
struct ApiRelease {
    tag_name: String,
    name: Option<String>,
    body: Option<String>,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// A release of the original newer than this fork's base.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub tag: String,
    pub version: Version,
    pub name: String,
    pub notes: String,
    pub url: String,
    pub prerelease: bool,
}

/// What the last check found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status {
    NotChecked,
    Checking,
    /// Nothing newer; the newest release seen (or the base, when the list is empty).
    UpToDate { newest: String },
    Available(Release),
    Failed(String),
}

/// The newest release worth offering, if any: not a draft, a pre-release only when asked for, and newer than `base`.
/// A tag that is not a version is skipped.
fn newest(list: &[ApiRelease], prereleases: bool) -> Option<(Version, &ApiRelease)> {
    list.iter()
        .filter(|r| !r.draft)
        .filter_map(|r| Version::parse(&r.tag_name).map(|v| (v, r)))
        .filter(|(v, r)| prereleases || !(r.prerelease || v.is_prerelease()))
        .max_by(|a, b| a.0.cmp(&b.0))
}

fn judge(list: &[ApiRelease], base: &Version, prereleases: bool) -> Status {
    match newest(list, prereleases) {
        Some((version, r)) if version > *base => Status::Available(Release {
            tag: r.tag_name.clone(),
            prerelease: r.prerelease || version.is_prerelease(),
            version,
            name: r.name.clone().filter(|n| !n.trim().is_empty()).unwrap_or_else(|| r.tag_name.clone()),
            notes: r.body.clone().unwrap_or_default(),
            url: r.html_url.clone(),
        }),
        Some((_, r)) => Status::UpToDate { newest: r.tag_name.clone() },
        None => Status::UpToDate { newest: format!("v{}", super::base_version()) },
    }
}

/// The start of a changelog, for the Settings page: markdown marks taken off, blank lines folded, at most `lines` lines of text.
pub fn notes_preview(notes: &str, lines: usize) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut blank = false;
    let mut shown = 0;
    for line in notes.lines() {
        let line = line.trim().trim_start_matches('#').trim();
        if line.is_empty() {
            blank = !out.is_empty();
            continue;
        }
        if shown >= lines {
            out.push("…".into());
            break;
        }
        if blank {
            out.push(String::new());
            blank = false;
        }
        let line = line.strip_prefix("* ").map(|l| format!("• {l}")).unwrap_or_else(|| line.to_string());
        let line = line.strip_prefix("- ").map(|l| format!("• {l}")).unwrap_or(line);
        out.push(line.replace("**", "").replace('`', ""));
        shown += 1;
    }
    out.join("\n")
}

struct State {
    status: Status,
    /// When the next scheduled check is due; `None` before the first.
    next: Option<Instant>,
}

static STATE: LazyLock<RwLock<State>> = LazyLock::new(|| RwLock::new(State { status: Status::NotChecked, next: None }));

fn write() -> std::sync::RwLockWriteGuard<'static, State> {
    match STATE.write() {
        Ok(g) => g,
        Err(poisoned) => poisoned.into_inner(),
    }
}

pub fn status() -> Status {
    STATE.read().map(|s| s.status.clone()).unwrap_or(Status::NotChecked)
}

/// Whether a scheduled check is due now (none running).
pub fn due() -> bool {
    let s = STATE.read();
    let Ok(s) = s else { return false };
    s.status != Status::Checking && s.next.is_none_or(|t| Instant::now() >= t)
}

/// Marks a check as started; `false` when one already runs.
pub fn begin() -> bool {
    let mut s = write();
    if s.status == Status::Checking {
        return false;
    }
    s.status = Status::Checking;
    true
}

/// Runs a check: blocking, so on a thread of its own (`crate::blocking::run`). Call `begin` first.
pub fn check(prereleases: bool) -> Status {
    let result = fetch().and_then(|body| {
        serde_json::from_slice::<Vec<ApiRelease>>(&body).map_err(|e| format!("GitHub's reply: {e}"))
    });
    let base = Version::parse(super::base_version()).unwrap_or(Version { core: [0; 3], pre: None });
    let status = match result {
        Ok(list) => judge(&list, &base, prereleases),
        Err(e) => {
            log::warn!("fork update check: {e}");
            Status::Failed(e)
        }
    };
    let mut s = write();
    s.next = Some(Instant::now() + if matches!(status, Status::Failed(_)) { RETRY } else { EVERY });
    s.status = status.clone();
    status
}

/// A release of the fork itself waits to be installed, as the page's last look found.
static FORK_WAITS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn set_fork_waits(waits: bool) {
    FORK_WAITS.store(waits, std::sync::atomic::Ordering::Relaxed);
}

/// A new release waits, of the fork or of the original; the original's only for who can bring it into the fork.
pub fn waits() -> bool {
    use super::compat::{self, Compat};
    FORK_WAITS.load(std::sync::atomic::Ordering::Relaxed)
        || matches!(status(), Status::Available(r) if !matches!(compat::status(&r.tag), Compat::Unknown | Compat::NotOurs))
}

/// The rail's icon for the Settings page: an arrow while a new release waits.
pub fn rail_icon() -> &'static str {
    if waits() { "icons/circle-arrow-up.svg" } else { "icons/settings.svg" }
}

/// GitHub's list of the original's releases, as bytes.
fn fetch() -> Result<Vec<u8>, String> {
    http_get(HOST, RELEASES_PATH, &[
        "Accept: application/vnd.github+json",
        "X-GitHub-Api-Version: 2022-11-28",
    ])
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

/// A WinHTTP handle, closed when dropped.
struct Handle(*mut core::ffi::c_void);

impl Drop for Handle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = windows::Win32::Networking::WinHttp::WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// `http_get_limited` for a short answer.
pub fn http_get(host: &str, path: &str, headers: &[&str]) -> Result<Vec<u8>, String> {
    http_get_limited(host, path, headers, MAX_REPLY)
}

/// One HTTPS GET through the system's proxy settings (redirects followed, never to plain HTTP); the body when the
/// answer is 200 and not over `limit` bytes.
pub fn http_get_limited(host: &str, path: &str, headers: &[&str], limit: usize) -> Result<Vec<u8>, String> {
    use windows::Win32::Networking::WinHttp::*;
    use windows::core::{PCWSTR, w};

    let agent = wide(&format!("HyperTask-fork/{}", super::fork_version()));
    let host_w = wide(host);
    let path_w = wide(path);
    let header_text: Vec<u16> = headers.join("\r\n").encode_utf16().collect();
    let fail = |what: &str, e: windows::core::Error| format!("{what}: {}", e.message());
    unsafe {
        let session = Handle(WinHttpOpen(PCWSTR(agent.as_ptr()), WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, PCWSTR::null(), PCWSTR::null(), 0));
        if session.0.is_null() {
            return Err(fail("WinHttpOpen", windows::core::Error::from_thread()));
        }
        // resolve, connect, send, receive: a stuck network costs at most these
        let _ = WinHttpSetTimeouts(session.0, 10_000, 10_000, 15_000, 20_000);
        let connect = Handle(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if connect.0.is_null() {
            return Err(fail("WinHttpConnect", windows::core::Error::from_thread()));
        }
        let request = Handle(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return Err(fail("WinHttpOpenRequest", windows::core::Error::from_thread()));
        }
        let extra = (!header_text.is_empty()).then_some(header_text.as_slice());
        WinHttpSendRequest(request.0, extra, None, 0, 0, 0).map_err(|e| fail("WinHttpSendRequest", e))?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(|e| fail("WinHttpReceiveResponse", e))?;
        let mut code: u32 = 0;
        let mut size = std::mem::size_of::<u32>() as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut code as *mut u32 as *mut core::ffi::c_void),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(|e| fail("WinHttpQueryHeaders", e))?;
        let mut body = Vec::new();
        loop {
            let mut available: u32 = 0;
            WinHttpQueryDataAvailable(request.0, &mut available).map_err(|e| fail("WinHttpQueryDataAvailable", e))?;
            if available == 0 {
                break;
            }
            let start = body.len();
            body.resize(start + available as usize, 0);
            let mut read: u32 = 0;
            WinHttpReadData(request.0, body[start..].as_mut_ptr().cast(), available, &mut read)
                .map_err(|e| fail("WinHttpReadData", e))?;
            body.truncate(start + read as usize);
            if read == 0 {
                break;
            }
            if body.len() > limit {
                return Err(format!("the reply from {host} is too large"));
            }
        }
        if code != 200 {
            // GitHub's limit for calls without an account (60 an hour) answers 403 or 429
            return Err(match code {
                403 | 429 => format!("{host} asks to wait (HTTP {code})"),
                _ => format!("HTTP {code} from {host}"),
            });
        }
        Ok(body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Version {
        Version::parse(s).unwrap_or_else(|| panic!("{s} does not parse"))
    }

    fn rel(tag: &str, prerelease: bool, draft: bool) -> ApiRelease {
        ApiRelease {
            tag_name: tag.into(),
            name: Some(format!("HyperTask {tag}")),
            body: Some("notes".into()),
            html_url: format!("https://github.com/gelenmedya/hypertask/releases/tag/{tag}"),
            draft,
            prerelease,
        }
    }

    #[test]
    fn versions_read_as_the_original_tags_them() {
        assert_eq!(v("v0.3.0"), v("0.3.0"));
        assert_eq!(v("0.3"), v("0.3.0"));
        assert_eq!(v("v1.2.3+build.5"), v("1.2.3"));
        assert!(v("0.4.0-beta.1").is_prerelease());
        for bad in ["", "v", "x.y.z", "1", "1.2.3.4", "1..3", "1.2.3-", "-1.2.3", "v1.2.a"] {
            assert_eq!(Version::parse(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn versions_order_as_semver() {
        let order = [
            "0.2.0", "0.2.10", "0.3.0-alpha", "0.3.0-alpha.1", "0.3.0-alpha.beta", "0.3.0-beta", "0.3.0-beta.2",
            "0.3.0-beta.11", "0.3.0-rc.1", "0.3.0", "0.3.1", "1.0.0",
        ];
        for pair in order.windows(2) {
            assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
        }
    }

    #[test]
    fn the_newest_newer_release_is_offered() {
        let list = [rel("v0.3.0", false, false), rel("v0.4.0", false, false), rel("v0.3.5", false, false)];
        let Status::Available(r) = judge(&list, &v("0.3.0"), false) else { panic!() };
        assert_eq!(r.tag, "v0.4.0");
        assert!(!r.prerelease);
    }

    #[test]
    fn nothing_newer_is_up_to_date() {
        let list = [rel("v0.2.0", false, false), rel("v0.3.0", false, false)];
        assert_eq!(judge(&list, &v("0.3.0"), false), Status::UpToDate { newest: "v0.3.0".into() });
        assert!(matches!(judge(&[], &v("0.3.0"), true), Status::UpToDate { .. }));
    }

    #[test]
    fn drafts_never_and_prereleases_only_when_asked() {
        let list = [rel("v0.3.0", false, false), rel("v0.5.0", false, true), rel("v0.4.0-beta.1", true, false)];
        assert_eq!(judge(&list, &v("0.3.0"), false), Status::UpToDate { newest: "v0.3.0".into() });
        let Status::Available(r) = judge(&list, &v("0.3.0"), true) else { panic!() };
        assert_eq!(r.tag, "v0.4.0-beta.1");
        assert!(r.prerelease);
        // a pre-release by its tag alone counts as one too
        let list = [rel("v0.4.0-rc.1", false, false)];
        assert!(matches!(judge(&list, &v("0.3.0"), false), Status::UpToDate { .. }));
    }

    #[test]
    fn a_tag_that_is_not_a_version_is_skipped() {
        let list = [rel("nightly", false, false), rel("v0.3.1", false, false)];
        let Status::Available(r) = judge(&list, &v("0.3.0"), false) else { panic!() };
        assert_eq!(r.tag, "v0.3.1");
    }

    #[test]
    fn githubs_list_parses() {
        let json = r#"[{"tag_name":"v0.4.0","name":"","body":null,"html_url":"https://x","draft":false,"prerelease":false,"assets":[]}]"#;
        let list: Vec<ApiRelease> = serde_json::from_str(json).unwrap();
        let Status::Available(r) = judge(&list, &v("0.3.0"), false) else { panic!() };
        assert_eq!(r.name, "v0.4.0");
        assert_eq!(r.notes, "");
    }

    /// Calls GitHub: `cargo test the_original_answers -- --ignored`.
    #[test]
    #[ignore]
    fn the_original_answers() {
        let list: Vec<ApiRelease> = serde_json::from_slice(&fetch().unwrap()).unwrap();
        assert!(list.iter().any(|r| r.tag_name == "v0.3.0"));
    }

    #[test]
    fn the_changelog_preview_is_plain_and_short() {
        let notes = "## What's new\n\n* **Faster** start\n- `rules.toml` reload\n\n\nLast line\nmore\nmore";
        assert_eq!(notes_preview(notes, 3), "What's new\n\n• Faster start\n• rules.toml reload\n…");
        assert_eq!(notes_preview("", 5), "");
        assert_eq!(notes_preview("\n\none\n\n", 5), "one");
    }
}
