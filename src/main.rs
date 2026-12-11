#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(any(unix, windows))]
mod browser;
mod commands;
mod desktop;
#[cfg(unix)]
mod unix_peer;

use desktop::DesktopEngine;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next();
    match first.as_deref().and_then(std::ffi::OsStr::to_str) {
        #[cfg(any(unix, windows))]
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
            println!("Drift {}\n\n{}", env!("CARGO_PKG_VERSION"), drift_cli::HELP);
            return Ok(());
        }
        _ if first.is_some() => {
            let directory = drift_store::data_dir();
            if let Err(error) =
                drift_cli::run(&directory, first.into_iter().chain(args), |command| {
                    commands::client(&directory, command)
                })
            {
                eprintln!("Drift: {error}");
                std::process::exit(i32::from(error.code));
            }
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
