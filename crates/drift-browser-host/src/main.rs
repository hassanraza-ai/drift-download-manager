#![cfg_attr(windows, windows_subsystem = "windows")]

fn main() -> std::io::Result<()> {
    drift_browser_host::run_host()
}
