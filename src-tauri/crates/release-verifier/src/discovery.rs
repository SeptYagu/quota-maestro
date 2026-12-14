//! Resolve the public channels before downloading anything named by a release.
use super::{platform_asset_names, read_json, validate_repository};
use anyhow::{ensure, Context, Result};
use semver::Version;
use serde::Deserialize;
use serde_json::{json, Value};
use std::path::Path;

pub(super) const ORIGINAL_REPOSITORY: &str = "SeptYagu/codex-usage-overlay";
pub(super) const MANIFEST_NAME: &str = "latest.json";

#[derive(Deserialize)]
pub(super) struct Asset {
    pub(super) name: String,
    pub(super) browser_download_url: String,
}

#[derive(Deserialize)]
pub(super) struct Release {
    pub(super) tag_name: String,
    #[serde(default)]
    pub(super) draft: bool,
    #[serde(default)]
    pub(super) prerelease: bool,
    #[serde(default)]
    pub(super) assets: Vec<Asset>,
}

// v1.11.1 checked the URL prefix only. v1.11.3 also bound it to the tag.
pub(super) fn selected_preview<'a>(releases: &'a [Release], repository: &str) -> Option<&'a str> {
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

fn release_version(release: &Release) -> Result<Version> {
    let tag = &release.tag_name;
    let version = Version::parse(tag.strip_prefix('v').context("Expected a v-prefixed tag")?)?;
    ensure!(
        !release.draft && release.prerelease != version.pre.is_empty(),
        "Draft or incorrect prerelease flag for {tag}"
    );
    Ok(version)
}

fn downloads(version: &Version) -> Value {
    // Generate filenames locally. A public manifest must never supply paths or download hosts.
    let packages: Vec<_> = ["x64", "arm64"]
        .into_iter()
        .flat_map(|arch| platform_asset_names(version, arch))
        .map(|(_, name)| name)
        .collect();
    json!({"version": version.to_string(), "packages": packages})
}

fn plan(repository: &str, stable: &Release, releases: &[Release]) -> Result<Value> {
    validate_repository(repository)?;
    ensure!(
        releases.len() <= 30,
        "Preview list exceeds the client's first page"
    );
    let stable_version = release_version(stable)?;
    ensure!(
        stable_version.pre.is_empty(),
        "Stable endpoint selected a preview"
    );
    ensure!(
        selected_preview(std::slice::from_ref(stable), repository).is_some(),
        "Stable release has no matching latest.json"
    );

    // The client skips a missing or misdirected manifest. Detect that silent fallback
    // by comparing its choice to the newest published version, independent of assets.
    let published = releases.iter().filter(|r| !r.draft).filter_map(|r| {
        let version = Version::parse(r.tag_name.trim_start_matches('v')).ok()?;
        Some((version, r))
    });
    let mut newest = None;
    for (version, release) in published {
        ensure!(
            !version.pre.is_empty() || version <= stable_version,
            "Stable endpoint is behind published v{version}"
        );
        if newest.as_ref().is_none_or(|(v, _)| &version > v) {
            newest = Some((version, release));
        }
    }
    let (_, release) = newest.context("No published versions on the first page")?;
    let preview_version = release_version(release)?;
    ensure!(
        preview_version >= stable_version,
        "Preview channel is behind stable"
    );
    let url = format!(
        "https://github.com/{repository}/releases/download/v{preview_version}/{MANIFEST_NAME}"
    );
    ensure!(
        selected_preview(releases, repository) == Some(url.as_str()),
        "Preview selection did not resolve to {url}"
    );
    Ok(json!({"stable": downloads(&stable_version), "preview": downloads(&preview_version)}))
}

pub(super) fn print_plan(repository: &str, directory: &Path) -> Result<()> {
    let stable = read_json(&directory.join("stable-release.json"))?;
    let releases: Vec<Release> = read_json(&directory.join("releases.json"))?;
    println!("{}", plan(repository, &stable, &releases)?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REPO: &str = "SeptYagu/quota-maestro";

    fn release(tag: &str) -> Release {
        Release {
            tag_name: tag.into(),
            draft: false,
            prerelease: tag.contains('-'),
            assets: vec![Asset {
                name: MANIFEST_NAME.into(),
                browser_download_url: format!(
                    "https://github.com/{REPO}/releases/download/{tag}/latest.json"
                ),
            }],
        }
    }

    #[test]
    fn independent_channels_use_semver_and_skip_drafts() {
        let stable = release("v1.12.5");
        let mut draft = release("v2.0.0");
        draft.draft = true;
        let page = [
            release("v1.12.6-preview.2"),
            draft,
            release("v1.12.5"),
            release("v1.12.6-preview.10"),
            release("other"),
        ];
        let targets = plan(REPO, &stable, &page).unwrap();
        assert_eq!(targets["stable"]["version"], "1.12.5");
        assert_eq!(targets["preview"]["version"], "1.12.6-preview.10");
        for key in ["stable", "preview"] {
            let packages = targets[key]["packages"].as_array().unwrap();
            assert_eq!(packages.len(), 6);
            let version = targets[key]["version"].as_str().unwrap();
            assert!(packages
                .iter()
                .all(|name| name.as_str().unwrap().contains(version)));
        }
    }

    #[test]
    fn stable_supersedes_its_preview() {
        let targets = plan(
            REPO,
            &release("v1.12.6"),
            &[release("v1.12.6-preview.2"), release("v1.12.6")],
        )
        .unwrap();
        assert_eq!(targets["stable"], targets["preview"]);
    }

    #[test]
    fn missing_or_misdirected_newest_manifest_cannot_silently_fall_back() {
        let stable = release("v1.12.5");
        let mut page = [release("v1.12.5"), release("v1.12.6-preview.1")];
        for wrong in [
            "https://example.invalid/latest.json",
            "https://github.com/SeptYagu/quota-maestro/releases/download/v1.12.5/latest.json",
        ] {
            page[1].assets[0].browser_download_url = wrong.into();
            assert!(plan(REPO, &stable, &page).is_err());
        }
        page[1].assets.clear();
        assert!(plan(REPO, &stable, &page).is_err());
        let mut missing = release("v1.12.5");
        missing.assets.clear();
        assert!(plan(REPO, &missing, &[stable]).is_err());
    }

    #[test]
    fn rejects_wrong_github_flags_and_stale_or_oversized_pages() {
        let mut stable = release("v1.12.5");
        let mut page = [release("v1.12.6-preview.2")];
        page[0].prerelease = false;
        assert!(plan(REPO, &stable, &page).is_err());
        page[0].prerelease = true;
        assert!(plan(REPO, &page[0], &page).is_err());
        assert!(plan(REPO, &stable, &[]).is_err());
        assert!(plan(REPO, &stable, &[release("v1.12.4")]).is_err());
        assert!(plan(REPO, &stable, &[release("v1.12.6")]).is_err());
        let entries: Vec<_> = (0..31).map(|_| release("v1.12.5")).collect();
        assert!(plan(REPO, &stable, &entries[..30]).is_ok());
        assert!(plan(REPO, &stable, &entries).is_err());
        stable.draft = true;
        assert!(plan(REPO, &stable, &page).is_err());
        stable.draft = false;
        stable.prerelease = true;
        assert!(plan(REPO, &stable, &page).is_err());
    }
}
