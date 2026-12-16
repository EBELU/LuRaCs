//! Desktop binary entry point delegating to [`luracs_mobile_lib::run`].

// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    luracs_mobile_lib::run()
}
