#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(any(unix, windows))]
mod browser;
mod commands;
mod desktop;
mod executable;
mod local_api;
mod notifications;
mod shortcut;
mod startup;
#[cfg(unix)]
mod unix_peer;
mod update;

use desktop::DesktopEngine;
use drift_core::deep_link::OpenRequest;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let mut first = args.next();
    let portable = first.as_deref() == Some(std::ffi::OsStr::new("--portable"));
    if portable {
        first = args.next();
    }
    let mut open = OpenRequest::Activate;
    match first.as_deref().and_then(std::ffi::OsStr::to_str) {
        #[cfg(any(unix, windows))]
        Some("--native-messaging") => {
            if portable {
                return Err(std::io::Error::other(
                    "Browser integration is disabled in portable mode.",
                )
                .into());
            }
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
        Some("serve") => {
            let result = local_api::Options::parse(args).and_then(|options| {
                let profile = profile(portable)
                    .map_err(|error| drift_cli::Failure::unavailable(error.to_string()))?;
                local_api::run(profile, options)
            });
            if let Err(error) = result {
                eprintln!("Drift: {error}");
                std::process::exit(i32::from(error.code));
            }
            return Ok(());
        }
        Some("update") => {
            if let Err(error) = update::run(args) {
                eprintln!("Drift: {error}");
                std::process::exit(i32::from(error.code));
            }
            return Ok(());
        }
        Some("--open-shortcut") => {
            let file = args
                .next()
                .filter(|_| args.next().is_none())
                .ok_or_else(|| {
                    std::io::Error::other("Open one Internet shortcut file at a time.")
                })?;
            open = shortcut::open(std::path::Path::new(&file))?;
        }
        Some(link)
            if link
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("drift://")) =>
        {
            if args.next().is_some() {
                return Err(std::io::Error::other("Open one Drift link at a time.").into());
            }
            open = OpenRequest::parse(link)?;
        }
        _ if first.is_some() => {
            let profile = profile(portable)?;
            if let Err(error) = drift_cli::run(
                &profile.directory,
                first.into_iter().chain(args),
                |command| commands::client(&profile, command),
            ) {
                eprintln!("Drift: {error}");
                std::process::exit(i32::from(error.code));
            }
            return Ok(());
        }
        _ => {}
    }
    let profile = profile(portable)?;
    if commands::forward_open(&profile.endpoint, open.clone())? {
        return Ok(());
    }
    let home = if portable {
        profile.directory.clone()
    } else {
        drift_store::home()
    };
    drift_ui::run(home, portable, move |ctx| {
        let repaint = ctx.clone();
        DesktopEngine::connect(profile, move || repaint.request_repaint(), open)
    })?;
    Ok(())
}

fn profile(portable: bool) -> std::io::Result<commands::Profile> {
    let directory = if portable {
        executable::installed_path()?
            .parent()
            .ok_or_else(|| std::io::Error::other("Drift could not locate its application folder."))?
            .canonicalize()?
            .join("data")
    } else {
        drift_store::data_dir()
    };
    commands::Profile::new(directory, portable)
}
