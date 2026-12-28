//! **The config home's grants**: where an app's authority comes from.
//!
//! `<config home>/runtime-grants.json` maps an app name to the `urn:cap:` scopes it is granted:
//!
//! ```json
//! { "calc": ["urn:cap:host:read:name"] }
//! ```
//!
//! The config home is core's `config_home()` (`$XDG_CONFIG_HOME/ikigai`, or
//! `$HOME/.config/ikigai`). A missing file grants nothing to anyone. The file is read when the
//! host starts: a changed grant takes a restart, while a changed declaration does not.
//!
//! What an app holds is the least of three: this grant, the declaration's ceiling, and the
//! caller ([`holds`] computes the first two; the component tier clamps by the caller on every
//! call).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ikigai_core::Capability;

/// The file's name in the config home.
pub const GRANTS_FILE: &str = "runtime-grants.json";

/// The largest grants file read, in bytes.
pub const MAX_GRANTS_BYTES: u64 = 1024 * 1024;

/// Every app's grant, by app name.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConfigGrants {
    /// Where they were read from, if a file was.
    pub source: Option<PathBuf>,
    pub apps: BTreeMap<String, BTreeSet<String>>,
}

impl ConfigGrants {
    /// Read `<home>/runtime-grants.json`. A missing file is no grants; an unreadable or malformed
    /// one is refused with a sentence naming the file.
    pub fn load(home: &Path) -> Result<ConfigGrants, String> {
        let path = home.join(GRANTS_FILE);
        let bytes = match std::fs::metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ConfigGrants::default())
            }
            Err(e) => {
                return Err(format!(
                    "the grants file {} cannot be read: {e}",
                    path.display()
                ))
            }
            Ok(meta) if meta.len() > MAX_GRANTS_BYTES => {
                return Err(format!(
                    "the grants file {} is larger than {MAX_GRANTS_BYTES} bytes",
                    path.display()
                ))
            }
            Ok(_) => std::fs::read(&path)
                .map_err(|e| format!("the grants file {} cannot be read: {e}", path.display()))?,
        };
        let mut grants =
            Self::parse(&bytes).map_err(|e| format!("the grants file {}: {e}", path.display()))?;
        grants.source = Some(path);
        Ok(grants)
    }

    /// Parse the file's JSON.
    pub fn parse(bytes: &[u8]) -> Result<ConfigGrants, String> {
        let apps: BTreeMap<String, Vec<String>> = serde_json::from_slice(bytes)
            .map_err(|e| format!("it is not a JSON object of app names to lists of scopes: {e}"))?;
        let mut out = BTreeMap::new();
        for (app, scopes) in apps {
            for scope in &scopes {
                if !scope.starts_with("urn:cap:") {
                    return Err(format!(
                        "app \"{app}\" is granted \"{scope}\", which is not a urn:cap: scope"
                    ));
                }
            }
            out.insert(app, scopes.into_iter().collect());
        }
        Ok(ConfigGrants {
            source: None,
            apps: out,
        })
    }

    /// The grant of `app`, if the config home has one.
    pub fn of(&self, app: &str) -> Option<&BTreeSet<String>> {
        self.apps.get(app)
    }
}

/// The capability an app holds before any caller: its config-home grant, narrowed to the
/// declaration's ceiling. No grant is nothing, whatever the ceiling asks for. Never root.
pub fn holds(grant: Option<&BTreeSet<String>>, ceiling: &BTreeSet<String>) -> Capability {
    match grant {
        None => Capability::scoped(std::iter::empty::<String>()),
        Some(granted) => {
            Capability::scoped(granted.iter().cloned()).attenuate(ceiling.iter().cloned())
        }
    }
}
