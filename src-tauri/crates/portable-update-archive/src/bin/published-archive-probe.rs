//! Only for a previously verified archive on a disposable hosted runner.
use std::{env, fs, path::PathBuf};

fn run() -> Result<(), Box<dyn std::error::Error>> {
    if env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Err("A disposable GitHub-hosted runner is required".into());
    }
    let temp = fs::canonicalize(env::var_os("RUNNER_TEMP").ok_or("Missing runner temp")?)?;
    let input = fs::canonicalize(PathBuf::from(
        env::args_os().nth(1).ok_or("Missing archive")?,
    ))?;
    if !input.starts_with(&temp) || !input.is_file() {
        return Err("Archive must be a file inside runner temp".into());
    }
    let staging = temp.join(format!("qm-archive-probe-{}", std::process::id()));
    fs::create_dir(&staging)?;
    portable_update_archive::stage(&fs::read(input)?, &staging).map_err(std::io::Error::other)?;
    for name in [
        portable_update_archive::PORTABLE_APP,
        portable_update_archive::PORTABLE_HELPER,
    ] {
        if fs::metadata(staging.join(name))?.len() == 0 {
            return Err("Staged executable is empty".into());
        }
    }
    println!("PASS: verified historical archive staged for the published helper");
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("Published archive diagnostic failed: {error}");
        std::process::exit(1);
    }
}
