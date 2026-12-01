//! Experimental fixed-name, user-bound authority record.
//!
//! A private, exclusively held file and a file flush are not proof of trusted
//! ancestry, directory durability, anti-replay, a writer barrier, or a safe
//! authority switch. This is not connected to production and does not grant
//! new-root writes. Any partial or conflicting record must be preserved.

use crate::{
    commit_recovery::DurableAuthorityRecord, journal::StageIdentity,
    leaf_guard::RelativeAuthorityFile, user_context::UserContext,
};
use sha2::{Digest, Sha256};
use std::io::{Read, Seek, SeekFrom, Write};

const MAGIC: &[u8; 8] = b"QMAUTH01";
const LEGACY_MAGIC: &[u8; 8] = b"QMLEGA01";
const BODY: usize = 8 + 16 + 32 + 8 + 16 + 32 + 32;
const LENGTH: usize = BODY + 32;
const LEGACY_BODY: usize = 8 + 16 + 32 + 8 + 16 + 1 + 1 + 64;
const LEGACY_LENGTH: usize = LEGACY_BODY + 32;
const MAX_LENGTH: usize = if LENGTH > LEGACY_LENGTH {
    LENGTH
} else {
    LEGACY_LENGTH
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum LegacyReason {
    WriterBarrierUnavailable = 1,
    LegacyCompatibilityRequired = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorityError {
    Invalid,
    Conflict,
    Changed,
    Io,
    Poisoned,
}

pub struct AuthorityStore<'a, 'u> {
    file: RelativeAuthorityFile<'a>,
    user: &'u UserContext,
    expected: Vec<u8>,
    poisoned: bool,
}

fn encoded(
    transaction: [u8; 16],
    user: [u8; 32],
    target: StageIdentity,
    content: [u8; 32],
    metadata: [u8; 32],
) -> Result<Vec<u8>, AuthorityError> {
    if transaction == [0; 16]
        || user == [0; 32]
        || target.id == [0; 16]
        || content == [0; 32]
        || metadata == [0; 32]
    {
        return Err(AuthorityError::Invalid);
    }
    let mut bytes = Vec::with_capacity(LENGTH);
    bytes.extend_from_slice(MAGIC);
    bytes.extend_from_slice(&transaction);
    bytes.extend_from_slice(&user);
    bytes.extend_from_slice(&target.volume.to_le_bytes());
    bytes.extend_from_slice(&target.id);
    bytes.extend_from_slice(&content);
    bytes.extend_from_slice(&metadata);
    bytes.extend_from_slice(&Sha256::digest(&bytes));
    Ok(bytes)
}

fn encoded_legacy(
    transaction: [u8; 16],
    user: [u8; 32],
    root: StageIdentity,
    version: &str,
    reason: LegacyReason,
) -> Result<Vec<u8>, AuthorityError> {
    if transaction == [0; 16]
        || user == [0; 32]
        || root.id == [0; 16]
        || version.is_empty()
        || version.len() > 64
        || semver::Version::parse(version).is_err()
    {
        return Err(AuthorityError::Invalid);
    }
    let mut bytes = Vec::with_capacity(LEGACY_LENGTH);
    bytes.extend_from_slice(LEGACY_MAGIC);
    bytes.extend_from_slice(&transaction);
    bytes.extend_from_slice(&user);
    bytes.extend_from_slice(&root.volume.to_le_bytes());
    bytes.extend_from_slice(&root.id);
    bytes.push(reason as u8);
    bytes.push(version.len() as u8);
    bytes.extend_from_slice(version.as_bytes());
    bytes.resize(LEGACY_BODY, 0);
    bytes.extend_from_slice(&Sha256::digest(&bytes));
    Ok(bytes)
}

fn validate_record(bytes: &[u8], user: [u8; 32]) -> Result<(), AuthorityError> {
    if bytes.len() == LEGACY_LENGTH && &bytes[..8] == LEGACY_MAGIC {
        let version_length = bytes[81] as usize;
        let version_end = 82 + version_length;
        let valid_reason = matches!(bytes[80], 1 | 2);
        if bytes[8..24] == [0; 16]
            || bytes[24..56] != user
            || bytes[64..80] == [0; 16]
            || !valid_reason
            || version_length == 0
            || version_length > 64
            || bytes[version_end..LEGACY_BODY]
                .iter()
                .any(|&byte| byte != 0)
            || std::str::from_utf8(&bytes[82..version_end])
                .ok()
                .and_then(|s| semver::Version::parse(s).ok())
                .is_none()
            || Sha256::digest(&bytes[..LEGACY_BODY]).as_slice() != &bytes[LEGACY_BODY..]
        {
            return Err(AuthorityError::Invalid);
        }
        return Ok(());
    }
    if bytes.len() != LENGTH
        || &bytes[..8] != MAGIC
        || bytes[8..24] == [0; 16]
        || bytes[24..56] != user
        || bytes[64..80] == [0; 16]
        || bytes[80..112] == [0; 32]
        || bytes[112..144] == [0; 32]
        || Sha256::digest(&bytes[..BODY]).as_slice() != &bytes[BODY..]
    {
        return Err(AuthorityError::Invalid);
    }
    Ok(())
}

fn read_bounded(file: &mut std::fs::File) -> Result<Vec<u8>, AuthorityError> {
    if file.metadata().map_err(|_| AuthorityError::Io)?.len() > MAX_LENGTH as u64 {
        return Err(AuthorityError::Invalid);
    }
    file.seek(SeekFrom::Start(0))
        .map_err(|_| AuthorityError::Io)?;
    let mut bytes = Vec::new();
    file.take((MAX_LENGTH + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| AuthorityError::Io)?;
    if bytes.len() > MAX_LENGTH {
        return Err(AuthorityError::Invalid);
    }
    Ok(bytes)
}

impl<'a, 'u> AuthorityStore<'a, 'u> {
    pub(crate) fn belongs_to(&self, user: &UserContext) -> bool {
        self.user.user_binding() == user.user_binding()
    }
    /// Use only a newly created file. An empty file left by an earlier failed
    /// attempt is uncertain and must be opened for recovery, not re-created.
    pub fn create(
        mut file: RelativeAuthorityFile<'a>,
        user: &'u UserContext,
    ) -> Result<Self, AuthorityError> {
        if !file.was_created() {
            return Err(AuthorityError::Invalid);
        }
        file.validate(user).map_err(|_| AuthorityError::Changed)?;
        if !read_bounded(file.file_mut())?.is_empty() {
            return Err(AuthorityError::Invalid);
        }
        file.validate(user).map_err(|_| AuthorityError::Changed)?;
        Ok(Self {
            file,
            user,
            expected: Vec::new(),
            poisoned: false,
        })
    }

    /// Only a complete, valid record for this user is accepted; no contents are
    /// repaired or overwritten when recovery fails.
    pub fn open(
        mut file: RelativeAuthorityFile<'a>,
        user: &'u UserContext,
    ) -> Result<Self, AuthorityError> {
        if file.was_created() {
            return Err(AuthorityError::Invalid);
        }
        file.validate(user).map_err(|_| AuthorityError::Changed)?;
        let expected = read_bounded(file.file_mut())?;
        validate_record(&expected, user.user_binding())?;
        file.validate(user).map_err(|_| AuthorityError::Changed)?;
        Ok(Self {
            file,
            user,
            expected,
            poisoned: false,
        })
    }

    fn check_unchanged(&mut self) -> Result<(), AuthorityError> {
        if self.poisoned {
            return Err(AuthorityError::Poisoned);
        }
        if self.file.validate(self.user).is_err() {
            self.poisoned = true;
            return Err(AuthorityError::Changed);
        }
        match read_bounded(self.file.file_mut()) {
            Ok(bytes) if bytes == self.expected && self.file.validate(self.user).is_ok() => Ok(()),
            Ok(_) => {
                self.poisoned = true;
                Err(AuthorityError::Changed)
            }
            Err(error) => {
                self.poisoned = true;
                Err(error)
            }
        }
    }

    /// Read-only preflight: compare against the exact transaction and data.
    pub fn matches(
        &mut self,
        transaction: [u8; 16],
        target: StageIdentity,
        content: [u8; 32],
        metadata: [u8; 32],
    ) -> Result<bool, AuthorityError> {
        let expected = encoded(
            transaction,
            self.user.user_binding(),
            target,
            content,
            metadata,
        )?;
        self.check_unchanged()?;
        Ok(self.expected == expected)
    }

    /// Match an exact applicable version and reason. This is not a write gate
    /// or evidence that concurrent legacy processes are safe.
    pub fn matches_legacy(
        &mut self,
        transaction: [u8; 16],
        root: StageIdentity,
        version: &str,
        reason: LegacyReason,
    ) -> Result<bool, AuthorityError> {
        let expected =
            encoded_legacy(transaction, self.user.user_binding(), root, version, reason)?;
        self.check_unchanged()?;
        Ok(self.expected == expected)
    }

    /// Write an immutable legacy-authority record. Existing new-authority or
    /// different legacy records are conflicts and are never overwritten.
    pub fn persist_legacy_authority_and_flush(
        &mut self,
        transaction: [u8; 16],
        root: StageIdentity,
        version: &str,
        reason: LegacyReason,
    ) -> Result<(), AuthorityError> {
        let bytes = encoded_legacy(transaction, self.user.user_binding(), root, version, reason)?;
        self.persist_encoded(bytes)
    }

    fn persist_encoded(&mut self, bytes: Vec<u8>) -> Result<(), AuthorityError> {
        self.check_unchanged()?;
        if !self.expected.is_empty() && self.expected != bytes {
            return Err(AuthorityError::Conflict);
        }
        let file = self.file.file_mut();
        let result = if self.expected.is_empty() {
            file.seek(SeekFrom::Start(0))
                .and_then(|_| file.write_all(&bytes))
                .and_then(|_| file.sync_all())
        } else {
            file.sync_all()
        };
        if result.is_err() {
            self.poisoned = true;
            return Err(AuthorityError::Io);
        }
        if self.file.validate(self.user).is_err() {
            self.poisoned = true;
            return Err(AuthorityError::Changed);
        }
        self.expected = bytes;
        self.check_unchanged()
    }
}

impl DurableAuthorityRecord for AuthorityStore<'_, '_> {
    type Error = AuthorityError;
    fn persist_new_authority_and_flush(
        &mut self,
        transaction: [u8; 16],
        user: [u8; 32],
        target: StageIdentity,
        content: [u8; 32],
        metadata: [u8; 32],
    ) -> Result<(), AuthorityError> {
        if user != self.user.user_binding() {
            return Err(AuthorityError::Invalid);
        }
        let bytes = encoded(transaction, user, target, content, metadata)?;
        self.persist_encoded(bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{leaf_guard::acquire_leaf_directory, user_context::current_user_context};
    use std::{fs, path::PathBuf};

    fn fixture() -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("quota-authority-test-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path).unwrap();
        path
    }
    fn identity() -> StageIdentity {
        StageIdentity {
            volume: 7,
            id: [3; 16],
        }
    }

    #[test]
    fn private_record_is_idempotent_user_bound_and_never_overwrites_conflicts() {
        let root = fixture();
        let user = current_user_context().unwrap();
        let other = UserContext::for_test([9; 32]);
        let parent = acquire_leaf_directory(&root).unwrap();
        assert!(parent.create_authority(&other).is_err());
        let file = parent.create_authority(&user).unwrap();
        let mut store = AuthorityStore::create(file, &user).unwrap();
        let binding = user.user_binding();
        assert!(!store
            .matches([1; 16], identity(), [4; 32], [5; 32])
            .unwrap());
        assert!(parent.create_authority(&user).is_err());
        store
            .persist_new_authority_and_flush([1; 16], binding, identity(), [4; 32], [5; 32])
            .unwrap();
        store
            .persist_new_authority_and_flush([1; 16], binding, identity(), [4; 32], [5; 32])
            .unwrap();
        assert!(store
            .matches([1; 16], identity(), [4; 32], [5; 32])
            .unwrap());
        assert_eq!(
            store.persist_new_authority_and_flush([2; 16], binding, identity(), [4; 32], [5; 32]),
            Err(AuthorityError::Conflict)
        );
        assert_eq!(
            store.persist_new_authority_and_flush([1; 16], binding, identity(), [6; 32], [5; 32]),
            Err(AuthorityError::Conflict)
        );
        assert_eq!(
            store.persist_new_authority_and_flush([1; 16], [0; 32], identity(), [4; 32], [5; 32]),
            Err(AuthorityError::Invalid)
        );
        drop(store);
        let path = root.join("quota-maestro-authority.record");
        let original = fs::read(&path).unwrap();
        assert_eq!(original.len(), LENGTH);
        assert!(parent.open_authority(&other).is_err());
        let mut reopened =
            AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).unwrap();
        assert!(reopened
            .matches([1; 16], identity(), [4; 32], [5; 32])
            .unwrap());
        assert!(!reopened
            .matches([2; 16], identity(), [4; 32], [5; 32])
            .unwrap());
        drop(reopened);
        assert_eq!(fs::read(&path).unwrap(), original);
        let stream = PathBuf::from(format!("{}:extra", path.display()));
        if fs::write(&stream, b"preserve stream").is_ok() {
            assert!(AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).is_err());
            assert_eq!(fs::read(&stream).unwrap(), b"preserve stream");
            assert_eq!(fs::read(&path).unwrap(), original);
            fs::remove_file(&stream).unwrap();
        }
        for length in [1, BODY, LENGTH - 1] {
            fs::write(&path, &original[..length]).unwrap();
            assert!(AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).is_err());
            assert_eq!(fs::read(&path).unwrap(), original[..length]);
        }
        let mut corrupted = original.clone();
        corrupted[90] ^= 1;
        fs::write(&path, &corrupted).unwrap();
        assert!(AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).is_err());
        assert_eq!(fs::read(&path).unwrap(), corrupted);
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn interrupted_empty_record_is_not_reinitialized() {
        let root = fixture();
        let user = current_user_context().unwrap();
        let parent = acquire_leaf_directory(&root).unwrap();
        drop(parent.create_authority(&user).unwrap());
        assert!(AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).is_err());
        assert!(parent.create_authority(&user).is_err());
        let path = root.join("quota-maestro-authority.record");
        assert!(fs::read(&path).unwrap().is_empty());
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn legacy_authority_is_versioned_and_cannot_overwrite_new_authority() {
        let root = fixture();
        let user = current_user_context().unwrap();
        let parent = acquire_leaf_directory(&root).unwrap();
        let mut store =
            AuthorityStore::create(parent.create_authority(&user).unwrap(), &user).unwrap();
        let reason = LegacyReason::WriterBarrierUnavailable;
        assert_eq!(
            store.persist_legacy_authority_and_flush([1; 16], identity(), "not-a-version", reason),
            Err(AuthorityError::Invalid)
        );
        store
            .persist_legacy_authority_and_flush([1; 16], identity(), "1.11.3-preview.1", reason)
            .unwrap();
        store
            .persist_legacy_authority_and_flush([1; 16], identity(), "1.11.3-preview.1", reason)
            .unwrap();
        assert!(store
            .matches_legacy([1; 16], identity(), "1.11.3-preview.1", reason)
            .unwrap());
        assert!(!store
            .matches_legacy([1; 16], identity(), "1.11.3", reason)
            .unwrap());
        assert_eq!(
            store.persist_legacy_authority_and_flush([1; 16], identity(), "1.11.3", reason),
            Err(AuthorityError::Conflict)
        );
        assert_eq!(
            store.persist_legacy_authority_and_flush(
                [1; 16],
                identity(),
                "1.11.3-preview.1",
                LegacyReason::LegacyCompatibilityRequired
            ),
            Err(AuthorityError::Conflict)
        );
        assert_eq!(
            store.persist_new_authority_and_flush(
                [1; 16],
                user.user_binding(),
                identity(),
                [4; 32],
                [5; 32]
            ),
            Err(AuthorityError::Conflict)
        );
        drop(store);
        let path = root.join("quota-maestro-authority.record");
        let original = fs::read(&path).unwrap();
        assert_eq!(original.len(), LEGACY_LENGTH);
        let mut store = AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).unwrap();
        assert!(store
            .matches_legacy([1; 16], identity(), "1.11.3-preview.1", reason)
            .unwrap());
        drop(store);
        assert_eq!(fs::read(&path).unwrap(), original);
        let mut damaged = original.clone();
        damaged[80] = 99;
        let checksum = Sha256::digest(&damaged[..LEGACY_BODY]);
        damaged[LEGACY_BODY..].copy_from_slice(&checksum);
        fs::write(&path, &damaged).unwrap();
        assert!(AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).is_err());
        assert_eq!(fs::read(&path).unwrap(), damaged);
        let mut oversized_version = original.clone();
        oversized_version[81] = 65;
        let checksum = Sha256::digest(&oversized_version[..LEGACY_BODY]);
        oversized_version[LEGACY_BODY..].copy_from_slice(&checksum);
        fs::write(&path, &oversized_version).unwrap();
        assert!(AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).is_err());
        assert_eq!(fs::read(&path).unwrap(), oversized_version);
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();

        let root = fixture();
        let parent = acquire_leaf_directory(&root).unwrap();
        let mut store =
            AuthorityStore::create(parent.create_authority(&user).unwrap(), &user).unwrap();
        store
            .persist_new_authority_and_flush(
                [1; 16],
                user.user_binding(),
                identity(),
                [4; 32],
                [5; 32],
            )
            .unwrap();
        assert_eq!(
            store.persist_legacy_authority_and_flush([1; 16], identity(), "1.11.3", reason),
            Err(AuthorityError::Conflict)
        );
        drop(store);
        drop(parent);
        fs::remove_file(root.join("quota-maestro-authority.record")).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn hardlink_added_while_open_blocks_writing_when_supported() {
        let root = fixture();
        let user = current_user_context().unwrap();
        let parent = acquire_leaf_directory(&root).unwrap();
        let mut store =
            AuthorityStore::create(parent.create_authority(&user).unwrap(), &user).unwrap();
        let path = root.join("quota-maestro-authority.record");
        let alias = root.join("alias");
        if fs::hard_link(&path, &alias).is_ok() {
            assert_eq!(
                store.persist_new_authority_and_flush(
                    [1; 16],
                    user.user_binding(),
                    identity(),
                    [4; 32],
                    [5; 32]
                ),
                Err(AuthorityError::Changed)
            );
            assert_eq!(
                store.matches([1; 16], identity(), [4; 32], [5; 32]),
                Err(AuthorityError::Poisoned)
            );
            drop(store);
            assert!(fs::read(&path).unwrap().is_empty());
            fs::remove_file(alias).unwrap();
        } else {
            drop(store);
        }
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }
}
