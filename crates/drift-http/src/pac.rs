//! Declarative subset of FindProxyForURL. Never execute JS, consult DNS,
//! fetch a PAC URL or silently skip a rule we don't understand.
use drift_core::Error;
use reqwest::{Proxy, Url};

pub const MAX_BYTES: usize = 16 * 1024;
const MAX_RULES: usize = 64;

enum Condition {
    Plain,
    Equal(String),
    Suffix(String),
}
impl Condition {
    fn matches(&self, host: &str) -> bool {
        match self {
            Self::Plain => !host.contains(['.', ':']),
            Self::Equal(value) => host == value,
            Self::Suffix(value) => host.ends_with(value),
        }
    }
}
type Route = Option<Url>;
struct Rules {
    conditions: Vec<(Condition, Route)>,
    fallback: Route,
}
impl Rules {
    fn select(&self, host: &str) -> Route {
        for (test, route) in &self.conditions {
            if test.matches(host) {
                return route.clone();
            }
        }
        self.fallback.clone()
    }
}

struct Parser<'a>(&'a str);
impl<'a> Parser<'a> {
    fn take(&mut self, token: &str) -> bool {
        if let Some(rest) = self.0.trim_start().strip_prefix(token) {
            self.0 = rest;
            true
        } else {
            false
        }
    }
    fn require(&mut self, token: &str) -> Option<()> {
        self.take(token).then_some(())
    }
    fn literal(&mut self) -> Option<&'a str> {
        let text = self.0.trim_start();
        let quote = text.chars().next()?;
        if !matches!(quote, '"' | '\'') {
            return None;
        }
        let (value, rest) = text[1..].split_once(quote)?;
        if value.contains(['\\', '\n', '\r']) {
            return None;
        }
        self.0 = rest;
        Some(value)
    }
    fn condition(&mut self) -> Option<Condition> {
        if self.take("isPlainHostName") {
            self.require("(")?;
            self.require("host")?;
            self.require(")")?;
            return Some(Condition::Plain);
        }
        let (value, suffix) = if self.take("host") {
            if !self.take("===") {
                self.require("==")?;
            }
            (self.literal()?, false)
        } else {
            let dns = self.take("dnsDomainIs");
            if !dns {
                self.require("shExpMatch")?;
            }
            self.require("(")?;
            self.require("host")?;
            self.require(",")?;
            let pattern = self.literal()?;
            self.require(")")?;
            if dns {
                (pattern, true)
            } else if pattern.starts_with("*.") {
                (&pattern[1..], true)
            } else {
                (pattern, false)
            }
        };
        if !valid_name(value.strip_prefix('.').unwrap_or(value)) {
            return None;
        }
        Some(if suffix {
            Condition::Suffix(value.into())
        } else {
            Condition::Equal(value.into())
        })
    }
    fn route(&mut self) -> Option<Route> {
        self.require("return")?;
        // A newline directly after return changes the meaning in JavaScript.
        if self
            .0
            .trim_start_matches([' ', '\t'])
            .starts_with(['\r', '\n'])
        {
            return None;
        }
        let action = self.literal()?;
        self.require(";")?;
        if action == "DIRECT" {
            return Some(None);
        }
        let (protocol, addr) = action.split_once(' ')?;
        let scheme = match protocol {
            "PROXY" => "http",
            "HTTPS" => "https",
            "SOCKS4" => "socks4",
            "SOCKS4A" => "socks4a",
            "SOCKS5" => "socks5h",
            _ => return None,
        };
        let (host, port) = addr.rsplit_once(':')?;
        let ipv6 = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .and_then(|s| s.parse::<std::net::Ipv6Addr>().ok());
        if (!valid_name(host) && ipv6.is_none())
            || !port.bytes().all(|c| c.is_ascii_digit())
            || port.parse::<u16>().ok()? == 0
        {
            return None;
        }
        let target = Url::parse(&format!("{scheme}://{addr}")).ok()?;
        // Refuse URL normalization of non-canonical numeric addresses.
        if ipv6.is_none() && target.host_str() != Some(host) {
            return None;
        }
        Some(Some(target))
    }
    fn parse(mut self) -> Option<Rules> {
        if self.0.len() > MAX_BYTES || !self.0.is_ascii() {
            return None;
        }
        self.require("function")?;
        if !self.0.starts_with(char::is_whitespace) {
            return None;
        }
        for token in ["FindProxyForURL", "(", "url", ",", "host", ")", "{"] {
            self.require(token)?;
        }
        let mut conditions = Vec::new();
        while self.take("if") {
            if conditions.len() >= MAX_RULES {
                return None;
            }
            self.require("(")?;
            let condition = self.condition()?;
            self.require(")")?;
            let block = self.take("{");
            let route = self.route()?;
            if block {
                self.require("}")?;
            }
            conditions.push((condition, route));
        }
        let fallback = self.route()?;
        self.require("}")?;
        self.0.trim().is_empty().then_some(Rules {
            conditions,
            fallback,
        })
    }
}
fn valid_name(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|part| {
            !part.is_empty()
                && part.len() <= 63
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        })
}

pub fn validate(text: &str) -> Result<(), Error> {
    parse(text).map(|_| ())
}

fn parse(text: &str) -> Result<Rules, Error> {
    Parser(text).parse().ok_or_else(|| Error::Message(
        "Unsupported PAC policy. Use up to 64 simple host rules and a final return. See the proxy guide.".into()
    ))
}

pub(super) fn proxy(text: &str) -> Result<Proxy, Error> {
    let rules = parse(text)?;
    Ok(Proxy::custom(move |url| {
        rules.select(url.host_str().unwrap_or_default())
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn first_match_wins_and_direct_stops_evaluation() {
        let policy = r#"function FindProxyForURL(url,host){
            if (host === "public.example.org") return "DIRECT";
            if (shExpMatch(host, "*.example.org")) { return 'HTTPS proxy.test:8443'; }
            if (dnsDomainIs(host, ".lab")) return "SOCKS5 relay.test:1080";
            if (isPlainHostName(host)) return "DIRECT";
            return "PROXY proxy.test:8080";
        }"#;
        let rules = Parser(policy).parse().unwrap();
        assert_eq!(rules.select("public.example.org"), None);
        assert_eq!(rules.select("internal"), None);
        assert_eq!(rules.select("files.example.org").unwrap().scheme(), "https");
        assert_eq!(rules.select("data.lab").unwrap().scheme(), "socks5h");
        assert_eq!(rules.select("example.org").unwrap().scheme(), "http");
        assert_eq!(
            rules.select("files.example.org.test").unwrap().port(),
            Some(8080)
        );
    }
    #[test]
    fn ipv6_proxy_literals_and_remote_socks4_names() {
        let rules = parse(
            r#"function FindProxyForURL(url,host){
          if(isPlainHostName(host)) return "DIRECT";
          if(host=="files.example") return "SOCKS4A [2001:db8:0:0::5]:1080";
          return "HTTPS [::1]:8443";
        }"#,
        )
        .unwrap();
        assert!(rules.select("single").is_none());
        assert_eq!(
            rules.select("files.example").unwrap().as_str(),
            "socks4a://[2001:db8::5]:1080"
        );
        assert_eq!(
            rules.select("[::1]").unwrap().as_str(),
            "https://[::1]:8443/"
        );
    }

    #[test]
    fn unsupported_rules_are_never_skipped_or_evaluated() {
        for body in [
            "return 'PROXY user:pass@host:443';",
            "return 'PROXY 127.1:443';",
            "return 'PROXY host:0';",
            "return 'SOCKS4A ::1:1080';",
            "return 'SOCKS4A [::1]:0';",
            "return 'HTTPS [::1]@example.org:443';",
            "return 'HTTPS [::1%25eth0]:443';",
            "return 'PROXY host:80; DIRECT';",
            "return 'SOCKS5 host/path:90';",
            "return 'DIRECT'; return 'DIRECT';",
            "return\n'DIRECT';",
            "if (host=='test') return 'DIRECT';",
            "if (shExpMatch(url,'*.org')) return 'DIRECT'; return 'DIRECT';",
            "if (dnsResolve(host)) return 'DIRECT'; return 'DIRECT';",
            "if (shExpMatch(host,'a*.org')) return 'DIRECT'; return 'DIRECT';",
            "while(true){} return 'DIRECT';",
        ] {
            assert!(proxy(&format!("function FindProxyForURL(url,host){{{body}}}")).is_err());
        }
        let repeated = "if (host=='x') return 'DIRECT';".repeat(65);
        assert!(
            proxy(&format!(
                "function FindProxyForURL(url,host){{{repeated}return 'DIRECT';}}"
            ))
            .is_err()
        );
    }
}
