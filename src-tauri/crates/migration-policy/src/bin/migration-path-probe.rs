//! Diagnostic only: observe directory rename semantics on disposable runners.
//! It is not a path guard and makes no production safety assertion.

#[cfg(windows)]
fn run() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, ffi::OsStr, fs, os::windows::ffi::OsStrExt, path::Path};
    use windows::{
        core::PCWSTR,
        Win32::{
            Foundation::CloseHandle,
            Storage::FileSystem::{
                CreateFileW, DELETE, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
                FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
            },
        },
    };

    if env::var("GITHUB_ACTIONS").as_deref() != Ok("true")
        || env::var("RUNNER_ENVIRONMENT").as_deref() != Ok("github-hosted")
    {
        return Err("This diagnostic requires a disposable GitHub-hosted runner".into());
    }
    let base = env::var_os("RUNNER_TEMP").ok_or("Missing runner temp path")?;
    let root = Path::new(&base).join(format!("qm-path-semantics-{}", std::process::id()));
    fs::create_dir(&root)?;
    let absolute_root = fs::canonicalize(&root)?;
    let volume_root = root.ancestors().last().ok_or("Missing volume root")?;
    let volume_wide: Vec<u16> = volume_root
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    match unsafe {
        CreateFileW(
            PCWSTR(volume_wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0 | DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    } {
        Ok(handle) => {
            let _ = unsafe { CloseHandle(handle) };
            println!("volume-root DELETE handle: available");
        }
        Err(error) => println!(
            "volume-root DELETE handle: unavailable ({:?})",
            error.code()
        ),
    }
    for (name, access) in [
        ("attributes-only", FILE_READ_ATTRIBUTES.0),
        ("attributes-and-delete", FILE_READ_ATTRIBUTES.0 | DELETE.0),
    ] {
        let source = root.join(name);
        let destination = root.join(format!("{name}-renamed"));
        if fs::canonicalize(source.parent().ok_or("Missing source parent")?)? != absolute_root
            || fs::canonicalize(destination.parent().ok_or("Missing destination parent")?)?
                != absolute_root
        {
            return Err("Diagnostic path escaped its own fixture".into());
        }
        fs::create_dir(&source)?;
        let wide: Vec<u16> = source.as_os_str().encode_wide().chain(Some(0)).collect();
        let handle = unsafe {
            CreateFileW(
                PCWSTR(wide.as_ptr()),
                access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
                None,
            )
        }?;
        let result = fs::rename(&source, &destination);
        let _ = unsafe { CloseHandle(handle) };
        match result {
            Ok(()) => println!("directory rename {name}: allowed"),
            Err(error) => println!(
                "directory rename {name}: blocked (OS code {:?})",
                error.raw_os_error()
            ),
        }
    }
    // A protected leaf does not automatically prove its parent path stable.
    let parent = root.join("ancestor");
    let moved_parent = root.join("ancestor-renamed");
    if fs::canonicalize(parent.parent().ok_or("Missing ancestor parent")?)? != absolute_root
        || fs::canonicalize(moved_parent.parent().ok_or("Missing destination parent")?)?
            != absolute_root
    {
        return Err("Ancestor diagnostic escaped its own fixture".into());
    }
    fs::create_dir(&parent)?;
    let leaf = parent.join("leaf");
    fs::create_dir(&leaf)?;
    let leaf_wide: Vec<u16> = leaf.as_os_str().encode_wide().chain(Some(0)).collect();
    let leaf_handle = unsafe {
        CreateFileW(
            PCWSTR(leaf_wide.as_ptr()),
            FILE_READ_ATTRIBUTES.0 | DELETE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            None,
        )
    }?;
    let ancestor_result = fs::rename(&parent, &moved_parent);
    let _ = unsafe { CloseHandle(leaf_handle) };
    match ancestor_result {
        Ok(()) => println!("ancestor rename while leaf locked: allowed"),
        Err(error) => println!(
            "ancestor rename while leaf locked: blocked (OS code {:?})",
            error.raw_os_error()
        ),
    }
    let reference_path = root.join("readonly-reference");
    let reference_moved = root.join("readonly-reference-moved");
    if fs::canonicalize(reference_path.parent().ok_or("Missing reference parent")?)?
        != absolute_root
        || fs::canonicalize(
            reference_moved
                .parent()
                .ok_or("Missing destination parent")?,
        )? != absolute_root
    {
        return Err("Reference rename escaped its own fixture".into());
    }
    fs::create_dir(&reference_path)?;
    let root_lease = migration_policy::leaf_guard::acquire_leaf_directory(&root)
        .map_err(|error| format!("Could not open reference fixture parent: {error:?}"))?;
    let reference = root_lease
        .open_child_reference(OsStr::new("readonly-reference"))
        .map_err(|error| format!("Could not open read-only reference: {error:?}"))?;
    match fs::rename(&reference_path, &reference_moved) {
        Ok(()) => println!("rename while read-only child reference held: allowed"),
        Err(error) => println!(
            "rename while read-only child reference held: blocked (OS code {:?})",
            error.raw_os_error()
        ),
    }
    drop(reference);
    drop(root_lease);
    let target = root.join("reparse-target");
    let link = root.join("reparse-link");
    if fs::canonicalize(target.parent().ok_or("Missing target parent")?)? != absolute_root
        || fs::canonicalize(link.parent().ok_or("Missing link parent")?)? != absolute_root
    {
        return Err("Diagnostic reparse path escaped its own fixture".into());
    }
    fs::create_dir(&target)?;
    match std::os::windows::fs::symlink_dir(&target, &link) {
        Ok(()) => {
            match migration_policy::leaf_guard::acquire_leaf_directory(&link) {
                Err(migration_policy::leaf_guard::LeafError::ReparsePoint) => {
                    println!("leaf reparse point: rejected")
                }
                Err(error) => return Err(format!("Leaf reparse test returned {error:?}").into()),
                Ok(_) => return Err("Leaf reparse point was accepted".into()),
            }
            let root_lease = migration_policy::leaf_guard::acquire_leaf_directory(&root)
                .map_err(|error| format!("Could not acquire diagnostic parent: {error:?}"))?;
            let target_lease = root_lease
                .open_child(OsStr::new("reparse-target"))
                .map_err(|error| {
                    format!("Could not open diagnostic child relative to parent: {error:?}")
                })?;
            drop(target_lease);
            match root_lease.open_child(OsStr::new("reparse-link")) {
                Err(_) => println!("relative reparse point: rejected"),
                Ok(_) => return Err("Relative reparse point was accepted".into()),
            }
            println!("relative ordinary directory: opened from held parent");
        }
        Err(error) => println!(
            "leaf reparse test unavailable (OS code {:?})",
            error.raw_os_error()
        ),
    }
    // The runner is disposable; no cleanup or user process is touched.
    Ok(())
}

#[cfg(windows)]
fn main() {
    if let Err(error) = run() {
        eprintln!("Path semantics diagnostic failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("Path semantics diagnostic requires Windows");
    std::process::exit(1);
}
