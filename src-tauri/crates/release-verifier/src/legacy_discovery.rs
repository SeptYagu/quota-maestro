//! Read-only check of the endpoints embedded in the published v1.11.1 and v1.11.3 clients.
//! It checks discovery and manifest addresses, not package signatures or safety.

use super::{validate_manifest_urls, validate_repository, Manifest};
use anyhow::{ensure, Context, Result};
use semver::Version;
use serde::Deserialize;
use std::io::Read;

#[cfg(test)]
const REPOSITORY: &str = "SeptYagu/quota-maestro";
const ORIGINAL_REPOSITORY: &str = "SeptYagu/codex-usage-overlay";
const MANIFEST_NAME: &str = "latest.json";
const MAX_INPUT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Deserialize)]
struct Asset {
    name: String,
    browser_download_url: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Snapshot {
    stable_release: Release,
    stable_manifest: Manifest,
    preview_releases: Vec<Release>,
    preview_manifest: Manifest,
}

// v1.11.1 checked the URL prefix only. v1.11.3 also bound it to the tag.
fn selected_preview<'a>(releases: &'a [Release], repository: &str) -> Option<&'a str> {
    let prefix = format!("https://github.com/{repository}/releases/download/");
    releases
        .iter()
        .filter(|release| !release.draft)
        .filter_map(|release| {
            let version = Version::parse(release.tag_name.trim_start_matches('v')).ok()?;
            let asset = release
                .assets
                .iter()
                .find(|asset| asset.name == MANIFEST_NAME)?;
            let url = asset.browser_download_url.as_str();
            let valid = if repository.eq_ignore_ascii_case(ORIGINAL_REPOSITORY) {
                url.starts_with(&prefix)
            } else {
                url == format!("{prefix}{}/{MANIFEST_NAME}", release.tag_name)
            };
            valid.then_some((version, url))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, url)| url)
}

fn check(snapshot: &Snapshot, version: &Version, repository: &str) -> Result<()> {
    ensure!(
        version.pre.is_empty(),
        "Expected a stable migration version"
    );
    ensure!(
        snapshot.preview_releases.len() <= 30,
        "Preview response exceeds the client's first page"
    );
    let tag = format!("v{version}");
    ensure!(
        snapshot.stable_release.tag_name == tag
            && !snapshot.stable_release.draft
            && !snapshot.stable_release.prerelease,
        "Stable release endpoint does not select the expected published stable tag"
    );
    let expected_preview =
        format!("https://github.com/{repository}/releases/download/{tag}/{MANIFEST_NAME}");
    ensure!(
        selected_preview(&snapshot.preview_releases, repository) == Some(expected_preview.as_str()),
        "Preview discovery does not select the expected tag in the first 30 releases"
    );
    validate_manifest_urls(&snapshot.stable_manifest, version, repository, &tag)
        .context("Stable manifest is not bound to the expected release")?;
    validate_manifest_urls(&snapshot.preview_manifest, version, repository, &tag)
        .context("Preview manifest is not bound to the expected release")?;
    ensure!(snapshot.stable_manifest == snapshot.preview_manifest, "Stable and preview package signatures disagree");
    Ok(())
}

pub(super) fn check_stdin(expected: &str, repository: &str) -> Result<()> {
    validate_repository(repository)?;
    let version = Version::parse(expected).context("Invalid expected stable version")?;
    let mut input = Vec::new();
    std::io::stdin()
        .take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut input)?;
    ensure!(
        input.len() as u64 <= MAX_INPUT_BYTES,
        "Discovery response is too large"
    );
    let snapshot: Snapshot =
        serde_json::from_slice(&input).context("Invalid discovery response")?;
    check(&snapshot, &version, repository)?;
    println!("{repository}: stable and preview discovery selected v{version}.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn release(tag: &str) -> Value {
        json!({"tag_name":tag,"draft":false,"prerelease":false,"assets":[{
            "name":"latest.json",
            "browser_download_url":format!("https://github.com/{REPOSITORY}/releases/download/{tag}/latest.json")
        }]})
    }
    fn fixture() -> Value {
        let version = "1.11.3";
        let tag = "v1.11.3";
        let mut platforms = serde_json::Map::new();
        for (asset_arch, platform_arch) in [("x64", "x86_64"), ("arm64", "aarch64")] {
            for (kind, name) in [
                (
                    "nsis",
                    format!("codex-usage-overlay_{version}_{asset_arch}-setup.exe"),
                ),
                (
                    "msi",
                    format!("codex-usage-overlay_{version}_{asset_arch}_en-US.msi"),
                ),
                (
                    "portable",
                    format!("CodexUsageOverlay-v{version}-Windows-{asset_arch}.zip"),
                ),
            ] {
                platforms.insert(format!("windows-{platform_arch}-{kind}"), json!({
                    "url":format!("https://github.com/{REPOSITORY}/releases/download/{tag}/{name}"),"signature":"fixture"
                }));
            }
        }
        let manifest = json!({"version":version,"platforms":platforms});
        json!({"stable_release":release(tag),"stable_manifest":manifest,
            "preview_releases":[release(tag)],"preview_manifest":manifest})
    }
    fn accepted(value: &Value) -> bool {
        let snapshot: Snapshot = serde_json::from_value(value.clone()).unwrap();
        check(&snapshot, &Version::parse("1.11.3").unwrap(), REPOSITORY).is_ok()
    }

    #[test]
    fn checks_both_endpoints_and_rejects_prerelease_or_pagination_drift() {
        let good = fixture();
        assert!(accepted(&good));
        let mut changed = good.clone();
        changed["preview_releases"]
            .as_array_mut()
            .unwrap()
            .push(release("v1.12.0-preview.1"));
        assert!(!accepted(&changed));
        let mut changed = good.clone();
        changed["stable_release"]["tag_name"] = "v1.11.2".into();
        assert!(!accepted(&changed));
        let mut changed = good.clone();
        changed["stable_release"]["prerelease"] = true.into();
        assert!(!accepted(&changed));
        let mut changed = good.clone();
        changed["preview_releases"] = Value::Array((0..30).map(|_| release("v1.0.0")).collect());
        assert!(!accepted(&changed));
        let mut changed = good.clone();
        changed["preview_manifest"]["platforms"]["windows-x86_64-msi"]["url"] =
            "https://example.invalid/file.msi".into();
        assert!(!accepted(&changed));
        let mut changed = good.clone();
        changed["preview_manifest"]["platforms"]["windows-x86_64-msi"]["signature"] = "a different signature".into();
        assert!(!accepted(&changed));
        let mut changed = good;
        changed["stable_manifest"]["version"] = "1.11.2".into();
        assert!(!accepted(&changed));
    }

    #[test]
    fn original_preview_applies_its_published_prefix_rule() {
        let raw = fixture().to_string().replace(REPOSITORY, ORIGINAL_REPOSITORY);
        let mut snapshot: Snapshot = serde_json::from_str(&raw).unwrap();
        let version = Version::parse("1.11.3").unwrap();
        assert!(check(&snapshot, &version, ORIGINAL_REPOSITORY).is_ok());
        let alternative_url = format!(
            "https://github.com/{ORIGINAL_REPOSITORY}/releases/download/v1.12.0-preview.1/other.json"
        );
        snapshot.preview_releases.push(Release {
            tag_name: "v1.12.0-preview.1".into(),
            draft: false,
            prerelease: true,
            assets: vec![Asset {
                name: MANIFEST_NAME.into(),
                browser_download_url: alternative_url.clone(),
            }],
        });
        assert_eq!(selected_preview(&snapshot.preview_releases, ORIGINAL_REPOSITORY), Some(alternative_url.as_str()));
        assert!(check(&snapshot, &version, ORIGINAL_REPOSITORY).is_err());
    }
}
