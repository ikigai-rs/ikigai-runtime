//! Loading: an artifact is a content-addressed **atom**, and compiled forms are cached by the
//! artifact digest and an engine-compatibility hash (R-D7).
//!
//! `urn:runtime:artifact:{digest}` is write-once: a Sink whose bytes do not hash to `{digest}` is
//! InvalidArgument. Being content-addressed, its answer is cacheable forever. A compiled form
//! (`.cwasm`) is keyed by [`CompiledKey`] and **deserialized only from the host's own cache** —
//! deserializing a precompiled file is `unsafe` because it is native code, so the runtime never
//! deserializes one it did not produce (R-D7). The in-memory compiled form is a host cache keyed
//! by the artifact digest, which can never go stale because the key is a content digest.

use std::fmt;

/// A tagged content digest (the "tag, don't multihash" decision), e.g. `blake3:<hex>`.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ArtifactDigest(String);

impl ArtifactDigest {
    /// The tagged digest of some bytes. R3 uses blake3 (already in the graph through ikigai-core).
    pub fn of(bytes: &[u8]) -> Self {
        ArtifactDigest(format!("blake3:{}", blake3::hash(bytes).to_hex()))
    }

    /// Wrap an already-formed tagged digest string (for example read from a bundle).
    pub fn from_tagged(tagged: impl Into<String>) -> Self {
        ArtifactDigest(tagged.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ArtifactDigest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// An engine's precompile-compatibility hash (wasmtime exposes it as
/// `Engine::precompile_compatibility_hash`). A compiled form is reused only under an identical
/// one; otherwise the host recompiles from the signed artifact.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EngineCompatHash(String);

impl EngineCompatHash {
    pub fn new(hash: impl Into<String>) -> Self {
        EngineCompatHash(hash.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The cache key for a compiled form: the artifact digest and the engine-compatibility hash.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CompiledKey {
    pub digest: ArtifactDigest,
    pub engine: EngineCompatHash,
}

impl CompiledKey {
    pub fn new(digest: ArtifactDigest, engine: EngineCompatHash) -> Self {
        CompiledKey { digest, engine }
    }
}

/// A content-addressed artifact: bytes that hash to their name. Write-once.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Artifact {
    digest: ArtifactDigest,
    bytes: Vec<u8>,
}

/// Why a load or Sink was refused.
#[derive(Debug, PartialEq, Eq)]
pub enum LoadError {
    /// The bytes do not hash to the claimed digest (an InvalidArgument at the kernel seam).
    DigestMismatch {
        claimed: ArtifactDigest,
        actual: ArtifactDigest,
    },
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::DigestMismatch { claimed, actual } => {
                write!(
                    f,
                    "artifact bytes hash to {actual}, not the claimed {claimed}"
                )
            }
        }
    }
}

impl std::error::Error for LoadError {}

impl Artifact {
    /// Create an artifact from bytes, naming it by their digest.
    pub fn from_bytes(bytes: impl Into<Vec<u8>>) -> Self {
        let bytes = bytes.into();
        let digest = ArtifactDigest::of(&bytes);
        Artifact { digest, bytes }
    }

    /// Store bytes under a claimed digest (the write-once Sink). Refuses when they do not hash to
    /// it (R-D7).
    pub fn sink(claimed: ArtifactDigest, bytes: impl Into<Vec<u8>>) -> Result<Self, LoadError> {
        let bytes = bytes.into();
        let actual = ArtifactDigest::of(&bytes);
        if actual != claimed {
            return Err(LoadError::DigestMismatch { claimed, actual });
        }
        Ok(Artifact {
            digest: claimed,
            bytes,
        })
    }

    pub fn digest(&self) -> &ArtifactDigest {
        &self.digest
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// The compiled-form cache key for this artifact under a given engine.
    pub fn compiled_key(&self, engine: &EngineCompatHash) -> CompiledKey {
        CompiledKey::new(self.digest.clone(), engine.clone())
    }
}

/// The atom an artifact is named by: `urn:runtime:artifact:{digest}` (R-D7).
pub fn artifact_iri(digest: &ArtifactDigest) -> String {
    format!("urn:runtime:artifact:{}", digest.as_str())
}

/// Load an artifact BY DIGEST through the kernel (R-D7): Source `urn:runtime:artifact:{digest}`
/// under `capability`, then check the bytes hash to the digest they were asked for. Whoever
/// serves the atom (a store, a peer, a bundle's host) is not trusted for the bytes: a mismatch
/// is `InvalidArgument`, and nothing is compiled from it.
pub async fn load_artifact(
    host: &dyn crate::HostResolver,
    digest: &ArtifactDigest,
    capability: &ikigai_core::Capability,
) -> Result<Artifact, ikigai_core::Error> {
    use ikigai_core::{Error, Iri, Request, Verb};
    let iri = artifact_iri(digest);
    let target = Iri::parse(iri.as_str()).map_err(|e| Error::InvalidArgument {
        name: "digest".into(),
        detail: format!("{iri}: {e}"),
    })?;
    let representation = host
        .resolve(Request::new(Verb::Source, target), capability)
        .await?;
    Artifact::sink(digest.clone(), representation.bytes).map_err(|e| Error::InvalidArgument {
        name: "digest".into(),
        detail: e.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_artifact_is_named_by_its_digest() {
        let a = Artifact::from_bytes(b"\0asm\x01\0\0\0".to_vec());
        assert!(a.digest().as_str().starts_with("blake3:"));
        assert_eq!(a.digest(), &ArtifactDigest::of(a.bytes()));
    }

    #[test]
    fn a_sink_refuses_bytes_that_do_not_hash_to_the_claimed_digest() {
        let good = ArtifactDigest::of(b"the real bytes");
        assert!(Artifact::sink(good.clone(), b"the real bytes".to_vec()).is_ok());
        let err = Artifact::sink(good, b"other bytes".to_vec()).unwrap_err();
        assert!(matches!(err, LoadError::DigestMismatch { .. }));
    }

    #[test]
    fn the_compiled_key_combines_digest_and_engine() {
        let a = Artifact::from_bytes(b"m".to_vec());
        let k = a.compiled_key(&EngineCompatHash::new("wasmtime-50-aarch64"));
        assert_eq!(k.digest, *a.digest());
        assert_eq!(k.engine.as_str(), "wasmtime-50-aarch64");
    }

    /// `docs/design/trust-set.md` names a bundle's artifact in its signed statement by this
    /// tagged digest and relies on it being compared as written. Pin both facts: the form is
    /// `blake3:` followed by 64 lowercase hex digits, and the same digest spelled in uppercase
    /// is another name, so a statement that does not carry the canonical spelling is refused at
    /// load rather than matched loosely.
    #[test]
    fn a_digest_is_lowercase_tagged_hex_and_compared_as_written() {
        let bytes = b"\0asm\x01\0\0\0".to_vec();
        let digest = ArtifactDigest::of(&bytes);
        let hex = digest.as_str().strip_prefix("blake3:").expect("tagged");
        assert_eq!(hex.len(), 64);
        assert!(hex
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        let upper = ArtifactDigest::from_tagged(format!("blake3:{}", hex.to_ascii_uppercase()));
        assert!(matches!(
            Artifact::sink(upper, bytes),
            Err(LoadError::DigestMismatch { .. })
        ));
    }

    struct Atoms(Vec<u8>);

    impl crate::HostResolver for Atoms {
        fn resolve<'a>(
            &'a self,
            request: ikigai_core::Request,
            _capability: &'a ikigai_core::Capability,
        ) -> crate::HostFuture<'a> {
            let bytes = self.0.clone();
            Box::pin(async move {
                assert!(request
                    .target
                    .as_str()
                    .starts_with("urn:runtime:artifact:blake3:"));
                Ok(ikigai_core::Representation::new(
                    ikigai_core::ReprType::new("application/wasm"),
                    bytes,
                ))
            })
        }
    }

    #[test]
    fn an_artifact_loads_by_digest_and_its_bytes_are_checked() {
        use futures::executor::block_on;
        let bytes = b"\0asm\x01\0\0\0".to_vec();
        let digest = ArtifactDigest::of(&bytes);
        let root = ikigai_core::Capability::root();
        let loaded = block_on(load_artifact(&Atoms(bytes), &digest, &root)).unwrap();
        assert_eq!(loaded.digest(), &digest);
        // A server answering other bytes under the name is refused, never compiled.
        let refused = block_on(load_artifact(&Atoms(b"other".to_vec()), &digest, &root));
        assert!(matches!(
            refused,
            Err(ikigai_core::Error::InvalidArgument { .. })
        ));
    }
}
