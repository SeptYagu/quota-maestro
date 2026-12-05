//! Build-time update-channel identity. No URL or runtime override is accepted.
pub const LEGACY_REPOSITORY: &str = "SeptYagu/quota-maestro";

pub fn valid_repository(repository: &str) -> bool {
    let mut parts = repository.split('/');
    let valid = |part: &str| {
        !part.is_empty()
            && part != "."
            && part != ".."
            && part.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    parts.next().is_some_and(valid) && parts.next().is_some_and(valid) && parts.next().is_none()
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn release_repository<'a>(
    contract: &'a serde_json::Value,
    version: &str,
) -> Result<&'a str, &'static str> {
    let object = contract.as_object().ok_or("Release channel contract must be an object")?;
    if object.len() != 3 || contract["version"].as_str() != Some(version) {
        return Err("Release channel contract fields or version do not match this build");
    }
    let repository = contract["updaterRepository"].as_str()
        .filter(|repository| valid_repository(repository))
        .ok_or("Invalid updater repository")?;
    match contract["kind"].as_str() {
        Some("legacy") if repository == LEGACY_REPOSITORY => Ok(repository),
        Some("legacy") => Err("Legacy releases must use the existing repository"),
        Some("migration") if !repository.eq_ignore_ascii_case(LEGACY_REPOSITORY) => Ok(repository),
        Some("migration") => Err("Migration builds require a distinct update repository"),
        _ => Err("Unknown release channel kind"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_contract_binds_version_kind_and_exact_destination() {
        let mut contract = serde_json::json!({"version":"1.12.0", "kind":"legacy", "updaterRepository":LEGACY_REPOSITORY});
        assert_eq!(release_repository(&contract, "1.12.0"), Ok(LEGACY_REPOSITORY));
        assert!(release_repository(&contract, "1.12.1").is_err());
        contract["updaterRepository"] = "ExampleOwner/future-updates".into();
        assert!(release_repository(&contract, "1.12.0").is_err());
        contract["kind"] = "migration".into();
        assert_eq!(release_repository(&contract, "1.12.0"), Ok("ExampleOwner/future-updates"));
        for invalid in ["", "owner/..", "owner/name?x", "owner/repo/extra", "septyagu/QUOTA-MAESTRO"] {
            contract["updaterRepository"] = invalid.into();
            assert!(release_repository(&contract, "1.12.0").is_err());
        }
        contract["updaterRepository"] = "ExampleOwner/future-updates".into();
        contract["unexpected"] = true.into();
        assert!(release_repository(&contract, "1.12.0").is_err());
    }
}
