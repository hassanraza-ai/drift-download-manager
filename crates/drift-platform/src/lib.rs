//! Desktop integration. OS launches may only focus the window or prefill a review form.
use drift_core::validate_url;
use std::io;
use url::Url;

#[derive(Debug, PartialEq, Eq)]
pub enum Launch {
    Focus,
    Add {
        url: String,
        referer: Option<String>,
    },
    Grab(String),
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "Expected drift://add?url=… or drift://grab?url=… with one encoded HTTP(S) URL.",
    )
}

pub fn parse_launch(raw: Option<&str>) -> io::Result<Launch> {
    let Some(raw) = raw else {
        return Ok(Launch::Focus);
    };
    if raw.len() > 16384
        || !raw.is_ascii()
        || raw.bytes().any(|b| {
            b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'"' | b'\\' | b'#')
        })
    {
        return Err(invalid());
    }
    let (command, _) = raw.split_once('?').ok_or_else(invalid)?;
    let grab = match command.to_ascii_lowercase().as_str() {
        "drift://grab" | "drift://grab/" => true,
        "drift://add" | "drift://add/" => false,
        _ => return Err(invalid()),
    };
    let uri = Url::parse(raw).map_err(|_| invalid())?;
    let (mut url, mut referer) = (None, None);
    for (key, value) in uri.query_pairs() {
        if value
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace() || matches!(b, b'"' | b'\\'))
        {
            return Err(invalid());
        }
        let parsed = validate_url(&value).map_err(|_| invalid())?;
        match key.as_ref() {
            "url" if url.is_none() => url = Some(parsed.to_string()),
            "referer"
                if !grab
                    && referer.is_none()
                    && parsed.query().is_none()
                    && parsed.fragment().is_none() =>
            {
                referer = Some(parsed.to_string())
            }
            _ => return Err(invalid()),
        }
    }
    let url = url.ok_or_else(invalid)?;
    Ok(if grab {
        Launch::Grab(url)
    } else {
        Launch::Add { url, referer }
    })
}

#[test]
fn only_prefill_review_fields() {
    assert_eq!(parse_launch(None).unwrap(), Launch::Focus);
    assert_eq!(parse_launch(Some("drift://add?url=https%3A%2F%2Fexample.org%2Fdoc%3Fa%3D1%26b%3D2&referer=https%3A%2F%2Fexample.org%2F")).unwrap(),Launch::Add{url:"https://example.org/doc?a=1&b=2".into(),referer:Some("https://example.org/".into())});
    assert_eq!(
        parse_launch(Some("drift://grab/?url=https://example.org")).unwrap(),
        Launch::Grab("https://example.org/".into())
    );
    for bad in [
        "drift://grab?url=file:///secret",
        "drift://add?url=https://u:p@example.org",
        "drift://add?url=https://a&url=https://b",
        "drift://add?url=https://a&later=0",
        "drift://add?url=https://a&folder=x",
        "drift://grab?url=https://a&referer=https://b",
        "drift://add?url=https://a%0Ahttps://b",
        "drift://add?url=https://a&referer=https://a/%3Fx=secret",
        "drift://add?url=https://a#extra",
        "drift://add?url=ftp://a",
        "drift://add?url=https://a&login=work",
        "drift://add?url=https://a&collision=replace",
        "drift://remove?url=https://a",
        "drift://add/x/..?url=https://a",
    ] {
        assert!(parse_launch(Some(bad)).is_err());
    }
    assert!(
        parse_launch(Some(&format!(
            "drift://add?url=https://a/{}",
            "a".repeat(16384)
        )))
        .is_err()
    );
}
