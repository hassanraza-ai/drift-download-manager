use crate::frontier::database;
use drift_core::Result;
use rusqlite::{Connection, OptionalExtension, params};

pub(crate) const MAX_BYTES: u64 = 512 * 1024;
const MAX_AGE: u64 = 86_400;

pub(crate) fn read(connection: &Connection, address: &str) -> Result<Option<Vec<u8>>> {
    let now = now();
    connection
        .query_row(
            "SELECT contents FROM robots WHERE address = ?1 AND received <= ?2
             AND expires > ?2 AND length(contents) <= ?3",
            params![address, now, MAX_BYTES as i64],
            |row| row.get(0),
        )
        .optional()
        .map_err(database)
}

pub(crate) fn save(
    connection: &Connection,
    address: &str,
    contents: &[u8],
    status: &drift_http::HttpResponse,
) -> Result<()> {
    let Some(lifetime) = lifetime(status) else {
        return Ok(());
    };
    let now = now();
    connection
        .execute(
            "INSERT INTO robots (address, contents, received, expires) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(address) DO UPDATE SET contents = excluded.contents,
                received = excluded.received, expires = excluded.expires",
            params![address, contents, now, now.saturating_add(lifetime as i64)],
        )
        .map_err(database)?;
    Ok(())
}

fn now() -> i64 {
    i64::try_from(drift_core::schedule::unix_seconds()).unwrap_or(i64::MAX)
}

fn lifetime(status: &drift_http::HttpResponse) -> Option<u64> {
    let mut lifetime = MAX_AGE;
    for value in status.headers().get_all("cache-control").iter() {
        let value = value.to_str().ok()?;
        for directive in value.split(',').map(str::trim) {
            let (name, argument) = directive.split_once('=').unwrap_or((directive, ""));
            if name.eq_ignore_ascii_case("no-store") || name.eq_ignore_ascii_case("no-cache") {
                return None;
            }
            if name.eq_ignore_ascii_case("max-age") {
                lifetime = lifetime.min(argument.trim_matches('"').parse().ok()?);
            }
        }
    }
    if let Some(age) = drift_http::header_text(status.headers(), "age") {
        lifetime = lifetime.saturating_sub(age.parse().ok()?);
    }
    (lifetime > 0).then_some(lifetime)
}
