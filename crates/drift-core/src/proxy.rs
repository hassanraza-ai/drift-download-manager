use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use url::Url;

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum ProxySettings {
    #[default]
    System,
    Direct,
    Manual {
        address: String,
        bypass: String,
    },
}

impl ProxySettings {
    pub fn validate(&self) -> Result<()> {
        let Self::Manual { address, .. } = self else {
            return Ok(());
        };
        let address = address.trim();
        if address.bytes().any(|byte| byte.is_ascii_control()) {
            return Err(invalid_address());
        }
        let url = Url::parse(address).map_err(|_| invalid_address())?;
        if !url.has_host()
            || !matches!(
                url.scheme(),
                "http" | "https" | "socks4" | "socks4a" | "socks5" | "socks5h"
            )
            || url.port() == Some(0)
            || url.query().is_some()
            || url.fragment().is_some()
            || !matches!(url.path(), "" | "/")
        {
            return Err(invalid_address());
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(Error::Message(
                "Remove the username and password from the proxy address.".into(),
            ));
        }
        Ok(())
    }
}

fn invalid_address() -> Error {
    Error::Message(
        "Enter an HTTP, HTTPS, or SOCKS proxy address with a host and an optional port.".into(),
    )
}
