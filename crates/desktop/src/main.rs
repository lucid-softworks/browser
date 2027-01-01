//! Native Rune shell for the shared Rust browser engine.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
mod audio;
mod passkeys;
mod platform;
mod ui;
mod worker;

fn main() {
    passkeys::install();
    rune::set_app_id("com.lucidsoftworks.browser");
    if let Err(error) = ui::app().try_run() {
        eprintln!("Could not start {}: {error}", browser_identity::NAME);
        std::process::exit(1);
    }
}
