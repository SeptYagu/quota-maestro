//! ACL diagnostic on a disposable hosted runner; no production paths.

#[cfg(windows)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use migration_policy::leaf_guard::{acquire_leaf_directory, acquire_volume_anchor};
    use std::{
        env,
        ffi::OsStr,
        fs,
        path::{Component, PathBuf, Prefix},
    };
    if env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Err("This diagnostic requires a disposable GitHub-hosted runner".into());
    }
    let temp = PathBuf::from(env::var_os("RUNNER_TEMP").ok_or("Missing runner temp")?);
    let root = PathBuf::from(env::args_os().nth(1).ok_or("Missing fixture")?);
    if !fs::canonicalize(&root)?.starts_with(fs::canonicalize(&temp)?) {
        return Err("Fixture is outside runner temp".into());
    }
    let mut parts = root.components();
    let drive = match parts.next() {
        Some(Component::Prefix(prefix)) => match prefix.kind() {
            Prefix::Disk(value) => value as char,
            _ => return Err("Unsupported fixture volume".into()),
        },
        _ => return Err("Fixture is not absolute".into()),
    };
    if !matches!(parts.next(), Some(Component::RootDir)) {
        return Err("Fixture has no volume root".into());
    }
    let components: Vec<_> = parts
        .map(|part| match part {
            Component::Normal(value) => Ok(value),
            _ => Err("Invalid fixture component"),
        })
        .collect::<Result<_, _>>()?;
    fn walk(
        reference: &migration_policy::leaf_guard::DirectoryReference<'_>,
        rest: &[&OsStr],
    ) -> Result<(), Box<dyn std::error::Error>> {
        if let Some((first, tail)) = rest.split_first() {
            let child = reference
                .open_child_reference(first)
                .map_err(|error| format!("Could not open fixture ancestor: {error:?}"))?;
            walk(&child, tail)?;
        }
        Ok(())
    }
    let (first, rest) = components
        .split_first()
        .ok_or("Fixture cannot be a volume root")?;
    let anchor = acquire_volume_anchor(drive)
        .map_err(|error| format!("Could not open volume anchor: {error:?}"))?;
    let first_ref = anchor
        .open_child_reference(first)
        .map_err(|error| format!("Could not open first fixture ancestor: {error:?}"))?;
    walk(&first_ref, rest)?;
    println!("PASS: volume anchor and relative ancestor references opened the fixture");
    let parent = acquire_leaf_directory(&root)
        .map_err(|error| format!("Could not open fixture parent: {error:?}"))?;
    let reference = parent
        .open_child_reference(OsStr::new("restricted"))
        .map_err(|error| format!("Read-only child reference failed: {error:?}"))?;
    drop(reference);
    if parent.open_child(OsStr::new("restricted")).is_ok() {
        return Err("The fixture did not deny the protected DELETE handle".into());
    }
    println!("PASS: read-only child opened while DELETE-protected child was denied");
    Ok(())
}

#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        eprintln!("Reference diagnostic failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Reference diagnostic requires Windows");
    std::process::exit(1);
}
