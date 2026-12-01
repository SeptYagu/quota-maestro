use legacy_msi_owner::{find_legacy_msi_owner, Ownership};
use std::{env, path::PathBuf};

fn main() {
    let arguments = env::args_os().skip(1).collect::<Vec<_>>();
    let [path] = arguments.as_slice() else {
        eprintln!("Usage: legacy-msi-owner <executable>");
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
