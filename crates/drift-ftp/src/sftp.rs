use super::*;
use russh::{
    client,
    keys::{HashAlg, PublicKeyOrCertificate, agent::client::AgentClient},
};
use russh_sftp::client::{SftpSession, fs::File};
use std::{io::SeekFrom, sync::Arc};
use tokio::io::AsyncSeekExt;

struct Pinned(String);
impl client::Handler for Pinned {
    type Error = russh::Error;
    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> std::result::Result<bool, Self::Error> {
        Ok(match key {
            PublicKeyOrCertificate::PublicKey { key, .. } => {
                key.fingerprint(HashAlg::Sha256).to_string() == self.0
            }
            _ => false,
        })
    }
}

pub(super) struct Sftp<'a> {
    remote: Remote<'a>,
    file: File,
    _sftp: SftpSession,
    _session: client::Handle<Pinned>,
}

impl<'a> Sftp<'a> {
    pub(super) async fn connect(remote: Remote<'a>) -> Result<Self> {
        let network = remote.network;
        let pin = network
            .ssh_host_key
            .as_deref()
            .ok_or_else(|| message("Missing host fingerprint."))?;
        let fingerprint = format!(
            "SHA256:{}",
            pin.strip_prefix("SHA256:")
                .unwrap_or(pin)
                .trim_end_matches('=')
        );
        if hosts::Endpoint::from_url(remote.url)?
            .saved()?
            .is_some_and(|saved| saved != fingerprint)
        {
            return Err(message("SSH fingerprint conflicts with Drift known_hosts."));
        }
        let addr = (
            remote
                .url
                .host_str()
                .ok_or_else(|| message("Missing SFTP host."))?
                .trim_matches(['[', ']']),
            remote.url.port().unwrap_or(22),
        );
        let mut session = client::connect(
            Arc::new(client::Config::default()),
            addr,
            Pinned(fingerprint),
        )
        .await
        .map_err(|_| message("SSH connection or host fingerprint verification failed."))?;
        let user = network
            .ssh_user
            .as_deref()
            .ok_or_else(|| message("Missing SSH user."))?;
        if let Some(name) = network.ssh_login.clone() {
            // The SSH handshake has verified the pinned key before this point.
            let scope = drift_http::auth::ssh::Scope::new(remote.url, network)?;
            let password = tokio::task::spawn_blocking(move || scope.load(&name))
                .await
                .map_err(|_| message("Could not load the SFTP login."))??;
            if !session
                .authenticate_password(user, password.as_str())
                .await
                .is_ok_and(|r| r.success())
            {
                return Err(message(
                    "SFTP login failed. Check the saved login and username.",
                ));
            }
        } else {
            #[cfg(unix)]
            let agent = AgentClient::connect_env().await;
            #[cfg(windows)]
            let agent = AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent").await;
            let mut agent = agent.map_err(|_| message("Start the SSH agent and load your key."))?;
            let keys = agent
                .request_identities()
                .await
                .map_err(|_| message("Could not access SSH agent identities."))?;
            let mut authenticated = false;
            for identity in keys {
                let key = identity.public_key().into_owned();
                if key.algorithm() != russh::keys::Algorithm::Ed25519 {
                    continue;
                }
                if session
                    .authenticate_publickey_with(user, key, None, &mut agent)
                    .await
                    .is_ok_and(|result| result.success())
                {
                    authenticated = true;
                    break;
                }
            }
            if !authenticated {
                return Err(message(
                    "SFTP login failed. Check the user and Ed25519 key in your SSH agent.",
                ));
            }
        }
        let failed = || message("Could not open an SFTP session.");
        let channel = session.channel_open_session().await.map_err(|_| failed())?;
        channel
            .request_subsystem(true, "sftp")
            .await
            .map_err(|_| failed())?;
        let sftp = SftpSession::new(channel.into_stream())
            .await
            .map_err(|_| failed())?;
        let path = percent_encoding::percent_decode_str(remote.url.path())
            .decode_utf8()
            .map_err(|_| message("Invalid SFTP path encoding."))?;
        let file = sftp
            .open(path.as_ref())
            .await
            .map_err(|_| message("Cannot open the remote SFTP file."))?;
        Ok(Self {
            remote,
            file,
            _sftp: sftp,
            _session: session,
        })
    }
}

impl TransferSource for Sftp<'_> {
    async fn stat(&self) -> Result<Identity> {
        let meta = timeout(Duration::from_secs(30), self.file.metadata())
            .await
            .map_err(|_| message("SFTP metadata timed out."))?
            .map_err(|_| message("Could not read SFTP metadata."))?;
        let size = meta
            .size
            .ok_or_else(|| message("SFTP server did not report a file size."))?;
        Ok(Identity {
            url: self.remote.url.to_string(),
            size,
            modified: meta.mtime.map(|v| v.to_string()),
            user: self.remote.network.ssh_user.clone(),
            pin: self.remote.network.ssh_host_key.clone(),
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
        self.file
            .seek(SeekFrom::Start(pos))
            .await
            .map_err(|_| message("SFTP server rejected resume."))?;
        let stall = Duration::from_secs(self.remote.network.stall_seconds.unwrap_or(30));
        let mut buf = vec![0; 65536];
        while pos < size {
            let n = timeout(stall, self.file.read(&mut buf))
                .await
                .map_err(|_| message("SFTP transfer stalled."))?
                .map_err(|_| message("SFTP read failed."))?;
            if n == 0 || pos + n as u64 > size {
                return Err(Error::RangeMismatch);
            }
            profile.pace(self.remote.url, n as u64).await;
            sink.write(pos, &buf[..n])?;
            advance(n as u64);
            pos += n as u64;
        }
        Ok(())
    }
}
