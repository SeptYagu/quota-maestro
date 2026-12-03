mod release_channel;

fn main() {
    println!("cargo:rerun-if-changed=release_channel.rs");
    println!("cargo:rerun-if-changed=../release-channel.json");
    let contract = serde_json::from_str(include_str!("../release-channel.json"))
        .expect("Invalid release channel contract JSON");
    let repository = release_channel::release_repository(&contract, env!("CARGO_PKG_VERSION"))
        .expect("Invalid update channel configuration");
    println!("cargo:rustc-env=QM_UPDATER_REPOSITORY={repository}");
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=tauri.conf.json");
    tauri_build::build();
}
