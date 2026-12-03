//! Append-only, user-bound transaction journal on a relative file lease.
//!
//! This is not a production migration gate. The caller must establish file
//! parent directory and user trust, storage durability,
//! anti-rollback evidence and the old-writer barrier. A successful file flush
//! alone does not establish durable directory creation or survive every power
//! failure. A complete older prefix can be replayed without detection.

use crate::{
    gate::DurableWriteMarker,
    journal::{Journal, Phase, StageIdentity},
    leaf_guard::RelativeJournalFile,
    user_context::UserContext,
};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
};

const MAGIC: &[u8; 8] = b"QMJRNL01";
const MAX_RECORD: usize = 4096;
const MAX_RECORDS: usize = 7;
const MAX_LOG: usize = MAGIC.len() + MAX_RECORDS * (4 + MAX_RECORD);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogError {
    Io,
    Invalid,
    Changed,
    Poisoned,
    InvalidTransition,
}

/// The parent directory's identity, ACL, ancestry and durability remain the
/// caller's responsibility; the file lease is retained for this log's life.
pub struct JournalLog<'a> {
    file: Storage<'a>,
    user: &'a UserContext,
    current: Journal,
    expected: Vec<u8>,
    poisoned: bool,
}

enum Storage<'a> {
    Relative(RelativeJournalFile<'a>),
    #[cfg(test)]
    Unchecked(File),
}

impl Storage<'_> {
    fn file_mut(&mut self) -> &mut File {
        match self {
            Self::Relative(file) => file.file_mut(),
            #[cfg(test)]
            Self::Unchecked(file) => file,
        }
    }

    fn validate(&self, user: &UserContext) -> Result<(), LogError> {
        match self {
            Self::Relative(file) => file.validate(user).map_err(|_| LogError::Changed),
            #[cfg(test)]
            Self::Unchecked(_) => Ok(()),
        }
    }
}

fn read_bounded(file: &mut File) -> Result<Vec<u8>, LogError> {
    let metadata = file.metadata().map_err(|_| LogError::Io)?;
    if !metadata.is_file() || metadata.len() > MAX_LOG as u64 {
        return Err(LogError::Invalid);
    }
    file.seek(SeekFrom::Start(0)).map_err(|_| LogError::Io)?;
    let mut bytes = Vec::new();
    file.take((MAX_LOG + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| LogError::Io)?;
    if bytes.len() > MAX_LOG {
        return Err(LogError::Invalid);
    }
    Ok(bytes)
}

fn frame(journal: &Journal) -> Result<Vec<u8>, LogError> {
    let bytes = journal.encode().map_err(|_| LogError::Invalid)?;
    if bytes.is_empty() || bytes.len() > MAX_RECORD {
        return Err(LogError::Invalid);
    }
    let mut frame = Vec::with_capacity(4 + bytes.len());
    frame.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    frame.extend_from_slice(&bytes);
    Ok(frame)
}

fn decode(bytes: &[u8], user: &UserContext) -> Result<Journal, LogError> {
    if !bytes.starts_with(MAGIC) || bytes.len() > MAX_LOG {
        return Err(LogError::Invalid);
    }
    let mut offset = MAGIC.len();
    let mut count = 0;
    let mut previous: Option<Journal> = None;
    while offset < bytes.len() {
        let length_end = offset.checked_add(4).ok_or(LogError::Invalid)?;
        let length_bytes: [u8; 4] = bytes
            .get(offset..length_end)
            .ok_or(LogError::Invalid)?
            .try_into()
            .map_err(|_| LogError::Invalid)?;
        let length = u32::from_le_bytes(length_bytes) as usize;
        if length == 0 || length > MAX_RECORD || count == MAX_RECORDS {
            return Err(LogError::Invalid);
        }
        let end = length_end.checked_add(length).ok_or(LogError::Invalid)?;
        let record =
            Journal::decode_for_user(bytes.get(length_end..end).ok_or(LogError::Invalid)?, user)
                .map_err(|_| LogError::Invalid)?;
        match &previous {
            None if record.phase() == Phase::Discovered && record.sequence() == 1 => {}
            Some(prior)
                if prior.advance(record.phase()).ok().as_ref() == Some(&record)
                    || (record.phase() == Phase::Staged
                        && record.stage_identity().is_some_and(|identity| {
                            prior.advance_staged_with_identity(identity).ok().as_ref()
                                == Some(&record)
                                || record.stage_content_digest().is_some_and(|digest| {
                                    prior
                                        .advance_staged_with_evidence(identity, digest)
                                        .ok()
                                        .as_ref()
                                        == Some(&record)
                                        || record.stage_metadata_digest().is_some_and(|metadata| {
                                            prior
                                                .advance_staged_with_metadata(
                                                    identity, digest, metadata,
                                                )
                                                .ok()
                                                .as_ref()
                                                == Some(&record)
                                        })
                                })
                        })) => {}
            _ => return Err(LogError::Invalid),
        }
        previous = Some(record);
        count += 1;
        offset = end;
    }
    previous.ok_or(LogError::Invalid)
}

#[cfg(test)]
pub(crate) fn decode_for_test(bytes: &[u8], user: &UserContext) -> Result<Journal, LogError> {
    decode(bytes, user)
}

impl<'a> JournalLog<'a> {
    /// Initialize only the newly created relative file.
    /// A failed operation leaves the file untouched or partially written; its
    /// state is uncertain and it must not be silently reinitialized.
    pub fn initialize(
        file: RelativeJournalFile<'a>,
        user: &'a UserContext,
        first: Journal,
    ) -> Result<Self, LogError> {
        if !file.was_created() {
            return Err(LogError::Invalid);
        }
        Self::initialize_storage(Storage::Relative(file), user, first)
    }

    fn initialize_storage(
        mut file: Storage<'a>,
        user: &'a UserContext,
        first: Journal,
    ) -> Result<Self, LogError> {
        if !first.belongs_to(user) || first.phase() != Phase::Discovered || first.sequence() != 1 {
            return Err(LogError::Invalid);
        }
        file.validate(user)?;
        if !read_bounded(file.file_mut())?.is_empty() {
            return Err(LogError::Invalid);
        }
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&frame(&first)?);
        let inner = file.file_mut();
        inner.seek(SeekFrom::Start(0)).map_err(|_| LogError::Io)?;
        inner.write_all(&bytes).map_err(|_| LogError::Io)?;
        inner.sync_all().map_err(|_| LogError::Io)?;
        file.validate(user)?;
        Ok(Self {
            file,
            user,
            current: first,
            expected: bytes,
            poisoned: false,
        })
    }

    /// Recover only a complete, ordered journal; empty, partial, unsupported,
    /// corrupt and wrong-user records are all uncertain and rejected.
    pub fn recover(file: RelativeJournalFile<'a>, user: &'a UserContext) -> Result<Self, LogError> {
        if file.was_created() {
            return Err(LogError::Invalid);
        }
        Self::recover_storage(Storage::Relative(file), user)
    }

    fn recover_storage(mut file: Storage<'a>, user: &'a UserContext) -> Result<Self, LogError> {
        file.validate(user)?;
        let expected = read_bounded(file.file_mut())?;
        let current = decode(&expected, user)?;
        file.validate(user)?;
        Ok(Self {
            file,
            user,
            current,
            expected,
            poisoned: false,
        })
    }

    #[cfg(test)]
    fn initialize_unchecked(
        file: File,
        user: &'a UserContext,
        first: Journal,
    ) -> Result<Self, LogError> {
        Self::initialize_storage(Storage::Unchecked(file), user, first)
    }

    #[cfg(test)]
    fn recover_unchecked(file: File, user: &'a UserContext) -> Result<Self, LogError> {
        Self::recover_storage(Storage::Unchecked(file), user)
    }

    /// Returns the last successfully written or recovered record in memory.
    /// It does not revalidate the file, an external barrier, or replay evidence.
    pub fn current(&self) -> Result<&Journal, LogError> {
        if self.poisoned {
            Err(LogError::Poisoned)
        } else {
            Ok(&self.current)
        }
    }

    /// Recheck the leased file against the bytes last recovered or flushed.
    /// This cannot detect replay of a complete older log before it was opened.
    pub(crate) fn validated_current(&mut self) -> Result<&Journal, LogError> {
        self.check_unchanged()?;
        Ok(&self.current)
    }

    fn check_unchanged(&mut self) -> Result<(), LogError> {
        if self.poisoned {
            return Err(LogError::Poisoned);
        }
        if self.file.validate(self.user).is_err() {
            self.poisoned = true;
            return Err(LogError::Changed);
        }
        match read_bounded(self.file.file_mut()) {
            Ok(bytes) if bytes == self.expected && self.file.validate(self.user).is_ok() => Ok(()),
            Ok(_) => {
                self.poisoned = true;
                Err(LogError::Changed)
            }
            Err(error) => {
                self.poisoned = true;
                Err(error)
            }
        }
    }

    /// Append and flush one legal transition. Any I/O error poisons this
    /// handle because a partial or complete record may already be on disk.
    pub fn advance(&mut self, phase: Phase) -> Result<&Journal, LogError> {
        if self.poisoned {
            return Err(LogError::Poisoned);
        }
        let next = self
            .current
            .advance(phase)
            .map_err(|_| LogError::InvalidTransition)?;
        self.append_transition(next)
    }

    /// Only used after the staging directory's identity was read from its
    /// retained handle; a flush does not establish directory durability.
    pub(crate) fn advance_staged_with_metadata(
        &mut self,
        identity: StageIdentity,
        digest: [u8; 32],
        metadata: [u8; 32],
    ) -> Result<&Journal, LogError> {
        if self.poisoned {
            return Err(LogError::Poisoned);
        }
        let next = self
            .current
            .advance_staged_with_metadata(identity, digest, metadata)
            .map_err(|_| LogError::InvalidTransition)?;
        self.append_transition(next)
    }

    #[cfg(test)]
    pub(crate) fn advance_staged_content_only(
        &mut self,
        identity: StageIdentity,
        digest: [u8; 32],
    ) -> Result<&Journal, LogError> {
        if self.poisoned {
            return Err(LogError::Poisoned);
        }
        let next = self
            .current
            .advance_staged_with_evidence(identity, digest)
            .map_err(|_| LogError::InvalidTransition)?;
        self.append_transition(next)
    }

    fn append_transition(&mut self, next: Journal) -> Result<&Journal, LogError> {
        let bytes = frame(&next)?;
        self.check_unchanged()?;
        let file = self.file.file_mut();
        let result = file
            .seek(SeekFrom::End(0))
            .and_then(|_| file.write_all(&bytes))
            .and_then(|_| file.sync_all());
        if result.is_err() {
            self.poisoned = true;
            return Err(LogError::Io);
        }
        if self.file.validate(self.user).is_err() {
            self.poisoned = true;
            return Err(LogError::Changed);
        }
        self.expected.extend_from_slice(&bytes);
        self.current = next;
        Ok(&self.current)
    }
}

impl DurableWriteMarker for JournalLog<'_> {
    type Error = LogError;

    fn persist_may_write_and_flush(
        &mut self,
        transaction_id: [u8; 16],
        user_binding: [u8; 32],
    ) -> Result<(), LogError> {
        if self.poisoned {
            return Err(LogError::Poisoned);
        }
        if transaction_id != self.current.transaction_id()
            || user_binding != self.user.user_binding()
        {
            return Err(LogError::Invalid);
        }
        match self.current.phase() {
            Phase::Committed => {
                self.advance(Phase::WritePossible)?;
                Ok(())
            }
            Phase::WritePossible | Phase::Verified => {
                self.check_unchanged()?;
                if self.file.file_mut().sync_all().is_err() {
                    self.poisoned = true;
                    return Err(LogError::Io);
                }
                if self.file.validate(self.user).is_err() {
                    self.poisoned = true;
                    return Err(LogError::Changed);
                }
                Ok(())
            }
            _ => Err(LogError::InvalidTransition),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        gate::{prepare_write_gate, BarrierEvidence, GateError},
        journal::Origin,
        Evidence, Record,
    };
    use std::{fs, path::PathBuf};

    struct Fixture(PathBuf);

    impl Fixture {
        fn new() -> (Self, File) {
            let path =
                std::env::temp_dir().join(format!("quota-journal-{}.bin", uuid::Uuid::new_v4()));
            let file = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
                .unwrap();
            (Self(path), file)
        }
        fn open(&self) -> File {
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&self.0)
                .unwrap()
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            fs::remove_file(&self.0).unwrap();
        }
    }

    #[cfg(windows)]
    #[test]
    fn relative_exclusive_journal_creates_once_and_recovers_without_overwriting() {
        use crate::leaf_guard::acquire_leaf_directory;
        let root =
            std::env::temp_dir().join(format!("quota-relative-journal-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let path = root.join("quota-maestro-migration.journal");
        let parent = acquire_leaf_directory(&root).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();

        let created = parent.create_journal(&user).unwrap();
        assert!(JournalLog::recover(created, &user).is_err());
        assert!(
            JournalLog::initialize(parent.open_journal(&user).unwrap(), &user, first.clone())
                .is_err()
        );
        fs::remove_file(&path).unwrap();

        let mut log =
            JournalLog::initialize(parent.create_journal(&user).unwrap(), &user, first).unwrap();
        assert!(parent.open_journal(&user).is_err());
        assert!(fs::read(&path).is_err());
        log.advance(Phase::Staged).unwrap();
        drop(log);
        let original = fs::read(&path).unwrap();
        assert!(parent.create_journal(&user).is_err());
        assert_eq!(fs::read(&path).unwrap(), original);
        let recovered = JournalLog::recover(parent.open_journal(&user).unwrap(), &user).unwrap();
        assert_eq!(recovered.current().unwrap().phase(), Phase::Staged);
        drop(recovered);
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn relative_journal_never_writes_for_a_different_user_binding() {
        use crate::leaf_guard::acquire_leaf_directory;
        let root =
            std::env::temp_dir().join(format!("quota-journal-identity-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let parent = acquire_leaf_directory(&root).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let wrong = UserContext::for_test([1; 32]);
        let journal = parent.create_journal(&user).unwrap();
        let first = Journal::new_for_user(&wrong, Origin::Fresh).unwrap();
        assert!(matches!(
            JournalLog::initialize(journal, &wrong, first),
            Err(LogError::Changed)
        ));
        let path = root.join("quota-maestro-migration.journal");
        assert!(fs::read(&path).unwrap().is_empty());
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn relative_journal_with_an_extra_stream_is_not_recovered_when_supported() {
        use crate::leaf_guard::acquire_leaf_directory;
        let root =
            std::env::temp_dir().join(format!("quota-journal-stream-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let path = root.join("quota-maestro-migration.journal");
        let parent = acquire_leaf_directory(&root).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let log =
            JournalLog::initialize(parent.create_journal(&user).unwrap(), &user, first).unwrap();
        drop(log);
        let original = fs::read(&path).unwrap();
        let mut stream = path.as_os_str().to_os_string();
        stream.push(":fixture");
        let stream = std::path::PathBuf::from(stream);
        if fs::write(&stream, b"synthetic stream").is_ok() {
            assert!(parent.open_journal(&user).is_err());
            assert_eq!(fs::read(&path).unwrap(), original);
            assert_eq!(fs::read(&stream).unwrap(), b"synthetic stream");
            println!("Extra stream was created, rejected and preserved.");
        } else {
            println!("Extra stream unavailable on this fixture filesystem.");
        }
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn changed_journal_acl_poisoning_stops_further_writes() {
        use crate::leaf_guard::acquire_leaf_directory;
        use std::os::windows::{fs::OpenOptionsExt, io::AsRawHandle};
        use windows::Win32::{
            Foundation::{LocalFree, HANDLE, HLOCAL},
            Security::{
                Authorization::{GetSecurityInfo, SetSecurityInfo, SE_FILE_OBJECT},
                InitializeAcl, ACL, ACL_REVISION, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
            },
            Storage::FileSystem::{
                FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, READ_CONTROL, WRITE_DAC,
            },
        };

        // The restore handle points only at a freshly created synthetic file.
        // Restoring in Drop also runs if an assertion fails after the change.
        struct RestoreAcl<'a> {
            file: &'a File,
            original: *mut ACL,
            descriptor: PSECURITY_DESCRIPTOR,
            changed: bool,
        }
        impl Drop for RestoreAcl<'_> {
            fn drop(&mut self) {
                unsafe {
                    if self.changed {
                        let _ = SetSecurityInfo(
                            HANDLE(self.file.as_raw_handle()),
                            SE_FILE_OBJECT,
                            DACL_SECURITY_INFORMATION,
                            None,
                            None,
                            Some(self.original),
                            None,
                        );
                    }
                    let _ = LocalFree(Some(HLOCAL(self.descriptor.0)));
                }
            }
        }

        let temp = std::env::temp_dir();
        let canonical_temp = fs::canonicalize(&temp).unwrap();
        let root = temp.join(format!("quota-journal-acl-change-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        assert_eq!(
            fs::canonicalize(&root).unwrap().parent(),
            Some(canonical_temp.as_path())
        );
        let path = root.join("quota-maestro-migration.journal");
        let parent = acquire_leaf_directory(&root).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let initial =
            JournalLog::initialize(parent.create_journal(&user).unwrap(), &user, first).unwrap();
        drop(initial);
        let before = fs::read(&path).unwrap();
        let security = fs::OpenOptions::new()
            .access_mode(WRITE_DAC.0 | READ_CONTROL.0)
            .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE).0)
            .open(&path)
            .unwrap();
        let handle = HANDLE(security.as_raw_handle());
        let mut dacl = std::ptr::null_mut();
        let mut descriptor = PSECURITY_DESCRIPTOR::default();
        let result = unsafe {
            GetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&mut dacl),
                None,
                Some(&mut descriptor),
            )
        };
        assert_eq!(result.0, 0);
        assert!(!dacl.is_null() && !descriptor.0.is_null());
        let mut restore = RestoreAcl {
            file: &security,
            original: dacl,
            descriptor,
            changed: false,
        };
        let mut log = JournalLog::recover(parent.open_journal(&user).unwrap(), &user).unwrap();
        let mut empty_acl = ACL::default();
        unsafe {
            InitializeAcl(
                &mut empty_acl,
                std::mem::size_of::<ACL>() as u32,
                ACL_REVISION,
            )
        }
        .unwrap();
        let result = unsafe {
            SetSecurityInfo(
                handle,
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                None,
                None,
                Some(&empty_acl),
                None,
            )
        };
        assert_eq!(result.0, 0);
        restore.changed = true;
        assert_eq!(log.advance(Phase::Staged), Err(LogError::Changed));
        assert_eq!(log.current(), Err(LogError::Poisoned));
        drop(log);
        drop(restore);
        drop(security);
        assert_eq!(fs::read(&path).unwrap(), before);
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn added_hardlink_poisoning_prevents_further_transitions_when_supported() {
        use crate::leaf_guard::acquire_leaf_directory;
        let root =
            std::env::temp_dir().join(format!("quota-journal-link-race-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let path = root.join("quota-maestro-migration.journal");
        let alias = root.join("alias");
        let parent = acquire_leaf_directory(&root).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let mut log =
            JournalLog::initialize(parent.create_journal(&user).unwrap(), &user, first).unwrap();
        if fs::hard_link(&path, &alias).is_ok() {
            assert_eq!(log.advance(Phase::Staged), Err(LogError::Changed));
            assert_eq!(log.current(), Err(LogError::Poisoned));
            drop(log);
            fs::remove_file(&alias).unwrap();
            let recovered =
                JournalLog::recover(parent.open_journal(&user).unwrap(), &user).unwrap();
            assert_eq!(recovered.current().unwrap().phase(), Phase::Discovered);
            drop(recovered);
        } else {
            drop(log);
        }
        drop(parent);
        fs::remove_file(path).unwrap();
        fs::remove_dir(root).unwrap();
    }

    struct TestBarrier([u8; 32]);

    impl BarrierEvidence for TestBarrier {
        fn is_held(&self) -> bool {
            true
        }
        fn generation(&self) -> u64 {
            1
        }
        fn old_baseline_unchanged(&self) -> bool {
            true
        }
        fn current_user_matches(&self, binding: [u8; 32]) -> bool {
            binding == self.0
        }
    }

    fn committed_evidence(journal: &Journal) -> Evidence {
        Evidence {
            record: Record::NewCommittedBeforeWrite,
            origin: Some(Origin::Fresh),
            transaction_id: Some(journal.transaction_id()),
            user_identity_verified: true,
            record_matches_user: true,
            record_absence_proven: false,
            roots_checked: true,
            old_root_exists: false,
            new_root_exists: true,
            staging_exists: false,
            staging_owned: false,
            old_root_unchanged_since_switch: true,
            migration_barrier_held: true,
            migration_barrier_generation: 1,
            legacy_writing_safe: false,
        }
    }

    fn observed_legacy() -> crate::recovery::RecoveryObservation {
        crate::recovery::RecoveryObservation {
            user_identity_verified: true,
            history_complete_and_current: true,
            legacy_fallback_details_verified: false,
            roots_checked: true,
            old_root_exists: true,
            new_root_exists: false,
            staging_exists: false,
            staging_owned: false,
            old_root_unchanged_since_switch: true,
            migration_barrier_held: true,
            migration_barrier_generation: 1,
            legacy_writing_safe: true,
        }
    }

    #[test]
    fn recovered_log_phase_drives_conservative_recovery() {
        use crate::{recovery::decide_recovered, Decision};
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([31; 32]);
        let first = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        drop(JournalLog::initialize_unchecked(file, &user, first).unwrap());
        let mut log = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        assert_eq!(
            decide_recovered(&mut log, &user, observed_legacy()),
            Decision::StageFromLegacy
        );
        let mut observation = observed_legacy();
        observation.staging_exists = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::Stop
        );
        let mut observation = observed_legacy();
        observation.staging_exists = true;
        observation.staging_owned = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::RecoverPreCommit
        );
        log.advance(Phase::Staged).unwrap();
        log.advance(Phase::Prepared).unwrap();
        drop(log);
        let mut log = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        let mut observation = observed_legacy();
        observation.staging_exists = true;
        observation.staging_owned = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::RecoverPreCommit
        );
        let mut observation = observed_legacy();
        observation.new_root_exists = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::Stop
        );
        log.advance(Phase::Committed).unwrap();
        drop(log);
        let mut log = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        let mut observation = observed_legacy();
        observation.new_root_exists = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::RecoverBeforeWrite
        );
        log.advance(Phase::WritePossible).unwrap();
        drop(log);
        let mut log = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        let mut observation = observed_legacy();
        observation.new_root_exists = true;
        observation.migration_barrier_held = false;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::Stop
        );
        let mut observation = observed_legacy();
        observation.new_root_exists = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::ResumeNew
        );
    }

    #[test]
    fn recovery_refuses_unverified_history_wrong_user_and_changed_log() {
        use crate::{recovery::decide_recovered, Decision};
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([32; 32]);
        let other = UserContext::for_test([33; 32]);
        let first = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let mut log = JournalLog::initialize_unchecked(file, &user, first).unwrap();
        log.advance(Phase::LegacyAuthoritative).unwrap();
        drop(log);
        let mut log = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        assert_eq!(
            decide_recovered(&mut log, &user, observed_legacy()),
            Decision::Stop
        );
        let mut observation = observed_legacy();
        observation.legacy_fallback_details_verified = true;
        observation.migration_barrier_held = false;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::ContinueLegacy
        );
        let mut observation = observed_legacy();
        observation.legacy_fallback_details_verified = true;
        observation.history_complete_and_current = false;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::Stop
        );
        let mut observation = observed_legacy();
        observation.legacy_fallback_details_verified = true;
        assert_eq!(
            decide_recovered(&mut log, &other, observation),
            Decision::Stop
        );
        fs::write(&fixture.0, b"changed").unwrap();
        let mut observation = observed_legacy();
        observation.legacy_fallback_details_verified = true;
        assert_eq!(
            decide_recovered(&mut log, &user, observation),
            Decision::Stop
        );
        assert_eq!(log.current(), Err(LogError::Poisoned));
    }

    #[test]
    fn write_gate_uses_flushed_file_marker_and_rejects_a_failed_marker_write() {
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([6; 32]);
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let mut log = JournalLog::initialize_unchecked(file, &user, first).unwrap();
        for phase in [Phase::Staged, Phase::Prepared, Phase::Committed] {
            log.advance(phase).unwrap();
        }
        let committed = log.current().unwrap().clone();
        let evidence = committed_evidence(&committed);
        let barrier = TestBarrier(user.user_binding());
        let gate =
            prepare_write_gate(evidence, true, &committed, &user, &mut log, &barrier).unwrap();
        assert!(gate.valid_for(log.current().unwrap(), &user));
        drop(log);
        let recovered = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        assert_eq!(recovered.current().unwrap().phase(), Phase::WritePossible);
        drop(recovered);

        let (other_fixture, file) = Fixture::new();
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let mut log = JournalLog::initialize_unchecked(file, &user, first).unwrap();
        for phase in [Phase::Staged, Phase::Prepared, Phase::Committed] {
            log.advance(phase).unwrap();
        }
        let committed = log.current().unwrap().clone();
        let evidence = committed_evidence(&committed);
        drop(log);
        let mut readonly =
            JournalLog::recover_unchecked(File::open(&other_fixture.0).unwrap(), &user).unwrap();
        assert!(matches!(
            prepare_write_gate(evidence, true, &committed, &user, &mut readonly, &barrier),
            Err(GateError::MarkerUncertain(LogError::Io))
        ));
        assert_eq!(readonly.current(), Err(LogError::Poisoned));
    }

    #[test]
    fn flushed_marker_is_recovered_and_idempotent_for_the_same_transaction() {
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([7; 32]);
        let first = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let transaction = first.transaction_id();
        let mut log = JournalLog::initialize_unchecked(file, &user, first).unwrap();
        for phase in [
            Phase::LegacyAuthoritative,
            Phase::Staged,
            Phase::Prepared,
            Phase::Committed,
        ] {
            log.advance(phase).unwrap();
        }
        assert_eq!(
            log.persist_may_write_and_flush([4; 16], user.user_binding()),
            Err(LogError::Invalid)
        );
        assert_eq!(
            log.persist_may_write_and_flush(transaction, [8; 32]),
            Err(LogError::Invalid)
        );
        log.persist_may_write_and_flush(transaction, user.user_binding())
            .unwrap();
        let after_marker = fs::read(&fixture.0).unwrap();
        log.persist_may_write_and_flush(transaction, user.user_binding())
            .unwrap();
        assert_eq!(fs::read(&fixture.0).unwrap(), after_marker);
        assert_eq!(log.current().unwrap().phase(), Phase::WritePossible);
        drop(log);
        let mut recovered = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        assert_eq!(recovered.current().unwrap().phase(), Phase::WritePossible);
        recovered.advance(Phase::Verified).unwrap();
        drop(recovered);
        let recovered = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        assert_eq!(recovered.current().unwrap().phase(), Phase::Verified);
    }

    #[test]
    fn truncated_tail_and_corruption_are_refused_but_valid_prefix_can_be_replayed() {
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([1; 32]);
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let mut log = JournalLog::initialize_unchecked(file, &user, first).unwrap();
        for phase in [Phase::Staged, Phase::Prepared, Phase::Committed] {
            log.advance(phase).unwrap();
        }
        let prefix = fs::read(&fixture.0).unwrap();
        log.advance(Phase::WritePossible).unwrap();
        let complete = fs::read(&fixture.0).unwrap();
        drop(log);
        for tail in [
            1,
            2,
            3,
            4,
            5,
            (complete.len() - prefix.len()) / 2,
            complete.len() - prefix.len() - 1,
        ] {
            fs::write(&fixture.0, &complete[..prefix.len() + tail]).unwrap();
            assert!(
                JournalLog::recover_unchecked(fixture.open(), &user).is_err(),
                "partial tail {tail}"
            );
        }
        let mut corrupted = complete.clone();
        *corrupted.last_mut().unwrap() ^= 1;
        fs::write(&fixture.0, corrupted).unwrap();
        assert!(JournalLog::recover_unchecked(fixture.open(), &user).is_err());
        fs::write(&fixture.0, &prefix).unwrap();
        let mut replay = JournalLog::recover_unchecked(fixture.open(), &user).unwrap();
        assert_eq!(replay.current().unwrap().phase(), Phase::Committed);
        // A complete earlier prefix is not proof that writes never occurred.
        let mut observation = observed_legacy();
        observation.old_root_exists = false;
        observation.new_root_exists = true;
        observation.history_complete_and_current = false;
        assert_eq!(
            crate::recovery::decide_recovered(&mut replay, &user, observation),
            crate::Decision::Stop
        );
    }

    #[test]
    fn wrong_user_reordered_records_and_changed_file_are_refused() {
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([2; 32]);
        let other = UserContext::for_test([3; 32]);
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        let mut log = JournalLog::initialize_unchecked(file, &user, first.clone()).unwrap();
        assert!(JournalLog::recover_unchecked(fixture.open(), &other).is_err());
        let changed = first
            .advance(Phase::Staged)
            .unwrap()
            .advance(Phase::Prepared)
            .unwrap();
        let mut bytes = fs::read(&fixture.0).unwrap();
        bytes.extend_from_slice(&frame(&changed).unwrap());
        fs::write(&fixture.0, &bytes).unwrap();
        assert!(JournalLog::recover_unchecked(fixture.open(), &user).is_err());
        assert_eq!(log.advance(Phase::Staged), Err(LogError::Changed));
        assert_eq!(log.current(), Err(LogError::Poisoned));
        drop(log);
        let alien = Journal::new_for_user(&user, Origin::Fresh)
            .unwrap()
            .advance(Phase::Staged)
            .unwrap();
        let mut bytes = MAGIC.to_vec();
        bytes.extend_from_slice(&frame(&first).unwrap());
        bytes.extend_from_slice(&frame(&alien).unwrap());
        fs::write(&fixture.0, bytes).unwrap();
        assert!(JournalLog::recover_unchecked(fixture.open(), &user).is_err());
    }

    #[test]
    fn failed_write_poisoning_never_claims_the_transition() {
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([9; 32]);
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        drop(JournalLog::initialize_unchecked(file, &user, first).unwrap());
        let before = fs::read(&fixture.0).unwrap();
        let mut readonly =
            JournalLog::recover_unchecked(File::open(&fixture.0).unwrap(), &user).unwrap();
        assert_eq!(readonly.advance(Phase::Staged), Err(LogError::Io));
        assert_eq!(readonly.current(), Err(LogError::Poisoned));
        assert_eq!(fs::read(&fixture.0).unwrap(), before);
    }

    #[test]
    fn existing_empty_or_unrelated_files_are_never_reinitialized_by_recovery() {
        let (fixture, file) = Fixture::new();
        let user = UserContext::for_test([5; 32]);
        assert!(JournalLog::recover_unchecked(file, &user).is_err());
        fs::write(&fixture.0, b"unrelated user data").unwrap();
        let first = Journal::new_for_user(&user, Origin::Fresh).unwrap();
        assert!(JournalLog::initialize_unchecked(fixture.open(), &user, first).is_err());
        assert_eq!(fs::read(&fixture.0).unwrap(), b"unrelated user data");
    }
}
