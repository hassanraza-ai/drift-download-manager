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
            "/robots.txt" | "/static/robots" => "User-agent: Drift\nDisallow: /docs/secret\n",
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
fn crawl(p: &Project, transport: &Fixture, pause: bool) -> Result<Progress> {
    let (_lock, mut db) = project_db(p)?;
    let stop = AtomicBool::new(false);
    let mut session = Session {
        p,
        rules: Rules::new(p)?,
        transport,
        stop: &stop,
        next: Instant::now(),
        robots: String::new(),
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
