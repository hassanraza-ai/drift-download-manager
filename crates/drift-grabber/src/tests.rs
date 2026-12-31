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
    db.execute_batch("UPDATE pages SET body=(SELECT payload FROM contents WHERE contents.sha=pages.sha);DROP TABLE contents;")?;
    drop(db);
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
