#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

// The app lives in the library (`lib.rs`) so that Android can load it; the
// desktop binary only starts it.
fn main() {
    rhythm_lib::run();
}
