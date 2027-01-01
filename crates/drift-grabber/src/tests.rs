use super::*;
use std::cell::RefCell;

#[derive(Default)]
struct Fixture(RefCell<Vec<String>>, Option<String>);
const PAGE: &str = r#"<head lang="en"><base href="/docs/"><link href="theme.css" rel="stylesheet"></head>
<a href="guide?q=1#info">Guide</a><a href="guide?q=2">Two</a><a href="guide?q=1">Repeat</a>
<a href="secret">Private</a><a href="out">Leave</a><a href="https://other.test/">Other</a>
<img srcset="logo.png 1x, logo.png 2x"><script src="javascript:foo"></script>"#;
impl Fetch for Fixture {
    fn get(&self, url: &Url, _: usize) -> Result<Response> {
        assert_eq!(url.host_str(), Some("example.test"));
        self.0.borrow_mut().push(url.to_string());
        let mut res = Response {
            spool: None,
            code: 200,
            location: None,
            mime: "text/html".to_owned(),
            retry: None,
            bytes: vec![],
        };
        let body = match url.path() {
            "/robots.txt" if self.1.is_some() => {
                res.code = 307;
                res.location = self.1.clone();
                ""
            }
            "/robots.txt" | "/static/robots" => {
                "User-agent: Drift\nDisallow: /docs/secret\nDisallow: /*/_static/\n"
            }
            "/docs/" => PAGE,
            "/docs/theme.css" => {
                res.mime = "text/css".into();
                "@import 'more.css'; p{background:url(logo.png)}"
            }
            "/docs/more.css" => {
                res.mime = "text/css".into();
                "body{color:blue}"
            }
            "/docs/logo.png" => {
                res.mime = "image/png".into();
                "pixels"
            }
            "/docs/guide" => r#"<a href="/docs/">Home</a>"#,
            "/docs/out" => {
                res.code = 302;
                res.location = Some("http://169.254.169.254/".into());
                ""
            }
            "/docs/busy" => {
                res.code = 429;
                res.retry = Some(3600);
                ""
            }
            _ => panic!("Unexpected request: {url}"),
        };
        res.bytes = body.as_bytes().to_vec();
        Ok(res)
    }
}
fn project(root: &Path) -> Project {
    Project {
        output_dir: root.to_path_buf(),
        start_urls: vec!["https://example.test/docs/".into()],
        path_prefix: "/docs/".into(),
        zip: true,
        warc: true,
        ..Default::default()
    }
}
fn crawl(p: &Project, transport: &dyn Fetch, pause: bool) -> Result<Progress> {
    let (_lock, mut db) = project_db(p)?;
    let stop = AtomicBool::new(false);
    let mut session = Session {
        p,
        rules: Rules::new(p)?,
        transport,
        stop: &stop,
        next: Instant::now(),
        robots: HashMap::new(),
        ready: HashMap::new(),
        delay: Duration::ZERO,
    };
    session.crawl(&mut db, &|state| {
        if pause && state.done >= 1 {
            stop.store(true, Ordering::Relaxed)
        }
    })
}

#[test]
fn restart_uses_saved_frontier_and_rewrites_offline_assets() -> Result<()> {
    let root = tempfile::tempdir()?;
    let p = project(root.path());
    let fetch = Fixture::default();
    let initial = crawl(&p, &fetch, true)?;
    assert_eq!(initial.done, 1);
    assert!(initial.pending > 0);
    // Simulate a process stopping between marking a fetch and writing its response.
    Connection::open(root.path().join("project.sqlite"))?.execute(
        "UPDATE pages SET state='fetching' WHERE state='pending'",
        [],
    )?;
    let result = crawl(&p, &fetch, false)?;
    assert_eq!((result.done, result.skipped, result.failed), (6, 2, 0));
    assert_eq!(fetch.0.borrow().len(), 8);
    let site = root.path().join("site");
    let index = fs::read_to_string(site.join("index.html"))?;
    assert!(
        index.contains("Content-Security-Policy")
            && !index.contains("<base")
            && !index.contains("javascript:")
    );
    let page = |suffix: &str, mime: &str| {
        rewrite::filename(&format!("https://example.test/docs/{suffix}"), mime, false)
    };
    for n in [1, 2] {
        let name = page(&format!("guide?q={n}"), "text/html");
        assert!(index.contains(&name));
        assert!(fs::read_to_string(site.join(name))?.contains("index.html"));
    }
    assert!(index.contains(".html#info"));
    let theme = fs::read_to_string(site.join(page("theme.css", "text/css")))?;
    assert!(theme.contains(&page("logo.png", "image/png")));
    assert!(theme.contains(&page("more.css", "text/css")));
    let zip = zip::ZipArchive::new(File::open(root.path().join("site.zip"))?)?;
    assert_eq!(zip.len(), 6);
    let warc = fs::read_to_string(root.path().join("site.warc"))?;
    assert_eq!(warc.matches("WARC-Type: response").count(), 6);
    assert!(warc.contains(PAGE));
    Ok(())
}

#[test]
fn count_bytes_robots_and_rate_limits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut p = project(&dir.path().join("one"));
    let fetch = Fixture::default();
    p.max_pages = 2;
    let result = crawl(&p, &fetch, false)?;
    assert_eq!(result.done, 2);
    p.output_dir = dir.path().join("two");
    p.max_bytes = 3;
    assert_eq!(crawl(&p, &fetch, false)?.failed, 1);
    p.output_dir = dir.path().join("busy");
    p.start_urls = vec!["https://example.test/docs/busy".into()];
    assert!(crawl(&p, &fetch, false).is_err());
    let prior = fetch.0.borrow().len();
    assert!(crawl(&p, &fetch, false).is_err());
    assert_eq!(fetch.0.borrow().len(), prior);
    Ok(())
}

#[test]
fn output_never_uses_remote_paths() {
    for url in [
        "https://example.test/../NUL",
        "https://example.test/%2f..%2f",
        "https://example.test/🥳",
        &"a".repeat(10000),
    ] {
        let name = rewrite::filename(url, "text/html", false);
        assert_eq!(name.len(), 37);
        assert!(!name.contains(['/', '\\', ':']));
    }
}
#[cfg(unix)]
#[test]
fn refuses_symlinked_site_directory() -> Result<()> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let p = project(root.path());
    drop(project_db(&p)?);
    std::os::unix::fs::symlink(outside.path(), root.path().join("site"))?;
    assert!(crawl(&p, &Fixture::default(), false).is_err());
    assert!(outside.path().read_dir()?.next().is_none());
    Ok(())
}

#[test]
fn robots_redirects_are_scoped_and_bounded() -> Result<()> {
    for target in [
        "/static/robots",
        "/robots.txt#loop",
        "https://other.test/robots",
        "https://user@example.test/rules",
        "http://127.0.0.1/",
    ] {
        let dir = tempfile::tempdir()?;
        let project = project(dir.path());
        let fixture = Fixture(RefCell::default(), Some(target.into()));
        let result = crawl(&project, &fixture, false);
        if target == "/static/robots" {
            assert_eq!(result?.skipped, 2);
            assert_eq!(fixture.0.borrow()[1], "https://example.test/static/robots");
        } else {
            assert!(result.is_err());
            assert_eq!(fixture.0.borrow().len(), 1);
        }
    }
    Ok(())
}

#[test]
fn kill_during_fetch_reuses_only_committed_pages() -> Result<()> {
    const CHILD: &str = "DRIFT_TEST_PENDING_FETCH";
    if let Some(root) = std::env::var_os(CHILD) {
        struct BlockSecond(PathBuf);
        impl Fetch for BlockSecond {
            fn get(&self, url: &Url, limit: usize) -> Result<Response> {
                if !matches!(url.path(), "/robots.txt" | "/docs/") {
                    fs::write(self.0.join("fetching"), url.as_str())?;
                    std::thread::sleep(Duration::from_secs(40));
                    bail!("Child was not interrupted");
                }
                Fixture::default().get(url, limit)
            }
        }
        let root = PathBuf::from(root);
        let p = project(&root.join("project"));
        crawl(&p, &BlockSecond(root), false)?;
        bail!("Expected interruption");
    }
    let root = tempfile::tempdir()?;
    let p = project(&root.path().join("project"));
    let mut child = std::process::Command::new(std::env::current_exe()?)
        .args([
            "--exact",
            "tests::kill_during_fetch_reuses_only_committed_pages",
        ])
        .env(CHILD, root.path())
        .spawn()?;
    let deadline = Instant::now() + Duration::from_secs(20);
    let ready = root.path().join("fetching");
    while !ready.exists() {
        ensure!(
            child.try_wait()?.is_none(),
            "Child exited before a second fetch"
        );
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Timed out waiting for crawler");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    child.kill()?;
    child.wait()?;
    let db = Connection::open(p.output_dir.join("project.sqlite"))?;
    assert_eq!(progress(&db)?.done, 1);
    let pending: String =
        db.query_row("SELECT url FROM pages WHERE state='fetching'", [], |r| {
            r.get(0)
        })?;
    let digest: String =
        db.query_row("SELECT sha FROM pages WHERE state='done'", [], |r| r.get(0))?;
    assert_eq!(digest, rewrite::digest(PAGE.as_bytes()));
    drop(db);
    let fetch = Fixture::default();
    let result = crawl(&p, &fetch, false)?;
    assert_eq!(
        (result.done, result.pending, result.skipped, result.failed),
        (6, 0, 2, 0)
    );
    assert_eq!(
        fetch
            .0
            .borrow()
            .iter()
            .filter(|url| **url == pending)
            .count(),
        1
    );
    assert!(!fetch.0.borrow().contains(&p.start_urls[0]));
    assert!(p.output_dir.join("site/index.html").is_file());
    let again = Fixture::default();
    assert_eq!(crawl(&p, &again, false)?.done, 6);
    assert!(again.0.borrow().is_empty());
    Ok(())
}

#[test]
fn css_tokens_and_srcsets_preserve_non_url_content() -> Result<()> {
    let origin = Url::parse("https://example.test/docs/")?;
    let names = HashMap::from([
        (
            "https://example.test/docs/theme.css".into(),
            "local.css".into(),
        ),
        (
            "https://example.test/docs/icon(2).png".into(),
            "icon.png".into(),
        ),
        (
            "https://example.test/docs/large.png".into(),
            "big.png".into(),
        ),
        (
            "https://example.test/docs/image,a.png".into(),
            "a.png".into(),
        ),
    ]);
    let source = br#"@import /* test */ 'theme.css' screen;
    /* url(ignore.png) */
    div{content:"url(text.png)";background:image-set("large.png" 2x,url(icon\(2\).png) 1x)}
    @media (width > 20em) {p{background:url('image,a.png')}}"#;
    let (style, links) = rewrite::rewrite(origin.clone(), "text/css", source, &names);
    let style = String::from_utf8(style)?;
    assert_eq!(links.len(), 4);
    for expected in [
        "local.css",
        "icon.png",
        "big.png",
        "a.png",
        "/* url(ignore.png) */",
        r#"content:"url(text.png)""#,
    ] {
        assert!(style.contains(expected), "{style}");
    }
    let (result, links) = rewrite::rewrite(
        origin,
        "text/html",
        br#"<img srcset="data:image/png;base64,AAAA 1x, image,a.png 2x, large.png 3x">"#,
        &names,
    );
    assert_eq!(links.len(), 2);
    assert!(
        String::from_utf8(result)?.contains("data:image/png;base64,AAAA 1x, a.png 2x, big.png 3x")
    );
    Ok(())
}

#[test]
fn shared_source_bodies_preserve_urls_and_legacy_projects() -> Result<()> {
    let root = tempfile::tempdir()?;
    let p = project(root.path());
    let fetch = Fixture::default();
    let initial = crawl(&p, &fetch, false)?;
    let path = root.path().join("project.sqlite");
    let db = Connection::open(&path)?;
    let count: i64 = db.query_row("SELECT count(*) FROM contents", [], |r| r.get(0))?;
    // The two different guide queries have the same original body.
    assert_eq!((initial.done, count), (6, 5));
    let logical: i64 = db.query_row("SELECT sum(length(payload)) FROM contents", [], |r| {
        r.get(0)
    })?;
    assert!(initial.bytes > logical as u64);
    let snapshots = fs::read(root.path().join("report.json"))?;
    // Simulate the first schema, where each successful URL stored inline bytes.
    db.execute_batch("UPDATE pages SET body=(SELECT payload FROM contents WHERE contents.sha=pages.sha);DROP TABLE contents;DROP TABLE assets;DROP TABLE asset_chunks;")?;
    drop(db);
    assert_eq!(read_progress(root.path())?.bytes, initial.bytes);
    let again = Fixture::default();
    assert_eq!(crawl(&p, &again, false)?.bytes, initial.bytes);
    assert_eq!(fs::read(root.path().join("report.json"))?, snapshots);
    assert!(again.0.borrow().is_empty());
    let db = Connection::open(&path)?;
    db.execute("UPDATE pages SET body=x'00' WHERE state='done'", [])?;
    drop(db);
    let error = crawl(&p, &again, false).unwrap_err();
    assert!(error.to_string().contains("checksum mismatch"));
    Ok(())
}

#[test]
fn optional_stylesheets_require_their_own_policy_and_never_expand_page_scope() -> Result<()> {
    #[derive(Default)]
    struct Styles(RefCell<Vec<String>>);
    impl Fetch for Styles {
        fn get(&self, url: &Url, _: usize) -> Result<Response> {
            self.0.borrow_mut().push(url.to_string());
            let mut response = Response {
                spool: None,
                code: 200,
                location: None,
                mime: "text/html".into(),
                retry: None,
                bytes: vec![],
            };
            let body = match (url.host_str().unwrap(), url.path()) {
                ("example.test", "/robots.txt") => "User-agent: *\nDisallow: /theme.css",
                ("example.test", "/docs/") => {
                    r#"<link rel="stylesheet" href="https://cdn.test/theme.css">
                <link rel="stylesheet" href="https://cdn.test/deny.css">
                <link rel="stylesheet" href="https://cdn.test/redirect.css">
                <link rel="stylesheet" href="https://cdn.test/page.css">
                <a href="https://cdn.test/page">Page</a><img src="https://cdn.test/logo.png">"#
                }
                ("cdn.test", "/robots.txt") => "User-agent: Drift\nDisallow: /deny.css",
                ("cdn.test", "/theme.css") => {
                    response.mime = "text/css".into();
                    "body{color:blue}"
                }
                ("cdn.test", "/redirect.css") => {
                    response.code = 302;
                    response.location = Some("https://example.test/docs/redirected.css".into());
                    ""
                }
                ("cdn.test", "/page.css") => "<a href='/docs/not-allowed'>No</a>",
                _ => panic!("Unexpected request {url}"),
            };
            response.bytes = body.as_bytes().to_vec();
            Ok(response)
        }
    }
    let dir = tempfile::tempdir()?;
    let mut p = project(&dir.path().join("default"));
    let f = Styles::default();
    assert_eq!(crawl(&p, &f, false)?.done, 1);
    assert_eq!(f.0.borrow().len(), 2);
    p.output_dir = dir.path().join("allowed");
    for invalid in [
        "http://cdn.test",
        "https://cdn.test:444",
        "https://user@cdn.test",
        "https://cdn.test/a",
        "https://example.test",
    ] {
        p.stylesheet_origin = invalid.into();
        assert!(Rules::new(&p).is_err());
    }
    p.stylesheet_origin = "https://cdn.test".into();
    let result = crawl(&p, &f, false)?;
    assert_eq!((result.done, result.skipped, result.failed), (2, 3, 0));
    assert_eq!(
        f.0.borrow()
            .iter()
            .filter(|s| s.ends_with("cdn.test/robots.txt"))
            .count(),
        1
    );
    let index = std::fs::read_to_string(p.output_dir.join("site/index.html"))?;
    assert!(index.contains(&rewrite::filename(
        "https://cdn.test/theme.css",
        "text/css",
        false
    )));
    assert!(!index.contains("https://cdn.test/theme.css"));
    p.start_urls.push("https://cdn.test/theme.css".into());
    assert!(Rules::new(&p).is_err());
    Ok(())
}

#[test]
fn project_logins_require_https_and_do_not_migrate_legacy_settings() {
    let dir = tempfile::tempdir().unwrap();
    let mut p = project(dir.path());
    let saved = serde_json::to_string(&p).unwrap();
    assert!(!saved.contains("auth_profile") && !saved.contains("stylesheet_origin"));
    p.auth_profile = Some("private-docs".into());
    assert!(Rules::new(&p).is_ok());
    p.start_urls = vec!["http://example.test/docs/".into()];
    assert!(Rules::new(&p).is_err());
    p.start_urls = vec!["https://example.test/docs/".into()];
    p.auth_profile = Some("invalid profile".into());
    assert!(Rules::new(&p).is_err());
}

#[test]
fn wildcard_robots_exclusion_prevents_static_stylesheet_request() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let mut p = project(dir.path());
    p.start_urls = vec!["https://example.test/docs/2.16/_static/theme.css?v=2".into()];
    let fixture = Fixture::default();
    let result = crawl(&p, &fixture, false)?;
    assert_eq!((result.done, result.skipped, result.failed), (0, 1, 0));
    assert_eq!(
        fixture.0.borrow().as_slice(),
        ["https://example.test/robots.txt"]
    );
    Ok(())
}

#[test]
fn unicode_and_colliding_urls_export_to_distinct_contained_files() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut p = project(&temp.path().join("دریافت-資料"));
    let inputs = [
        "A/same",
        "a/same",
        "same?q=1",
        "same?q=2",
        "é",
        "e\u{301}",
        "資料",
        "%2f..%2f",
        "%5c..%5c",
        "NUL.txt",
        "index.html",
        &"x".repeat(7800),
    ];
    p.start_urls = inputs
        .iter()
        .map(|path| {
            Url::parse(&format!("https://example.test/docs/{path}"))
                .unwrap()
                .to_string()
        })
        .collect();
    struct Echo;
    impl Fetch for Echo {
        fn get(&self, url: &Url, _: usize) -> Result<Response> {
            Ok(Response {
                spool: None,
                code: 200,
                location: None,
                retry: None,
                mime: "text/plain".into(),
                bytes: if url.path() == "/robots.txt" {
                    vec![]
                } else {
                    url.as_str().as_bytes().to_vec()
                },
            })
        }
    }
    let result = crawl(&p, &Echo, false)?;
    assert_eq!(result.done as usize, inputs.len());
    let root = p.output_dir.join("site").canonicalize()?;
    let mut zip = zip::ZipArchive::new(File::open(p.output_dir.join("site.zip"))?)?;
    assert_eq!(zip.len(), inputs.len());
    assert_eq!(root.read_dir()?.count(), inputs.len());
    for url in &p.start_urls {
        let name = rewrite::filename(url, "text/plain", false);
        let target = root.join(&name).canonicalize()?;
        assert_eq!(target.parent(), Some(root.as_path()));
        assert_eq!(fs::read_to_string(target)?, *url);
        let mut entry = zip.by_name(&name)?;
        assert_eq!(entry.enclosed_name(), Some(PathBuf::from(&name)));
        assert_eq!(std::io::read_to_string(&mut entry)?, *url);
    }
    Ok(())
}

#[test]
fn url_filters_run_before_fetch_and_mime_filters_before_storage() -> Result<()> {
    let root = tempfile::tempdir()?;
    let mut p = project(root.path());
    p.include = vec![r"\.(css|png)$".into()];
    p.exclude = vec!["more.css".into()];
    p.mime_allow = vec!["text/*".into()];
    let fetch = Fixture::default();
    let result = crawl(&p, &fetch, false)?;
    assert_eq!((result.done, result.skipped, result.failed), (2, 1, 0));
    let requests = fetch.0.borrow();
    assert_eq!(requests.len(), 4);
    assert!(requests.iter().any(|url| url.ends_with("/logo.png")));
    assert!(
        !requests
            .iter()
            .any(|url| url.ends_with("/more.css") || url.contains("guide"))
    );
    let saved = load(root.path())?;
    assert_eq!(saved.include, p.include);
    assert_eq!(saved.exclude, p.exclude);
    assert_eq!(saved.mime_allow, p.mime_allow);
    assert_eq!(root.path().join("site").read_dir()?.count(), 2);
    Ok(())
}

#[test]
fn parallel_budget_robots_and_busy_responses() -> Result<()> {
    #[derive(Default)]
    struct Delayed {
        concurrent: RefCell<Vec<String>>,
        serial: RefCell<Vec<String>>,
        busy: bool,
    }
    impl Fetch for Delayed {
        fn pending<'a>(&'a self, url: &'a Url, _: usize) -> network::Pending<'a> {
            Box::pin(async move {
                self.concurrent.borrow_mut().push(url.path().to_owned());
                if self.busy && url.path().ends_with("two") {
                    return Ok(Response {
                        spool: None,
                        code: 429,
                        retry: Some(600),
                        bytes: vec![],
                        mime: String::new(),
                        location: None,
                    });
                }
                if url.path().ends_with("one") {
                    tokio::time::timeout(Duration::from_secs(3), async {
                        while self.concurrent.borrow().len() < 2 || self.busy {
                            tokio::time::sleep(Duration::from_millis(10)).await;
                        }
                    })
                    .await?;
                }
                Ok(body())
            })
        }
        fn get(&self, url: &Url, _: usize) -> Result<Response> {
            if url.path() == "/robots.txt" {
                return Ok(Response {
                    bytes: b"User-agent: *\nDisallow: /docs/secret\n".to_vec(),
                    ..body()
                });
            }
            self.serial.borrow_mut().push(url.path().to_owned());
            Ok(body())
        }
    }
    fn body() -> Response {
        Response {
            spool: None,
            code: 200,
            retry: None,
            location: None,
            mime: "text/plain".into(),
            bytes: vec![42; 60],
        }
    }
    let root = tempfile::tempdir()?;
    let mut p = project(&root.path().join("limited"));
    p.max_file_bytes = 100;
    p.max_bytes = 210;
    p.start_urls = ["one", "two", "three", "secret"]
        .map(|name| format!("https://example.test/docs/{name}"))
        .to_vec();
    assert!(!serde_json::to_string(&p)?.contains("concurrency"));
    p.concurrency = 9;
    assert!(Rules::new(&p).is_err());
    p.concurrency = 4;
    let source = Delayed::default();
    let result = crawl(&p, &source, false)?;
    assert_eq!(
        (result.done, result.skipped, result.failed, result.bytes),
        (3, 1, 0, 180)
    );
    assert_eq!(
        source.concurrent.borrow().as_slice(),
        ["/docs/one", "/docs/two"]
    );
    assert_eq!(source.serial.borrow().as_slice(), ["/docs/three"]);
    p.output_dir = root.path().join("busy");
    p.max_bytes = 1000;
    let source = Delayed {
        busy: true,
        ..Default::default()
    };
    assert!(
        crawl(&p, &source, false)
            .unwrap_err()
            .to_string()
            .contains("delay")
    );
    assert!(
        crawl(&p, &source, false)
            .unwrap_err()
            .to_string()
            .contains("Retry after")
    );
    assert_eq!(
        source.concurrent.borrow().as_slice(),
        ["/docs/one", "/docs/two"]
    );
    assert!(source.serial.borrow().is_empty());
    assert_eq!(read_progress(&p.output_dir)?.pending, 4);
    Ok(())
}

#[test]
fn concurrent_requests_use_one_pacing_clock_and_refresh_expiring_rules() -> Result<()> {
    #[derive(Default)]
    struct Timing(RefCell<Vec<Instant>>);
    impl Fetch for Timing {
        fn get(&self, url: &Url, _: usize) -> Result<Response> {
            self.0.borrow_mut().push(Instant::now());
            Ok(Response {
                spool: None,
                code: 200,
                mime: "text/plain".into(),
                location: None,
                retry: None,
                bytes: if url.path() == "/robots.txt" {
                    b"User-agent: *\nDisallow: /docs/secret".to_vec()
                } else {
                    vec![7; 20]
                },
            })
        }
        fn pending<'a>(&'a self, url: &'a Url, limit: usize) -> network::Pending<'a> {
            Box::pin(async move {
                let response = self.get(url, limit);
                tokio::time::sleep(Duration::from_millis(350)).await;
                response
            })
        }
    }
    let root = tempfile::tempdir()?;
    let mut p = project(root.path());
    p.delay_ms = 200;
    p.concurrency = 2;
    p.start_urls = ["one", "two", "secret"]
        .map(|name| format!("https://example.test/docs/{name}"))
        .to_vec();
    let (_lock, mut db) = project_db(&p)?;
    let transport = Timing::default();
    let mut session = Session {
        p: &p,
        rules: Rules::new(&p)?,
        transport: &transport,
        stop: &AtomicBool::new(false),
        next: Instant::now(),
        robots: HashMap::new(),
        ready: HashMap::new(),
        delay: Duration::from_millis(200),
    };
    session.robots.insert(
        session.rules.root.origin(),
        Policy {
            rules: String::new(),
            expires: now(),
        },
    );
    let snapshots = RefCell::new(vec![]);
    let state = session.crawl(&mut db, &|s| {
        snapshots
            .borrow_mut()
            .push((s.done, s.pending, s.skipped, s.bytes))
    })?;
    assert_eq!((state.done, state.skipped, state.bytes), (2, 1, 40));
    assert_eq!(
        snapshots.borrow().as_slice(),
        [(0, 3, 0, 0), (1, 2, 0, 20), (2, 1, 0, 40), (2, 0, 1, 40)]
    );
    let times = transport.0.borrow();
    assert_eq!(times.len(), 3);
    assert!(
        times
            .windows(2)
            .all(|pair| pair[1] - pair[0] >= Duration::from_millis(195))
    );
    Ok(())
}

#[test]
fn explicit_start_and_resume_guard_existing_project_under_lock() -> Result<()> {
    let dir = std::env::temp_dir().join(format!("drift-modes-{}", uuid::Uuid::new_v4()));
    let p = project(&dir);
    assert!(open_project(&p, OpenMode::Resume).is_err());
    assert!(!dir.exists());
    {
        let (_lock, db) = open_project(&p, OpenMode::Start)?;
        assert!(open_project(&p, OpenMode::Resume).is_err());
        db.execute("UPDATE pages SET state='failed'", [])?;
    }
    assert!(open_project(&p, OpenMode::Start).is_err());
    assert_eq!(read_progress(&dir)?.failed, 1);
    let mut changed = p.clone();
    changed.max_pages += 1;
    assert!(open_project(&changed, OpenMode::Resume).is_err());
    assert_eq!(read_progress(&dir)?.failed, 1);
    drop(open_project(&p, OpenMode::Resume)?);
    assert_eq!(read_progress(&dir)?.pending, 1);
    fs::remove_dir_all(&dir)?;
    Ok(())
}

#[test]
fn departure_warning_is_local_and_archived_without_changing_the_crawl() -> Result<()> {
    use std::io::Read;
    let dir = tempfile::tempdir()?;
    let mut p = project(dir.path());
    let fetch = Fixture::default();
    assert!(!serde_json::to_string(&p)?.contains("warn_external"));
    p.warn_external = true;
    let result = crawl(&p, &fetch, false)?;
    assert_eq!(result.done, 6);
    assert_eq!(fetch.0.borrow().len(), 8);
    let site = dir.path().join("site");
    let index = fs::read_to_string(site.join("index.html"))?;
    assert!(index.contains("external-index.html#link-"));
    assert!(!index.contains("https://other.test/"));
    let local = rewrite::filename("https://example.test/docs/guide?q=1", "text/html", false);
    assert!(index.contains(&format!("{local}#info")));
    let warning = fs::read_to_string(site.join("external-index.html"))?;
    assert!(warning.contains(r#"href="https://other.test/""#));
    assert!(warning.contains("no-referrer"));
    assert!(!warning.contains("<script"));
    assert!(!warning.contains("refresh"));
    let mut archive = zip::ZipArchive::new(File::open(dir.path().join("site.zip"))?)?;
    let mut archived = String::new();
    archive
        .by_name("external-index.html")?
        .read_to_string(&mut archived)?;
    assert_eq!(archived, warning);
    let warc = fs::read_to_string(dir.path().join("site.warc"))?;
    assert!(warc.contains(PAGE));
    assert!(!warc.contains("external-index.html"));
    Ok(())
}

#[test]
fn departure_warning_escapes_query_strings_without_redirecting_assets() {
    let mut warn = rewrite::Warnings::for_page("index.html");
    let (body, _) = rewrite::rewrite_with_warnings(
        Url::parse("https://example.test/").unwrap(),
        "text/html",
        br##"<a ping="/hidden" download href="https://docs.test/?a=1&amp;b=2#x">Read</a>
        <area href="https://docs.test/?a=1&amp;b=2#x">
        <a href="#top">Home</a><img src="https://docs.test/logo.png">"##,
        &HashMap::new(),
        "index.html",
        Some(&mut warn),
    );
    let page = String::from_utf8(body).unwrap();
    assert_eq!(page.matches("external-index.html#link-0").count(), 2);
    assert!(!page.contains("/hidden"));
    assert!(!page.contains("download"));
    assert!(page.contains(r##"href="#top""##));
    assert!(page.contains(r#"src="https://docs.test/logo.png""#));
    let warning = warn.render().unwrap();
    assert_eq!(
        warning
            .matches(r#"href="https://docs.test/?a=1&amp;b=2#x""#)
            .count(),
        1
    );
    assert!(!warning.contains("logo.png"));
}

struct BinaryFixture<'a> {
    dir: &'a Path,
    bytes: usize,
}

impl Fetch for BinaryFixture<'_> {
    fn get(&self, url: &Url, limit: usize) -> Result<Response> {
        let mut data = Response {
            spool: None,
            code: 200,
            mime: "application/octet-stream".into(),
            bytes: Vec::new(),
            location: None,
            retry: None,
        };
        if url.path() == "/robots.txt" {
            data.code = 404;
            return Ok(data);
        }
        let mut block = vec![0; 65537];
        for offset in (0..self.bytes).step_by(block.len()) {
            block.fill((offset / 65537 % 253) as u8);
            data.append(
                self.dir,
                limit,
                &block[..block.len().min(self.bytes - offset)],
            )?;
        }
        assert_eq!(data.size(), self.bytes);
        assert!(data.spool.is_some() && data.bytes.is_empty());
        assert!(data.append(self.dir, self.bytes, b"x").is_err());
        Ok(data)
    }
}

fn check_binary_export(bytes: usize, preserve: bool) -> Result<()> {
    use std::io::{Read, Seek, SeekFrom};
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let fixture = BinaryFixture { dir, bytes };
    let mut p = project(dir);
    p.max_file_bytes = MAX_FILE;
    p.preserve_paths = preserve;
    p.start_urls.push("https://example.test/docs/copy".into());
    p.max_bytes = 2 * bytes as u64;
    assert_eq!(crawl(&p, &fixture, true)?.done, 1);
    let done = crawl(&p, &fixture, false)?;
    assert_eq!((done.done, done.bytes), (2, p.max_bytes));
    assert_eq!(read_progress(dir)?.bytes, done.bytes);
    let db = Connection::open(dir.join("project.sqlite"))?;
    let stored: i64 = db.query_row("SELECT sum(length(payload)) FROM asset_chunks", [], |r| {
        r.get(0)
    })?;
    assert_eq!(stored, bytes as i64);
    let filename = layout::Layout::default().filename(
        &p.start_urls[1],
        "application/octet-stream",
        false,
        preserve,
    );
    assert_eq!(filename.starts_with("docs/copy_"), preserve);
    let check = |file: &mut dyn Read| -> Result<()> {
        let mut buffer = vec![0; 65537];
        for offset in (0..bytes).step_by(buffer.len()) {
            let n = buffer.len().min(bytes - offset);
            file.read_exact(&mut buffer[..n])?;
            assert!(
                buffer[..n]
                    .iter()
                    .all(|&v| v == (offset / 65537 % 253) as u8)
            );
        }
        Ok(())
    };
    let local = dir.join("site").join(&filename);
    check(&mut File::open(&local)?)?;
    let mut archive = zip::ZipArchive::new(File::open(dir.join("site.zip"))?)?;
    assert_eq!(archive.len(), 2);
    check(&mut archive.by_name(&filename)?)?;
    drop(archive);
    let mut warc = File::open(dir.join("site.warc"))?;
    warc.seek(SeekFrom::End(-(bytes as i64) - 4))?;
    check(&mut warc)?;
    drop(warc);
    // Completed exports may be repeated without a network client.
    db.execute(
        "UPDATE asset_chunks SET payload=zeroblob(length(payload)) WHERE part=1",
        [],
    )?;
    let error = run(&p, &AtomicBool::new(false), |_| {}).unwrap_err();
    assert!(error.to_string().contains("checksum mismatch"), "{error}");
    check(&mut File::open(&local)?)?;
    Ok(())
}

#[test]
fn chunked_assets_resume_deduplicate_and_verify_before_export() -> Result<()> {
    check_binary_export(4 * 1024 * 1024 + 73, true)
}

#[test]
#[ignore = "writes over 400 MiB of test archives"]
fn binary_asset_above_the_former_64_mib_limit() -> Result<()> {
    check_binary_export(65 * 1024 * 1024 + 71, false)
}

#[test]
#[ignore = "requires 5 GiB of free disk space"]
fn two_gib_asset_preserves_size_and_digest() -> Result<()> {
    use sha2::{Digest, Sha256};
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    let fixture = BinaryFixture {
        dir,
        bytes: MAX_FILE,
    };
    let mut p = project(dir);
    p.max_bytes = MAX_FILE as u64;
    p.max_file_bytes = MAX_FILE;
    p.zip = false;
    p.warc = false;
    let done = crawl(&p, &fixture, false)?;
    assert_eq!((done.done, done.bytes), (1, MAX_FILE as u64));
    let name = rewrite::filename(&p.start_urls[0], "application/octet-stream", true);
    let mut file = File::open(dir.join("site").join(name))?;
    let mut hash = Sha256::new();
    assert_eq!(std::io::copy(&mut file, &mut hash)?, MAX_FILE as u64);
    let report: serde_json::Value = serde_json::from_reader(File::open(dir.join("report.json"))?)?;
    assert_eq!(
        report["pages"][0]["sha256"],
        format!("{:x}", hash.finalize())
    );
    Ok(())
}

#[test]
fn interrupted_chunk_transactions_and_exports_preserve_originals() -> Result<()> {
    let root = tempfile::tempdir()?;
    let dir = root.path();
    let p = project(dir);
    let fixture = BinaryFixture {
        dir,
        bytes: 5 * 1024 * 1024 + 100,
    };
    // Windows keeps the temporary file visible. Follow real project startup order.
    let (_lock, mut db) = project_db(&p)?;
    let mut response = fixture.get(&Url::parse(&p.start_urls[0])?, MAX_FILE)?;
    let stop = AtomicBool::new(true);
    {
        let tx = db.transaction()?;
        assert!(response.store(&tx, &stop)?.is_none());
    }
    let count: i64 = db.query_row("SELECT count(*) FROM assets", [], |r| r.get(0))?;
    assert_eq!(count, 0);
    stop.store(false, Ordering::Relaxed);
    let tx = db.transaction()?;
    let sha = response.store(&tx, &stop)?.unwrap();
    tx.commit()?;
    let mut seen = 0;
    let complete = assets::stream(&db, &sha, fixture.bytes, &stop, |chunk| {
        seen += chunk.len();
        stop.store(true, Ordering::Relaxed);
        Ok(())
    })?;
    assert!(!complete && seen > 0 && seen < fixture.bytes);
    stop.store(false, Ordering::Relaxed);
    assert!(assets::stream(&db, &sha, fixture.bytes, &stop, |_| Ok(()))?);
    Ok(())
}

#[test]
fn nested_site_and_zip_resolve_links_across_folders_after_resume() -> Result<()> {
    struct Pages;
    impl Fetch for Pages {
        fn get(&self, url: &Url, _: usize) -> Result<Response> {
            let (mime, body) = match url.path() {
                "/robots.txt" => ("text/plain", ""),
                "/docs/" => (
                    "text/html",
                    r#"<a href="Guides/Setup?mode=one#hello">One</a><a href="Guides/Setup?mode=two">Two</a>"#,
                ),
                "/docs/Guides/Setup" => (
                    "text/html",
                    r#"<base href="/docs/"><a href="/docs/">Home</a><link rel="stylesheet" href="Styles/Main.css"><a href="https://outside.test/">Outside</a><img srcset="img/logo.png 2x">"#,
                ),
                "/docs/Styles/Main.css" => (
                    "text/css",
                    r#"@import "more.css"; p{background:image-set("../img/logo.png" 2x)}"#,
                ),
                "/docs/Styles/more.css" => ("text/css", "body{color:blue}"),
                "/docs/img/logo.png" => ("image/png", "pixels"),
                _ => panic!("Unexpected request: {url}"),
            };
            Ok(Response {
                spool: None,
                code: 200,
                location: None,
                retry: None,
                mime: mime.into(),
                bytes: body.as_bytes().to_vec(),
            })
        }
    }
    let root = tempfile::tempdir()?;
    let mut p = project(root.path());
    assert!(!serde_json::to_string(&p)?.contains("preserve_paths"));
    p.preserve_paths = true;
    p.warn_external = true;
    assert_eq!(crawl(&p, &Pages, true)?.done, 1);
    assert_eq!(crawl(&p, &Pages, false)?.done, 6);
    let site = root.path().join("site");
    let report: serde_json::Value =
        serde_json::from_slice(&fs::read(root.path().join("report.json"))?)?;
    let path = |suffix: &str| {
        let url = format!("https://example.test/docs/{suffix}");
        report["pages"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["url"] == url)
            .unwrap()["file"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    let one = path("Guides/Setup?mode=one");
    let two = path("Guides/Setup?mode=two");
    assert!(one.starts_with("docs/Guides/Setup_q_") && !one.contains("mode"));
    assert_ne!(one, two);
    let index = fs::read_to_string(site.join("index.html"))?;
    assert!(index.contains(&format!("{one}#hello")) && index.contains(&two));
    let page = fs::read_to_string(site.join(&one))?;
    let logo = path("img/logo.png");
    let css = path("Styles/Main.css");
    let more = path("Styles/more.css");
    let warn = rewrite::Warnings::for_page(&one);
    assert!(page.contains("../../index.html") && !page.contains("<base"));
    assert!(page.contains(&format!("../{} 2x", &logo[5..])));
    assert!(page.contains(&format!("../{}", &css[5..])));
    assert!(page.contains(&format!(
        "{}#link-0",
        warn.filename.rsplit('/').next().unwrap()
    )));
    assert!(fs::read_to_string(site.join(&warn.filename))?.contains("https://outside.test/"));
    let style = fs::read_to_string(site.join(&css))?;
    assert!(style.contains(&format!("../{}", &logo[5..])));
    assert!(style.contains(more.rsplit('/').next().unwrap()));
    let mut zip = zip::ZipArchive::new(File::open(root.path().join("site.zip"))?)?;
    assert_eq!(zip.len(), 8);
    for i in 0..zip.len() {
        let entry = zip.by_index(i)?;
        let file = site.join(entry.enclosed_name().unwrap());
        assert_eq!(fs::read(file)?, std::io::read_to_string(entry)?.as_bytes());
    }
    Ok(())
}

#[test]
fn nested_site_falls_back_for_device_names_case_collisions_and_encoded_paths() {
    let mut names = layout::Layout::default();
    let url = "https://example.test/Manual/Install.pdf";
    assert!(
        names
            .filename(url, "application/pdf", false, true)
            .starts_with("Manual/Install_")
    );
    for path in [
        "manual/logo",
        "CON/a",
        "PRN/a",
        "nUl/a",
        "LPT8/dir/other",
        "COM1",
        "abc%2Fdef/note",
        "a%5Cb/note",
        "x/../..%2fsecret/a",
        "source%3Adata/a",
        "%2Egit/config",
        "%C3%A9/logo",
        "one//two",
        "a/b/c/d/e/f/g/h/i/page",
        &"z".repeat(200),
    ] {
        let url = format!("https://example.test/{path}");
        assert_eq!(
            names.filename(&url, "text/plain", false, true),
            rewrite::filename(&url, "text/plain", false),
            "{path}"
        );
    }
    assert_eq!(layout::relative("docs/a.html", "docs/a.html"), "a.html");
    assert_eq!(layout::relative("docs/a.html", "img/b.png"), "../img/b.png");
}

#[cfg(unix)]
fn link_folder(source: &Path, link: &Path) -> Result<()> {
    std::os::unix::fs::symlink(source, link)?;
    Ok(())
}

#[cfg(windows)]
fn link_folder(source: &Path, link: &Path) -> Result<()> {
    // Junctions do not require enabling developer mode. Only use fresh
    // temporary folders and pass paths as data, never PowerShell source.
    let shell = PathBuf::from(std::env::var_os("SystemRoot").context("Windows system directory")?)
        .join("System32/WindowsPowerShell/v1.0/powershell.exe");
    let status = std::process::Command::new(shell)
        .args(["-NoProfile", "-NonInteractive", "-Command",
            "New-Item -ErrorAction Stop -ItemType Junction -Path $env:DRIFT_TEST_LINK -Target $env:DRIFT_TEST_SOURCE | Out-Null"])
        .env("DRIFT_TEST_LINK", link)
        .env("DRIFT_TEST_SOURCE", source)
        .status()?;
    ensure!(status.success(), "Could not set up a test junction");
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn redirected_project_root_blocks_creation_and_review() -> Result<()> {
    let root = tempfile::tempdir()?;
    let destination = tempfile::tempdir()?;
    let linked = root.path().join("linked project");
    link_folder(destination.path(), &linked)?;
    assert!(project_db(&project(&linked)).is_err());
    assert!(destination.path().read_dir()?.next().is_none());
    drop(project_db(&project(destination.path()))?);
    assert!(review::failures(destination.path(), 0)?.is_empty());
    assert!(review::failures(&linked, 0).is_err());
    Ok(())
}

#[cfg(any(unix, windows))]
#[test]
fn nested_site_rejects_symlinks_within_the_output_folder() -> Result<()> {
    let root = tempfile::tempdir()?;
    let outside = tempfile::tempdir()?;
    let mut p = project(root.path());
    p.preserve_paths = true;
    drop(project_db(&p)?);
    let site = root.path().join("site");
    fs::create_dir(&site)?;
    link_folder(outside.path(), &site.join("docs"))?;
    assert!(crawl(&p, &Fixture::default(), false).is_err());
    assert!(outside.path().read_dir()?.next().is_none());
    assert!(!root.path().join("site.zip").exists());
    Ok(())
}

#[test]
fn extra_page_origins_are_explicit_bounded_and_distinct_from_css() -> Result<()> {
    let mut p = project(Path::new("unused"));
    assert!(!serde_json::to_string(&p)?.contains("page_origins"));
    p.page_origins = vec!["https://guide.test".into()];
    assert!(Rules::new(&p).is_err());
    p.same_host = false;
    p.start_urls.push("https://guide.test/docs/start".into());
    let rules = Rules::new(&p)?;
    for url in [
        "https://sibling.guide.test/docs/a",
        "https://guide.test.invalid/docs/",
        "http://guide.test/docs/",
        "https://guide.test:8000/docs/",
        "https://guide.test/other",
        "https://guide.test/docs/../other",
    ] {
        assert!(!rules.scope(&p, &Url::parse(url)?));
    }
    p.start_urls.pop();
    for invalid in [
        "http://guide.test",
        "https://*.test",
        "https://u:p@guide.test",
        "https://guide.test/path",
        "https://example.test",
        "https://guide.test:8443",
        "https://guide.test/?q=1",
    ] {
        p.page_origins = vec![invalid.into()];
        assert!(Rules::new(&p).is_err(), "{invalid}");
    }
    p.page_origins = vec![];
    assert!(Rules::new(&p).is_err());
    p.page_origins = (0..9).map(|n| format!("https://docs{n}.test")).collect();
    assert!(Rules::new(&p).is_err());
    p.page_origins.pop();
    Rules::new(&p)?;
    p.page_origins = vec![
        "https://guide.test".into(),
        "https://GUIDE.test:443/".into(),
    ];
    assert!(Rules::new(&p).is_err());
    p.page_origins.pop();
    p.stylesheet_origin = "https://guide.test/".into();
    assert!(Rules::new(&p).is_err());
    Ok(())
}

#[test]
fn extra_page_origins_keep_robots_redirects_and_queues_separate() -> Result<()> {
    #[derive(Default)]
    struct Manuals(RefCell<Vec<String>>);
    impl Fetch for Manuals {
        fn get(&self, url: &Url, _: usize) -> Result<Response> {
            self.0.borrow_mut().push(url.to_string());
            let mut data = Response {
                spool: None,
                code: 200,
                mime: "text/html".into(),
                bytes: vec![],
                location: None,
                retry: None,
            };
            let text = match (url.host_str().unwrap(), url.path()) {
                ("example.test", "/robots.txt") => "User-agent: *\nDisallow: /docs/page",
                ("guide.test", "/robots.txt") => "User-agent: Drift\nDisallow: /docs/blocked",
                ("example.test", "/docs/") => {
                    r#"<a href="https://guide.test/docs/page">Guide</a>
                <a href="https://guide.test/docs/blocked">Blocked</a>
                <a href="https://not.guide.test/docs/page">Other</a>
                <a href="https://guide.test/public">Outside</a>
                <a href="https://guide.test/docs/redirect">Redirect</a>"#
                }
                ("guide.test", "/docs/page") => r#"<a href="https://example.test/docs/">Back</a>"#,
                ("guide.test", "/docs/redirect") => {
                    data.code = 302;
                    data.location = Some("https://example.test/docs/other".into());
                    ""
                }
                _ => panic!("Unexpected request {url}"),
            };
            data.bytes = text.as_bytes().to_vec();
            Ok(data)
        }
    }
    let root = tempfile::tempdir()?;
    let mut p = project(root.path());
    p.same_host = false;
    p.page_origins = vec!["https://guide.test".into()];
    p.concurrency = 3;
    let fixture = Manuals::default();
    let first = crawl(&p, &fixture, true)?;
    assert_eq!((first.done, first.pending), (1, 3));
    let saved = load(root.path())?;
    let done = crawl(&saved, &fixture, false)?;
    assert_eq!((done.done, done.skipped, done.failed), (2, 2, 0));
    assert_eq!(
        fixture.0.borrow().as_slice(),
        [
            "https://example.test/robots.txt",
            "https://example.test/docs/",
            "https://guide.test/robots.txt",
            "https://guide.test/docs/page",
            "https://guide.test/docs/redirect"
        ]
    );
    let site = root.path().join("site");
    let name = rewrite::filename("https://guide.test/docs/page", "text/html", false);
    assert!(fs::read_to_string(site.join("index.html"))?.contains(&name));
    assert!(fs::read_to_string(site.join(name))?.contains("index.html"));
    Ok(())
}
