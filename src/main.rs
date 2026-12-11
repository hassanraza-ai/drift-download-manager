#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod browser;
mod desktop;

use desktop::DesktopEngine;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    match std::env::args().nth(1).as_deref() {
        #[cfg(target_os = "linux")]
        Some("--native-messaging") => {
            if let Err(error) = browser::run_host() {
                eprintln!("Drift browser integration: {error}");
            }
            return Ok(());
        }
        Some("--version" | "-V") => {
            println!("Drift {}", env!("CARGO_PKG_VERSION"));
            return Ok(());
        }
        Some("--help" | "-h") => {
            println!(
                "Drift {}\n\nUsage: drift [--version | --help]",
                env!("CARGO_PKG_VERSION")
            );
            return Ok(());
        }
        _ => {}
    }
    drift_ui::run(drift_store::home(), |ctx| {
        let repaint = ctx.clone();
        DesktopEngine::connect(move || repaint.request_repaint())
    })?;
    Ok(())
}
