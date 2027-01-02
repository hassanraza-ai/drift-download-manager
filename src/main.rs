#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod browser;
mod clipboard;
mod diagnostics;
use drift_engine::{queue, transfer, video};
mod ui;

fn main() -> eframe::Result {
    drift_engine::startup::begin();
    if let Some(base) = queue::portable::root()
        && let Err(error) = queue::portable::check(base)
    {
        eprintln!("{error}");
        std::process::exit(5);
    }
    let mut external = None;
    let skip = if std::env::args_os()
        .nth(1)
        .is_some_and(|s| s == "--portable")
    {
        2
    } else {
        1
    };
    let mut args = std::env::args().skip(skip);
    match args.next().as_deref() {
        Some("--review-file") => {
            external = Some(
                args.next()
                    .filter(|_| args.next().is_none())
                    .and_then(|path| drift_platform::shortcut_uri(std::path::Path::new(&path)).ok())
                    .unwrap_or_else(|| {
                        eprintln!("Expected one web shortcut file.");
                        std::process::exit(2)
                    }),
            );
        }
        Some("diagnostics") => {
            if let Err(e) = diagnostics::run(&args.collect::<Vec<_>>()) {
                eprintln!("{e}");
                std::process::exit(5);
            }
            return Ok(());
        }
        Some("update") => {
            match drift_update::run(&args.collect::<Vec<_>>()) {
                Ok(message) => println!("{message}"),
                Err(error) => {
                    eprintln!("{error:#}");
                    std::process::exit(5);
                }
            }
            return Ok(());
        }
        Some(command @ ("startup" | "browser-capture")) => {
            let change = match (args.next().as_deref(), args.next()) {
                (Some("status"), None) => None,
                (Some("enable"), None) => Some(true),
                (Some("disable"), None) => Some(false),
                _ => {
                    eprintln!("Usage: drift {command} status|enable|disable");
                    std::process::exit(2);
                }
            };
            let capture = command == "browser-capture";
            let result = if capture {
                drift_browser_host::automatic_capture(&queue::data_dir(), change)
                    .map_err(|e| e.to_string())
            } else {
                drift_platform::startup(change).map_err(|e| e.to_string())
            };
            match result {
                Ok(true) if capture => println!("enabled"),
                Ok(false) if capture => println!("disabled"),
                Ok(true) => println!("registered"),
                Ok(false) => println!("not registered"),
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(5);
                }
            }
            return Ok(());
        }
        Some("--open") => {
            external = args.next();
            if args.next().is_some() {
                eprintln!("Expected a single Drift link.");
                std::process::exit(2);
            }
        }
        Some(uri)
            if uri
                .get(..8)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("drift://")) =>
        {
            if args.next().is_some() {
                std::process::exit(2);
            }
            external = Some(uri.to_owned());
        }
        Some("--native-messaging") => {
            if let Err(error) = drift_browser_host::run_host() {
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
        Some(_) => {
            if let Err((code, message)) = drift_cli::run(std::env::args().skip(skip).collect()) {
                eprintln!("{message}");
                std::process::exit(code.into());
            }
            return Ok(());
        }
        None => (),
    }
    let initial = drift_platform::parse_launch(external.as_deref()).unwrap_or_else(|e| {
        eprintln!("{e}");
        std::process::exit(2)
    });
    let Some(queue) = open_or_forward(&queue::data_dir(), external.as_deref()) else {
        return Ok(());
    };
    // Apply the saved choice before eframe starts a window or render thread.
    if let Ok(queue) = &queue {
        diagnostics::install_desktop(&queue::data_dir(), queue);
    }
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1100.0, 700.0])
            .with_min_inner_size([925.0, 560.0])
            .with_app_id("io.github.hassanraza_ai.Drift"),
        renderer: eframe::Renderer::Glow,
        ..Default::default()
    };
    eframe::run_native(
        "Drift · Download Manager",
        options,
        Box::new(move |cc| Ok(Box::new(ui::Drift::new(&cc.egui_ctx, queue, initial)))),
    )
}

// Acquire the queue first so that two concurrent launches cannot both create
// windows. The lock owner may still be preparing its local IPC listener.
fn open_or_forward(
    dir: &std::path::Path,
    uri: Option<&str>,
) -> Option<Result<queue::Queue, String>> {
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(6);
    loop {
        match queue::Queue::open_idle(dir) {
            Ok(queue) => return Some(Ok(queue)),
            Err(error)
                if error.kind() == std::io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                match drift_cli::forward_launch(dir, uri) {
                    Ok(true) => return None,
                    Ok(false) => std::thread::sleep(Duration::from_millis(80)),
                    Err(e) => return Some(Err(e.to_string())),
                }
            }
            Err(e) => return Some(Err(e.to_string())),
        }
    }
}

#[cfg(test)]
mod tests;
