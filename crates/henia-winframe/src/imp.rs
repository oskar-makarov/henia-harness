#![allow(unsafe_code)]

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::{
    ClientToScreen, CreateSolidBrush, DeleteObject, ExcludeClipRect, FillRect, GetMonitorInfoW,
    GetWindowDC, MonitorFromWindow, RedrawWindow, ReleaseDC, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    RDW_FRAME, RDW_INVALIDATE,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowRect, IsZoomed, WM_NCDESTROY, WM_NCPAINT,
};

/// Identifies the subclass among the window's others ("Henia").
const SUBCLASS_ID: usize = 0x4865_6e69;

/// `DWMWA_CAPTION_COLOR` of Windows 11: the system draws a strip at the top edge as the
/// caption, which the window procedure does not get to paint.
const CAPTION_COLOR: DWMWINDOWATTRIBUTE = DWMWINDOWATTRIBUTE(35);

/// The color as a `COLORREF` (0x00BBGGRR). There is one window, so one value.
static COLOR: AtomicU32 = AtomicU32::new(0);

fn handle(hwnd: isize) -> HWND {
    HWND(hwnd as *mut c_void)
}

pub fn install(hwnd: isize, red: u8, green: u8, blue: u8) {
    COLOR.store(pack(red, green, blue), Ordering::Relaxed);
    // SAFETY: `hwnd` is a live window of this process, and this runs on its thread, as
    // the call requires. The procedure lives as long as the process.
    unsafe {
        let _ = SetWindowSubclass(handle(hwnd), Some(subclass_proc), SUBCLASS_ID, 0);
    }
    caption_color(hwnd);
}

pub fn set_color(hwnd: isize, red: u8, green: u8, blue: u8) {
    COLOR.store(pack(red, green, blue), Ordering::Relaxed);
    caption_color(hwnd);
    // SAFETY: a redraw request for a window handle; a stale handle only fails. Without
    // RDW_UPDATENOW the window's own thread paints the frame later.
    unsafe {
        let _ = RedrawWindow(Some(handle(hwnd)), None, None, RDW_FRAME | RDW_INVALIDATE);
    }
}

/// Older systems refuse the attribute, which is fine: they draw no such strip.
fn caption_color(hwnd: isize) {
    let color = COLORREF(COLOR.load(Ordering::Relaxed));
    // SAFETY: `color` lives through the call and its size is passed.
    unsafe {
        let _ = DwmSetWindowAttribute(
            handle(hwnd),
            CAPTION_COLOR,
            std::ptr::from_ref(&color).cast::<c_void>(),
            std::mem::size_of::<COLORREF>() as u32,
        );
    }
}

fn pack(red: u8, green: u8, blue: u8) -> u32 {
    u32::from(red) | u32::from(green) << 8 | u32::from(blue) << 16
}

unsafe extern "system" fn subclass_proc(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    _data: usize,
) -> LRESULT {
    // SAFETY: called by the system with the arguments of the message.
    unsafe {
        match message {
            WM_NCPAINT => {
                let result = DefSubclassProc(hwnd, message, wparam, lparam);
                paint_frame(hwnd);
                result
            }
            WM_NCDESTROY => {
                let _ = RemoveWindowSubclass(hwnd, Some(subclass_proc), SUBCLASS_ID);
                DefSubclassProc(hwnd, message, wparam, lparam)
            }
            _ => DefSubclassProc(hwnd, message, wparam, lparam),
        }
    }
}

/// Fills what lies in the window but outside its client area. Only while maximized: the
/// restored window keeps its shadow and is not touched.
///
/// # Safety
/// `hwnd` must be a valid window handle.
unsafe fn paint_frame(hwnd: HWND) {
    // SAFETY: the calls below take the handle checked by the caller and structures that
    // live through them; the device context is released before returning.
    unsafe {
        if !IsZoomed(hwnd).as_bool() {
            return;
        }
        let (mut window, mut client) = (RECT::default(), RECT::default());
        if GetWindowRect(hwnd, &mut window).is_err() || GetClientRect(hwnd, &mut client).is_err() {
            return;
        }
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return;
        }
        let dc = GetWindowDC(Some(hwnd));
        if dc.is_invalid() {
            return;
        }
        // In the coordinates of the window's own device context.
        let (left, top) = (origin.x - window.left, origin.y - window.top);
        ExcludeClipRect(dc, left, top, left + client.right, top + client.bottom);
        // A maximized window overhangs the screen by a few pixels on each side; only the
        // part on its own monitor is painted.
        let mut monitor = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let screen = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let area = if GetMonitorInfoW(screen, &mut monitor).as_bool() {
            RECT {
                left: monitor.rcMonitor.left.max(window.left) - window.left,
                top: monitor.rcMonitor.top.max(window.top) - window.top,
                right: monitor.rcMonitor.right.min(window.right) - window.left,
                bottom: monitor.rcMonitor.bottom.min(window.bottom) - window.top,
            }
        } else {
            RECT {
                left: 0,
                top: 0,
                right: window.right - window.left,
                bottom: window.bottom - window.top,
            }
        };
        let brush = CreateSolidBrush(COLORREF(COLOR.load(Ordering::Relaxed)));
        FillRect(dc, &area, brush);
        let _ = DeleteObject(brush.into());
        ReleaseDC(Some(hwnd), dc);
    }
}
