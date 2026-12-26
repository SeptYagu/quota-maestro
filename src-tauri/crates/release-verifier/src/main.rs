use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use anyhow::{bail, ensure, Context, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use semver::Version;
use serde::{de::DeserializeOwned, Deserialize};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};

mod discovery;
mod legacy_discovery;

#[derive(Deserialize)]
struct AppConfig {
    version: String,
    plugins: Plugins,
}

#[derive(Deserialize)]
struct Plugins {
    updater: UpdaterConfig,
}

#[derive(Deserialize)]
struct UpdaterConfig {
    pubkey: String,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Manifest {
    version: String,
    pub_date: Option<String>,
    platforms: BTreeMap<String, Platform>,
}

#[derive(Deserialize, PartialEq, Eq)]
struct Platform {
    url: String,
    signature: String,
}

fn read_json<T: DeserializeOwned>(path: &Path) -> Result<T> {
    let source = fs::read(path).with_context(|| format!("Could not read {}", path.display()))?;
    serde_json::from_slice(&source).with_context(|| format!("Invalid JSON in {}", path.display()))
}

fn decode(encoded: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(encoded.trim())?)?)
}

fn verify_package(
    key: &PublicKey,
    content: &[u8],
    encoded_signature: &str,
    expected_version: &Version,
) -> Result<()> {
    let signature = Signature::decode(&decode(encoded_signature)?)?;
    // The version field is trustworthy only after validating the package and comment.
    key.verify(content, &signature, true)?;
    let signed_version = signature
        .trusted_comment()
        .split('\t')
        .find_map(|field| field.strip_prefix("version:"))
        .context("Signature has no signed app version")?;
    let signed_version = Version::parse(signed_version.trim_start_matches('v'))?;
    ensure!(
        &signed_version == expected_version,
        "Signed version {signed_version} does not match release version {expected_version}"
    );
    Ok(())
}

fn verify_release(app_config: &Path, assets: &Path, repository: &str, tag: &str) -> Result<()> {
    let config: AppConfig = read_json(app_config)?;
    verify_release_assets(&config, &config.version, assets, repository, tag)
}

// Published channels can differ from each other and from the checkout.
// Trust the checkout's key and require the selected tag's signed version.
fn verify_published(app_config: &Path, assets: &Path, repository: &str, tag: &str) -> Result<()> {
    let config = read_json(app_config)?;
    let version = tag.strip_prefix('v').context("Expected a v-prefixed tag")?;
    verify_release_assets(&config, version, assets, repository, tag)
}

fn verify_release_assets(
    config: &AppConfig,
    expected_version: &str,
    assets: &Path,
    repository: &str,
    tag: &str,
) -> Result<()> {
    let manifest: Manifest = read_json(&assets.join("latest.json"))?;
    ensure!(
        manifest.version == expected_version,
        "Manifest version {} does not match expected version {}",
        manifest.version,
        expected_version
    );
    // Match tauri-plugin-updater's RemoteRelease parser before accepting a signed release.
    if let Some(date) = &manifest.pub_date {
        OffsetDateTime::parse(date, &Rfc3339).context("Invalid pub_date, expected RFC 3339")?;
    }
    let version = Version::parse(&manifest.version)?;
    ensure!(
        tag == format!("v{version}"),
        "Release tag does not match the verified manifest version"
    );
    validate_repository(repository)?;
    validate_manifest_urls(&manifest, &version, repository, tag)?;
    let key = PublicKey::decode(&decode(&config.plugins.updater.pubkey)?)
        .context("Invalid app updater public key")?;

    for (asset_arch, platform_arch) in [("x64", "x86_64"), ("arm64", "aarch64")] {
        for (kind, name) in platform_asset_names(&version, asset_arch) {
            let platform = format!("windows-{platform_arch}-{kind}");
            let entry = manifest
                .platforms
                .get(&platform)
                .with_context(|| format!("Missing updater platform {platform}"))?;
            let signature = fs::read_to_string(assets.join(format!("{name}.sig")))
                .with_context(|| format!("Could not read {name}.sig"))?;
            ensure!(
                signature.trim() == entry.signature,
                "Manifest signature differs for {name}"
            );
            let content =
                fs::read(assets.join(&name)).with_context(|| format!("Could not read {name}"))?;
            verify_package(&key, &content, &entry.signature, &version)
                .with_context(|| format!("Updater verification failed for {name}"))?;
            println!("Verified {platform}: {name}");
        }
    }
    Ok(())
}

fn platform_asset_names(version: &Version, arch: &str) -> [(&'static str, String); 3] {
    let (installer, portable) = if (version.major, version.minor, version.patch) >= (1, 12, 2) {
        ("QuotaMaestro", "QuotaMaestro")
    } else {
        ("codex-usage-overlay", "CodexUsageOverlay")
    };
    [
        ("nsis", format!("{installer}_{version}_{arch}-setup.exe")),
        ("msi", format!("{installer}_{version}_{arch}_en-US.msi")),
        ("portable", format!("{portable}-v{version}-Windows-{arch}.zip")),
    ]
}

fn validate_manifest_urls(
    manifest: &Manifest,
    version: &Version,
    repository: &str,
    tag: &str,
) -> Result<()> {
    validate_repository(repository)?;
    ensure!(
        tag == format!("v{version}") && manifest.version == version.to_string(),
        "Release tag or manifest version mismatch"
    );
    ensure!(
        manifest.platforms.len() == 6,
        "Expected six updater platforms"
    );
    for (asset_arch, platform_arch) in [("x64", "x86_64"), ("arm64", "aarch64")] {
        for (kind, name) in platform_asset_names(version, asset_arch) {
            let platform = format!("windows-{platform_arch}-{kind}");
            let entry = manifest
                .platforms
                .get(&platform)
                .with_context(|| format!("Missing updater platform {platform}"))?;
            let expected_url =
                format!("https://github.com/{repository}/releases/download/{tag}/{name}");
            ensure!(
                entry.url == expected_url,
                "Unexpected update URL for {platform}"
            );
            ensure!(
                !entry.signature.trim().is_empty(),
                "Missing signature for {platform}"
            );
        }
    }
    Ok(())
}

fn validate_repository(repository: &str) -> Result<()> {
    let mut parts = repository.split('/');
    let valid_part = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    ensure!(
        parts.next().is_some_and(valid_part)
            && parts.next().is_some_and(valid_part)
            && parts.next().is_none(),
        "Invalid release repository"
    );
    Ok(())
}

fn main() -> Result<()> {
    let arguments = std::env::args_os().skip(1).collect::<Vec<_>>();
    match arguments.as_slice() {
        [flag, repository, directory] if flag == "--plan-discovery" => {
            discovery::print_plan(
                repository.to_str().context("Release repository is not UTF-8")?,
                Path::new(directory),
            )
        }
        [flag, app_config, assets, repository, tag] if flag == "--verify-published" => verify_published(
            Path::new(app_config), Path::new(assets),
            repository.to_str().context("Release repository is not UTF-8")?,
            tag.to_str().context("Release tag is not UTF-8")?,
        ),
        [app_config, assets, repository, tag] => verify_release(
            Path::new(app_config), Path::new(assets),
            repository.to_str().context("Release repository is not UTF-8")?,
            tag.to_str().context("Release tag is not UTF-8")?,
        ),
        [flag, version, repository] if flag == "--check-legacy-discovery" => {
            let version = version.to_str().context("Expected version is not UTF-8")?;
            let repository = repository.to_str().context("Release repository is not UTF-8")?;
            legacy_discovery::check_stdin(version, repository)
        }
        _ => bail!(
            "Usage: release-verifier <tauri.conf.json> <merged release directory> <repository> <tag>\n\
             or --plan-discovery <repository> <directory>\n\
             or --verify-published <tauri.conf.json> <directory> <repository> <tag>\n\
             or --check-legacy-discovery <stable version> <repository> (JSON on stdin)"
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Signed with a disposable Tauri test key. Only public verification data is retained.
    const CONTENT: &[u8] = b"QuotaMaestro release verifier fixture\n";
    const KEY: &str = concat!(
        "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDI4REU3MkRFNEFBNTcyM0IKUldRN2NxVkszbk",
        "xlS0VDa0o4QXg1a3JVVzhjMFBkeVE1QmVza09yWjh1dXlwai9rMmdkVEVveFkK",
    );
    const PREVIEW_SIGNATURE: &str = concat!(
        "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRN2NxVkszbkxlS0UxNV",
        "FTeTRGd0R1SlBocXpYTGM2UFQ5UmVaN21ERTJjcHU2RVVmeG5rOHRkeDhUeUFybzRNN3BiVDRCSTlXbG1CU0dMdjl4",
        "NnkwanJ3WE9Ea1cxWHdNPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MDA1MjYzCWZpbGU6Zml4dHVyZS",
        "50eHQJdmVyc2lvbjoxLjIuMy1wcmV2aWV3LjEKR0RuajQ0MS9WMnl4ZC81VjdlSWVSZXdKUVpmUmR0YmtsSEo5a051",
        "ZlVGQUY2QnpYZFhWc2tsaG8xTFFrVDl3Tklxalh2bzdydHY4TWpjYUdEUDRkQ1E9PQo=",
    );
    const UNVERSIONED_SIGNATURE: &str = concat!(
        "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVRN2NxVkszbkxlS0laQX",
        "VUQzJHSWNDaE1jZm50OWFaeXNLaGxUUTdnTlh0dmxWZHNTV0VyOXBTYnFtM0VBVlVicmFSNkxTZ0VRK3NKclNzbXZ4",
        "d0cvdWdrbFhTL0VSYkFRPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MDA1MjYzCWZpbGU6Zml4dHVyZS",
        "50eHQKcndRTGw2RUZ3RjBrZDd1MGd6ODdROUw5T254K25TbGJhTER0aW5waUVvWTJKTkdOVGxSd01yaytJc25HdkhT",
        "cGEwVVgrT09hNWJFV3A2Wm1hZEJGQ1E9PQo=",
    );

    #[test]
    fn package_names_match_historical_and_branded_tags() {
        let old = Version::parse("1.12.1").unwrap();
        let new = Version::parse("1.12.2").unwrap();
        assert_eq!(platform_asset_names(&old, "x64")[0].1, "codex-usage-overlay_1.12.1_x64-setup.exe");
        assert_eq!(platform_asset_names(&new, "arm64").map(|(_, name)| name), [
            "QuotaMaestro_1.12.2_arm64-setup.exe",
            "QuotaMaestro_1.12.2_arm64_en-US.msi",
            "QuotaMaestro-v1.12.2-Windows-arm64.zip",
        ]);
    }

    #[test]
    fn branded_manifest_uses_the_release_repository_and_tag_for_every_asset() {
        let repository = "SeptYagu/quota-maestro";
        let version = Version::parse("1.12.2").unwrap();
        let tag = "v1.12.2";
        let mut platforms = BTreeMap::new();
        for (asset_arch, platform_arch) in [("x64", "x86_64"), ("arm64", "aarch64")] {
            for (kind, name) in [
                ("nsis", format!("QuotaMaestro_1.12.2_{asset_arch}-setup.exe")),
                ("msi", format!("QuotaMaestro_1.12.2_{asset_arch}_en-US.msi")),
                ("portable", format!("QuotaMaestro-v1.12.2-Windows-{asset_arch}.zip")),
            ] {
                platforms.insert(
                    format!("windows-{platform_arch}-{kind}"),
                    Platform {
                        url: format!("https://github.com/{repository}/releases/download/{tag}/{name}"),
                        signature: PREVIEW_SIGNATURE.into(),
                    },
                );
            }
        }
        let mut manifest = Manifest {
            version: version.to_string(),
            pub_date: None,
            platforms,
        };
        validate_manifest_urls(&manifest, &version, repository, tag).unwrap();

        // A real asset from this very release is still wrong for every other
        // platform, even when only the architecture or package kind differs.
        let keys: Vec<_> = manifest.platforms.keys().cloned().collect();
        for key in &keys {
            let original = manifest.platforms[key].url.clone();
            for other in keys.iter().filter(|other| *other != key) {
                let wrong = manifest.platforms[other].url.clone();
                manifest.platforms.get_mut(key).unwrap().url = wrong;
                assert!(validate_manifest_urls(&manifest, &version, repository, tag).is_err(),
                    "{key} accepted {other}'s package");
            }
            manifest.platforms.get_mut(key).unwrap().url = original;
        }
    }

    #[test]
    fn authentic_preview_cannot_be_advertised_as_stable() {
        let key = PublicKey::decode(&decode(KEY).unwrap()).unwrap();
        let preview = Version::parse("1.2.3-preview.1").unwrap();
        verify_package(&key, CONTENT, PREVIEW_SIGNATURE, &preview).unwrap();

        let stable = Version::parse("1.2.3").unwrap();
        let error = verify_package(&key, CONTENT, PREVIEW_SIGNATURE, &stable).unwrap_err();
        assert_eq!(
            error.to_string(),
            "Signed version 1.2.3-preview.1 does not match release version 1.2.3"
        );
    }

    #[test]
    fn mismatched_bytes_or_edited_trusted_comments_fail_authentication() {
        let key = PublicKey::decode(&decode(KEY).unwrap()).unwrap();
        let version = Version::parse("1.2.3-preview.1").unwrap();
        let mut changed = CONTENT.to_vec();
        changed[0] ^= 1;
        let error = verify_package(&key, &changed, PREVIEW_SIGNATURE, &version).unwrap_err();
        assert!(error.downcast_ref::<minisign_verify::Error>().is_some());

        let changed_comment = decode(PREVIEW_SIGNATURE)
            .unwrap()
            .replace("preview.1", "preview.2");
        let next_version = Version::parse("1.2.3-preview.2").unwrap();
        let error = verify_package(
            &key,
            CONTENT,
            &STANDARD.encode(changed_comment),
            &next_version,
        )
        .unwrap_err();
        assert!(error.downcast_ref::<minisign_verify::Error>().is_some());
    }

    #[test]
    fn an_authentic_legacy_signature_needs_a_signed_version_for_publication() {
        let key = PublicKey::decode(&decode(KEY).unwrap()).unwrap();
        let version = Version::parse("1.2.3").unwrap();
        let error = verify_package(&key, CONTENT, UNVERSIONED_SIGNATURE, &version).unwrap_err();
        assert_eq!(error.to_string(), "Signature has no signed app version");
    }

    #[test]
    fn signed_release_must_bind_every_platform_to_the_expected_repository_and_tag() {
        use std::time::{SystemTime, UNIX_EPOCH};
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root =
            std::env::temp_dir().join(format!("qm-release-origin-{}-{nonce}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let config = root.join("config.json");
        let manifest = root.join("latest.json");
        let version = "1.2.3-preview.1";
        let repository = "SeptYagu/quota-maestro";
        let tag = "v1.2.3-preview.1";
        fs::write(
            &config,
            serde_json::json!({
                "version": version, "plugins": { "updater": { "pubkey": KEY } }
            })
            .to_string(),
        )
        .unwrap();

        let mut platforms = serde_json::Map::new();
        let mut names = Vec::new();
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
                fs::write(root.join(&name), CONTENT).unwrap();
                fs::write(root.join(format!("{name}.sig")), PREVIEW_SIGNATURE).unwrap();
                platforms.insert(format!("windows-{platform_arch}-{kind}"), serde_json::json!({
                    "url": format!("https://github.com/{repository}/releases/download/{tag}/{name}"),
                    "signature": PREVIEW_SIGNATURE,
                }));
                names.push(name);
            }
        }
        let mut data = serde_json::json!({ "version": version, "platforms": platforms });
        fs::write(&manifest, data.to_string()).unwrap();
        verify_release(&config, &root, repository, tag).unwrap();
        assert!(verify_release(&config, &root, "another/repo", tag).is_err());
        assert!(verify_release(&config, &root, repository, "v1.2.3").is_err());
        assert!(verify_release(&config, &root, "../repo", tag).is_err());
        let keys: Vec<String> = data["platforms"]
            .as_object()
            .unwrap()
            .keys()
            .cloned()
            .collect();
        for key in keys {
            let original = data["platforms"][&key]["url"].as_str().unwrap().to_owned();
            for altered in [
                original.replace("https://github.com/", "https://example.invalid/"),
                original.replace("/releases/download/", "/releases/download/v0.0.0/../"),
                format!("{original}?download=1"),
                original.replace("/v1.2.3-preview.1/", "/v1.2.2/"),
            ] {
                data["platforms"][&key]["url"] = altered.into();
                fs::write(&manifest, data.to_string()).unwrap();
                assert!(verify_release(&config, &root, repository, tag).is_err());
            }
            data["platforms"][&key]["url"] = original.into();
        }
        // A different checkout version is valid only for public discovery.
        fs::write(&manifest, data.to_string()).unwrap();
        let mut checkout: serde_json::Value = read_json(&config).unwrap();
        checkout["version"] = "1.2.4".into();
        fs::write(&config, checkout.to_string()).unwrap();
        assert!(verify_release(&config, &root, repository, tag).is_err());

        // The updater accepts an omitted date, null, or a complete RFC 3339 timestamp.
        verify_published(&config, &root, repository, tag).unwrap();
        let mut dated = data.clone();
        for date in [
            None,
            Some("2026-12-14T00:00:00Z"),
            Some("2026-12-14T01:00:00+01:00"),
        ] {
            dated["pub_date"] = serde_json::json!(date);
            fs::write(&manifest, dated.to_string()).unwrap();
            verify_published(&config, &root, repository, tag).unwrap();
        }
        for date in ["2026-12-14", "2026-12-14T00:00:00", "2026-02-30T00:00:00Z"] {
            dated["pub_date"] = date.into();
            fs::write(&manifest, dated.to_string()).unwrap();
            let error = verify_published(&config, &root, repository, tag).unwrap_err();
            assert!(error.to_string().contains("pub_date"));
        }

        fs::write(&manifest, data.to_string()).unwrap();
        assert!(verify_published(&config, &root, repository, "v1.2.4").is_err());
        let sidecar = root.join(format!("{}.sig", names[5]));
        fs::write(&sidecar, UNVERSIONED_SIGNATURE).unwrap();
        assert!(verify_published(&config, &root, repository, tag).is_err());
        fs::write(sidecar, PREVIEW_SIGNATURE).unwrap();
        fs::write(root.join(&names[5]), b"corrupt public package").unwrap();
        assert!(verify_published(&config, &root, repository, tag).is_err());

        for name in names {
            fs::remove_file(root.join(format!("{name}.sig"))).unwrap();
            fs::remove_file(root.join(name)).unwrap();
        }
        fs::remove_file(manifest).unwrap();
        fs::remove_file(config).unwrap();
        fs::remove_dir(root).unwrap();
    }

}
