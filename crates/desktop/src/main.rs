//! Native Rune shell for the shared Rust browser engine.
#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
mod display;
mod native;
mod platform;
#[cfg(target_os = "linux")]
mod system;
mod ui;
mod worker;

fn main() {
    engine::enable_audio_output();
    #[cfg(target_os = "linux")]
    system::register();
    rune::set_app_id("com.lucidsoftworks.browser");
    if let Err(error) = ui::app().try_run() {
        eprintln!("Could not start Browser: {error}");
        std::process::exit(1);
    }
}
