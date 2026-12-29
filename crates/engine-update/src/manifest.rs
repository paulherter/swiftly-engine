//! The release manifest: what a release contains, signed with ed25519.
//!
//! A release carries `manifest.json`, `manifest.json.sig` (the signature over the exact bytes of the
//! manifest, 128 hex characters) and one binary per platform. The public key is compiled in: the
//! build variable `SWIFTLY_UPDATE_PUBKEY` (the release workflow and lab builds set it), else
//! [`RELEASE_PUBLIC_KEY`]. There is no run-time setting for it. How the key gets there: DEVELOPING.md,
//! "Update key". Tests pass their own key to [`Manifest::open`].

use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The release key (32 bytes) of a build that got none at build time. `None`: such a build accepts no
/// download, updates come as a new image.
pub const RELEASE_PUBLIC_KEY: Option<[u8; 32]> = None;

/// The key this build trusts: the `SWIFTLY_UPDATE_PUBKEY` given at build time (64 hex
/// characters), else [`RELEASE_PUBLIC_KEY`].
#[must_use]
pub fn release_key() -> Option<[u8; 32]> {
    if let Some(hex) = option_env!("SWIFTLY_UPDATE_PUBKEY") {
        let bytes = unhex(hex)?;
        return <[u8; 32]>::try_from(bytes.as_slice()).ok();
    }
    RELEASE_PUBLIC_KEY
}

/// One downloadable file of a release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    /// File name in the release.
    pub name: String,
    /// Lower-case hex sha256 of the file.
    pub sha256: String,
    pub size: u64,
}

/// The program a manifest is for.
pub const PRODUCT: &str = "swiftly-engine";

/// The signed description of one release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    /// [`PRODUCT`]: the same key may sign other programs.
    #[serde(default)]
    pub product: String,
    pub version: String,
    /// The oldest image version this binary runs on (ffmpeg, libraries, folder layout).
    pub min_image: String,
    /// Platform (`linux-amd64`, `linux-arm64`) to file.
    pub assets: BTreeMap<String, Asset>,
}

/// Why a manifest or a file is refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
    /// Signature missing, malformed or not made by the release key.
    BadSignature,
    /// Signed, but for another program.
    OtherProduct(String),
    /// Not a manifest this engine understands.
    Malformed(String),
    /// The downloaded file does not match the sha256 or size in the manifest.
    BadHash,
    /// The file could not be read just now; says nothing about the file.
    Unreadable(String),
    /// The release needs a newer image than the one running.
    ImageTooOld { min_image: String, image: String },
    /// No file for this platform.
    NoAsset(String),
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::BadSignature => f.write_str("the signature is wrong"),
            Self::OtherProduct(p) => write!(f, "the release is for another program ({p:?})"),
            Self::Malformed(why) => write!(f, "the manifest is malformed: {why}"),
            Self::Unreadable(why) => write!(f, "the file can not be read: {why}"),
            Self::BadHash => f.write_str("the file does not match its checksum"),
            Self::ImageTooOld { min_image, image } => {
                write!(f, "needs image {min_image} or newer, this is {image}")
            }
            Self::NoAsset(p) => write!(f, "no file for {p}"),
        }
    }
}

impl std::error::Error for ManifestError {}

/// The platform name used in manifests.
#[must_use]
pub fn platform() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "linux-arm64"
    } else {
        "linux-amd64"
    }
}

impl Manifest {
    /// Checks the signature over the exact `bytes` and parses them. Nothing is parsed before the
    /// signature holds.
    ///
    /// # Errors
    /// [`ManifestError::BadSignature`] for any signature problem, [`ManifestError::OtherProduct`],
    /// [`ManifestError::Malformed`] when
    /// the signed text is not a manifest of this schema.
    pub fn open(bytes: &[u8], signature_hex: &str, key: &[u8; 32]) -> Result<Self, ManifestError> {
        let key = VerifyingKey::from_bytes(key).map_err(|_| ManifestError::BadSignature)?;
        let sig = unhex(signature_hex.trim()).ok_or(ManifestError::BadSignature)?;
        let sig = <[u8; 64]>::try_from(sig.as_slice()).map_err(|_| ManifestError::BadSignature)?;
        // Strict: rejects weak keys and malleable signatures.
        key.verify_strict(bytes, &Signature::from_bytes(&sig))
            .map_err(|_| ManifestError::BadSignature)?;
        let m: Self =
            serde_json::from_slice(bytes).map_err(|e| ManifestError::Malformed(e.to_string()))?;
        if m.schema != 1 {
            return Err(ManifestError::Malformed(format!("schema {}", m.schema)));
        }
        if m.product != PRODUCT {
            return Err(ManifestError::OtherProduct(m.product));
        }
        if crate::version::parse(&m.version).is_none()
            || crate::version::parse(&m.min_image).is_none()
        {
            return Err(ManifestError::Malformed("version".into()));
        }
        Ok(m)
    }

    /// The release runs on this image (`image` is the version of the image's own binary).
    ///
    /// # Errors
    /// [`ManifestError::ImageTooOld`].
    pub fn check_image(&self, image: &str) -> Result<(), ManifestError> {
        if crate::version::at_least(image, &self.min_image) {
            Ok(())
        } else {
            Err(ManifestError::ImageTooOld {
                min_image: self.min_image.clone(),
                image: image.to_owned(),
            })
        }
    }

    /// The file of this platform.
    ///
    /// # Errors
    /// [`ManifestError::NoAsset`].
    pub fn asset(&self, platform: &str) -> Result<&Asset, ManifestError> {
        self.assets
            .get(platform)
            .ok_or_else(|| ManifestError::NoAsset(platform.to_owned()))
    }

    /// The file at `path` has the size and sha256 of this platform's asset.
    ///
    /// # Errors
    /// [`ManifestError::BadHash`] on any difference or a missing file, [`ManifestError::Unreadable`]
    /// when reading fails.
    pub fn check_file(&self, platform: &str, path: &Path) -> Result<(), ManifestError> {
        let asset = self.asset(platform)?;
        let (size, sum) = hash_file(path).map_err(|e| match e.kind() {
            std::io::ErrorKind::NotFound => ManifestError::BadHash,
            _ => ManifestError::Unreadable(e.to_string()),
        })?;
        if size == asset.size && sum.eq_ignore_ascii_case(&asset.sha256) {
            Ok(())
        } else {
            Err(ManifestError::BadHash)
        }
    }
}

/// Size and lower-case hex sha256 of a file, read in blocks.
///
/// # Errors
/// Any read error.
pub fn hash_file(path: &Path) -> std::io::Result<(u64, String)> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        size += n as u64;
    }
    Ok((size, hex(&h.finalize())))
}

/// Lower-case hex sha256 of bytes.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    hex(&Sha256::digest(bytes))
}

/// Lower-case hex.
#[must_use]
pub fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Hex to bytes; `None` for odd length or a non-hex character.
#[must_use]
pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) || !text.is_ascii() {
        return None;
    }
    (0..text.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok())
        .collect()
}

#[cfg(test)]
mod tests {
    use ed25519_dalek::{Signer, SigningKey};

    use super::*;

    /// A throwaway key for tests only (never a release key).
    fn test_key() -> (SigningKey, [u8; 32]) {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        (sk, pk)
    }

    fn manifest_for(file: &[u8], min_image: &str) -> Vec<u8> {
        let m = Manifest {
            schema: 1,
            product: PRODUCT.into(),
            version: "0.2.0".into(),
            min_image: min_image.into(),
            assets: BTreeMap::from([(
                platform().to_owned(),
                Asset {
                    name: "swiftly-engine".into(),
                    sha256: sha256_hex(file),
                    size: file.len() as u64,
                },
            )]),
        };
        serde_json::to_vec(&m).unwrap_or_default()
    }

    fn sign(sk: &SigningKey, bytes: &[u8]) -> String {
        hex(&sk.sign(bytes).to_bytes())
    }

    #[test]
    fn good_manifest_and_file_pass() {
        let (sk, pk) = test_key();
        let bin = b"engine binary";
        let bytes = manifest_for(bin, "0.1.0");
        let m = Manifest::open(&bytes, &sign(&sk, &bytes), &pk).expect("signature holds");
        assert_eq!(m.version, "0.2.0");
        assert_eq!(m.check_image("0.1.0"), Ok(()));
        let dir = tempfile::tempdir().expect("tmp");
        let f = dir.path().join("bin");
        std::fs::write(&f, bin).expect("write");
        assert_eq!(m.check_file(platform(), &f), Ok(()));
    }

    #[test]
    fn bad_signature_is_refused() {
        let (sk, pk) = test_key();
        let bytes = manifest_for(b"x", "0.1.0");
        // Signed by another key.
        let other = SigningKey::from_bytes(&[9u8; 32]);
        assert_eq!(
            Manifest::open(&bytes, &sign(&other, &bytes), &pk).err(),
            Some(ManifestError::BadSignature)
        );
        // Manifest changed after signing.
        let sig = sign(&sk, &bytes);
        let mut changed = bytes.clone();
        changed.extend_from_slice(b" ");
        assert_eq!(
            Manifest::open(&changed, &sig, &pk).err(),
            Some(ManifestError::BadSignature)
        );
        // Garbage and empty signature.
        for bad in ["", "zz", "00", &"0".repeat(128)] {
            assert_eq!(
                Manifest::open(&bytes, bad, &pk).err(),
                Some(ManifestError::BadSignature)
            );
        }
    }

    #[test]
    fn bad_hash_is_refused() {
        let (sk, pk) = test_key();
        let bytes = manifest_for(b"the real file", "0.1.0");
        let m = Manifest::open(&bytes, &sign(&sk, &bytes), &pk).expect("open");
        let dir = tempfile::tempdir().expect("tmp");
        let f = dir.path().join("bin");
        std::fs::write(&f, b"a different file").expect("write");
        assert_eq!(m.check_file(platform(), &f), Err(ManifestError::BadHash));
        assert_eq!(
            m.check_file(platform(), &dir.path().join("missing")),
            Err(ManifestError::BadHash)
        );
        // Same length, other content.
        std::fs::write(&f, b"the fake file").expect("write");
        assert_eq!(m.check_file(platform(), &f), Err(ManifestError::BadHash));
    }

    #[test]
    fn too_old_image_is_refused() {
        let (sk, pk) = test_key();
        let bytes = manifest_for(b"x", "0.3.0");
        let m = Manifest::open(&bytes, &sign(&sk, &bytes), &pk).expect("open");
        assert_eq!(
            m.check_image("0.2.9"),
            Err(ManifestError::ImageTooOld {
                min_image: "0.3.0".into(),
                image: "0.2.9".into()
            })
        );
        assert_eq!(m.check_image("0.3.0"), Ok(()));
        assert_eq!(m.check_image("0.4.0-beta.1"), Ok(()));
    }

    /// The same key may sign other programs one day: only this one is accepted.
    #[test]
    fn a_manifest_of_another_program_is_refused() {
        let (sk, pk) = test_key();
        for product in ["swiftly-player", ""] {
            let mut v: serde_json::Value =
                serde_json::from_slice(&manifest_for(b"x", "0.1.0")).expect("json");
            v["product"] = product.into();
            let bytes = serde_json::to_vec(&v).expect("bytes");
            assert!(Manifest::open(&bytes, &sign(&sk, &bytes), &pk).is_err());
        }
    }
}
