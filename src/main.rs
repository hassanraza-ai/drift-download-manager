#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

#[cfg(target_os = "linux")]
mod browser;
mod cli;
mod clipboard;
mod queue;
mod transfer;
mod ui;
mod video;

fn main() -> eframe::Result {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("batch") => {
            if let Err(error) = cli::batch(args) {
                eprintln!("{error}");
                std::process::exit(2);
            }
            return Ok(());
        }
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
                "Drift {}\n\nUsage: drift [--version | --help]\n       {}",
                env!("CARGO_PKG_VERSION"),
                cli::BATCH_USAGE,
            );
            return Ok(());
        }
        _ => {}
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
