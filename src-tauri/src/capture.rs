//! Keeps the windows out of recordings, shared screens and screenshots.

use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};
use tauri::{AppHandle, Manager, WebviewWindow};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowDisplayAffinity, IsWindow, WDA_EXCLUDEFROMCAPTURE, WDA_NONE,
};

/// A window that can be kept out of captures.
trait Hideable {
    fn hide(&self, on: bool);
    /// What Windows made of it; `None` if it is neither hidden nor in plain sight, or not known.
    fn hidden(&self) -> Option<bool>;
}

struct Page {
    window: WebviewWindow,
    hwnd: HWND,
}

impl Hideable for Page {
    fn hide(&self, on: bool) {
        // Says `Ok` even if Windows refuses.
        let _ = self.window.set_content_protected(on);
    }

    fn hidden(&self) -> Option<bool> {
        affinity(self.hwnd)
    }
}

fn affinity(hwnd: HWND) -> Option<bool> {
    let mut found = 0;
    // SAFETY: `found` is a valid out parameter; fails harmlessly on a stale handle.
    unsafe { GetWindowDisplayAffinity(hwnd, &mut found) }.ok()?;
    match found {
        found if found == WDA_EXCLUDEFROMCAPTURE.0 => Some(true),
        found if found == WDA_NONE.0 => Some(false),
        _ => None,
    }
}

/// Hides all of them or shows all of them. If one does not follow, all go back. Says whether it worked.
fn switch(windows: &[impl Hideable], on: bool) -> bool {
    windows.iter().for_each(|window| window.hide(on));
    let done = windows.iter().all(|window| window.hidden() == Some(on));
    if !done {
        windows.iter().for_each(|window| window.hide(!on));
    }
    done
}

/// The windows there are now. Only for the UI thread, on which they come and go.
fn pages(app: &AppHandle) -> Vec<Page> {
    let page = |window: WebviewWindow| {
        let hwnd = window.hwnd().ok()?;
        // SAFETY: no preconditions.
        unsafe { IsWindow(Some(hwnd)) }.as_bool().then_some(Page { window, hwnd })
    };
    app.webview_windows().into_values().filter_map(page).collect()
}

#[derive(Default)]
pub struct Capture {
    turn: Mutex<()>,
    refused: AtomicBool,
}

impl Capture {
    /// To be held from `apply` until the setting says the same.
    pub fn turn(&self) -> MutexGuard<'_, ()> {
        self.turn.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether Windows refused when hiding was last asked for.
    pub fn refused(&self) -> bool {
        self.refused.load(SeqCst)
    }

    /// Hides the windows there are, or shows them again. Waits for the UI thread, so nothing that
    /// thread may want can be held meanwhile. `None` if the app is ending.
    pub fn apply(&self, app: &AppHandle, on: bool) -> Option<bool> {
        let (tx, rx) = mpsc::channel();
        let there = app.clone();
        // On that thread the window obeys at once, so what is read back is the outcome.
        app.run_on_main_thread(move || {
            let _ = tx.send(switch(&pages(&there), on));
        })
        .ok()?;
        let done = rx.recv().ok()?;
        self.refused.store(on && !done, SeqCst);
        Some(done)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;
    use windows::core::w;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, SetWindowDisplayAffinity, ShowWindow, SW_SHOWNOACTIVATE,
        WDA_MONITOR, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
    };

    struct Fake {
        now: Cell<bool>,
        obeys: bool,
    }

    impl Fake {
        fn new(now: bool, obeys: bool) -> Self {
            Self { now: Cell::new(now), obeys }
        }
    }

    impl Hideable for Fake {
        fn hide(&self, on: bool) {
            if self.obeys {
                self.now.set(on);
            }
        }
        fn hidden(&self) -> Option<bool> {
            Some(self.now.get())
        }
    }

    #[test]
    fn all_windows_follow() {
        let windows = [Fake::new(false, true), Fake::new(false, true)];
        for on in [true, false] {
            assert!(switch(&windows, on));
            assert!(windows.iter().all(|window| window.now.get() == on));
        }
    }

    #[test]
    fn one_refusal_undoes_both() {
        for at in 0..2 {
            let windows = [Fake::new(false, at != 0), Fake::new(false, at != 1)];
            assert!(!switch(&windows, true));
            assert!(windows.iter().all(|window| !window.now.get()));
        }
        // The creature was hidden before the settings window came.
        let windows = [Fake::new(true, true), Fake::new(false, false)];
        assert!(!switch(&windows, true));
        assert!(!windows[0].now.get());
    }

    #[test]
    fn windows_is_asked_what_it_did_also_before_the_window_is_shown() {
        // SAFETY: a window of this thread, without a size and destroyed at the end.
        unsafe {
            let style = WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
            let hwnd =
                CreateWindowExW(style, w!("Static"), None, WS_POPUP, 0, 0, 0, 0, None, None, None, None)
                    .unwrap();
            assert_eq!(affinity(hwnd), Some(false));
            SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE).unwrap();
            assert_eq!(affinity(hwnd), Some(true));
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            assert_eq!(affinity(hwnd), Some(true));
            // A black rectangle is not hidden.
            SetWindowDisplayAffinity(hwnd, WDA_MONITOR).unwrap();
            assert_eq!(affinity(hwnd), None);
            DestroyWindow(hwnd).unwrap();
            assert_eq!(affinity(hwnd), None);
        }
    }
}
