//! Read-only access to the failed portion of a saved frontier.
use super::*;

pub const PAGE_SIZE: usize = 20;

#[derive(Debug)]
pub struct Failure {
    pub address: String,
    pub reason: String,
}

pub fn failures(dir: &Path, offset: usize) -> Result<Vec<Failure>> {
    ensure!(
        dir.symlink_metadata()?.is_dir(),
        "Invalid project directory"
    );
    let path = dir.join("project.sqlite");
    regular_or_absent(&path)?;
    let db = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut query = db.prepare(
        "SELECT substr(url,1,8192),substr(coalesce(reason,'Unknown error'),1,512)
        FROM pages WHERE state='failed' ORDER BY rowid LIMIT ? OFFSET ?",
    )?;
    let rows = query.query_map(params![PAGE_SIZE as i64, i64::try_from(offset)?], |row| {
        let raw = row.get::<_, String>(0)?;
        let reason = row.get::<_, String>(1)?;
        let address = drift_core::validate_url(&raw)
            .map(|mut url| {
                url.set_query(None);
                url.set_fragment(None);
                url.to_string()
            })
            .unwrap_or_else(|_| "Invalid page address".to_owned());
        Ok(Failure {
            address,
            reason: reason
                .split(['?', '#'])
                .next()
                .unwrap_or_default()
                .to_owned(),
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_is_bounded_private_and_does_not_retry_failures() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let p = Project {
            output_dir: dir.path().into(),
            start_urls: vec!["https://example.invalid/".into()],
            ..Default::default()
        };
        prepare(&p)?;
        let db = Connection::open(dir.path().join("project.sqlite"))?;
        for i in 0..=PAGE_SIZE {
            db.execute(
                "INSERT INTO pages(url,depth,state,reason) VALUES(?,0,'failed',?)",
                params![
                    format!("https://example.invalid/page{i}?token=private#fragment"),
                    "HTTP 403 https://example.invalid/?token=private"
                ],
            )?;
        }
        let first = failures(dir.path(), 0)?;
        assert_eq!(first.len(), PAGE_SIZE);
        assert_eq!(first[0].address, "https://example.invalid/page0");
        assert!(!first[0].reason.contains("private"));
        let last = failures(dir.path(), PAGE_SIZE)?;
        assert_eq!(last.len(), 1);
        assert_eq!(
            last[0].address,
            format!("https://example.invalid/page{PAGE_SIZE}")
        );
        let counts = read_progress(dir.path())?;
        assert_eq!(counts.pending, 1);
        assert_eq!(counts.failed as usize, PAGE_SIZE + 1);
        Ok(())
    }
}
