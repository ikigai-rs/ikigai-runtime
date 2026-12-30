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

use crate::declaration::{escape, invisible, plain_word};

/// The file's object, its entries in order and every key kept, so a key given twice is seen.
struct Pairs(Vec<(String, Vec<String>)>);

impl<'de> serde::Deserialize<'de> for Pairs {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Pairs, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = Pairs;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object of app names to lists of scopes")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut map: A,
            ) -> Result<Pairs, A::Error> {
                let mut out = Vec::new();
                while let Some(entry) = map.next_entry::<String, Vec<String>>()? {
                    out.push(entry);
                }
                Ok(Pairs(out))
            }
        }
        d.deserialize_map(V)
    }
}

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
        let apps: Vec<(String, Vec<String>)> = serde_json::from_slice::<Pairs>(bytes)
            .map_err(|e| format!("it is not a JSON object of app names to lists of scopes: {e}"))?
            .0;
        let mut out = BTreeMap::new();
        for (app, scopes) in apps {
            if !plain_word(&app) || app.chars().any(invisible) {
                return Err(format!(
                    "the app name \"{}\" holds a space, a control, a direction or a zero-width character",
                    escape(&app)
                ));
            }
            for scope in &scopes {
                if !scope.starts_with("urn:cap:") || !plain_word(scope) {
                    return Err(format!(
                        "app \"{}\" is granted \"{}\", which is not a urn:cap: scope with no space or control character",
                        escape(&app),
                        escape(scope)
                    ));
                }
            }
            if out
                .insert(app.clone(), scopes.into_iter().collect())
                .is_some()
            {
                return Err(format!(
                    "app \"{}\" is named twice; give each app one entry",
                    escape(&app)
                ));
            }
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
/// declaration's ceiling. No grant is nothing, whatever the ceiling asks for. Never root, and
/// never the artifact store's two scopes, which the runtime strips from every app.
pub fn holds(grant: Option<&BTreeSet<String>>, ceiling: &BTreeSet<String>) -> Capability {
    match grant {
        None => Capability::scoped(std::iter::empty::<String>()),
        Some(granted) => ikigai_runtime_wasmtime::artifact_store::strip_artifact_scopes(
            &Capability::scoped(granted.iter().cloned()).attenuate(ceiling.iter().cloned()),
        ),
    }
}

/// Why this host cannot serve `scope` to an app in `world`, if it cannot: it mounts, and every
/// call that uses it is refused or finds nothing. A file grant needs a jail root and an
/// environment grant needs values, which this host has neither of. A network grant opens a
/// socket only in the app world and only for an IP address: a host name is reached over HTTP,
/// which the runtime sends to the kernel as `urn:http:*`, and this host mounts no HTTP module.
/// The endpoint world has no WASI, so a clock or random grant opens nothing there.
pub fn unusable(
    scope: &str,
    world: ikigai_runtime_wasmtime::component::World,
) -> Option<&'static str> {
    use ikigai_runtime_wasmtime::component::World;
    if scope.starts_with("urn:cap:fs:") {
        Some("this host has no jail root, so a file grant mounts but every file call is refused")
    } else if scope.starts_with("urn:cap:env:") {
        Some("this host has no environment values for an app, so a granted name reads as absent")
    } else if scope.starts_with("urn:cap:net:") && world == World::Endpoint {
        Some("the endpoint world has no WASI, so a network grant opens nothing; use rt:AppWorld")
    } else if scope
        .strip_prefix("urn:cap:net:")
        .is_some_and(|target| !names_an_ip(target))
    {
        Some(
            "a host name is reached over HTTP, sent to the kernel as urn:http:*, and this host \
             mounts no HTTP module, so every call answers \"no endpoint resolved for \
             urn:http:get\"; a grant for an IP address opens a socket and is usable",
        )
    } else if world == World::Endpoint
        && (scope.starts_with("urn:cap:clock:") || scope.starts_with("urn:cap:random:"))
    {
        Some(
            "the endpoint world has no WASI, so a clock or random grant opens nothing: the clock \
             reads 0 and the random bytes repeat",
        )
    } else if scope == ikigai_runtime_wasmtime::ARTIFACT_READ
        || scope == ikigai_runtime_wasmtime::ARTIFACT_WRITE
    {
        Some("the runtime strips the artifact store's scopes from every app")
    } else {
        None
    }
}

/// Whether a network grant's target (after `urn:cap:net:`) is an IP address, with or without a
/// port, or every address (`*`): such a grant opens a socket. An exclusion (a leading `-`) is
/// read by what it excludes.
fn names_an_ip(target: &str) -> bool {
    use std::net::{IpAddr, SocketAddr};
    let target = target.strip_prefix('-').unwrap_or(target);
    let target = target.split('/').next().unwrap_or(target);
    target == "*"
        || target.parse::<IpAddr>().is_ok()
        || target.parse::<SocketAddr>().is_ok()
        || target
            .rsplit_once(':')
            .is_some_and(|(ip, port)| ip.parse::<IpAddr>().is_ok() && port.parse::<u16>().is_ok())
        || target
            .strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .is_some_and(|ip| ip.parse::<IpAddr>().is_ok())
}
