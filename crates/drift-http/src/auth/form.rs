//! Explicit form sign-in. A download can reuse a short-lived server cookie,
//! but never has the form password or a way to resubmit the form.
use super::{Credential, Error, LIMIT, Url, entry, error, header, invalid, persist};
use cookie_store::{Cookie, CookieExpiration};
use serde::Deserialize;
use std::{
    io::Read,
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use zeroize::{ZeroizeOnDrop, Zeroizing};

#[derive(Deserialize, ZeroizeOnDrop)]
#[serde(deny_unknown_fields)]
struct Form {
    username_field: String,
    password_field: String,
    username: String,
    password: String,
    cookie_name: String,
}

impl Form {
    fn read(input: impl Read) -> Result<Self, Error> {
        let mut bytes = Zeroizing::new(Vec::new());
        input
            .take(LIMIT + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| invalid())?;
        if bytes.len() > LIMIT as usize {
            return Err(invalid());
        }
        let form: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        let field = |text: &str| {
            !text.is_empty()
                && text.len() <= 128
                && text
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-[]".contains(&c))
        };
        if !field(&form.username_field)
            || !field(&form.password_field)
            || form.username_field == form.password_field
            || form.cookie_name.len() > 128
            || header::HeaderName::from_bytes(form.cookie_name.as_bytes()).is_err()
            || !super::valid_user(&form.username, &form.password)
        {
            return Err(invalid());
        }
        Ok(form)
    }

    fn body(&self) -> String {
        url::form_urlencoded::Serializer::new(String::new())
            .append_pair(&self.username_field, &self.username)
            .append_pair(&self.password_field, &self.password)
            .finish()
    }
}

fn refused() -> Error {
    error(
        "Sign-in did not return the requested persistent, secure, host-only cookie. Check the site's login requirements.",
    )
}

pub(super) fn check_expiry(expires: i64) -> Result<(), Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| invalid())?;
    if expires <= now.as_secs() as i64 {
        return Err(error("The form session has expired. Sign in again."));
    }
    Ok(())
}

fn session(endpoint: &Url, form: &Form, headers: &header::HeaderMap) -> Result<Credential, Error> {
    let mut selected = None;
    for raw in headers.get_all(header::SET_COOKIE) {
        let Ok(text) = raw.to_str() else { continue };
        if text.len() > 4096 {
            return Err(refused());
        }
        let Ok(cookie) = Cookie::parse(text, endpoint) else {
            continue;
        };
        if cookie.name() != form.cookie_name {
            continue;
        }
        let CookieExpiration::AtUtc(expiry) = cookie.expires else {
            return Err(refused());
        };
        if selected.is_some()
            || cookie.secure() != Some(true)
            || cookie.domain().is_some()
            || cookie.path() != Some("/")
            || cookie.partitioned() == Some(true)
            || cookie.value().is_empty()
            || cookie
                .value()
                .bytes()
                .any(|b| !b.is_ascii_graphic() || b";,".contains(&b))
        {
            return Err(refused());
        }
        let expires = expiry.unix_timestamp();
        check_expiry(expires)?;
        selected = Some(Credential::Form {
            endpoint: endpoint.to_string(),
            username_field: form.username_field.clone(),
            password_field: form.password_field.clone(),
            value: format!("{}={}", cookie.name(), cookie.value()),
            expires,
        });
    }
    selected.ok_or_else(refused)
}

pub fn sign_in(name: &str, endpoint: &Url, input: impl Read) -> Result<(), Error> {
    if endpoint.scheme() != "https"
        || endpoint.query().is_some()
        || endpoint.fragment().is_some()
        || !endpoint.username().is_empty()
        || endpoint.password().is_some()
    {
        return Err(error(
            "Use the HTTPS form action without login details, query or fragment.",
        ));
    }
    let entry = entry(name)?;
    let form = Form::read(input)?;
    let unavailable = || error("Could not submit the HTTPS sign-in form.");
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| unavailable())?;
    let response = crate::RUNTIME.block_on(async {
        client
            .post(endpoint.clone())
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(form.body())
            .send()
            .await
            .map_err(|_| unavailable())
    })?;
    if !matches!(response.status().as_u16(), 200 | 204 | 302 | 303) {
        return Err(refused());
    }
    let credential = session(endpoint, &form, response.headers())?;
    persist(&entry, endpoint, credential)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPUT: &str = r#"{"username_field":"account","password_field":"pass","username":"test@example.org","password":"a&b c+","cookie_name":"sid"}"#;

    #[test]
    fn form_fields_are_encoded_and_sign_in_is_explicit() {
        let form = Form::read(INPUT.as_bytes()).unwrap();
        assert_eq!(form.body(), "account=test%40example.org&pass=a%26b+c%2B");
        assert!(Form::read(INPUT.replace("account", "pass").as_bytes()).is_err());
        assert!(Form::read(INPUT.replace("account", "a&b").as_bytes()).is_err());
        assert!(Form::read(INPUT.replace("sid", "bad name").as_bytes()).is_err());
        for raw in [
            "http://example.org/",
            "https://example.org/?secret",
            "https://example.org/#here",
            "https://user@example.org/",
        ] {
            assert!(sign_in("test", &Url::parse(raw).unwrap(), INPUT.as_bytes()).is_err());
        }
    }

    #[test]
    fn only_the_named_persistent_host_cookie_is_saved() {
        let form = Form::read(INPUT.as_bytes()).unwrap();
        let url = Url::parse("https://files.example.org/sign-in").unwrap();
        let valid = "sid=abc; Path=/; Max-Age=300; Secure; HttpOnly";
        let extract = |values: &[&str]| {
            let mut headers = header::HeaderMap::new();
            for value in values {
                headers.append(header::SET_COOKIE, value.parse().unwrap());
            }
            session(&url, &form, &headers)
        };
        let record = extract(&["other=excluded; Secure", valid]).unwrap();
        let json = serde_json::to_string(&record).unwrap();
        assert!(json.contains("sid=abc"));
        for absent in ["test@example.org", "a&b c+", "excluded"] {
            assert!(!json.contains(absent));
        }
        assert!(extract(&[valid, valid]).is_err());
        for header in [
            "sid=abc; Secure; Path=/",
            "sid=abc; Path=/; Max-Age=300",
            "sid=abc; Secure; Path=/; Max-Age=0",
            "sid=abc; Secure; Path=/private; Max-Age=300",
            "sid=abc; Secure; Domain=example.org; Path=/; Max-Age=300",
            "sid=abc; Secure; Partitioned; Path=/; Max-Age=300",
            "other=abc; Secure; Path=/; Max-Age=300",
        ] {
            assert!(extract(&[header]).is_err(), "{header}");
        }
        assert!(check_expiry(0).is_err());
    }
}
