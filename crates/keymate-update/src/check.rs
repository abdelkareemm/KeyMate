//! Finding the newest release and its verified manifest.

use crate::manifest::{self, Manifest};
use crate::prefs::Prefs;
use crate::{http, version, Result};
use serde::Deserialize;
use std::path::{Path, PathBuf};

/// The build running now.
#[derive(Debug, Clone)]
pub struct Current {
    pub build: u32,
    pub version: String,
}

impl Current {
    /// The compile-time build number (0 for a local build) and the crate version.
    pub fn this_build() -> Current {
        #[allow(unused_mut)]
        let mut build = option_env!("KEYMATE_BUILD")
            .and_then(|b| b.parse().ok())
            .unwrap_or(0);
        #[cfg(feature = "test-source")]
        if let Some(b) = std::env::var("KEYMATE_UPDATE_BUILD")
            .ok()
            .and_then(|b| b.parse().ok())
        {
            build = b;
        }
        Current {
            build,
            version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

#[derive(Debug)]
pub enum Outcome {
    UpToDate,
    Available(Box<Manifest>),
}

#[derive(Deserialize)]
struct ApiAsset {
    name: String,
}

#[derive(Deserialize)]
struct ApiRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

/// The newest `build-N` release that carries a manifest and its signature.
pub fn pick_release(json: &[u8]) -> Result<Option<(u32, String)>> {
    let releases: Vec<ApiRelease> =
        serde_json::from_slice(json).map_err(|e| format!("unexpected GitHub answer: {e}"))?;
    Ok(releases
        .iter()
        .filter(|r| !r.draft)
        .filter(|r| r.assets.iter().any(|a| a.name == "latest.json"))
        .filter(|r| r.assets.iter().any(|a| a.name == "latest.json.sig"))
        .filter_map(|r| version::tag_build(&r.tag_name).map(|n| (n, r.tag_name.clone())))
        .max_by_key(|(n, _)| *n))
}

fn public_key() -> [u8; 32] {
    #[cfg(feature = "test-source")]
    if let Some(k) = std::env::var("KEYMATE_UPDATE_PUBKEY")
        .ok()
        .and_then(|k| crate::b64::decode(&k).ok())
        .and_then(|k| <[u8; 32]>::try_from(k).ok())
    {
        return k;
    }
    crate::public_key()
}

#[cfg(feature = "test-source")]
fn local_source() -> Option<PathBuf> {
    std::env::var_os("KEYMATE_UPDATE_SOURCE").map(PathBuf::from)
}
#[cfg(not(feature = "test-source"))]
fn local_source() -> Option<PathBuf> {
    None
}

/// Where the staged downloads can be read from when the test source is active.
pub fn test_source_dir() -> Option<PathBuf> {
    local_source()
}

fn fetch_text(url: &str, max: u64) -> Result<Vec<u8>> {
    let r = http::get(url, None, "application/octet-stream", max, 20)?;
    if r.status != 200 {
        return Err(format!("the update server answered {}", r.status));
    }
    Ok(r.body)
}

fn cache_paths(data_dir: &Path) -> (PathBuf, PathBuf) {
    (
        data_dir.join("update-manifest.json"),
        data_dir.join("update-manifest.json.sig"),
    )
}

fn evaluate(m: Manifest, cur: &Current) -> Outcome {
    if version::is_newer(cur.build, &cur.version, m.build, &m.version) {
        Outcome::Available(Box::new(m))
    } else {
        Outcome::UpToDate
    }
}

/// One check. Updates `prefs.etag` and `prefs.last_check`; the caller saves the preferences.
pub fn check(data_dir: &Path, prefs: &mut Prefs, cur: &Current) -> Result<Outcome> {
    let key = public_key();
    if let Some(dir) = local_source() {
        let bytes =
            std::fs::read(dir.join("latest.json")).map_err(|e| format!("test source: {e}"))?;
        let sig = std::fs::read_to_string(dir.join("latest.json.sig"))
            .map_err(|e| format!("test source: {e}"))?;
        return Ok(evaluate(manifest::parse_verified(&bytes, &sig, &key)?, cur));
    }
    let (cm, cs) = cache_paths(data_dir);
    let cached = std::fs::read(&cm)
        .ok()
        .zip(std::fs::read_to_string(&cs).ok());
    let etag = cached
        .as_ref()
        .map(|_| prefs.etag.as_str())
        .filter(|e| !e.is_empty());
    let url = format!(
        "https://api.github.com/repos/{}/releases?per_page=10",
        crate::REPO
    );
    let r = http::get(&url, etag, "application/vnd.github+json", 4 << 20, 20)?;
    prefs.last_check = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if r.status == 304 {
        if let Some((b, s)) = cached {
            // Re-verify the cached copy: the cache file is not trusted either.
            return Ok(evaluate(manifest::parse_verified(&b, &s, &key)?, cur));
        }
    }
    if r.status == 403 || r.status == 429 {
        return Err("GitHub is rate limiting update checks; try again later".into());
    }
    if r.status != 200 {
        return Err(format!("GitHub answered {}", r.status));
    }
    let Some((_, tag)) = pick_release(&r.body)? else {
        return Ok(Outcome::UpToDate);
    };
    let bytes = fetch_text(
        &manifest::asset_url(&tag, "latest.json"),
        manifest::MAX_MANIFEST_BYTES,
    )?;
    let sig = String::from_utf8(fetch_text(
        &manifest::asset_url(&tag, "latest.json.sig"),
        4096,
    )?)
    .map_err(|_| "the update signature is not text".to_string())?;
    let m = manifest::parse_verified(&bytes, &sig, &key)?;
    if m.tag != tag {
        return Err("the manifest does not belong to its release".into());
    }
    let _ = std::fs::create_dir_all(data_dir);
    let _ = std::fs::write(&cm, &bytes).and_then(|_| std::fs::write(&cs, &sig));
    if let Some(e) = r.etag {
        prefs.etag = e;
    }
    Ok(evaluate(m, cur))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_highest_complete_build_release() {
        let json = br#"[
          {"tag_name":"build-70","draft":false,"assets":[{"name":"x.msi"}]},
          {"tag_name":"build-68","draft":true,"assets":[{"name":"latest.json"},{"name":"latest.json.sig"}]},
          {"tag_name":"build-66","assets":[{"name":"latest.json"},{"name":"latest.json.sig"}]},
          {"tag_name":"build-9","assets":[{"name":"latest.json"},{"name":"latest.json.sig"}]},
          {"tag_name":"v1.0","assets":[{"name":"latest.json"},{"name":"latest.json.sig"}]}
        ]"#;
        assert_eq!(pick_release(json).unwrap(), Some((66, "build-66".into())));
        assert_eq!(pick_release(b"[]").unwrap(), None);
        assert!(pick_release(b"{}").is_err());
    }

    #[test]
    fn local_build_has_build_zero_without_ci() {
        let c = Current::this_build();
        assert_eq!(c.version, env!("CARGO_PKG_VERSION"));
    }
}
