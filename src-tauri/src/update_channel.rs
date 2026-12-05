//! Update channel selection.
//!
//! The stable channel uses GitHub's `releases/latest`, which never names a
//! prerelease. The build selects the same repository for both channels. With prereleases
//! enabled, the newest published release (stable or preview) is looked up
//! through the GitHub API and its `latest.json` is checked instead. The
//! manifest is still verified by the updater's signature check, so the API
//! only chooses which signed manifest to read.
use serde::Deserialize;
use std::time::Duration;

#[path = "../release_channel.rs"]
mod release_channel;

#[cfg(test)]
const DOWNLOAD_PREFIX: &str = "https://github.com/SeptYagu/quota-maestro/releases/download/";
const MANIFEST: &str = "latest.json";
const TIMEOUT: Duration = Duration::from_secs(20);

fn configured_repository() -> &'static str { env!("QM_UPDATER_REPOSITORY") }

fn stable_url(repository: &str) -> Result<tauri::Url, String> {
    if !release_channel::valid_repository(repository) { return Err("Invalid updater repository".into()); }
    format!("https://github.com/{repository}/releases/latest/download/{MANIFEST}")
        .parse().map_err(|_| "Invalid stable update endpoint".into())
}

fn releases_api(repository: &str) -> Result<String, String> {
    if !release_channel::valid_repository(repository) { return Err("Invalid updater repository".into()); }
    Ok(format!("https://api.github.com/repos/{repository}/releases?per_page=30"))
}

pub fn stable_endpoint() -> Result<tauri::Url, String> { stable_url(configured_repository()) }

#[derive(Debug, Deserialize)]
pub struct Release {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub assets: Vec<Asset>,
}

#[derive(Debug, Deserialize)]
pub struct Asset {
    pub name: String,
    pub browser_download_url: String,
}

/// The manifest of the highest-versioned published release that carries one.
/// A release still uploading its assets has no manifest yet and is skipped.
pub fn newest_manifest_url(releases: &[Release]) -> Option<String> {
    newest_manifest_url_for(releases, configured_repository())
}

fn newest_manifest_url_for(releases: &[Release], repository: &str) -> Option<String> {
    if !release_channel::valid_repository(repository) { return None; }
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = semver::Version::parse(release.tag_name.trim_start_matches('v')).ok()?;
            let manifest = release.assets.iter().find(|asset| asset.name == MANIFEST)?;
            // Only the manifest for this tag in the destination repository is trusted for discovery.
            (manifest.browser_download_url == format!("https://github.com/{repository}/releases/download/{}/{MANIFEST}", release.tag_name))
                .then(|| (version, manifest.browser_download_url.clone()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, url)| url)
}

/// An HTTP client on the updater's TLS stack, which also installs this
/// provider before its own requests.
pub fn http_client(timeout: Duration) -> reqwest::Result<reqwest::Client> {
    if rustls::crypto::CryptoProvider::get_default().is_none() {
        let _ = rustls::crypto::ring::default_provider().install_default();
    }
    reqwest::Client::builder()
        .user_agent(concat!("codex-usage-overlay/", env!("CARGO_PKG_VERSION")))
        .timeout(timeout)
        .build()
}

pub async fn prerelease_endpoint() -> Result<tauri::Url, String> {
    let client = http_client(TIMEOUT).map_err(|error| error.to_string())?;
    let releases: Vec<Release> = client
        .get(releases_api(configured_repository())?)
        .header("Accept", "application/vnd.github+json")
        .send()
        .await
        .and_then(reqwest::Response::error_for_status)
        .map_err(|error| format!("Could not list releases: {error}"))?
        .json()
        .await
        .map_err(|error| format!("Could not read the release list: {error}"))?;
    let url = newest_manifest_url(&releases).ok_or("No published release has an update manifest")?;
    url.parse().map_err(|error| format!("Invalid update manifest URL: {error}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, draft: bool, manifest_url: Option<&str>) -> Release {
        Release {
            tag_name: tag.into(),
            draft,
            assets: manifest_url
                .map(|url| vec![
                    Asset { name: "SHA256SUMS.txt".into(), browser_download_url: format!("{DOWNLOAD_PREFIX}{tag}/SHA256SUMS.txt") },
                    Asset { name: MANIFEST.into(), browser_download_url: url.into() },
                ])
                .unwrap_or_default(),
        }
    }

    #[test]
    fn the_highest_published_version_with_a_manifest_wins() {
        let url = |tag: &str| format!("{DOWNLOAD_PREFIX}{tag}/latest.json");
        let releases = vec![
            // Newer by creation date, but a lower version than the preview.
            release("v1.4.2", false, Some(&url("v1.4.2"))),
            release("v1.5.0-preview", false, Some(&url("v1.5.0-preview"))),
            release("v1.4.1", false, Some(&url("v1.4.1"))),
            release("v1.6.0-preview", true, Some(&url("v1.6.0-preview"))),
            release("v1.7.0-preview", false, None),
            release("nightly", false, Some(&url("nightly"))),
        ];
        assert_eq!(newest_manifest_url_for(&releases, release_channel::LEGACY_REPOSITORY), Some(url("v1.5.0-preview")));
        // A stable release supersedes its own preview.
        let mut with_stable = releases;
        with_stable.push(release("v1.5.0", false, Some(&url("v1.5.0"))));
        assert_eq!(newest_manifest_url_for(&with_stable, release_channel::LEGACY_REPOSITORY), Some(url("v1.5.0")));
    }

    #[test]
    fn manifests_outside_this_repository_are_ignored() {
        let releases = vec![
            release("v9.0.0", false, Some("https://example.com/latest.json")),
            release("v1.11.2", false, Some("https://github.com/SeptYagu/codex-usage-overlay/releases/download/v1.11.2/latest.json")),
            release("v1.11.3", false, Some("https://github.com/SeptYagu/quota-maestro/releases/download/v1.11.4/latest.json")),
        ];
        assert_eq!(newest_manifest_url_for(&releases, release_channel::LEGACY_REPOSITORY), None);
        assert_eq!(newest_manifest_url_for(&[], release_channel::LEGACY_REPOSITORY), None);
    }

    #[test]
    fn the_github_release_list_shape_deserializes() {
        let raw = r#"[{"tag_name":"v1.11.4-preview.1","draft":false,"prerelease":true,"assets":[{"name":"latest.json","browser_download_url":"https://github.com/SeptYagu/quota-maestro/releases/download/v1.11.4-preview.1/latest.json","size":1}]}]"#;
        let releases: Vec<Release> = serde_json::from_str(raw).unwrap();
        assert!(newest_manifest_url_for(&releases, release_channel::LEGACY_REPOSITORY).unwrap().ends_with("/v1.11.4-preview.1/latest.json"));
    }

    #[test]
    fn stable_and_preview_discovery_use_the_destination_repository() {
        let config: serde_json::Value = serde_json::from_str(include_str!("../tauri.conf.json")).unwrap();
        assert_eq!(config["plugins"]["updater"]["endpoints"],
            serde_json::json!(["https://github.com/SeptYagu/quota-maestro/releases/latest/download/latest.json"]));
        assert_eq!(stable_url(release_channel::LEGACY_REPOSITORY).unwrap().as_str(), "https://github.com/SeptYagu/quota-maestro/releases/latest/download/latest.json");
        assert_eq!(releases_api(release_channel::LEGACY_REPOSITORY).unwrap(), "https://api.github.com/repos/SeptYagu/quota-maestro/releases?per_page=30");
    }

    #[test]
    fn alternate_build_channel_keeps_stable_and_preview_on_one_repository() {
        let repository = "ExampleOwner/future-updates";
        let tag = "v2.0.0-preview.1";
        let expected = format!("https://github.com/{repository}/releases/download/{tag}/latest.json");
        let releases = vec![release(tag, false, Some(&expected)), release("v9.0.0", false, Some("https://github.com/SeptYagu/quota-maestro/releases/download/v9.0.0/latest.json"))];
        assert_eq!(stable_url(repository).unwrap().as_str(), "https://github.com/ExampleOwner/future-updates/releases/latest/download/latest.json");
        assert_eq!(releases_api(repository).unwrap(), "https://api.github.com/repos/ExampleOwner/future-updates/releases?per_page=30");
        assert_eq!(newest_manifest_url_for(&releases, repository), Some(expected));
        for invalid in ["", "a", "a/..", "a/b/c", "a/b?x=1", "a@evil/b", "a/b\\c", "a/é"] {
            assert!(stable_url(invalid).is_err());
            assert!(releases_api(invalid).is_err());
            assert!(newest_manifest_url_for(&releases, invalid).is_none());
        }
    }

    #[test]
    fn runtime_endpoints_use_the_compiled_repository() {
        let repository = configured_repository();
        assert!(release_channel::valid_repository(repository));
        let contract = serde_json::from_str(include_str!("../../release-channel.json")).unwrap();
        assert_eq!(release_channel::release_repository(&contract, env!("CARGO_PKG_VERSION")), Ok(repository));
        assert_eq!(stable_endpoint().unwrap(), stable_url(repository).unwrap());
        let tag = "v2.0.0";
        let expected = format!("https://github.com/{repository}/releases/download/{tag}/latest.json");
        assert_eq!(newest_manifest_url(&[release(tag, false, Some(&expected))]), Some(expected));
    }
}
