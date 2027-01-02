mod mirrors;
pub use drift_media as video;
pub mod checksum;
pub mod preview;
pub mod queue;
pub mod transfer;
pub use drift_ftp::{allows_ascii, dav, hosts, listing};
pub use drift_http::session_cap;
pub use drift_http::{auth, pac, validate as validate_network};

/// Opt-in recovery diagnostics record durations and fixed phase names only.
/// Keep wall time for correlating process entry with the external launcher.
/// All subsequent phase durations use a monotonic clock.
pub mod startup {
    use std::{
        io::Write,
        sync::OnceLock,
        time::{Instant, SystemTime},
    };
    static START: OnceLock<Instant> = OnceLock::new();

    pub fn begin() {
        if std::env::var_os("DRIFT_STARTUP_TIMING").as_deref() != Some("1".as_ref()) {
            return;
        }
        let now = Instant::now();
        if let Ok(epoch) = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)
            && START.set(now).is_ok()
        {
            let _ = writeln!(std::io::stderr(), "drift-start entry {}", epoch.as_micros());
        }
    }

    pub fn mark(phase: &'static str) {
        if let Some(start) = START.get() {
            let _ = writeln!(
                std::io::stderr(),
                "drift-start {phase} {}",
                start.elapsed().as_micros()
            );
        }
    }
}
