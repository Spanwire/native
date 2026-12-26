//! Spanwire's app on a computer; the app itself is in lib.rs, which the iPhone's build starts too.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    spanwire_lib::run()
}
