//! Keeps the overlay from freezing the video under it.
//!
//! Browsers stop drawing a window they take to be covered. They look past one that passes the mouse
//! on, but the overlay is as big as the screen and takes the mouse while the cursor is on the mascot.
//! A tool window never counts as a cover.

use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, GWL_EXSTYLE, STYLESTRUCT, WM_NCDESTROY, WM_STYLECHANGING,
    WS_EX_APPWINDOW, WS_EX_TOOLWINDOW,
};

const ID: usize = 1;

fn as_tool(style: u32) -> u32 {
    style & !WS_EX_APPWINDOW.0 | WS_EX_TOOLWINDOW.0
}

/// Makes it a tool window for good. Only for the thread of the window.
///
/// tao writes all the styles anew whenever one changes, so each write is corrected on its way.
pub fn keep(hwnd: HWND) -> bool {
    // SAFETY: `guard` has the right signature and needs no data; the rest fails on a stale handle.
    unsafe {
        if !SetWindowSubclass(hwnd, Some(guard), ID, 0).as_bool() {
            return false;
        }
        SetWindowLongW(hwnd, GWL_EXSTYLE, GetWindowLongW(hwnd, GWL_EXSTYLE));
        GetWindowLongW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0
    }
}

unsafe extern "system" fn guard(
    hwnd: HWND,
    message: u32,
    w: WPARAM,
    l: LPARAM,
    _: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: with this message `l` is a `STYLESTRUCT` that may be changed; the window is alive.
    unsafe {
        let result = DefSubclassProc(hwnd, message, w, l);
        if message == WM_STYLECHANGING && w.0 as i32 == GWL_EXSTYLE.0 {
            let styles = &mut *(l.0 as *mut STYLESTRUCT);
            styles.styleNew = as_tool(styles.styleNew);
        } else if message == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(guard), ID);
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TRANSPARENT, WS_POPUP,
    };

    #[test]
    fn the_overlay_stays_a_tool_window_when_it_takes_the_mouse() {
        // SAFETY: a window of this thread that is never shown, destroyed once.
        unsafe {
            let taking = WS_EX_APPWINDOW | WS_EX_NOACTIVATE;
            let passing = taking | WS_EX_LAYERED | WS_EX_TRANSPARENT;
            let class = windows::core::w!("STATIC");
            let hwnd =
                CreateWindowExW(passing, class, None, WS_POPUP, 0, 0, 9, 9, None, None, None, None)
                    .unwrap();
            let style = || GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            assert!(keep(hwnd));
            assert_eq!(style(), as_tool(passing.0));
            for wanted in [taking, passing, taking] {
                SetWindowLongW(hwnd, GWL_EXSTYLE, wanted.0 as i32);
                assert_eq!(style(), as_tool(wanted.0));
                assert_ne!(style() & WS_EX_TOOLWINDOW.0, 0);
                assert_eq!(style() & WS_EX_APPWINDOW.0, 0);
            }
            DestroyWindow(hwnd).unwrap();
        }
    }
}
