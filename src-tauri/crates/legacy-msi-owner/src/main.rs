use legacy_msi_owner::{find_legacy_msi_owner, reject_detected_msi_for_portable_update, Ownership, PortableUpdateRisk};
use std::{env, path::PathBuf};

fn main() {
    let arguments = env::args_os().skip(1).collect::<Vec<_>>();
    if let [flag, path] = arguments.as_slice() {
        if flag == "--reject-detected-msi" {
            match reject_detected_msi_for_portable_update(&PathBuf::from(path)) {
                Ok(()) => println!("not-detected"),
                Err(PortableUpdateRisk::DetectedMsi) => println!("blocked"),
                Err(error) => { eprintln!("{error}"); std::process::exit(1); }
            }
            return;
        }
    }
    let [path] = arguments.as_slice() else {
        eprintln!("Usage: legacy-msi-owner [--reject-detected-msi] <executable>");
        std::process::exit(2);
    };
    match find_legacy_msi_owner(&PathBuf::from(path)) {
        Ok(Ownership::Msi) => println!("msi"),
        Ok(Ownership::Unknown) => println!("unknown"),
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    }
}
