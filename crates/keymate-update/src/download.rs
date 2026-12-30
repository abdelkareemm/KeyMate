//! Downloading one release asset and checking it against the signed manifest.

use crate::manifest::{self, Asset};
use crate::{http, Result};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

pub fn sha256_file(path: &Path) -> Result<String> {
    let mut f =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

/// Size and SHA-256 must both match what the signed manifest lists.
pub fn verify_file(path: &Path, asset: &Asset) -> Result<()> {
    let len = std::fs::metadata(path)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?
        .len();
    if len != asset.size {
        return Err(format!(
            "{} has the wrong size ({len} instead of {})",
            asset.name, asset.size
        ));
    }
    let hash = sha256_file(path)?;
    if !hash.eq_ignore_ascii_case(&asset.sha256) {
        return Err(format!(
            "{} does not match its checksum: refusing to install it",
            asset.name
        ));
    }
    Ok(())
}

/// Folder for staged downloads of one build.
pub fn stage_dir(data_dir: &Path, build: u32) -> PathBuf {
    data_dir.join("updates").join(format!("build-{build}"))
}

/// Downloads (or, for the test source, copies) the asset into `dir` and verifies it. Returns its path.
pub fn fetch_asset(
    dir: &Path,
    tag: &str,
    asset: &Asset,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(u64),
) -> Result<PathBuf> {
    std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
    let dest = dir.join(&asset.name);
    if dest.exists() && verify_file(&dest, asset).is_ok() {
        progress(asset.size);
        return Ok(dest);
    }
    let _ = std::fs::remove_file(&dest);
    if let Some(src) = crate::check::test_source_dir() {
        std::fs::copy(src.join(&asset.name), &dest).map_err(|e| format!("test source: {e}"))?;
        progress(asset.size);
    } else {
        let url = manifest::asset_url(tag, &asset.name);
        // 2 s per MiB would be 0.5 MiB/s; allow generous but bounded time.
        let secs = (asset.size / (200 * 1024)).clamp(120, 3600) as u32;
        http::download(&url, &dest, asset.size.max(1), secs, cancel, progress)?;
    }
    if let Err(e) = verify_file(&dest, asset) {
        let _ = std::fs::remove_file(&dest);
        return Err(e);
    }
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_and_verify() {
        let d = std::env::temp_dir().join(format!("km-dl-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("a.bin");
        std::fs::write(&f, b"abc").unwrap();
        // SHA-256("abc")
        let abc = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_file(&f).unwrap(), abc);
        let mut a = Asset {
            name: "a.bin".into(),
            size: 3,
            sha256: abc.into(),
            os: "windows".into(),
            arch: "x64".into(),
            kind: "portable".into(),
        };
        verify_file(&f, &a).unwrap();
        a.sha256 = "00".repeat(32);
        assert!(verify_file(&f, &a).unwrap_err().contains("checksum"));
        a.sha256 = abc.into();
        a.size = 4;
        assert!(verify_file(&f, &a).unwrap_err().contains("size"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
