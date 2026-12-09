//! Windows only. A maximized frameless window (tao) is made one pixel smaller than the
//! monitor's work area at an edge where the taskbar hides itself, so that the pointer can
//! still reach the taskbar. That pixel lies outside the page, in the window's frame, and
//! nothing paints it: it shows white, black or what lies behind. [`install`] takes over its painting and
//! [`set_color`] says with which color.
//!
//! On other systems both do nothing.

#[cfg(windows)]
mod imp;

/// Starts painting the window's frame, while it is maximized, with the given color.
/// `hwnd` is the handle of the top-level window. Call it on the thread that owns the
/// window, once.
pub fn install(hwnd: isize, red: u8, green: u8, blue: u8) {
    #[cfg(windows)]
    imp::install(hwnd, red, green, blue);
    #[cfg(not(windows))]
    let _ = (hwnd, red, green, blue);
}

/// Changes the color of the frame and repaints it. Any thread.
pub fn set_color(hwnd: isize, red: u8, green: u8, blue: u8) {
    #[cfg(windows)]
    imp::set_color(hwnd, red, green, blue);
    #[cfg(not(windows))]
    let _ = (hwnd, red, green, blue);
}
