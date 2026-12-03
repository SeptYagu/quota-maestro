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
    let user = migration_policy::user_context::current_user_context()
        .map_err(|error| format!("Could not get fixture process context: {error:?}"))?;
    let hard_root = root.join("journal-hardlink");
    fs::create_dir(&hard_root)?;
    let original = hard_root.join("original");
    let journal = hard_root.join("quota-maestro-migration.journal");
    fs::write(&original, b"synthetic fixture")?;
    fs::hard_link(&original, &journal)?;
    let parent = migration_policy::leaf_guard::acquire_leaf_directory(&hard_root)
        .map_err(|error| format!("Could not open hardlink fixture: {error:?}"))?;
    if !matches!(
        parent.open_journal(&user),
        Err(migration_policy::leaf_guard::LeafError::MultipleLinks)
    ) {
        return Err("Journal hard link was not rejected".into());
    }
    if parent.create_journal(&user).is_ok() || fs::read(&original)? != b"synthetic fixture" {
        return Err("Existing hard-linked file was changed".into());
    }
    drop(parent);
    println!("relative journal hard link: rejected and target preserved");

    let symlink_root = root.join("journal-symlink");
    fs::create_dir(&symlink_root)?;
    let original = symlink_root.join("original");
    let journal = symlink_root.join("quota-maestro-migration.journal");
    fs::write(&original, b"synthetic fixture")?;
    match std::os::windows::fs::symlink_file(&original, &journal) {
        Ok(()) => {
            let parent = migration_policy::leaf_guard::acquire_leaf_directory(&symlink_root)
                .map_err(|error| format!("Could not open symlink fixture: {error:?}"))?;
            if parent.open_journal(&user).is_ok() || parent.create_journal(&user).is_ok() {
                return Err("Journal file symlink was accepted".into());
            }
            if fs::read(&original)? != b"synthetic fixture" {
                return Err("Journal symlink target changed".into());
            }
            println!("relative journal file symlink: rejected and target preserved");
        }
        Err(error) => println!(
            "journal file symlink test unavailable (OS code {:?})",
            error.raw_os_error()
        ),
    }
    let held_root = root.join("journal-held");
    fs::create_dir(&held_root)?;
    let journal = held_root.join("quota-maestro-migration.journal");
    let alias = held_root.join("alias");
    let moved = held_root.join("renamed");
    let held_parent = fs::canonicalize(&held_root)?;
    for path in [&journal, &alias, &moved] {
        if fs::canonicalize(path.parent().ok_or("Missing journal fixture parent")?)? != held_parent
        {
            return Err("Journal diagnostic escaped its fixture".into());
        }
    }
    let parent = migration_policy::leaf_guard::acquire_leaf_directory(&held_root)
        .map_err(|error| format!("Could not open journal fixture: {error:?}"))?;
    let file = parent
        .create_journal(&user)
        .map_err(|error| format!("Could not create journal fixture: {error:?}"))?;
    let first = migration_policy::journal::Journal::new_for_user(
        &user,
        migration_policy::journal::Origin::Fresh,
    )
    .map_err(|error| format!("Could not create fixture record: {error:?}"))?;
    let mut log = migration_policy::journal_log::JournalLog::initialize(file, &user, first)
        .map_err(|error| format!("Could not initialize fixture journal: {error:?}"))?;
    match fs::hard_link(&journal, &alias) {
        Ok(()) => {
            println!("hard link while journal handle held: allowed");
            if !matches!(
                log.advance(migration_policy::journal::Phase::Staged),
                Err(migration_policy::journal_log::LogError::Changed)
            ) {
                return Err("Journal did not stop after its link count changed".into());
            }
            println!("journal transition after hard link: rejected");
        }
        Err(error) => println!(
            "hard link while journal handle held: blocked (OS code {:?})",
            error.raw_os_error()
        ),
    }
    match fs::rename(&journal, &moved) {
        Ok(()) => println!("rename while journal handle held: allowed"),
        Err(error) => println!(
            "rename while journal handle held: blocked (OS code {:?})",
            error.raw_os_error()
        ),
    }
    drop(log);
    drop(parent);

    let copy_source = root.join("copy-source");
    let copy_target = root.join("copy-target");
    fs::create_dir(&copy_source)?;
    fs::create_dir(&copy_target)?;
    fs::write(copy_source.join("sample"), b"synthetic file contents")?;
    let source_parent = migration_policy::leaf_guard::acquire_leaf_directory(&copy_source)
        .map_err(|error| format!("Could not open source fixture: {error:?}"))?;
    let target_parent = migration_policy::leaf_guard::acquire_leaf_directory(&copy_target)
        .map_err(|error| format!("Could not open staging fixture: {error:?}"))?;
    let mut source =
        migration_policy::stage_file::open_source(&source_parent, OsStr::new("sample"))
            .map_err(|error| format!("Could not open fixture source: {error:?}"))?;
    let mut stage =
        migration_policy::stage_file::create_stage(&target_parent, OsStr::new("sample"))
            .map_err(|error| format!("Could not create staging fixture: {error:?}"))?;
    let receipt = migration_policy::stage_file::copy_verified(&mut source, &mut stage, 4096)
        .map_err(|error| format!("Could not verify fixture copy: {error:?}"))?;
    if receipt.size() != b"synthetic file contents".len() as u64 {
        return Err("Fixture copy had an incorrect length".into());
    }
    drop(stage);
    drop(source);
    if fs::read(copy_target.join("sample"))? != b"synthetic file contents" {
        return Err("Fixture copy changed content".into());
    }
    println!("relative staging copy: verified synthetic content");

    let stream_file = copy_source.join("with-stream");
    fs::write(&stream_file, b"synthetic main stream")?;
    let stream_path = format!("{}:fixture", stream_file.display());
    match fs::write(&stream_path, b"synthetic extra stream") {
        Ok(()) => {
            if !matches!(
                migration_policy::stage_file::open_source(
                    &source_parent,
                    OsStr::new("with-stream")
                ),
                Err(migration_policy::stage_file::StageError::UnsupportedMetadata)
            ) {
                return Err("Source with an alternate stream was accepted".into());
            }
            if fs::read(&stream_path)? != b"synthetic extra stream" {
                return Err("Source alternate stream changed".into());
            }
            println!("staging source with alternate stream: rejected and preserved");
        }
        Err(error) => println!(
            "staging alternate stream test unavailable (OS code {:?})",
            error.raw_os_error()
        ),
    }
    drop(target_parent);
    drop(source_parent);

    let tree = root.join("inventory-tree");
    fs::create_dir(&tree)?;
    fs::create_dir(tree.join("empty"))?;
    fs::create_dir(tree.join("nested"))?;
    fs::write(tree.join("unknown.bin"), b"fixture")?;
    fs::write(tree.join("nested").join("child"), b"fixture")?;
    let mut tree_handle = migration_policy::leaf_guard::acquire_leaf_directory(&tree)
        .map_err(|error| format!("Could not open inventory fixture: {error:?}"))?;
    let limits = migration_policy::directory_inventory::Limits {
        entries: 100,
        depth: 8,
        path_units: 4096,
    };
    let inventory = migration_policy::directory_inventory::inventory_tree(&mut tree_handle, limits)
        .map_err(|error| format!("Could not inventory fixture: {error:?}"))?;
    if inventory.entries().len() != 4 {
        return Err("Inventory did not include the fixture files and directories".into());
    }
    println!("relative directory inventory: included unknown files and empty directories");
    drop(tree_handle);

    let stream_dir = root.join("inventory-stream");
    fs::create_dir(&stream_dir)?;
    let stream = format!("{}:fixture", stream_dir.display());
    match fs::write(&stream, b"synthetic directory stream") {
        Ok(()) => {
            let mut handle = migration_policy::leaf_guard::acquire_leaf_directory(&stream_dir)
                .map_err(|error| format!("Could not open directory stream fixture: {error:?}"))?;
            if !matches!(
                migration_policy::directory_inventory::inventory_tree(&mut handle, limits),
                Err(migration_policy::directory_inventory::InventoryError::Unsupported)
            ) {
                return Err("Directory with an alternate stream was accepted".into());
            }
            drop(handle);
            if fs::read(&stream)? != b"synthetic directory stream" {
                return Err("Directory stream changed".into());
            }
            println!("directory inventory alternate stream: rejected and preserved");
        }
        Err(error) => println!(
            "directory alternate stream test unavailable (OS code {:?})",
            error.raw_os_error()
        ),
    }
    let link_dir = root.join("inventory-link");
    fs::create_dir(&link_dir)?;
    let link_target = link_dir.join("target");
    let link = link_dir.join("link");
    fs::create_dir(&link_target)?;
    match std::os::windows::fs::symlink_dir(&link_target, &link) {
        Ok(()) => {
            let mut handle = migration_policy::leaf_guard::acquire_leaf_directory(&link_dir)
                .map_err(|error| format!("Could not open directory link fixture: {error:?}"))?;
            if !matches!(
                migration_policy::directory_inventory::inventory_tree(&mut handle, limits),
                Err(migration_policy::directory_inventory::InventoryError::Unsupported)
            ) {
                return Err("Inventory accepted a directory link".into());
            }
            println!("directory inventory reparse point: rejected");
        }
        Err(error) => println!(
            "directory inventory link test unavailable (OS code {:?})",
            error.raw_os_error()
        ),
    }

    struct ProbeBarrier {
        binding: [u8; 32],
        calls: std::cell::Cell<usize>,
        stop_after: Option<usize>,
    }
    impl migration_policy::gate::BarrierEvidence for ProbeBarrier {
        fn is_held(&self) -> bool {
            let calls = self.calls.get() + 1;
            self.calls.set(calls);
            self.stop_after.is_none_or(|limit| calls <= limit)
        }
        fn generation(&self) -> u64 {
            1
        }
        fn old_baseline_unchanged(&self) -> bool {
            true
        }
        fn current_user_matches(&self, binding: [u8; 32]) -> bool {
            binding == self.binding
        }
    }
    let tree_source = root.join("whole-tree-source");
    let tree_parent = root.join("whole-tree-parent");
    fs::create_dir(&tree_source)?;
    fs::create_dir(&tree_parent)?;
    fs::create_dir(tree_source.join("nested"))?;
    fs::create_dir(tree_source.join("nested").join("empty"))?;
    fs::write(tree_source.join("unknown"), b"fixture content")?;
    let user = migration_policy::user_context::current_user_context()
        .map_err(|error| format!("Could not get fixture process context: {error:?}"))?;
    let journal = migration_policy::journal::Journal::new_for_user(
        &user,
        migration_policy::journal::Origin::Legacy,
    )
    .map_err(|error| format!("Could not create fixture journal: {error:?}"))?;
    let barrier = ProbeBarrier {
        binding: user.user_binding(),
        calls: std::cell::Cell::new(0),
        stop_after: None,
    };
    let mut source = migration_policy::leaf_guard::acquire_leaf_directory(&tree_source)
        .map_err(|error| format!("Could not open tree source: {error:?}"))?;
    let parent = migration_policy::leaf_guard::acquire_leaf_directory(&tree_parent)
        .map_err(|error| format!("Could not open tree parent: {error:?}"))?;
    let staged = migration_policy::stage_tree::stage_tree(
        &mut source,
        &parent,
        &user,
        &journal,
        &barrier,
        limits,
        4096,
        4096,
    )
    .map_err(|error| format!("Could not stage synthetic tree: {error:?}"))?;
    if staged.file_count() != 1 || staged.byte_count() != 15 {
        return Err("Synthetic tree receipt mismatch".into());
    }
    let staged_path = tree_parent.join(staged.directory_name());
    drop(staged);
    if fs::read(staged_path.join("unknown"))? != b"fixture content"
        || !staged_path.join("nested").join("empty").is_dir()
    {
        return Err("Synthetic tree content or empty directory missing".into());
    }
    println!("tree staging: verified unknown file and empty directory");
    let second_journal = migration_policy::journal::Journal::new_for_user(
        &user,
        migration_policy::journal::Origin::Legacy,
    )
    .map_err(|error| format!("Could not create interruption journal: {error:?}"))?;
    let stopping = ProbeBarrier {
        binding: user.user_binding(),
        calls: std::cell::Cell::new(0),
        stop_after: Some(4),
    };
    if !matches!(
        migration_policy::stage_tree::stage_tree(
            &mut source,
            &parent,
            &user,
            &second_journal,
            &stopping,
            limits,
            4096,
            4096
        ),
        Err(migration_policy::stage_tree::TreeStageError::BarrierLost)
    ) {
        return Err("Tree staging did not stop after the fixture barrier was lost".into());
    }
    if fs::read(tree_source.join("unknown"))? != b"fixture content" {
        return Err("Fixture source changed after barrier loss".into());
    }
    println!("tree staging barrier loss: stopped and source preserved");
    drop(parent);
    drop(source);

    let create_dir = root.join("create-link-fixture");
    fs::create_dir(&create_dir)?;
    let absent_target = create_dir.join("absent-target");
    let link = create_dir.join("link");
    match std::os::windows::fs::symlink_dir(&absent_target, &link) {
        Ok(()) => {
            let parent = migration_policy::leaf_guard::acquire_leaf_directory(&create_dir)
                .map_err(|error| format!("Could not open create-link fixture: {error:?}"))?;
            if parent.create_child(OsStr::new("link")).is_ok() || absent_target.exists() {
                return Err("Directory creation followed an existing symlink".into());
            }
            println!("relative directory creation through symlink: rejected");
        }
        Err(error) => println!(
            "create-directory link test unavailable (OS code {:?})",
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
