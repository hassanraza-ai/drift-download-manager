//! Optional local panic report. Never collect panic text, stack traces or queue data.
use crate::queue::{data_dir, portable};
use std::{
    fs::{self, OpenOptions},
    io::{self, Read, Write},
    path::Path,
    sync::{
        Once,
        atomic::{AtomicBool, Ordering},
    },
};

static ENABLED: AtomicBool = AtomicBool::new(false);

fn report(component: &str) -> String {
    serde_json::json!({
        "schema":1,
        "event":"panic",
        "component":component,
        "version":env!("CARGO_PKG_VERSION"),
        "os":std::env::consts::OS,
        "architecture":std::env::consts::ARCH,
    })
    .to_string()
}
const COMPONENTS: [&str; 7] = [
    "engine", "store", "network", "media", "desktop", "browser", "other",
];

fn category(path: &str) -> &'static str {
    if path.contains("drift-engine") {
        "engine"
    } else if path.contains("drift-store") {
        "store"
    } else if path.contains("drift-http") || path.contains("drift-ftp") {
        "network"
    } else if path.contains("drift-media") {
        "media"
    } else if path.contains("src/ui") || path.contains("src\\ui") || path.contains("drift-ui") {
        "desktop"
    } else if path.contains("drift-browser-host") {
        "browser"
    } else {
        "other"
    }
}
fn create(path: &Path, body: &str) -> io::Result<()> {
    portable::check(path)?;
    let mut opts = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut out = opts.create_new(true).write(true).open(path)?;
    writeln!(out, "{body}")?;
    out.sync_all()
}

pub fn install(dir: &Path, enabled: bool) {
    static HOOK: Once = Once::new();
    HOOK.call_once(|| {
        let file = dir.join("last-panic.json");
        std::panic::set_hook(Box::new(move |info| {
            if ENABLED.load(Ordering::Relaxed) {
                let label = info.location().map_or("other", |loc| category(loc.file()));
                let _ = create(&file, &report(label));
            }
            let _ = writeln!(io::stderr(), "A Drift component stopped unexpectedly.");
        }));
    });
    enable(enabled);
}
pub fn enable(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
}
fn read(dir: &Path) -> io::Result<String> {
    let file = dir.join("last-panic.json");
    portable::check(&file)?;
    let meta = fs::symlink_metadata(&file)?;
    if !meta.is_file() || meta.len() > 512 {
        return Err(io::Error::other("Invalid report file."));
    }
    let mut body = String::new();
    fs::File::open(file)?.take(513).read_to_string(&mut body)?;
    // Only output a regenerated, recognized record, even when local data was edited.
    COMPONENTS
        .iter()
        .map(|label| report(label))
        .find(|valid| valid == body.trim_end())
        .ok_or_else(|| {
            io::Error::other(
                "Unrecognized report or different build. Clear it to record a new panic.",
            )
        })
}

pub fn preview() -> String {
    match read(&data_dir()) {
        Ok(body) => body,
        Err(error) if error.kind() == io::ErrorKind::NotFound => "No local report.".into(),
        Err(error) => error.to_string(),
    }
}
pub fn clear() -> io::Result<()> {
    let path = data_dir().join("last-panic.json");
    portable::check(&path)?;
    match fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}
pub fn run(args: &[String]) -> io::Result<()> {
    match args {
        [verb] if verb == "preview" => println!("{}", preview()),
        [verb] if verb == "save" => {
            return Err(io::Error::other("Choose a new file for the report."));
        }
        [verb, path] if verb == "save" => create(Path::new(path), &read(&data_dir())?)?,
        [verb] if verb == "clear" => clear()?,
        _ => {
            return Err(io::Error::other(
                "Usage: drift diagnostics preview | save FILE | clear",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_report_is_opt_in_and_uses_only_known_fields() {
        // A subprocess isolates the panic hook from other tests.
        let token = "DRIFT_DIAGNOSTIC_TEST_CHILD";
        if let Some(path) = std::env::var_os(token) {
            let dir = Path::new(&path);
            install(dir, false);
            let inject = || {
                let _ = std::panic::catch_unwind(|| {
                    panic!("private-filename https://example.org/?token=private")
                });
            };
            inject();
            assert_eq!(read(dir).unwrap_err().kind(), io::ErrorKind::NotFound);
            enable(true);
            inject();
            assert_eq!(read(dir).unwrap(), report("other"));
            return;
        }
        let dir = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
        fs::create_dir(&dir).unwrap();
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .env(token, &dir)
            .args([
                "--exact",
                "diagnostics::tests::local_report_is_opt_in_and_uses_only_known_fields",
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(!String::from_utf8_lossy(&out.stderr).contains("private"));
        let path = dir.join("last-panic.json");
        let body = fs::read_to_string(&path).unwrap();
        assert_eq!(body.trim_end(), report("other"));
        assert!(!body.contains("private"));
        assert!(create(&path, "replacement").is_err());
        fs::write(&path, "untrusted").unwrap();
        assert!(read(&dir).is_err());
        fs::remove_dir_all(dir).unwrap();
    }
}
