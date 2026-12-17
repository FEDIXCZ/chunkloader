//! Update check against GitHub Releases. Pure parsing and version comparison, host-testable;
//! the request and the notices are wasm-only glue in `updater.rs`.

use std::sync::Mutex;

use serde::Deserialize;

use crate::{lang::Msg, msg};

/// GitHub API host and the latest-release path of the public repository.
pub const API_HOST: &str = "api.github.com";
pub const LATEST_PATH: &str = "/repos/FEDIXCZ/chunkloader/releases/latest";
/// Permission that gets the in-game notice (default: operators).
pub const PERMISSION: &str = "chunkloader:update";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: String,
    pub url: String,
}

#[derive(Deserialize)]
struct RawRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
}

/// `v1.2.3`, `1.2.3`, `1.2` or `1.2.3-rc1` as numbers; anything after `-` or `+` is ignored.
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.').map(|p| p.parse::<u64>());
    let major = parts.next()?.ok()?;
    let minor = parts.next().transpose().ok()?.unwrap_or(0);
    let patch = parts.next().transpose().ok()?.unwrap_or(0);
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

/// The release in GitHub's `releases/latest` JSON when it is newer than `current`.
pub fn newer_release(json: &str, current: &str) -> Option<Release> {
    let raw: RawRelease = serde_json::from_str(json).ok()?;
    if raw.draft || raw.prerelease {
        return None;
    }
    let latest = parse_version(&raw.tag_name)?;
    if latest <= parse_version(current)? {
        return None;
    }
    Some(Release {
        version: raw.tag_name.trim_start_matches(['v', 'V']).to_string(),
        url: raw.html_url,
    })
}

static LATEST: Mutex<Option<Release>> = Mutex::new(None);

/// The newer release found by the last check, if any.
pub fn latest() -> Option<Release> {
    LATEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone()
}

/// Stores the result of a check. Returns true when it is a release not seen before.
pub fn record(found: Option<Release>) -> bool {
    let mut slot = LATEST
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    let new = found.is_some() && *slot != found;
    if found.is_some() {
        *slot = found;
    }
    new
}

pub fn notice(release: &Release) -> Msg {
    msg!(
        "[ChunkLoader] Version {0} is available (this server runs {1}). Download: {2}",
        &release.version,
        env!("CARGO_PKG_VERSION"),
        &release.url
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn json(tag: &str, draft: bool, pre: bool) -> String {
        format!(
            r#"{{"tag_name":"{tag}","html_url":"https://github.com/FEDIXCZ/chunkloader/releases/tag/{tag}","draft":{draft},"prerelease":{pre},"assets":[]}}"#
        )
    }

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("v0.3.1"), Some((0, 3, 1)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("2"), Some((2, 0, 0)));
        assert_eq!(parse_version("0.4.0-rc1"), Some((0, 4, 0)));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
    }

    #[test]
    fn only_newer_final_releases_count() {
        let found = newer_release(&json("v0.3.1", false, false), "0.3.0").unwrap();
        assert_eq!(found.version, "0.3.1");
        assert!(found.url.ends_with("/v0.3.1"));
        assert!(newer_release(&json("v0.3.0", false, false), "0.3.0").is_none());
        assert!(newer_release(&json("v0.2.9", false, false), "0.3.0").is_none());
        assert!(newer_release(&json("v1.0.0", true, false), "0.3.0").is_none());
        assert!(newer_release(&json("v1.0.0", false, true), "0.3.0").is_none());
        assert!(newer_release("{\"message\":\"Not Found\"}", "0.3.0").is_none());
        assert!(newer_release("garbage", "0.3.0").is_none());
    }

    #[test]
    fn record_reports_each_release_once() {
        let r = Release {
            version: "9.9.9".into(),
            url: "u".into(),
        };
        assert!(record(Some(r.clone())));
        assert!(!record(Some(r.clone())));
        assert!(!record(None));
        assert_eq!(latest(), Some(r.clone()));
        assert!(notice(&r).contains("Version 9.9.9 is available"));
    }
}
