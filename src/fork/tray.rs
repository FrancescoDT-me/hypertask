//! "Keep recording with the window closed": closing the window hides it and leaves an icon by the clock, and the
//! machine goes on being measured every second, as with the window open, so the charts have no hole. A click on the
//! icon (or another start of HyperTask) brings the window back; its menu quits. No icon, no hiding: when Windows does
//! not take it the window closes as the original's does.
//!
//! The icon belongs to a window of a thread of its own, there only while HyperTask's window is hidden.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedSender, unbounded};
use gpui_kit::{AnyWindowHandle, App, Window};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, ChangeWindowMessageFilterEx, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    DestroyWindow, DispatchMessageW, GetMessageW, GetSystemMetrics, HICON, IMAGE_ICON, IsWindowVisible, LR_DEFAULTCOLOR,
    LoadImageW, MF_STRING, MSG, MSGFLT_ALLOW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW,
    SM_CXSMICON, SM_CYSMICON, SW_HIDE, SW_SHOW, SetForegroundWindow, SetMenuDefaultItem, ShowWindow, TPM_NONOTIFY,
    TPM_RETURNCMD, TPM_RIGHTBUTTON, TrackPopupMenu, WINDOW_STYLE, WM_APP, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY, WM_NULL,
    WM_USER, WNDCLASSW, WS_EX_TOOLWINDOW,
};
use windows::core::{HSTRING, PCWSTR, w};

use super::config::{self, Flag};
use crate::text;

/// The icon's own messages. `NIN_KEYSELECT` (Enter on the icon) is a macro in Windows' headers: `NIN_SELECT | 1`.
const ICON: u32 = WM_APP + 1;
const KEY_SELECT: u32 = WM_USER + 1;
const OPEN: usize = 1;
const QUIT: usize = 2;

/// The window is to be hidden, or already is.
static HIDDEN: AtomicBool = AtomicBool::new(false);
/// The window the icon belongs to, 0 while there is none.
static OWNER: AtomicIsize = AtomicIsize::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Event {
    /// The icon is there: the window can go.
    Shown,
    Open,
    Quit,
}

thread_local! {
    /// Where the icon's thread says what happened to the icon.
    static EVENTS: RefCell<Option<UnboundedSender<Event>>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: std::cell::Cell<u32> = const { std::cell::Cell::new(0) };
}

/// The collector keeps the pace of an open window, closed or minimized.
pub fn records() -> bool {
    config::active(Flag::KeepRecording)
}

/// Called once for the main window: from here on its close button asks the switch what to do.
pub fn attach(window: &mut Window, cx: &mut App) {
    let hwnd = crate::app::hwnd_of(window);
    let handle = window.window_handle();
    window.on_window_should_close(cx, move |_, cx| {
        if !records() {
            return true;
        }
        hide(hwnd, handle, cx);
        false
    });
}

fn hide(hwnd: isize, handle: AnyWindowHandle, cx: &mut App) {
    if hwnd == 0 || HIDDEN.swap(true, Ordering::SeqCst) {
        return;
    }
    let (tx, mut events) = unbounded();
    drop(crate::blocking::run("hypertask-fork-tray", move || {
        if let Err(e) = unsafe { icon(tx) } {
            log::warn!("the icon by the clock: {e}");
        }
    }));
    cx.spawn(async move |cx| {
        let mut shown = false;
        while let Some(event) = events.next().await {
            match event {
                // brought back before the icon was there
                Event::Shown if !HIDDEN.load(Ordering::SeqCst) => {
                    shown = true;
                    remove_icon();
                }
                Event::Shown => {
                    shown = true;
                    // outside of `update`: Windows calls the window back at once
                    let _ = unsafe { ShowWindow(HWND(hwnd as _), SW_HIDE) };
                }
                Event::Open => {
                    restore(hwnd);
                    let _ = handle.update(cx, |_, window, cx| {
                        window.activate_window();
                        cx.activate(true);
                    });
                }
                Event::Quit => {
                    let _ = handle.update(cx, |_, window, _| window.remove_window());
                }
            }
        }
        if !shown {
            HIDDEN.store(false, Ordering::SeqCst);
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        }
    })
    .detach();
}

/// The window back on screen and the icon gone; nothing when it was not hidden. Not from inside an `update` of the
/// window: Windows calls it back at once.
pub fn restore(hwnd: isize) {
    if !HIDDEN.swap(false, Ordering::SeqCst) {
        return;
    }
    remove_icon();
    let hwnd = HWND(hwnd as _);
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_SHOW);
        }
    }
}

fn remove_icon() {
    let owner = OWNER.load(Ordering::SeqCst);
    if owner != 0 {
        let _ = unsafe { PostMessageW(Some(HWND(owner as _)), WM_CLOSE, WPARAM(0), LPARAM(0)) };
    }
}

fn say(event: Event) {
    EVENTS.with_borrow(|tx| {
        if let Some(tx) = tx {
            let _ = tx.unbounded_send(event);
        }
    });
}

/// The whole life of the icon, on its own thread: returns when it is gone.
unsafe fn icon(events: UnboundedSender<Event>) -> windows::core::Result<()> {
    unsafe {
        let module = GetModuleHandleW(None)?;
        let class = w!("HyperTaskTray");
        // registered again by a later icon: that fails, and the first one serves
        RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(proc), hInstance: module.into(), lpszClassName: class, ..Default::default() });
        // a hidden window of the ordinary kind: a message-only one does not hear that the taskbar is new
        let owner = CreateWindowExW(WS_EX_TOOLWINDOW, class, w!("HyperTask"), WINDOW_STYLE(0), 0, 0, 0, 0, None, None, Some(module.into()), None)?;
        let created = RegisterWindowMessageW(w!("TaskbarCreated"));
        // Explorer may say so to a HyperTask that runs as administrator too
        let _ = ChangeWindowMessageFilterEx(owner, created, MSGFLT_ALLOW, None);
        TASKBAR_CREATED.set(created);
        if !add(owner) {
            let error = windows::core::Error::from_thread();
            let _ = DestroyWindow(owner);
            return Err(error);
        }
        OWNER.store(owner.0 as isize, Ordering::SeqCst);
        EVENTS.set(Some(events));
        say(Event::Shown);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
            DispatchMessageW(&msg);
        }
        EVENTS.set(None);
        Ok(())
    }
}

fn data(owner: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW { cbSize: size_of::<NOTIFYICONDATAW>() as u32, hWnd: owner, uID: 1, ..Default::default() };
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    data
}

unsafe fn add(owner: HWND) -> bool {
    unsafe {
        // HyperTask's own icon, number 1 of the exe (hypertask.rc)
        let icon = GetModuleHandleW(None).and_then(|module| {
            let id = PCWSTR(std::ptr::without_provenance(1));
            LoadImageW(Some(module.into()), id, IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR)
        });
        let data = NOTIFYICONDATAW {
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: ICON,
            hIcon: icon.map(|i| HICON(i.0)).unwrap_or_default(),
            szTip: super::perf::limits::field(text::fork_tray_tip()),
            ..data(owner)
        };
        Shell_NotifyIconW(NIM_ADD, &data).as_bool() && Shell_NotifyIconW(NIM_SETVERSION, &data).as_bool()
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match msg {
            ICON => {
                let chosen = match lparam.0 as u32 & 0xffff {
                    NIN_SELECT | KEY_SELECT => OPEN,
                    WM_CONTEXTMENU => menu(hwnd, wparam.0 as i16 as i32, (wparam.0 >> 16) as i16 as i32),
                    _ => 0,
                };
                if chosen != 0 {
                    say(if chosen == QUIT { Event::Quit } else { Event::Open });
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data(hwnd));
                let _ = OWNER.compare_exchange(hwnd.0 as isize, 0, Ordering::SeqCst, Ordering::SeqCst);
                PostQuitMessage(0);
                LRESULT(0)
            }
            // Explorer started again: its icons are gone
            _ if msg != 0 && msg == TASKBAR_CREATED.get() => {
                if !add(hwnd) {
                    log::warn!("the icon by the clock did not come back: the window does");
                    say(Event::Open);
                    let _ = DestroyWindow(hwnd);
                }
                LRESULT(0)
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }
}

/// What was chosen, 0 for nothing.
unsafe fn menu(owner: HWND, x: i32, y: i32) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else { return 0 };
        let _ = AppendMenuW(menu, MF_STRING, OPEN, &HSTRING::from(text::fork_tray_open()));
        let _ = AppendMenuW(menu, MF_STRING, QUIT, &HSTRING::from(text::fork_tray_quit()));
        let _ = SetMenuDefaultItem(menu, OPEN as u32, 0);
        let at = POINT { x, y };
        // without the foreground the menu stays open when the user clicks elsewhere
        let _ = SetForegroundWindow(owner);
        let chosen = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON, at.x, at.y, None, owner, None);
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    }
}
