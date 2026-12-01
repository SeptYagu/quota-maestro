use agent_bridge::{check_legacy_root, LegacyRootError, LegacyWriteGuard};
use std::{
    fs,
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

#[test]
fn unknown_new_root_is_refused_without_changing_either_root() {
    let name = format!(
        "quota-root-check-{}-{}",
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    );
    let base = std::env::temp_dir().join(name);
    fs::create_dir(&base).unwrap();
    let legacy = base.join("CodexUsageOverlay");
    let target = base.join("QuotaMaestro");
    assert_eq!(check_legacy_root(&legacy), Ok(()));
    let guard = LegacyWriteGuard::new(legacy.clone());
    assert_eq!(guard.check(), Ok(()));
    assert!(!guard.claim_warning());
    assert_eq!(
        check_legacy_root(Path::new("relative")),
        Err(LegacyRootError::Indeterminate)
    );
    let parent_file = base.join("not-a-directory");
    fs::write(&parent_file, b"fixture").unwrap();
    assert_eq!(
        check_legacy_root(&parent_file.join("legacy")),
        Err(LegacyRootError::Indeterminate)
    );
    fs::remove_file(parent_file).unwrap();
    fs::create_dir(&legacy).unwrap();
    fs::create_dir(&target).unwrap();
    fs::write(legacy.join("keep"), b"old fixture").unwrap();
    fs::write(target.join("keep"), b"new fixture").unwrap();
    assert_eq!(
        check_legacy_root(&legacy),
        Err(LegacyRootError::NewRootPresent)
    );
    assert!(guard.check().is_err());
    assert!(guard.claim_warning());
    assert!(!guard.claim_warning());
    assert_eq!(fs::read(legacy.join("keep")).unwrap(), b"old fixture");
    assert_eq!(fs::read(target.join("keep")).unwrap(), b"new fixture");
    fs::remove_file(legacy.join("keep")).unwrap();
    fs::remove_file(target.join("keep")).unwrap();
    fs::remove_dir(legacy).unwrap();
    fs::remove_dir(&target).unwrap();
    // An observed conflict stays latched even if the target disappears.
    assert!(guard.check().is_err());
    fs::write(&target, b"unexpected file").unwrap();
    assert_eq!(
        check_legacy_root(&base.join("CodexUsageOverlay")),
        Err(LegacyRootError::NewRootPresent)
    );
    assert_eq!(fs::read(&target).unwrap(), b"unexpected file");
    fs::remove_file(target).unwrap();
    fs::remove_dir(base).unwrap();
}
