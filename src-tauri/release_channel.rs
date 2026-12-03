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

#[allow(dead_code)] // used by build.rs and exercised by the app's unit tests
pub fn select_repository(repository: Option<&str>, migration: bool) -> Result<&str, &'static str> {
    let selected = repository.unwrap_or(LEGACY_REPOSITORY);
    if !valid_repository(selected) { return Err("Invalid updater repository"); }
    if migration && selected.eq_ignore_ascii_case(LEGACY_REPOSITORY) {
        return Err("A migration build requires a distinct post-migration updater repository");
    }
    Ok(selected)
}

#[allow(dead_code)] // release-profile build validation
pub fn validate_release_contract(
    contract: &serde_json::Value,
    version: &str,
    repository: &str,
    migration: bool,
) -> Result<(), &'static str> {
    let object = contract.as_object().ok_or("Release channel contract must be an object")?;
    if object.len() != 3
        || object.get("version").and_then(serde_json::Value::as_str) != Some(version)
        || object.get("updaterRepository").and_then(serde_json::Value::as_str) != Some(repository)
    {
        return Err("Release channel contract does not match this build");
    }
    let kind = object.get("kind").and_then(serde_json::Value::as_str);
    if (migration && kind != Some("migration")) || (!migration && kind != Some("legacy")) {
        return Err("Release channel kind does not match this build");
    }
    select_repository(Some(repository), migration)?;
    if !migration && repository != LEGACY_REPOSITORY {
        return Err("Legacy release must use the existing repository");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn migration_build_requires_an_explicit_distinct_repository() {
        assert_eq!(select_repository(None, false), Ok(LEGACY_REPOSITORY));
        assert!(select_repository(None, true).is_err());
        assert!(select_repository(Some("septyagu/QUOTA-MAESTRO"), true).is_err());
        assert_eq!(select_repository(Some("ExampleOwner/future-updates"), true), Ok("ExampleOwner/future-updates"));
        for invalid in ["", "owner/..", "owner/name?x", "owner/repo/extra"] {
            assert!(select_repository(Some(invalid), true).is_err());
        }
    }

    #[test]
    fn release_contract_binds_version_kind_and_exact_destination() {
        let legacy = serde_json::json!({"version":"1.12.0", "kind":"legacy", "updaterRepository":LEGACY_REPOSITORY});
        assert!(validate_release_contract(&legacy, "1.12.0", LEGACY_REPOSITORY, false).is_ok());
        assert!(validate_release_contract(&legacy, "1.12.1", LEGACY_REPOSITORY, false).is_err());
        assert!(validate_release_contract(&legacy, "1.12.0", LEGACY_REPOSITORY, true).is_err());
        assert!(validate_release_contract(&legacy, "1.12.0", "ExampleOwner/future-updates", false).is_err());
        let migration = serde_json::json!({"version":"2.0.0", "kind":"migration", "updaterRepository":"ExampleOwner/future-updates"});
        assert!(validate_release_contract(&migration, "2.0.0", "ExampleOwner/future-updates", true).is_ok());
        let mut extra = migration;
        extra["unexpected"] = true.into();
        assert!(validate_release_contract(&extra, "2.0.0", "ExampleOwner/future-updates", true).is_err());
    }
}
