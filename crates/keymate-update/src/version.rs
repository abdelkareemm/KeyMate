//! Which build is newer.
//!
//! Every CI build carries its run number (`build-N` tag, baked into the binary as `KEYMATE_BUILD`). Builds compare by
//! that number. A local build has number 0 and falls back to the semantic version, so a developer's `cargo run` is never
//! told that "build 62 is newer" while a real 0.5.0 still is.

/// The build number in a release tag: `build-62` gives 62.
pub fn tag_build(tag: &str) -> Option<u32> {
    let n = tag.strip_prefix("build-")?;
    if n.is_empty() || !n.bytes().all(|c| c.is_ascii_digit()) {
        return None;
    }
    n.parse().ok().filter(|n| *n > 0)
}

/// `major.minor.patch`, ignoring a `-pre` or `+meta` suffix. Missing parts count as 0.
pub fn parse_semver(s: &str) -> Option<(u64, u64, u64)> {
    let core = s.trim().trim_start_matches('v');
    let core = core.split(['-', '+']).next()?;
    let mut it = core.split('.');
    let a = it.next()?.parse().ok()?;
    let b = it.next().map_or(Some(0), |p| p.parse().ok())?;
    let c = it.next().map_or(Some(0), |p| p.parse().ok())?;
    if it.next().is_some() {
        return None;
    }
    Some((a, b, c))
}

/// True when the release (`new_*`) is newer than the running build (`cur_*`).
pub fn is_newer(cur_build: u32, cur_version: &str, new_build: u32, new_version: &str) -> bool {
    if cur_build > 0 && new_build > 0 {
        return new_build > cur_build;
    }
    match (parse_semver(new_version), parse_semver(cur_version)) {
        (Some(n), Some(c)) => n > c,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags() {
        assert_eq!(tag_build("build-62"), Some(62));
        assert_eq!(tag_build("build-0"), None);
        assert_eq!(tag_build("build-"), None);
        assert_eq!(tag_build("build-6x"), None);
        assert_eq!(tag_build("v0.4.0-preview.1"), None);
    }

    #[test]
    fn semver_parsing() {
        assert_eq!(parse_semver("0.4.0"), Some((0, 4, 0)));
        assert_eq!(parse_semver("v1.2"), Some((1, 2, 0)));
        assert_eq!(parse_semver("1.2.3-beta.1+x"), Some((1, 2, 3)));
        assert_eq!(parse_semver("1.2.3.4"), None);
        assert_eq!(parse_semver("abc"), None);
    }

    #[test]
    fn builds_compare_by_number() {
        assert!(is_newer(60, "0.4.0", 61, "0.4.0"));
        assert!(!is_newer(61, "0.4.0", 61, "0.4.0"));
        assert!(
            !is_newer(62, "0.4.0", 61, "0.5.0"),
            "a lower build is never an update"
        );
        assert!(
            is_newer(9, "0.4.0", 10, "0.4.0"),
            "numeric, not textual, comparison"
        );
    }

    #[test]
    fn local_builds_fall_back_to_semver() {
        assert!(!is_newer(0, "0.4.0", 62, "0.4.0"));
        assert!(is_newer(0, "0.4.0", 62, "0.5.0"));
        assert!(!is_newer(0, "0.4.0", 62, "garbage"));
    }
}
