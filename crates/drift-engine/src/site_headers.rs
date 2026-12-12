use drift_core::{Error, Result};
use drift_http::{HttpClient, profiles};
use drift_store::{read_json, write_json};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use uuid::Uuid;

pub(crate) struct SiteHeaders {
    path: PathBuf,
    scopes: BTreeMap<String, String>,
}

impl SiteHeaders {
    pub(crate) fn open(directory: &Path) -> io::Result<Self> {
        let path = directory.join("site-header-origins.json");
        let scopes = match fs::metadata(&path) {
            Ok(info) if info.len() <= 32 * 1024 => read_json(&path)?,
            Ok(_) => return Err(io::Error::other("The site-header index is too large.")),
            Err(error) if error.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Err(error) => return Err(error),
        };
        Ok(Self { path, scopes })
    }

    pub(crate) fn apply(&self, client: &HttpClient) {
        client.set_header_profiles(&self.scopes);
    }

    pub(crate) fn save(&mut self, client: &HttpClient, address: &str, lines: &str) -> Result<()> {
        let origin = profiles::origin(address)?;
        if let Some(id) = self.scopes.get(&origin) {
            profiles::save(id, lines)?;
        } else {
            if self.scopes.len() >= 64 {
                return Err(Error::Message(
                    "Save request headers for at most 64 sites.".into(),
                ));
            }
            let id = Uuid::new_v4().to_string();
            profiles::save(&id, lines)?;
            self.scopes.insert(origin.clone(), id.clone());
            if let Err(error) = write_json(&self.path, &self.scopes) {
                self.scopes.remove(&origin);
                let _ = profiles::remove(&id);
                return Err(error.into());
            }
        }
        self.apply(client);
        Ok(())
    }

    pub(crate) fn remove(&mut self, client: &HttpClient, address: &str) -> Result<()> {
        let origin = profiles::origin(address)?;
        let Some(id) = self.scopes.get(&origin) else {
            return Ok(());
        };
        profiles::remove(id)?;
        let id = self.scopes.remove(&origin).expect("checked entry");
        if let Err(error) = write_json(&self.path, &self.scopes) {
            self.scopes.insert(origin, id);
            // Drop any cached copy even when the index could not be updated.
            self.apply(client);
            return Err(error.into());
        }
        self.apply(client);
        Ok(())
    }
}
