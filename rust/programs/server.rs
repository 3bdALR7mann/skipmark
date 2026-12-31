//! The engine for the plugins. It has no window of its own: it starts with the computer and is never seen.
#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() {
    skipmark::sys::use_the_window_around();
    skipmark::sys::leave(skipmark::server::run())
}
