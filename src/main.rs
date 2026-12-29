#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod browser;
mod clipboard;
use drift_engine::{queue, transfer, video};
mod ui;

fn main() -> eframe::Result {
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
            println!("Drift {}\n\n{}", env!("CARGO_PKG_VERSION"), drift_cli::HELP);
            return Ok(());
        }
        Some(_) => {
            if let Err((code, message)) = drift_cli::run(std::env::args().skip(1).collect()) {
                eprintln!("{message}");
                std::process::exit(code.into());
            }
            return Ok(());
        }
        None => (),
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
        Box::new(|cc| Ok(Box::new(ui::Drift::new(&cc.egui_ctx)))),
    )
}

#[cfg(test)]
mod tests;
