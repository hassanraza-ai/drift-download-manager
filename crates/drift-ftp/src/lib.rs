//! Sequential binary transfers. Curl handles FTP and russh handles SFTP. Drift
//! owns the staging file, durability, rate limits, cancellation and publication.
use drift_core::{Error, JobOptions, Network, filename};
use drift_http::{Profile, RUNTIME};
use drift_store::{SegmentSink, prepare_stage, read_json, write_json};
use serde::{Deserialize, Serialize};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    process::{Child, Command},
    time::{sleep, timeout},
};
use url::Url;

type Result<T> = std::result::Result<T, Error>;
fn message(s: &str) -> Error {
    Error::Message(s.into())
}

pub fn allows_ascii(url: &Url) -> bool {
    matches!(url.scheme(), "ftp" | "ftpes" | "ftps")
        && filename(url, None)
            .rsplit_once('.')
            .is_some_and(|(_, suffix)| {
                suffix.eq_ignore_ascii_case("txt") || suffix.eq_ignore_ascii_case("csv")
            })
}

pub fn validate(url: &Url, job: &JobOptions) -> Result<()> {
    let network = &job.network;
    if network.ftp_ascii && !allows_ascii(url) {
        return Err(message(
            "FTP text mode requires an FTP, FTPES or FTPS .txt or .csv file.",
        ));
    }
    if network.ftp_active && !matches!(url.scheme(), "ftp" | "ftpes" | "ftps") {
        return Err(message("Active FTP requires an FTP, FTPES or FTPS URL."));
    }
    if !matches!(url.scheme(), "http" | "https") {
        if network.proxy_login.is_some() || network.pac.is_some() {
            return Err(message(
                "PAC and proxy login profiles require HTTP or HTTPS.",
            ));
        }
        if network.proxy.is_some() || network.no_proxy.is_some() {
            if !matches!(url.scheme(), "ftp" | "ftpes" | "ftps") || network.ftp_active {
                return Err(message("A file proxy requires passive FTP, FTPES or FTPS."));
            }
            file_proxy(network)?;
        }
    }
    if url.scheme() == "sftp" {
        drift_http::auth::ssh::Scope::new(url, network)?;
        if let Some(name) = &network.ssh_login {
            drift_http::auth::validate_name(name)?;
            if drift_core::portable::root().is_some() {
                return Err(message(
                    "Saved SFTP logins are unavailable in portable mode.",
                ));
            }
        }
    } else if network.ssh_user.is_some()
        || network.ssh_host_key.is_some()
        || network.ssh_login.is_some()
    {
        return Err(message("SSH options require an SFTP URL."));
    }
    if !matches!(url.scheme(), "http" | "https")
        && (job.stream
            || !job.mirrors.is_empty()
            || network.user_agent.is_some()
            || network.accept.is_some()
            || network.accept_language.is_some()
            || network.referer.is_some())
    {
        return Err(message(
            "Stream, mirror and HTTP profile options require HTTP or HTTPS.",
        ));
    }
    Ok(())
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct Identity {
    url: String,
    size: u64,
    modified: Option<String>,
    user: Option<String>,
    pin: Option<String>,
}

struct Remote<'a> {
    url: &'a Url,
    network: &'a Network,
}

fn curl_path() -> Result<PathBuf> {
    #[cfg(windows)]
    let path = PathBuf::from(
        std::env::var_os("SystemRoot")
            .ok_or_else(|| message("Missing Windows system directory."))?,
    )
    .join("System32/curl.exe");
    #[cfg(not(windows))]
    let path = PathBuf::from("/usr/bin/curl");
    if path.is_absolute() && path.is_file() {
        Ok(path)
    } else {
        Err(message("Install system curl with the requested protocol."))
    }
}

fn failure(code: Option<i32>) -> Error {
    match code {
        Some(1 | 2 | 4) => message("System curl does not support this transfer or option."),
        Some(51 | 60 | 90) => {
            message("Server certificate or SSH host fingerprint verification failed.")
        }
        Some(77) => message("System curl could not read the FTP certificate bundle."),
        Some(67) => message("Remote login failed. Check the account and SSH agent."),
        Some(78) => message("Remote file not found."),
        Some(33 | 36) => message("Remote server rejected the resume offset."),
        _ => Error::Transient(
            format!("Remote transfer failed (curl {}).", code.unwrap_or(-1)),
            None,
        ),
    }
}

// Pass only a canonical endpoint to curl. Its default proxy port is 1080
// even for HTTP and its URL parser need not agree with the queue's parser.
fn file_proxy(network: &Network) -> Result<(String, bool)> {
    drift_http::validate(network)?;
    let proxy = network
        .proxy
        .as_deref()
        .and_then(|v| Url::parse(v).ok())
        .ok_or_else(|| message("Missing FTP proxy endpoint."))?;
    let host = proxy
        .host_str()
        .filter(|host| {
            host.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-_:[]".contains(&b))
        })
        .ok_or_else(|| message("Invalid FTP proxy hostname."))?;
    let port = proxy.port_or_known_default().unwrap_or(1080);
    let scheme = proxy.scheme();
    Ok((
        format!("{scheme}://{host}:{port}"),
        matches!(scheme, "http" | "https"),
    ))
}

impl Remote<'_> {
    fn command(&self) -> Result<Command> {
        let mut cmd = Command::new(curl_path()?);
        cmd.kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .args([
                "--disable",
                "--silent",
                "--globoff",
                "--proto",
                "=ftp,ftps",
                "--ftp-skip-pasv-ip",
            ])
            .arg("--connect-timeout")
            .arg(self.network.connect_seconds.unwrap_or(15).to_string())
            .args(["--speed-limit", "1", "--speed-time"])
            .arg(self.network.stall_seconds.unwrap_or(30).to_string());
        if self.network.proxy.is_some() {
            let (proxy, tunnel) = file_proxy(self.network)?;
            cmd.arg("--proxy")
                .arg(proxy)
                .arg("--noproxy")
                .arg(self.network.no_proxy.as_deref().unwrap_or(""));
            if tunnel {
                cmd.args(["--proxytunnel", "--suppress-connect-headers"]);
            }
        } else {
            cmd.args(["--noproxy", "*"]);
        }
        if self.network.ftp_active {
            // Let curl choose the local address of the control connection.
            // Never accept an address or port supplied in the link.
            cmd.args(["--ftp-port", "-"]);
        }
        let mut address = self.url.as_str().to_owned();
        match self.url.scheme() {
            "ftpes" => {
                address = address.replacen("ftpes:", "ftp:", 1);
                cmd.args(["--ssl-reqd", "--tlsv1.2"]);
            }
            "ftps" => {
                cmd.args(["--ssl-reqd", "--tlsv1.2"]);
            }
            "ftp" => (),
            _ => return Err(message("Unsupported file transfer protocol.")),
        }
        // Schannel ignores CURL_CA_BUNDLE. Allow an explicit local trust
        // bundle only from the launch environment, never a link or job.
        if matches!(self.url.scheme(), "ftps" | "ftpes")
            && let Some(path) = std::env::var_os("DRIFT_FTP_CA_FILE")
        {
            let path = PathBuf::from(path);
            #[cfg(windows)]
            if !matches!(path.components().next(), Some(std::path::Component::Prefix(p)) if matches!(p.kind(), std::path::Prefix::Disk(_)))
            {
                return Err(message("Use a local drive for the FTP certificate bundle."));
            }
            if !path.is_absolute() || !path.is_file() {
                return Err(message(
                    "DRIFT_FTP_CA_FILE must name an existing absolute PEM file.",
                ));
            }
            cmd.arg("--cacert").arg(path);
        }
        cmd.arg("--url").arg(address);
        Ok(cmd)
    }

    fn spawn(&self, offset: Option<u64>) -> Result<Child> {
        let mut cmd = self.command()?;
        match offset {
            None => {
                cmd.args(["--head", "--max-time", "60"]);
            }
            Some(n) if n > 0 => {
                cmd.arg("--continue-at").arg(n.to_string());
            }
            _ => (),
        }
        Ok(cmd.spawn()?)
    }
}

trait TransferSource {
    async fn stat(&self) -> Result<Identity>;
    async fn copy(
        &mut self,
        profile: &Profile,
        sink: &mut SegmentSink,
        pos: u64,
        size: u64,
        advance: impl Fn(u64),
    ) -> Result<()>;
}
impl TransferSource for Remote<'_> {
    async fn stat(&self) -> Result<Identity> {
        let mut child = self.spawn(None)?;
        let mut raw = Vec::new();
        child
            .stdout
            .take()
            .unwrap()
            .take(32769)
            .read_to_end(&mut raw)
            .await?;
        if raw.len() > 32768 {
            return Err(message("Remote metadata too large."));
        }
        let status = child.wait().await?;
        if !status.success() {
            return Err(failure(status.code()));
        }
        let text = String::from_utf8_lossy(&raw);
        let field = |name: &str| {
            text.lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.trim())
        };
        let size = field("content-length")
            .and_then(|n| n.parse().ok())
            .ok_or_else(|| message("The server did not supply the file size."))?;
        let modified = field("last-modified")
            .filter(|s| httpdate::parse_http_date(s).is_ok())
            .map(str::to_owned);
        Ok(Identity {
            url: self.url.as_str().into(),
            size,
            modified,
            user: self.network.ssh_user.clone(),
            pin: self.network.ssh_host_key.clone(),
        })
    }

    async fn copy(
        &mut self,
        profile: &Profile,
        sink: &mut SegmentSink,
        mut pos: u64,
        size: u64,
        advance: impl Fn(u64),
    ) -> Result<()> {
        let mut child = self.spawn(Some(pos))?;
        let mut out = child.stdout.take().unwrap();
        let mut buf = vec![0; 65536];
        let mut last_byte = None;
        let stall = Duration::from_secs(self.network.stall_seconds.unwrap_or(30));
        loop {
            let n = timeout(stall, out.read(&mut buf))
                .await
                .map_err(|_| message("File transfer stalled."))??;
            if n == 0 {
                break;
            }
            if pos + n as u64 > size {
                return Err(Error::RangeMismatch);
            }
            profile.pace(self.url, n as u64).await;
            // Hold back the final byte until the protocol has confirmed success.
            // A complete bitmap may be published on the next startup.
            if pos + n as u64 == size {
                last_byte = Some(buf[n - 1]);
                sink.write(pos, &buf[..n - 1])?;
            } else {
                sink.write(pos, &buf[..n])?;
            }
            advance(n as u64);
            pos += n as u64;
        }
        let status = timeout(stall, child.wait())
            .await
            .map_err(|_| message("File transfer stalled."))??;
        if !status.success() {
            return Err(failure(status.code()));
        }
        if pos != size {
            return Err(Error::RangeMismatch);
        }
        sink.write(pos - 1, &[last_byte.ok_or(Error::RangeMismatch)?])?;
        Ok(())
    }
}

async fn cancelled(stop: &AtomicBool) {
    while !stop.load(Ordering::Relaxed) {
        sleep(Duration::from_millis(50)).await;
    }
}

pub fn download(
    url: &Url,
    stage: &Path,
    job: &JobOptions,
    stop: &AtomicBool,
    report: impl Fn(&str, Option<u64>, u64),
    advance: impl Fn(u64),
) -> Result<PathBuf> {
    validate(url, job)?;
    let remote = Remote {
        url,
        network: &job.network,
    };
    let profile = Profile::new(url.clone(), &job.network)?;
    RUNTIME.block_on(async {
        let _slots=tokio::select!{ permits=profile.permits(url)=>permits, _=cancelled(stop)=>return Err(Error::Paused) };
        let task=Destination{url,profile:&profile,stage,stop};
        if url.scheme()=="sftp" {
            let wait=Duration::from_secs(job.network.connect_seconds.unwrap_or(15));
            let ssh=tokio::select! {
                connection=timeout(wait,sftp::Sftp::connect(remote))=>connection.map_err(|_|message("SFTP connection timed out."))??,
                _=cancelled(stop)=>return Err(Error::Paused),
            };
            task.receive(ssh,report,advance).await
        } else if job.network.ftp_ascii {
            tokio::select! {
                result=task.text(remote,report,advance)=>result,
                _=cancelled(stop)=>Err(Error::Paused),
            }
        } else {
            task.receive(remote,report,advance).await
        }
    })
}

struct Destination<'a> {
    url: &'a Url,
    profile: &'a Profile,
    stage: &'a Path,
    stop: &'a AtomicBool,
}
impl Destination<'_> {
    // TYPE A changes the byte representation. A binary REST offset or length
    // cannot describe a text partial. Always start with a fresh private file.
    async fn text(
        self,
        remote: Remote<'_>,
        report: impl Fn(&str, Option<u64>, u64),
        advance: impl Fn(u64),
    ) -> Result<PathBuf> {
        use std::io::Write;
        let meta = remote.stat().await?;
        prepare_stage(self.stage)?;
        let path = self.stage.join("text.part");
        let mut file = drift_store::create_payload(&path)?;
        report(&filename(self.url, None), None, 0);
        let mut child = remote.command()?.arg("--use-ascii").spawn()?;
        let mut output = child.stdout.take().unwrap();
        let stall = Duration::from_secs(remote.network.stall_seconds.unwrap_or(30));
        let mut buf = vec![0; 65536];
        let mut count = 0u64;
        loop {
            let n = timeout(stall, output.read(&mut buf))
                .await
                .map_err(|_| message("FTP text transfer stalled."))??;
            if n == 0 {
                break;
            }
            count = count
                .checked_add(n as u64)
                .filter(|c| *c <= meta.size.saturating_mul(2))
                .ok_or(Error::RangeMismatch)?;
            self.profile.pace(self.url, n as u64).await;
            file.write_all(&buf[..n])?;
            advance(n as u64);
        }
        let status = timeout(stall, child.wait())
            .await
            .map_err(|_| message("FTP text transfer stalled."))??;
        if !status.success() {
            return Err(failure(status.code()));
        }
        if count < meta.size.div_ceil(2) || remote.stat().await? != meta {
            return Err(message(
                "Remote text changed or conversion returned an unexpected length.",
            ));
        }
        file.sync_all()?;
        Ok(path)
    }

    async fn receive(
        self,
        mut remote: impl TransferSource,
        report: impl Fn(&str, Option<u64>, u64),
        advance: impl Fn(u64),
    ) -> Result<PathBuf> {
        let Self {
            url,
            profile,
            stage,
            stop,
        } = self;
        let meta =
            tokio::select! { r=remote.stat()=>r?, _=cancelled(stop)=>return Err(Error::Paused) };
        prepare_stage(stage)?;
        let state = stage.join("remote.json");
        let resume =
            meta.modified.is_some() && read_json::<Identity>(&state).ok().as_ref() == Some(&meta);
        if !resume {
            let bits = stage.join("ranges.bin");
            if bits.try_exists()? {
                std::fs::remove_file(bits)?;
            }
            write_json(&state, &meta)?;
        }
        let mut sink = SegmentSink::open_interruptible(stage, meta.size, stop)?;
        let offset = sink.missing().first().map_or(meta.size, |r| r.start);
        report(&filename(url, None), Some(meta.size), offset);
        if offset < meta.size {
            let result = tokio::select! {
                r=remote.copy(profile,&mut sink,offset,meta.size,advance)=>r,
                _=cancelled(stop)=>Err(Error::Paused),
            };
            if matches!(result, Err(Error::RangeMismatch)) {
                std::fs::remove_file(&state)?;
            }
            sink.flush()?;
            result?;
        }
        let end =
            tokio::select! { r=remote.stat()=>r?, _=cancelled(stop)=>return Err(Error::Paused) };
        if end != meta || !sink.missing().is_empty() {
            std::fs::remove_file(state)?;
            return Err(message(
                "Remote file changed during the transfer. Resume to restart.",
            ));
        }
        Ok(sink.path)
    }
}

pub mod dav;
pub mod hosts;
pub mod listing;
mod sftp;

#[cfg(test)]
mod tests;
