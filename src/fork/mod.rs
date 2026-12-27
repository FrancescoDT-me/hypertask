//! The fork's own code (FrancescoDT-me/hypertask). The original's files only carry short hooks marked `// fork:`, so an
//! update of the original meets this code on those lines at most. Every change is behind a switch of the fork's
//! Settings page (`settings_page`); all switches off is HyperTask as the original ships it.

pub mod compat;
pub mod config;
pub mod dialog;
pub mod install;
pub mod perf;
pub mod promote;
pub mod sensors;
pub mod settings_page;
pub mod tray;
pub mod ui;
pub mod update;

/// This fork's own revision on top of the original's version: "0.3.0-fork.1". The original's version (Cargo.toml) is
/// never changed by the fork, so an update brings its new number in by itself.
pub const FORK_REVISION: u32 = 8;

pub const FORK_REPO: &str = "https://github.com/FrancescoDT-me/hypertask";
/// Where the driver of "Processor temperature" is installed from.
pub const PAWNIO: &str = "https://pawnio.eu";
pub const UPSTREAM_REPO: &str = "https://github.com/gelenmedya/hypertask";

/// The original's version this build is based on.
pub fn base_version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub fn fork_version() -> String {
    format!("{}-fork.{FORK_REVISION}", base_version())
}

/// Whether .github/workflows/fork-release.yml built this copy. One built on a PC has the number of the last release, but
/// maybe other code: its version says so.
pub fn released() -> bool {
    option_env!("HYPERTASK_FORK_RELEASE").is_some()
}

/// Opens a web page in the default browser, on a thread of its own: the shell may take a moment.
pub fn open_url(url: &'static str) {
    open_url_owned(url.to_string());
}

/// `open_url` for an address known only at run time (a release's page).
pub fn open_url_owned(url: String) {
    drop(crate::blocking::run("hypertask-fork-url", move || {
        use windows::Win32::UI::Shell::ShellExecuteW;
        use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
        use windows::core::{PCWSTR, w};
        let wide: Vec<u16> = url.encode_utf16().chain(Some(0)).collect();
        unsafe {
            ShellExecuteW(None, w!("open"), PCWSTR(wide.as_ptr()), None, None, SW_SHOWNORMAL);
        }
    }));
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_fork_version_names_its_base() {
        assert_eq!(super::fork_version(), format!("{}-fork.{}", env!("CARGO_PKG_VERSION"), super::FORK_REVISION));
    }
}
