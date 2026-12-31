//! Keep the library's agent selection and longest-rule precedence. Match
//! literal runs between stars without mutating a list of candidate offsets.
use robotstxt::matcher::{RobotsMatchStrategy, RobotsMatcher};
use std::borrow::Cow;
use url::Url;

#[derive(Default)]
struct Wildcard;

pub(super) fn allows(policy: &str, url: &Url) -> bool {
    RobotsMatcher::<Wildcard>::default().one_agent_allowed_by_robots(policy, "Drift", url.as_str())
}

// Decode only unreserved octets. Encoded '/', '*' and '$' stay literal.
fn normalized(value: &str) -> Cow<'_, str> {
    if !value.contains('%') {
        return Cow::Borrowed(value);
    }
    let mut output = String::with_capacity(value.len());
    let mut rest = value;
    while let Some((head, tail)) = rest.split_once('%') {
        output.push_str(head);
        if let Some(code) = tail
            .get(..2)
            .filter(|v| v.bytes().all(|b| b.is_ascii_hexdigit()))
            && let Ok(byte) = u8::from_str_radix(code, 16)
        {
            if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
                output.push(char::from(byte));
            } else {
                output.push('%');
                output.push_str(&code.to_ascii_uppercase());
            }
            rest = &tail[2..];
        } else {
            output.push('%');
            rest = tail;
        }
    }
    output.push_str(rest);
    Cow::Owned(output)
}

fn matches(path: &str, rule: &str) -> bool {
    let exact = rule.ends_with('$');
    let rule = rule.strip_suffix('$').unwrap_or(rule);
    let Some((prefix, tail)) = rule.split_once('*') else {
        return if exact {
            path == rule
        } else {
            path.starts_with(rule)
        };
    };
    let Some(mut remaining) = path.strip_prefix(prefix) else {
        return false;
    };
    let middle = if exact {
        let (parts, suffix) = tail.rsplit_once('*').unwrap_or(("", tail));
        let Some(body) = remaining.strip_suffix(suffix) else {
            return false;
        };
        remaining = body;
        parts
    } else {
        tail
    };
    for part in middle.split('*').filter(|part| !part.is_empty()) {
        let Some((_, after)) = remaining.split_once(part) else {
            return false;
        };
        remaining = after;
    }
    true
}

impl RobotsMatchStrategy for Wildcard {
    fn match_allow(&self, path: &str, rule: &str) -> i32 {
        self.match_disallow(path, rule)
    }
    fn match_disallow(&self, path: &str, rule: &str) -> i32 {
        let rule = normalized(rule);
        if !rule.is_empty() && matches(&normalized(path), &rule) {
            rule.len() as i32
        } else {
            -1
        }
    }
}

#[test]
fn wildcard_priority_end_anchor_query_and_escapes() {
    let rules = "User-agent: *\nDisallow: /*/_static/\nAllow: /docs/_static/public/\nDisallow: /admin/*?token=*$\nDisallow: /*.pdf$\nDisallow: /café/";
    for (path, allowed) in [
        ("/docs/1.2/_static/a.css?v=1", false),
        ("/docs/_static/public/a.css", true),
        ("/docs/%5Fstatic/a.css", false),
        ("/a/_static", true),
        ("/admin/file?token=abc", false),
        ("/admin/file?other", true),
        ("/read.pdf", false),
        ("/read.pdf?v=1", true),
        ("/caf%c3%a9/docs", false),
    ] {
        assert_eq!(
            allows(
                rules,
                &Url::parse(&format!("https://manual.test{path}")).unwrap()
            ),
            allowed,
            "{path}"
        );
    }
    assert!(matches("/a/b/c/d", "/*/b/*/d$"));
    assert!(matches("/a/b", "/a/**b$"));
    assert!(!matches("/abc", "/ab*bc$"));
}
