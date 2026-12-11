#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(windows)]
fn main() -> std::io::Result<()> {
    // Native messaging hosts are launched without application-specific flags.
    let desktop = std::env::current_exe()?.with_file_name("drift.exe");
    let result = std::process::Command::new(desktop)
        .arg("--native-messaging")
        .status()?;
    if !result.success() {
        std::process::exit(result.code().unwrap_or(1));
    }
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Use the browser host launcher for your operating system.");
}
