//! The signed release manifest `latest.json`.
//!
//! CI builds it from the files it is about to publish, signs the exact bytes with Ed25519 (`latest.json.sig`, base64),
//! and attaches both to the release. The updater verifies the signature over those bytes before it parses anything,
//! and later checks every downloaded file against the size and SHA-256 listed here, so a tampered release page, a
//! swapped asset, or a hijacked download all fail closed. Download URLs are never taken from the manifest or the
//! GitHub API: they are built from the tag and the (validated) asset name.

use crate::{b64, Result};
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};

/// Largest accepted `latest.json`.
pub const MAX_MANIFEST_BYTES: u64 = 1 << 20;
/// No release file is larger than this.
pub const MAX_ASSET_BYTES: u64 = 512 << 20;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Asset {
    pub name: String,
    pub size: u64,
    /// Lower-case hex SHA-256.
    pub sha256: String,
    /// `windows` or `macos`.
    pub os: String,
    /// `x64`, `arm64` or `universal`.
    pub arch: String,
    /// `installer` (MSI), `portable` (zip with KeyMate.exe), `app-zip` (zip with KeyMate.app) or `dmg`.
    pub kind: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub schema: u32,
    pub build: u32,
    pub version: String,
    pub tag: String,
    #[serde(default)]
    pub published: String,
    #[serde(default)]
    pub notes: String,
    pub assets: Vec<Asset>,
}

/// Checks the Ed25519 signature (`sig_b64`, base64 of the 64 raw bytes) over exactly `bytes`.
pub fn verify_signature(bytes: &[u8], sig_b64: &str, key: &[u8; 32]) -> Result<()> {
    let key = VerifyingKey::from_bytes(key).map_err(|e| format!("bad update key: {e}"))?;
    let raw = b64::decode(sig_b64)?;
    let raw: [u8; 64] = raw
        .try_into()
        .map_err(|_| "the update signature has the wrong length".to_string())?;
    key.verify(bytes, &Signature::from_bytes(&raw))
        .map_err(|_| "the update signature does not match: refusing this update".to_string())
}

/// Verifies, then parses and validates a manifest.
pub fn parse_verified(bytes: &[u8], sig_b64: &str, key: &[u8; 32]) -> Result<Manifest> {
    if bytes.len() as u64 > MAX_MANIFEST_BYTES {
        return Err("the update manifest is too large".into());
    }
    verify_signature(bytes, sig_b64, key)?;
    let m: Manifest =
        serde_json::from_slice(bytes).map_err(|e| format!("bad update manifest: {e}"))?;
    validate(&m)?;
    Ok(m)
}

fn safe_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 100
        && !n.starts_with('.')
        && n.bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'))
}

/// Structural checks that hold even for a correctly signed manifest.
pub fn validate(m: &Manifest) -> Result<()> {
    if m.schema != 1 {
        return Err(format!("unsupported manifest schema {}", m.schema));
    }
    if m.build == 0 || m.tag != format!("build-{}", m.build) {
        return Err("the manifest build number and tag disagree".into());
    }
    for a in &m.assets {
        if !safe_name(&a.name) {
            return Err(format!("unsafe asset name '{}'", a.name));
        }
        if a.size == 0 || a.size > MAX_ASSET_BYTES {
            return Err(format!("implausible size for {}", a.name));
        }
        if a.sha256.len() != 64
            || !a
                .sha256
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        {
            return Err(format!("bad SHA-256 for {}", a.name));
        }
    }
    Ok(())
}

/// The asset for this platform and kind. A `universal` asset serves every architecture of its OS.
pub fn select_asset<'a>(m: &'a Manifest, os: &str, arch: &str, kind: &str) -> Option<&'a Asset> {
    m.assets
        .iter()
        .find(|a| a.os == os && a.kind == kind && (a.arch == arch || a.arch == "universal"))
}

/// Where an asset is downloaded from. HTTPS, one fixed host and repository.
pub fn asset_url(tag: &str, name: &str) -> String {
    format!(
        "https://github.com/{}/releases/download/{tag}/{name}",
        crate::REPO
    )
}

pub fn current_os() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

pub fn current_arch() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "arm64"
    } else if cfg!(target_arch = "x86_64") {
        "x64"
    } else {
        "other"
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    pub fn test_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    pub fn b64_encode(b: &[u8]) -> String {
        const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut s = String::new();
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            for i in 0..4 {
                if i <= c.len() {
                    s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
                } else {
                    s.push('=');
                }
            }
        }
        s
    }

    pub fn sample(build: u32) -> Manifest {
        let asset = |name: &str, os: &str, arch: &str, kind: &str| Asset {
            name: name.into(),
            size: 1000,
            sha256: "ab".repeat(32),
            os: os.into(),
            arch: arch.into(),
            kind: kind.into(),
        };
        Manifest {
            schema: 1,
            build,
            version: "0.4.0".into(),
            tag: format!("build-{build}"),
            published: "2026-12-30T00:00:00Z".into(),
            notes: "- one\n- two".into(),
            assets: vec![
                asset("KeyMate-Setup-x64.msi", "windows", "x64", "installer"),
                asset("KeyMate-Portable-x64.zip", "windows", "x64", "portable"),
                asset(
                    "KeyMate-macOS-universal.zip",
                    "macos",
                    "universal",
                    "app-zip",
                ),
                asset("KeyMate-macOS-universal.dmg", "macos", "universal", "dmg"),
            ],
        }
    }

    pub fn signed(m: &Manifest) -> (Vec<u8>, String) {
        let bytes = serde_json::to_vec(m).unwrap();
        let sig = test_key().sign(&bytes);
        (bytes, b64_encode(&sig.to_bytes()))
    }

    fn pubkey() -> [u8; 32] {
        test_key().verifying_key().to_bytes()
    }

    #[test]
    fn good_signature_parses() {
        let (bytes, sig) = signed(&sample(62));
        let m = parse_verified(&bytes, &sig, &pubkey()).unwrap();
        assert_eq!(m.build, 62);
        assert_eq!(m.assets.len(), 4);
    }

    #[test]
    fn bad_signature_is_refused() {
        let (bytes, _) = signed(&sample(62));
        let other = SigningKey::from_bytes(&[9u8; 32]).sign(&bytes);
        let err = parse_verified(&bytes, &b64_encode(&other.to_bytes()), &pubkey()).unwrap_err();
        assert!(err.contains("signature"), "{err}");
        assert!(parse_verified(&bytes, "", &pubkey()).is_err());
        assert!(parse_verified(&bytes, "AAAA", &pubkey()).is_err());
    }

    #[test]
    fn tampered_manifest_is_refused() {
        let (bytes, sig) = signed(&sample(62));
        let text = String::from_utf8(bytes).unwrap();
        // An attacker swaps the hash of the installer for their own.
        let tampered = text.replacen(&"ab".repeat(32), &"cd".repeat(32), 1);
        assert_ne!(tampered, text);
        assert!(parse_verified(tampered.as_bytes(), &sig, &pubkey()).is_err());
        // A single flipped byte anywhere fails too.
        let mut b = text.into_bytes();
        let last = b.len() - 2;
        b[last] ^= 1;
        assert!(parse_verified(&b, &sig, &pubkey()).is_err());
    }

    #[test]
    fn wrong_key_is_refused() {
        let (bytes, sig) = signed(&sample(62));
        let other = SigningKey::from_bytes(&[9u8; 32])
            .verifying_key()
            .to_bytes();
        assert!(parse_verified(&bytes, &sig, &other).is_err());
    }

    #[test]
    fn signed_but_malformed_manifests_are_refused() {
        let mut m = sample(62);
        m.tag = "build-61".into();
        let (b, s) = signed(&m);
        assert!(parse_verified(&b, &s, &pubkey())
            .unwrap_err()
            .contains("disagree"));
        let mut m = sample(62);
        m.assets[0].name = "../evil.msi".into();
        let (b, s) = signed(&m);
        assert!(parse_verified(&b, &s, &pubkey())
            .unwrap_err()
            .contains("unsafe"));
        let mut m = sample(62);
        m.assets[1].sha256 = "XYZ".into();
        let (b, s) = signed(&m);
        assert!(parse_verified(&b, &s, &pubkey()).is_err());
        let mut m = sample(62);
        m.schema = 2;
        let (b, s) = signed(&m);
        assert!(parse_verified(&b, &s, &pubkey()).is_err());
    }

    #[test]
    fn asset_choice_per_platform() {
        let m = sample(62);
        assert_eq!(
            select_asset(&m, "windows", "x64", "installer")
                .unwrap()
                .name,
            "KeyMate-Setup-x64.msi"
        );
        assert_eq!(
            select_asset(&m, "windows", "x64", "portable").unwrap().name,
            "KeyMate-Portable-x64.zip"
        );
        assert!(select_asset(&m, "windows", "arm64", "installer").is_none());
        for arch in ["arm64", "x64"] {
            assert_eq!(
                select_asset(&m, "macos", arch, "app-zip").unwrap().name,
                "KeyMate-macOS-universal.zip"
            );
        }
        assert!(select_asset(&m, "linux", "x64", "portable").is_none());
    }

    #[test]
    fn urls_are_https_github_release_downloads() {
        assert_eq!(
            asset_url("build-62", "KeyMate-Setup-x64.msi"),
            "https://github.com/abdelkareemm/KeyMate/releases/download/build-62/KeyMate-Setup-x64.msi"
        );
    }

    #[test]
    fn embedded_key_is_valid() {
        assert!(VerifyingKey::from_bytes(&crate::public_key()).is_ok());
    }
}
