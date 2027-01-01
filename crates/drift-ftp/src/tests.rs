use super::*;
use drift_core::{transfer_url, validate_url};
use drift_store::BLOCK;

#[test]
fn url_and_pin_policy() {
    for scheme in ["ftp", "ftps", "ftpes", "sftp"] {
        let address = format!("{scheme}://server.example/file.bin");
        assert!(validate_url(&address).is_err());
        let url = transfer_url(&address).unwrap();
        assert_eq!(
            validate(&url, &JobOptions::default()).is_ok(),
            scheme != "sftp"
        );
    }
    let mut active = JobOptions::default();
    active.network.ftp_active = true;
    assert!(
        validate(
            &transfer_url("ftp://files.example/file.bin").unwrap(),
            &active
        )
        .is_ok()
    );
    assert!(
        validate(
            &transfer_url("https://files.example/file.bin").unwrap(),
            &active
        )
        .is_err()
    );
    for value in [
        "ftp://server.example/",
        "ftps://user:secret@server.example/test",
        "ftp://server.example/%0D%0A",
        "ftp://server.example/file;type=a",
        "sftp://server.example/file?pass=1",
        "sftp://server.example:0/file",
    ] {
        assert!(transfer_url(value).is_err(), "{value}");
    }
    let url = transfer_url("sftp://server.example/file.bin").unwrap();
    let mut options = JobOptions::default();
    options.network.ssh_user = Some("tester".into());
    options.network.ssh_host_key = Some(format!("SHA256:{}", "A".repeat(43)));
    validate(&url, &options).unwrap();
    options.network.proxy = Some("http://proxy.test".into());
    assert!(validate(&url, &options).is_err());
}

#[test]
fn ftp_text_only_for_csv_and_txt() {
    let mut options = JobOptions::default();
    options.network.ftp_ascii = true;
    for (raw, ok) in [
        ("ftp://files.example/text.TXT", true),
        ("ftpes://files.example/log%2Ecsv", true),
        ("ftps://files.example/a.txt.bin", false),
        ("https://files.example/a.txt", false),
    ] {
        assert_eq!(validate(&transfer_url(raw).unwrap(), &options).is_ok(), ok);
    }
}

struct Mock {
    expected_offset: u64,
    version: u8,
    interrupted: bool,
    changed: bool,
}
impl TransferSource for Mock {
    async fn stat(&self) -> Result<Identity> {
        Ok(Identity {
            url: "ftp://test/file".into(),
            size: BLOCK + 7,
            modified: Some(self.version.to_string()),
            user: None,
            pin: None,
        })
    }
    async fn copy(
        &mut self,
        _: &Profile,
        sink: &mut SegmentSink,
        pos: u64,
        size: u64,
        _: impl Fn(u64),
    ) -> Result<()> {
        assert_eq!(pos, self.expected_offset);
        if self.interrupted {
            sink.write(0, &vec![self.version; BLOCK as usize + 3])?;
            return Err(Error::Paused);
        }
        sink.write(pos, &vec![self.version; (size - pos) as usize])?;
        if self.changed {
            self.version += 1;
        }
        Ok(())
    }
}

#[test]
fn identity_changes_reset_partial_and_prevent_publication() {
    let dir = tempfile::tempdir().unwrap();
    let url = transfer_url("ftp://test/file").unwrap();
    let profile = Profile::new(url.clone(), &Network::default()).unwrap();
    let run = |expected_offset, version, interrupted, changed| {
        let stop = AtomicBool::new(false);
        let output = Destination {
            url: &url,
            stage: dir.path(),
            profile: &profile,
            stop: &stop,
        };
        let source = Mock {
            expected_offset,
            version,
            interrupted,
            changed,
        };
        RUNTIME.block_on(output.receive(source, |_, _, _| (), |_| ()))
    };
    assert!(matches!(run(0, 1, true, false), Err(Error::Paused)));
    assert!(run(BLOCK, 1, false, true).is_err());
    assert!(matches!(run(0, 2, true, false), Err(Error::Paused)));
    let file = run(0, 3, false, false).unwrap();
    assert_eq!(std::fs::read(file).unwrap(), vec![3; BLOCK as usize + 7]);
}

#[test]
fn passive_ftp_proxy_routes_are_explicit() {
    let url = Url::parse("ftpes://files.example/file").unwrap();
    let mut job = JobOptions::default();
    for (proxy, endpoint, tunnel) in [
        ("http://proxy", "http://proxy:80", true),
        ("https://[::1]", "https://[::1]:443", true),
        ("socks4://relay", "socks4://relay:1080", false),
        ("socks4a://relay:2080", "socks4a://relay:2080", false),
        ("socks5://relay", "socks5://relay:1080", false),
        ("socks5h://relay", "socks5h://relay:1080", false),
    ] {
        job.network.proxy = Some(proxy.into());
        validate(&url, &job).unwrap();
        assert_eq!(file_proxy(&job.network).unwrap(), (endpoint.into(), tunnel));
    }
    for bad in [
        "http://a:b@relay",
        "ftp://relay",
        "socks5://relay%2Fdata",
        "http://relay:0",
    ] {
        job.network.proxy = Some(bad.into());
        assert!(validate(&url, &job).is_err());
    }
    job.network.proxy = Some("https://relay".into());
    job.network.ftp_active = true;
    assert!(validate(&url, &job).is_err());
    job.network.ftp_active = false;
    job.network.proxy_login = Some("work".into());
    assert!(validate(&url, &job).is_err());
}
