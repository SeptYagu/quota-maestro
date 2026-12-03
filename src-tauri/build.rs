mod release_channel;

fn main() {
    println!("cargo:rerun-if-changed=release_channel.rs");
    println!("cargo:rerun-if-env-changed=QM_UPDATER_REPOSITORY");
    println!("cargo:rerun-if-env-changed=QM_MIGRATION_BUILD");
    let repository = match std::env::var("QM_UPDATER_REPOSITORY") {
        Ok(value) => Some(value),
        Err(std::env::VarError::NotPresent) => None,
        Err(_) => panic!("QM_UPDATER_REPOSITORY must be valid Unicode"),
    };
    let migration = match std::env::var("QM_MIGRATION_BUILD") {
        Ok(value) => value,
        Err(std::env::VarError::NotPresent) => String::new(),
        Err(_) => panic!("QM_MIGRATION_BUILD must be valid Unicode"),
    };
    assert!(migration.is_empty() || migration == "1", "Invalid migration build flag");
    let repository = release_channel::select_repository(repository.as_deref(), migration == "1")
        .expect("Invalid update channel configuration");
    println!("cargo:rerun-if-changed=../release-channel.json");
    if std::env::var("PROFILE").as_deref() == Ok("release") {
        let root = std::path::PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("Missing manifest directory"));
        let bytes = std::fs::read(root.join("../release-channel.json")).expect("Missing release channel contract");
        let contract: serde_json::Value = serde_json::from_slice(&bytes).expect("Invalid release channel contract JSON");
        let version = std::env::var("CARGO_PKG_VERSION").expect("Missing package version");
        release_channel::validate_release_contract(&contract, &version, repository, migration == "1")
            .expect("Release channel contract does not authorize this build");
    }
    println!("cargo:rustc-env=QM_UPDATER_REPOSITORY={repository}");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    tauri_build::build();
}
