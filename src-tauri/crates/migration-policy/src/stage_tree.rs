//! Experimental transaction-owned tree staging, not a production migration.
//!
//! This combines inventory and content copying but does not establish trusted
//! roots, a real writer barrier, metadata preservation, durable
//! directory creation, anti-replay, publication, or crash recovery. Callers
//! must not use it to switch authority or copy actual user data until those
//! requirements are independently implemented and verified. Restricted per-user
//! DACL checks are experimental and cannot exclude races or privileged access.

use crate::{
    directory_inventory::{
        directory_attributes, directory_identity, inventory_child_tree, inventory_tree, EntryKind,
        InventoryError, Limits, TreeInventory,
    },
    gate::BarrierEvidence,
    journal::{Journal, Origin, Phase, StageIdentity},
    journal_log::JournalLog,
    leaf_guard::{LeafDirectoryLease, LeafError, RelativeDirectoryLease},
    private_acl::PrivateAcl,
    stage_file::{self, CopyReceipt, FileTimes, StageError},
    user_context::UserContext,
};
use sha2::{Digest, Sha256};
use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::OsStrExt;
use windows::{
    Wdk::Storage::FileSystem::{
        FileRenameInformation, NtSetInformationFile, FILE_RENAME_INFORMATION,
        FILE_RENAME_INFORMATION_0,
    },
    Win32::{
        Storage::FileSystem::{
            FILE_ATTRIBUTE_ARCHIVE, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_HIDDEN,
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_NOT_CONTENT_INDEXED, FILE_ATTRIBUTE_READONLY,
            FILE_ATTRIBUTE_SYSTEM,
        },
        System::IO::IO_STATUS_BLOCK,
    },
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishError {
    /// No rename was attempted. The staging tree must still be preserved.
    Refused,
    /// A journal write or rename was attempted; inspect durable state using
    /// independently verified recovery evidence. Never retry blindly.
    OutcomeUncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TreeStageError {
    Refused,
    BarrierLost,
    UnsafeRoots,
    Limit,
    Changed,
    Directory,
    File,
    Inventory,
}

impl From<LeafError> for TreeStageError {
    fn from(_: LeafError) -> Self {
        Self::Directory
    }
}
impl From<StageError> for TreeStageError {
    fn from(_: StageError) -> Self {
        Self::File
    }
}
impl From<InventoryError> for TreeStageError {
    fn from(_: InventoryError) -> Self {
        Self::Inventory
    }
}

/// This retains the staging directory and barrier reference, but is not proof
/// of durable storage, exclusive source access, ACL safety or publishability.
pub struct StagedTree<'a, B: BarrierEvidence> {
    _directory: RelativeDirectoryLease<'a>,
    source: &'a mut LeafDirectoryLease,
    original: TreeInventory,
    staged: TreeInventory,
    receipts: Vec<(Vec<OsString>, CopyReceipt)>,
    limits: Limits,
    max_file_bytes: u64,
    transaction_id: [u8; 16],
    attempted_publish: bool,
    name: OsString,
    barrier: &'a B,
    generation: u64,
    user_binding: [u8; 32],
    files: usize,
    bytes: u64,
}
impl<B: BarrierEvidence> StagedTree<'_, B> {
    pub fn directory_name(&self) -> &OsStr {
        &self.name
    }
    pub fn file_count(&self) -> usize {
        self.files
    }
    pub fn byte_count(&self) -> u64 {
        self.bytes
    }

    /// Append the retained stage root's file-system identity to the journal.
    /// This is still only experimental evidence: content manifests, trusted
    /// storage, anti-replay, directory durability and the real barrier remain
    /// prerequisites for a production transaction.
    pub fn record_staged(
        &mut self,
        log: &mut JournalLog<'_>,
        user: &UserContext,
    ) -> Result<(), PublishError> {
        if self.attempted_publish
            || user.user_binding() != self.user_binding
            || !self.barrier_still_valid()
        {
            return Err(PublishError::Refused);
        }
        let current = log.validated_current().map_err(|_| PublishError::Refused)?;
        if !current.belongs_to(user)
            || current.origin() != Origin::Legacy
            || current.transaction_id() != self.transaction_id
            || !matches!(
                current.phase(),
                Phase::Discovered | Phase::LegacyAuthoritative
            )
        {
            return Err(PublishError::Refused);
        }
        let acl = PrivateAcl::new(user).map_err(|_| PublishError::Refused)?;
        self._directory
            .validate_private(&acl, user)
            .map_err(|_| PublishError::Refused)?;
        let current = inventory_child_tree(&mut self._directory, self.limits)
            .map_err(|_| PublishError::Refused)?;
        if !self.staged.same_as(&current) || !self.barrier_still_valid() {
            return Err(PublishError::Refused);
        }
        for (path, receipt) in &self.receipts {
            if !self.barrier_still_valid() {
                return Err(PublishError::Refused);
            }
            verify_root_entry(
                self.source,
                &self._directory,
                path,
                receipt,
                self.max_file_bytes,
                &acl,
                user,
            )
            .map_err(|_| PublishError::Refused)?;
        }
        if !self
            .original
            .same_as(&inventory_tree(self.source, self.limits).map_err(|_| PublishError::Refused)?)
            || !self.staged.same_as(
                &inventory_child_tree(&mut self._directory, self.limits)
                    .map_err(|_| PublishError::Refused)?,
            )
            || !self.barrier_still_valid()
        {
            return Err(PublishError::Refused);
        }
        let digest = fingerprint_inventory(&self.staged, &self.receipts)
            .map_err(|_| PublishError::Refused)?;
        let metadata = fingerprint_metadata(&self.staged, &self.receipts)
            .map_err(|_| PublishError::Refused)?;
        log.advance_staged_with_metadata(current.root_identity(), digest, metadata)
            .map_err(|_| PublishError::OutcomeUncertain)?;
        if !self.barrier_still_valid() || self._directory.validate_private(&acl, user).is_err() {
            return Err(PublishError::OutcomeUncertain);
        }
        Ok(())
    }
    /// This only rechecks the caller-provided barrier, not directory integrity.
    pub fn barrier_still_valid(&self) -> bool {
        self.barrier.is_held()
            && self.barrier.generation() == self.generation
            && self.barrier.current_user_matches(self.user_binding)
            && self.barrier.old_baseline_unchanged()
    }

    /// Experimental same-parent publication. `history_verified` must be
    /// supported by independent anti-replay/durability evidence, not just the
    /// journal checksum. Success only reports the OS rename and subsequent
    /// checks; it is not a durable commit, authority switch or write permit.
    /// The caller must establish trusted ancestry, user, ACL, storage, complete
    /// metadata and a real old-writer barrier before any actual migration.
    pub fn publish_prepared(
        &mut self,
        log: &mut JournalLog<'_>,
        user: &UserContext,
        history_verified: bool,
    ) -> Result<(), PublishError> {
        if self.attempted_publish {
            return Err(PublishError::Refused);
        }
        self.attempted_publish = true;
        let expected_digest = fingerprint_inventory(&self.staged, &self.receipts)
            .map_err(|_| PublishError::Refused)?;
        let expected_metadata = fingerprint_metadata(&self.staged, &self.receipts)
            .map_err(|_| PublishError::Refused)?;
        if !history_verified
            || user.user_binding() != self.user_binding
            || !prepared_matches(
                log,
                user,
                self.transaction_id,
                self.staged.root_identity(),
                expected_digest,
                expected_metadata,
            )
        {
            return Err(PublishError::Refused);
        }
        let acl = PrivateAcl::new(user).map_err(|_| PublishError::Refused)?;
        let barrier = self.barrier;
        let generation = self.generation;
        let binding = self.user_binding;
        let recheck =
            || check_barrier(barrier, generation, binding).map_err(|_| PublishError::Refused);
        recheck()?;
        if !self
            .original
            .same_as(&inventory_tree(self.source, self.limits).map_err(|_| PublishError::Refused)?)
            || !self.staged.same_as(
                &inventory_child_tree(&mut self._directory, self.limits)
                    .map_err(|_| PublishError::Refused)?,
            )
        {
            return Err(PublishError::Refused);
        }
        self._directory
            .validate_private(&acl, user)
            .map_err(|_| PublishError::Refused)?;
        for entry in self
            .original
            .entries()
            .iter()
            .filter(|entry| entry.kind() == EntryKind::Directory)
        {
            recheck()?;
            validate_staged_directory(&self._directory, entry.components(), &acl, user)
                .map_err(|_| PublishError::Refused)?;
        }
        for (path, receipt) in &self.receipts {
            recheck()?;
            verify_root_entry(
                self.source,
                &self._directory,
                path,
                receipt,
                self.max_file_bytes,
                &acl,
                user,
            )
            .map_err(|_| PublishError::Refused)?;
        }
        if !self
            .original
            .same_as(&inventory_tree(self.source, self.limits).map_err(|_| PublishError::Refused)?)
            || !self.staged.same_as(
                &inventory_child_tree(&mut self._directory, self.limits)
                    .map_err(|_| PublishError::Refused)?,
            )
            || !prepared_matches(
                log,
                user,
                self.transaction_id,
                self.staged.root_identity(),
                expected_digest,
                expected_metadata,
            )
        {
            return Err(PublishError::Refused);
        }
        recheck()?;
        self._directory
            .validate_private(&acl, user)
            .map_err(|_| PublishError::Refused)?;
        rename_to_new_root(self._directory.raw_directory_handle())
            .map_err(|_| PublishError::OutcomeUncertain)?;
        if !self.barrier_still_valid() || self._directory.validate_private(&acl, user).is_err() {
            return Err(PublishError::OutcomeUncertain);
        }
        Ok(())
    }
}

fn prepared_matches(
    log: &mut JournalLog<'_>,
    user: &UserContext,
    transaction: [u8; 16],
    identity: StageIdentity,
    digest: [u8; 32],
    metadata: [u8; 32],
) -> bool {
    matches!(log.validated_current(), Ok(journal) if journal.phase() == Phase::Prepared
        && journal.origin() == Origin::Legacy && journal.belongs_to(user) && journal.transaction_id() == transaction
        && journal.stage_identity() == Some(identity) && journal.stage_content_digest() == Some(digest)
        && journal.stage_metadata_digest() == Some(metadata))
}

fn rename_to_new_root(source: windows::Win32::Foundation::HANDLE) -> Result<(), ()> {
    let name: Vec<u16> = OsStr::new("QuotaMaestro").encode_wide().collect();
    let bytes = name.len().checked_mul(2).ok_or(())?;
    let total = std::mem::offset_of!(FILE_RENAME_INFORMATION, FileName)
        .checked_add(bytes)
        .ok_or(())?
        .max(std::mem::size_of::<FILE_RENAME_INFORMATION>());
    let mut buffer = vec![0u64; total.div_ceil(std::mem::size_of::<u64>())];
    let info = buffer.as_mut_ptr().cast::<FILE_RENAME_INFORMATION>();
    unsafe {
        (*info).Anonymous = FILE_RENAME_INFORMATION_0 {
            ReplaceIfExists: false,
        };
        // A simple name with a null RootDirectory is resolved by NT relative
        // to the source's current parent. The stage was created under the
        // retained parent lease, and no delete sharing was granted on it.
        (*info).RootDirectory = windows::Win32::Foundation::HANDLE::default();
        (*info).FileNameLength = u32::try_from(bytes).map_err(|_| ())?;
        std::ptr::copy_nonoverlapping(
            name.as_ptr(),
            std::ptr::addr_of_mut!((*info).FileName).cast::<u16>(),
            name.len(),
        );
        let mut status = IO_STATUS_BLOCK::default();
        let result = NtSetInformationFile(
            source,
            &mut status,
            info.cast(),
            u32::try_from(total).map_err(|_| ())?,
            FileRenameInformation,
        );
        if result.0 == 0 {
            Ok(())
        } else {
            Err(())
        }
    }
}

fn check_barrier<B: BarrierEvidence>(
    barrier: &B,
    generation: u64,
    binding: [u8; 32],
) -> Result<(), TreeStageError> {
    if !barrier.is_held()
        || barrier.generation() != generation
        || !barrier.current_user_matches(binding)
        || !barrier.old_baseline_unchanged()
    {
        return Err(TreeStageError::BarrierLost);
    }
    Ok(())
}

fn stage_root_entry(
    source: &LeafDirectoryLease,
    stage: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    kind: EntryKind,
    maximum: u64,
    acl: &PrivateAcl,
    user: &UserContext,
) -> Result<Option<CopyReceipt>, TreeStageError> {
    stage.validate_private(acl, user)?;
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    if rest.is_empty() {
        return match kind {
            EntryKind::Directory => {
                drop(stage.create_private_child(first, acl, user)?);
                Ok(None)
            }
            EntryKind::File => {
                let mut src = stage_file::open_source(source, first)?;
                let mut dst = stage_file::create_private_stage_in_child(stage, first, acl, user)?;
                let receipt = stage_file::copy_verified(&mut src, &mut dst, maximum)?;
                dst.validate_private(acl, user)?;
                stage.validate_private(acl, user)?;
                Ok(Some(receipt))
            }
        };
    }
    let src = source.open_child(first)?;
    let dst = stage.open_private_child(first, acl, user)?;
    stage_child_entry(&src, &dst, rest, kind, maximum, acl, user)
}

fn stage_child_entry(
    source: &RelativeDirectoryLease<'_>,
    stage: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    kind: EntryKind,
    maximum: u64,
    acl: &PrivateAcl,
    user: &UserContext,
) -> Result<Option<CopyReceipt>, TreeStageError> {
    stage.validate_private(acl, user)?;
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    if rest.is_empty() {
        return match kind {
            EntryKind::Directory => {
                drop(stage.create_private_child(first, acl, user)?);
                Ok(None)
            }
            EntryKind::File => {
                let mut src = stage_file::open_source_in_child(source, first)?;
                let mut dst = stage_file::create_private_stage_in_child(stage, first, acl, user)?;
                let receipt = stage_file::copy_verified(&mut src, &mut dst, maximum)?;
                dst.validate_private(acl, user)?;
                stage.validate_private(acl, user)?;
                Ok(Some(receipt))
            }
        };
    }
    let src = source.open_child(first)?;
    let dst = stage.open_private_child(first, acl, user)?;
    stage_child_entry(&src, &dst, rest, kind, maximum, acl, user)
}

fn verify_root_entry(
    source: &LeafDirectoryLease,
    stage: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    receipt: &CopyReceipt,
    maximum: u64,
    acl: &PrivateAcl,
    user: &UserContext,
) -> Result<(), TreeStageError> {
    stage.validate_private(acl, user)?;
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    if rest.is_empty() {
        let mut src = stage_file::open_source(source, first)?;
        let mut dst = stage_file::open_private_stage_for_verify(stage, first, acl, user)?;
        stage_file::verify_against_receipt(&mut src, &mut dst, receipt, maximum)?;
        dst.validate_private(acl, user)?;
        stage.validate_private(acl, user)?;
        return Ok(());
    }
    let src = source.open_child(first)?;
    let dst = stage.open_private_child(first, acl, user)?;
    verify_child_entry(&src, &dst, rest, receipt, maximum, acl, user)
}

fn verify_child_entry(
    source: &RelativeDirectoryLease<'_>,
    stage: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    receipt: &CopyReceipt,
    maximum: u64,
    acl: &PrivateAcl,
    user: &UserContext,
) -> Result<(), TreeStageError> {
    stage.validate_private(acl, user)?;
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    if rest.is_empty() {
        let mut src = stage_file::open_source_in_child(source, first)?;
        let mut dst = stage_file::open_private_stage_for_verify(stage, first, acl, user)?;
        stage_file::verify_against_receipt(&mut src, &mut dst, receipt, maximum)?;
        dst.validate_private(acl, user)?;
        stage.validate_private(acl, user)?;
        return Ok(());
    }
    let src = source.open_child(first)?;
    let dst = stage.open_private_child(first, acl, user)?;
    verify_child_entry(&src, &dst, rest, receipt, maximum, acl, user)
}

// A canonical, versioned digest of relative UTF-16 names, entry kinds, file
// lengths and SHA-256 content. Paths and contents are never emitted or stored.
fn fingerprint_inventory(
    inventory: &TreeInventory,
    receipts: &[(Vec<OsString>, CopyReceipt)],
) -> Result<[u8; 32], TreeStageError> {
    let mut hash = Sha256::new();
    hash.update(b"QuotaMaestro-tree-content-v1\0");
    hash.update((inventory.entries().len() as u64).to_le_bytes());
    let mut files = receipts.iter();
    for entry in inventory.entries() {
        hash_path(&mut hash, entry.components());
        match entry.kind() {
            EntryKind::Directory => hash.update([0]),
            EntryKind::File => {
                hash.update([1]);
                let (path, receipt) = files.next().ok_or(TreeStageError::Changed)?;
                if path != entry.components() || receipt.size() != entry.size() {
                    return Err(TreeStageError::Changed);
                }
                hash.update(receipt.size().to_le_bytes());
                hash.update(receipt.sha256());
            }
        }
    }
    if files.next().is_some() {
        return Err(TreeStageError::Changed);
    }
    Ok(hash.finalize().into())
}

fn hash_path(hash: &mut Sha256, parts: &[OsString]) {
    hash.update((parts.len() as u64).to_le_bytes());
    for part in parts {
        let units: Vec<u16> = part.encode_wide().collect();
        hash.update((units.len() as u64).to_le_bytes());
        for unit in units {
            hash.update(unit.to_le_bytes());
        }
    }
}

// Selected attributes and creation/write times only. It does not include ACL,
// access time, streams, extended attributes, or other filesystem metadata.
fn fingerprint_metadata(
    inventory: &TreeInventory,
    receipts: &[(Vec<OsString>, CopyReceipt)],
) -> Result<[u8; 32], TreeStageError> {
    let mut hash = Sha256::new();
    hash.update(b"QuotaMaestro-tree-metadata-v1\0");
    hash.update(inventory.root_attributes().to_le_bytes());
    for word in inventory.root_times().words() {
        hash.update(word.to_le_bytes());
    }
    hash.update((inventory.entries().len() as u64).to_le_bytes());
    let mut files = receipts.iter();
    for entry in inventory.entries() {
        hash_path(&mut hash, entry.components());
        let (attributes, times) = match entry.kind() {
            EntryKind::Directory => {
                hash.update([0]);
                (
                    entry.attributes(),
                    entry.directory_times().ok_or(TreeStageError::Changed)?,
                )
            }
            EntryKind::File => {
                hash.update([1]);
                let (path, receipt) = files.next().ok_or(TreeStageError::Changed)?;
                if path != entry.components() || receipt.size() != entry.size() {
                    return Err(TreeStageError::Changed);
                }
                let metadata = receipt.metadata();
                if metadata.0 != entry.attributes() {
                    return Err(TreeStageError::Changed);
                }
                metadata
            }
        };
        hash.update(attributes.to_le_bytes());
        for word in times.words() {
            hash.update(word.to_le_bytes());
        }
    }
    if files.next().is_some() {
        return Err(TreeStageError::Changed);
    }
    Ok(hash.finalize().into())
}

fn fingerprint_child_file(
    parent: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    maximum: u64,
) -> Result<CopyReceipt, TreeStageError> {
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    if rest.is_empty() {
        let mut file = stage_file::open_source_in_child(parent, first)?;
        return Ok(stage_file::fingerprint_existing(&mut file, maximum)?);
    }
    let child = parent.open_child(first)?;
    fingerprint_child_file(&child, rest, maximum)
}

/// Recompute content evidence from a held target root. Caller must validate
/// identity, ACL, trusted ancestry, barriers and anti-replay independently.
pub(crate) fn fingerprint_existing_tree(
    root: &mut LeafDirectoryLease,
    limits: Limits,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<([u8; 32], [u8; 32]), TreeStageError> {
    let before = inventory_tree(root, limits)?;
    let mut total = 0u64;
    let mut receipts = Vec::new();
    for entry in before
        .entries()
        .iter()
        .filter(|entry| entry.kind() == EntryKind::File)
    {
        total = total
            .checked_add(entry.size())
            .ok_or(TreeStageError::Limit)?;
        if entry.size() > max_file_bytes || total > max_total_bytes {
            return Err(TreeStageError::Limit);
        }
        let (first, rest) = entry
            .components()
            .split_first()
            .ok_or(TreeStageError::Changed)?;
        let receipt = if rest.is_empty() {
            let mut file = stage_file::open_source(root, first)?;
            stage_file::fingerprint_existing(&mut file, max_file_bytes)?
        } else {
            let child = root.open_child(first)?;
            fingerprint_child_file(&child, rest, max_file_bytes)?
        };
        receipts.push((entry.components().to_vec(), receipt));
    }
    if !before.same_as(&inventory_tree(root, limits)?) {
        return Err(TreeStageError::Changed);
    }
    Ok((
        fingerprint_inventory(&before, &receipts)?,
        fingerprint_metadata(&before, &receipts)?,
    ))
}

fn directory_settable_attributes(attributes: u32) -> Result<u32, TreeStageError> {
    let writable = FILE_ATTRIBUTE_ARCHIVE.0
        | FILE_ATTRIBUTE_HIDDEN.0
        | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0
        | FILE_ATTRIBUTE_READONLY.0
        | FILE_ATTRIBUTE_SYSTEM.0;
    if attributes & FILE_ATTRIBUTE_DIRECTORY.0 == 0
        || attributes & !(writable | FILE_ATTRIBUTE_DIRECTORY.0) != 0
    {
        return Err(TreeStageError::Refused);
    }
    let flags = attributes & writable;
    Ok(if flags == 0 {
        FILE_ATTRIBUTE_NORMAL.0
    } else {
        flags
    })
}

fn apply_directory_metadata(
    parent: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    times: FileTimes,
    attributes: u32,
    acl: &PrivateAcl,
    user: &UserContext,
) -> Result<(), TreeStageError> {
    parent.validate_private(acl, user)?;
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    if rest.is_empty() {
        let child = parent.open_private_child_for_metadata(first, acl, user)?;
        stage_file::set_handle_times(child.raw_directory_handle(), times)?;
        stage_file::set_handle_attributes(
            child.raw_directory_handle(),
            directory_settable_attributes(attributes)?,
        )?;
        if stage_file::handle_times(child.raw_directory_handle())? != times
            || directory_attributes(child.raw_directory_handle())? != attributes
        {
            return Err(TreeStageError::Changed);
        }
        child.validate_private(acl, user)?;
    } else {
        let child = parent.open_private_child(first, acl, user)?;
        apply_directory_metadata(&child, rest, times, attributes, acl, user)?;
    }
    parent.validate_private(acl, user)?;
    Ok(())
}

fn validate_staged_directory(
    parent: &RelativeDirectoryLease<'_>,
    parts: &[OsString],
    acl: &PrivateAcl,
    user: &UserContext,
) -> Result<(), TreeStageError> {
    parent.validate_private(acl, user)?;
    let (first, rest) = parts.split_first().ok_or(TreeStageError::Changed)?;
    let child = parent.open_private_child(first, acl, user)?;
    if !rest.is_empty() {
        validate_staged_directory(&child, rest, acl, user)?;
    }
    child.validate_private(acl, user)?;
    parent.validate_private(acl, user)?;
    Ok(())
}

/// Create a new transaction-named staging directory and copy its inventory.
/// The caller must establish all documented security and durability invariants.
/// On failure, any created staging directory and files are left untouched.
pub fn stage_tree<'a, B: BarrierEvidence>(
    source: &'a mut LeafDirectoryLease,
    stage_parent: &'a LeafDirectoryLease,
    user: &UserContext,
    journal: &Journal,
    barrier: &'a B,
    inventory_limits: Limits,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> Result<StagedTree<'a, B>, TreeStageError> {
    if !journal.belongs_to(user)
        || journal.origin() != Origin::Legacy
        || !matches!(
            journal.phase(),
            Phase::Discovered | Phase::LegacyAuthoritative
        )
    {
        return Err(TreeStageError::Refused);
    }
    let acl = PrivateAcl::new(user).map_err(|_| TreeStageError::Refused)?;
    let generation = barrier.generation();
    let binding = user.user_binding();
    check_barrier(barrier, generation, binding)?;
    let before: TreeInventory = inventory_tree(source, inventory_limits)?;
    directory_settable_attributes(before.root_attributes())?;
    for entry in before
        .entries()
        .iter()
        .filter(|entry| entry.kind() == EntryKind::Directory)
    {
        directory_settable_attributes(entry.attributes())?;
    }
    check_barrier(barrier, generation, binding)?;
    let parent_id = directory_identity(stage_parent.raw_directory_handle())?;
    if before.contains_directory(parent_id) {
        return Err(TreeStageError::UnsafeRoots);
    }
    let mut total = 0u64;
    for entry in before.entries() {
        if entry.kind() == EntryKind::File {
            if entry.size() > max_file_bytes {
                return Err(TreeStageError::Limit);
            }
            total = total
                .checked_add(entry.size())
                .ok_or(TreeStageError::Limit)?;
            if total > max_total_bytes {
                return Err(TreeStageError::Limit);
            }
        }
    }
    check_barrier(barrier, generation, binding)?;
    let name = OsString::from(format!(
        ".quota-maestro-stage-{}",
        uuid::Uuid::from_bytes(journal.transaction_id())
    ));
    let mut directory = stage_parent.create_private_child(&name, &acl, user)?;
    if !inventory_child_tree(&mut directory, inventory_limits)?
        .entries()
        .is_empty()
    {
        return Err(TreeStageError::Changed);
    }
    let mut receipts: Vec<(Vec<OsString>, CopyReceipt)> = Vec::new();
    for entry in before.entries() {
        check_barrier(barrier, generation, binding)?;
        let receipt = stage_root_entry(
            source,
            &directory,
            entry.components(),
            entry.kind(),
            max_file_bytes,
            &acl,
            user,
        )?;
        if let Some(receipt) = receipt {
            if receipt.size() != entry.size() {
                return Err(TreeStageError::Changed);
            }
            receipts.push((entry.components().to_vec(), receipt));
        }
        check_barrier(barrier, generation, binding)?;
    }
    if !before.same_as(&inventory_tree(source, inventory_limits)?) {
        return Err(TreeStageError::Changed);
    }
    if !before.same_layout(&inventory_child_tree(&mut directory, inventory_limits)?) {
        return Err(TreeStageError::Changed);
    }
    for (path, receipt) in &receipts {
        check_barrier(barrier, generation, binding)?;
        verify_root_entry(
            source,
            &directory,
            path,
            receipt,
            max_file_bytes,
            &acl,
            user,
        )?;
        check_barrier(barrier, generation, binding)?;
    }
    if !before.same_as(&inventory_tree(source, inventory_limits)?) {
        return Err(TreeStageError::Changed);
    }
    if !before.same_layout(&inventory_child_tree(&mut directory, inventory_limits)?) {
        return Err(TreeStageError::Changed);
    }
    // Child creation modifies parent timestamps; apply after all children exist,
    // deepest directories first and the stage root last.
    for entry in before
        .entries()
        .iter()
        .rev()
        .filter(|entry| entry.kind() == EntryKind::Directory)
    {
        check_barrier(barrier, generation, binding)?;
        apply_directory_metadata(
            &directory,
            entry.components(),
            entry.directory_times().ok_or(TreeStageError::Changed)?,
            entry.attributes(),
            &acl,
            user,
        )?;
    }
    check_barrier(barrier, generation, binding)?;
    stage_file::set_handle_times(directory.raw_directory_handle(), before.root_times())?;
    stage_file::set_handle_attributes(
        directory.raw_directory_handle(),
        directory_settable_attributes(before.root_attributes())?,
    )?;
    if !before.same_as(&inventory_tree(source, inventory_limits)?)
        || !before.same_directory_metadata(&inventory_child_tree(&mut directory, inventory_limits)?)
    {
        return Err(TreeStageError::Changed);
    }
    check_barrier(barrier, generation, binding)?;
    directory.validate_private(&acl, user)?;
    let staged = inventory_child_tree(&mut directory, inventory_limits)?;
    if !before.same_directory_metadata(&staged) {
        return Err(TreeStageError::Changed);
    }
    check_barrier(barrier, generation, binding)?;
    directory.validate_private(&acl, user)?;
    let files = receipts.len();
    Ok(StagedTree {
        _directory: directory,
        source,
        original: before,
        staged,
        receipts,
        limits: inventory_limits,
        max_file_bytes,
        transaction_id: journal.transaction_id(),
        attempted_publish: false,
        name,
        barrier,
        generation,
        user_binding: binding,
        files,
        bytes: total,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::leaf_guard::acquire_leaf_directory;
    use std::{cell::Cell, fs, path::PathBuf};

    struct Barrier {
        binding: [u8; 32],
        calls: Cell<usize>,
        stop_after: Option<usize>,
        mutate: Option<PathBuf>,
    }
    impl BarrierEvidence for Barrier {
        fn is_held(&self) -> bool {
            let next = self.calls.get() + 1;
            self.calls.set(next);
            if next == 5 {
                if let Some(path) = &self.mutate {
                    fs::write(path, b"changed!").unwrap();
                }
            }
            self.stop_after.is_none_or(|limit| next <= limit)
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
    fn barrier(user: &UserContext) -> Barrier {
        Barrier {
            binding: user.user_binding(),
            calls: Cell::new(0),
            stop_after: None,
            mutate: None,
        }
    }
    fn limits() -> Limits {
        Limits {
            entries: 100,
            depth: 8,
            path_units: 4096,
        }
    }
    fn fixture() -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("quota-stage-tree-{}", uuid::Uuid::new_v4()));
        let source = root.join("source");
        let target = root.join("target");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&source).unwrap();
        fs::create_dir(&target).unwrap();
        (root, source, target)
    }
    fn stage_path(target: &std::path::Path, journal: &Journal) -> PathBuf {
        target.join(format!(
            ".quota-maestro-stage-{}",
            uuid::Uuid::from_bytes(journal.transaction_id())
        ))
    }
    fn finish(root: PathBuf, source: PathBuf, target: PathBuf) {
        fs::remove_dir(source).unwrap();
        fs::remove_dir(target).unwrap();
        fs::remove_dir(root).unwrap();
    }

    fn grant_fixture_everyone_read(path: &std::path::Path) {
        // Only a freshly created, UUID-named test fixture is passed here.
        let status = std::process::Command::new("icacls.exe")
            .arg(path)
            .arg("/grant")
            .arg("*S-1-1-0:(OI)(CI)(RX)")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn mismatched_user_is_rejected_before_creating_stage() {
        let (root, source_path, target_path) = fixture();
        let user = UserContext::for_test([47; 32]);
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let barrier = barrier(&user);
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let target = acquire_leaf_directory(&target_path).unwrap();
        assert!(matches!(
            stage_tree(
                &mut source,
                &target,
                &user,
                &journal,
                &barrier,
                limits(),
                100,
                100
            ),
            Err(TreeStageError::Refused)
        ));
        assert!(fs::read_dir(&target_path).unwrap().next().is_none());
        drop(target);
        drop(source);
        finish(root, source_path, target_path);
    }

    #[test]
    fn unsupported_directory_attributes_are_refused() {
        use windows::Win32::Storage::FileSystem::FILE_ATTRIBUTE_TEMPORARY;
        assert_eq!(
            directory_settable_attributes(FILE_ATTRIBUTE_DIRECTORY.0 | FILE_ATTRIBUTE_TEMPORARY.0),
            Err(TreeStageError::Refused)
        );
        assert_eq!(
            directory_settable_attributes(FILE_ATTRIBUTE_HIDDEN.0),
            Err(TreeStageError::Refused)
        );
        assert_eq!(
            directory_settable_attributes(FILE_ATTRIBUTE_DIRECTORY.0).unwrap(),
            FILE_ATTRIBUTE_NORMAL.0
        );
    }

    #[test]
    fn interrupted_publication_recovers_in_authority_then_journal_order() {
        use crate::commit_recovery::{
            CommitPrerequisites, CommitRecoveryError, DurableAuthorityRecord,
            PublishedCommitRecovery,
        };

        struct LiveBarrier {
            binding: [u8; 32],
            held: Cell<bool>,
        }
        impl BarrierEvidence for LiveBarrier {
            fn is_held(&self) -> bool {
                self.held.get()
            }
            fn generation(&self) -> u64 {
                7
            }
            fn old_baseline_unchanged(&self) -> bool {
                true
            }
            fn current_user_matches(&self, binding: [u8; 32]) -> bool {
                binding == self.binding
            }
        }
        struct Authority<'a> {
            barrier: &'a LiveBarrier,
            mode: &'a str,
            source: PathBuf,
            calls: usize,
            expected_tx: [u8; 16],
        }
        impl DurableAuthorityRecord for Authority<'_> {
            type Error = ();
            fn persist_new_authority_and_flush(
                &mut self,
                tx: [u8; 16],
                user: [u8; 32],
                _: StageIdentity,
                _: [u8; 32],
                _: [u8; 32],
            ) -> Result<(), ()> {
                assert_eq!(tx, self.expected_tx);
                assert_eq!(user, self.barrier.binding);
                self.calls += 1;
                if self.mode == "authority_failure" {
                    return Err(());
                }
                if self.mode == "barrier_lost" {
                    self.barrier.held.set(false);
                }
                if self.mode == "source_changed_during_authority" {
                    fs::write(&self.source, b"new data").unwrap();
                }
                Ok(())
            }
        }
        for mode in [
            "success",
            "missing_proof",
            "source_changed",
            "authority_failure",
            "barrier_lost",
            "source_changed_during_authority",
        ] {
            let (root, source_path, target_path) = fixture();
            let root_abs = fs::canonicalize(&root).unwrap();
            let temp_abs = fs::canonicalize(std::env::temp_dir()).unwrap();
            assert_eq!(root_abs.parent(), Some(temp_abs.as_path()));
            assert!(root_abs
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("quota-stage-tree-"));
            let parent_abs = fs::canonicalize(&target_path).unwrap();
            assert_eq!(parent_abs.parent(), Some(root_abs.as_path()));
            let destination = target_path.join("QuotaMaestro");
            assert_eq!(destination.file_name(), Some(OsStr::new("QuotaMaestro")));
            fs::write(source_path.join("data"), b"old data").unwrap();
            let user = crate::user_context::current_user_context().unwrap();
            let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
            let barrier = LiveBarrier {
                binding: user.user_binding(),
                held: Cell::new(true),
            };
            let mut source = acquire_leaf_directory(&source_path).unwrap();
            let parent = acquire_leaf_directory(&target_path).unwrap();
            let mut log = JournalLog::initialize(
                parent.create_journal(&user).unwrap(),
                &user,
                journal.clone(),
            )
            .unwrap();
            let mut stage = stage_tree(
                &mut source,
                &parent,
                &user,
                &journal,
                &barrier,
                limits(),
                100,
                100,
            )
            .unwrap();
            let staging_path = target_path.join(stage.directory_name());
            assert_eq!(
                fs::canonicalize(&staging_path).unwrap().parent(),
                Some(parent_abs.as_path())
            );
            stage.record_staged(&mut log, &user).unwrap();
            log.advance(Phase::Prepared).unwrap();
            stage.publish_prepared(&mut log, &user, true).unwrap();
            drop(stage);
            drop(log);
            let mut log = JournalLog::recover(parent.open_journal(&user).unwrap(), &user).unwrap();
            assert_eq!(log.current().unwrap().phase(), Phase::Prepared);
            let mut destination_lease = acquire_leaf_directory(&destination).unwrap();
            if mode == "source_changed" {
                fs::write(source_path.join("data"), b"new data").unwrap();
            }
            let mut authority = Authority {
                barrier: &barrier,
                mode,
                source: source_path.join("data"),
                calls: 0,
                expected_tx: journal.transaction_id(),
            };
            let prerequisites = || CommitPrerequisites {
                user_and_paths_verified: true,
                source_and_target_security_verified: true,
                complete_metadata_verified: true,
                history_and_authority_preflight_verified: mode != "missing_proof",
                staging_absence_verified: true,
                rename_and_storage_durable: true,
                barrier_generation: 7,
            };
            let mut recovery = PublishedCommitRecovery::default();
            let outcome = recovery.attempt(
                &mut log,
                &user,
                &mut source,
                &mut destination_lease,
                &barrier,
                prerequisites(),
                &mut authority,
                limits(),
                100,
                100,
            );
            match mode {
                "success" => assert_eq!(outcome, Ok(())),
                "missing_proof" | "source_changed" => {
                    assert_eq!(outcome, Err(CommitRecoveryError::Refused))
                }
                _ => assert_eq!(outcome, Err(CommitRecoveryError::OutcomeUncertain)),
            }
            assert_eq!(
                authority.calls,
                if mode == "missing_proof" || mode == "source_changed" {
                    0
                } else {
                    1
                }
            );
            assert_eq!(
                log.current().unwrap().phase(),
                if mode == "success" {
                    Phase::Committed
                } else {
                    Phase::Prepared
                }
            );
            assert_eq!(
                recovery.attempt(
                    &mut log,
                    &user,
                    &mut source,
                    &mut destination_lease,
                    &barrier,
                    prerequisites(),
                    &mut authority,
                    limits(),
                    100,
                    100
                ),
                Err(CommitRecoveryError::Refused)
            );
            drop(destination_lease);
            drop(log);
            drop(parent);
            drop(source);
            assert_eq!(fs::read(destination.join("data")).unwrap(), b"old data");
            fs::remove_file(destination.join("data")).unwrap();
            fs::remove_dir(destination).unwrap();
            fs::remove_file(target_path.join("quota-maestro-migration.journal")).unwrap();
            fs::remove_file(source_path.join("data")).unwrap();
            finish(root, source_path, target_path);
        }
    }

    #[test]
    fn interrupted_publication_records_private_authority_before_committed() {
        use crate::{
            authority_store::AuthorityStore,
            commit_recovery::{CommitPrerequisites, PublishedCommitRecovery},
        };
        let (root, source_path, target_path) = fixture();
        let root_abs = fs::canonicalize(&root).unwrap();
        let temp_abs = fs::canonicalize(std::env::temp_dir()).unwrap();
        assert_eq!(root_abs.parent(), Some(temp_abs.as_path()));
        assert!(root_abs
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("quota-stage-tree-"));
        let parent_abs = fs::canonicalize(&target_path).unwrap();
        assert_eq!(parent_abs.parent(), Some(root_abs.as_path()));
        let destination = target_path.join("QuotaMaestro");
        assert_eq!(destination.file_name(), Some(OsStr::new("QuotaMaestro")));
        fs::write(source_path.join("data"), b"old data").unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let barrier = barrier(&user);
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let parent = acquire_leaf_directory(&target_path).unwrap();
        let mut log = JournalLog::initialize(
            parent.create_journal(&user).unwrap(),
            &user,
            journal.clone(),
        )
        .unwrap();
        let mut authority =
            AuthorityStore::create(parent.create_authority(&user).unwrap(), &user).unwrap();
        let mut stage = stage_tree(
            &mut source,
            &parent,
            &user,
            &journal,
            &barrier,
            limits(),
            100,
            100,
        )
        .unwrap();
        let staging_path = target_path.join(stage.directory_name());
        assert_eq!(
            fs::canonicalize(&staging_path).unwrap().parent(),
            Some(parent_abs.as_path())
        );
        stage.record_staged(&mut log, &user).unwrap();
        log.advance(Phase::Prepared).unwrap();
        stage.publish_prepared(&mut log, &user, true).unwrap();
        drop(stage);
        drop(log);
        let mut log = JournalLog::recover(parent.open_journal(&user).unwrap(), &user).unwrap();
        let mut target = acquire_leaf_directory(&destination).unwrap();
        let prerequisites = CommitPrerequisites {
            user_and_paths_verified: true,
            source_and_target_security_verified: true,
            complete_metadata_verified: true,
            history_and_authority_preflight_verified: true,
            staging_absence_verified: true,
            rename_and_storage_durable: true,
            barrier_generation: 1,
        };
        PublishedCommitRecovery::default()
            .attempt(
                &mut log,
                &user,
                &mut source,
                &mut target,
                &barrier,
                prerequisites,
                &mut authority,
                limits(),
                100,
                100,
            )
            .unwrap();
        let current = log.current().unwrap();
        assert_eq!(current.phase(), Phase::Committed);
        let identity = current.stage_identity().unwrap();
        let content = current.stage_content_digest().unwrap();
        let metadata = current.stage_metadata_digest().unwrap();
        assert!(authority
            .matches(journal.transaction_id(), identity, content, metadata)
            .unwrap());
        drop(authority);
        drop(log);
        let mut authority =
            AuthorityStore::open(parent.open_authority(&user).unwrap(), &user).unwrap();
        assert!(authority
            .matches(journal.transaction_id(), identity, content, metadata)
            .unwrap());
        let log = JournalLog::recover(parent.open_journal(&user).unwrap(), &user).unwrap();
        assert_eq!(log.current().unwrap().phase(), Phase::Committed);
        drop(log);
        drop(authority);
        drop(target);
        drop(parent);
        drop(source);
        assert_eq!(fs::read(destination.join("data")).unwrap(), b"old data");
        fs::remove_file(destination.join("data")).unwrap();
        fs::remove_dir(destination).unwrap();
        fs::remove_file(target_path.join("quota-maestro-migration.journal")).unwrap();
        fs::remove_file(target_path.join("quota-maestro-authority.record")).unwrap();
        fs::remove_file(source_path.join("data")).unwrap();
        finish(root, source_path, target_path);
    }

    #[test]
    fn publication_uses_prepared_log_and_never_overwrites_or_ignores_changes() {
        for mode in [
            "success",
            "collision",
            "source_changed",
            "stage_changed",
            "unverified_history",
            "wrong_phase",
            "no_stage_identity",
            "no_metadata_digest",
        ] {
            let (root, source_path, target_path) = fixture();
            let root_abs = fs::canonicalize(&root).unwrap();
            let temp_abs = fs::canonicalize(std::env::temp_dir()).unwrap();
            assert_eq!(root_abs.parent(), Some(temp_abs.as_path()));
            assert!(root_abs
                .file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("quota-stage-tree-"));
            let parent_abs = fs::canonicalize(&target_path).unwrap();
            assert_eq!(parent_abs.parent(), Some(root_abs.as_path()));
            assert_eq!(
                fs::canonicalize(&source_path).unwrap().parent(),
                Some(root_abs.as_path())
            );
            let final_path = target_path.join("QuotaMaestro");
            assert_eq!(final_path.file_name(), Some(OsStr::new("QuotaMaestro")));
            fs::write(source_path.join("data"), b"old data").unwrap();
            fs::create_dir(source_path.join("目录")).unwrap();
            fs::create_dir(source_path.join("目录").join("空")).unwrap();
            fs::write(
                source_path.join("目录").join("私密"),
                b"opaque fixture contents",
            )
            .unwrap();
            let private_source = source_path.join("目录").join("私密");
            let mut permissions = fs::metadata(&private_source).unwrap().permissions();
            permissions.set_readonly(true);
            fs::set_permissions(&private_source, permissions).unwrap();
            let user = crate::user_context::current_user_context().unwrap();
            let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
            let barrier = barrier(&user);
            let mut source = acquire_leaf_directory(&source_path).unwrap();
            let target = acquire_leaf_directory(&target_path).unwrap();
            let mut log = JournalLog::initialize(
                target.create_journal(&user).unwrap(),
                &user,
                journal.clone(),
            )
            .unwrap();
            let mut stage = stage_tree(
                &mut source,
                &target,
                &user,
                &journal,
                &barrier,
                limits(),
                100,
                100,
            )
            .unwrap();
            let staged_path = target_path.join(stage.directory_name());
            assert_eq!(
                fs::canonicalize(&staged_path).unwrap().parent(),
                Some(parent_abs.as_path())
            );
            if mode == "no_stage_identity" {
                log.advance(Phase::Staged).unwrap();
            } else if mode == "no_metadata_digest" {
                let digest = fingerprint_inventory(&stage.staged, &stage.receipts).unwrap();
                log.advance_staged_content_only(stage.staged.root_identity(), digest)
                    .unwrap();
            } else {
                stage.record_staged(&mut log, &user).unwrap();
            }
            if mode != "wrong_phase" {
                log.advance(Phase::Prepared).unwrap();
            }
            if mode == "collision" {
                fs::create_dir(&final_path).unwrap();
                assert_eq!(
                    fs::canonicalize(&final_path).unwrap().parent(),
                    Some(parent_abs.as_path())
                );
                fs::write(final_path.join("sentinel"), b"do not replace").unwrap();
            } else if mode == "source_changed" {
                fs::write(source_path.join("data"), b"new data").unwrap();
            } else if mode == "stage_changed" {
                fs::write(staged_path.join("data"), b"bad data").unwrap();
            }
            let outcome = stage.publish_prepared(&mut log, &user, mode != "unverified_history");
            match mode {
                "success" => assert_eq!(outcome, Ok(())),
                "collision" => assert_eq!(outcome, Err(PublishError::OutcomeUncertain)),
                _ => assert_eq!(outcome, Err(PublishError::Refused)),
            }
            assert_eq!(
                stage.publish_prepared(&mut log, &user, true),
                Err(PublishError::Refused)
            );
            assert_eq!(
                log.current().unwrap().phase(),
                if mode == "wrong_phase" {
                    Phase::Staged
                } else {
                    Phase::Prepared
                }
            );
            drop(stage);
            drop(log);
            let journal_bytes =
                fs::read(target_path.join("quota-maestro-migration.journal")).unwrap();
            assert!(!journal_bytes
                .windows(b"opaque fixture contents".len())
                .any(|part| part == b"opaque fixture contents"));
            assert!(!journal_bytes
                .windows("私密".as_bytes().len())
                .any(|part| part == "私密".as_bytes()));
            let mut recovered =
                JournalLog::recover(target.open_journal(&user).unwrap(), &user).unwrap();
            if mode == "success" || mode == "collision" {
                let mut published = acquire_leaf_directory(&final_path).unwrap();
                assert_eq!(
                    crate::recovery::prepared_target_identity_matches(
                        &mut recovered,
                        &user,
                        &published
                    ),
                    mode == "success"
                );
                assert_eq!(
                    crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ),
                    mode == "success"
                );
                assert_eq!(
                    crate::recovery::prepared_target_snapshot_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ),
                    mode == "success"
                );
                drop(published);
                if mode == "success" {
                    use std::os::windows::{
                        fs::{MetadataExt, OpenOptionsExt},
                        io::AsRawHandle,
                    };
                    use std::time::{Duration, UNIX_EPOCH};
                    use windows::Win32::Storage::FileSystem::{
                        FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
                    };
                    let directory = final_path.join("目录");
                    let original_time = fs::metadata(&directory).unwrap().modified().unwrap();
                    let open_directory = || {
                        fs::OpenOptions::new()
                            .access_mode(FILE_WRITE_ATTRIBUTES.0)
                            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                            .open(&directory)
                            .unwrap()
                    };
                    open_directory()
                        .set_times(
                            std::fs::FileTimes::new()
                                .set_modified(UNIX_EPOCH + Duration::from_secs(1_000_000_000)),
                        )
                        .unwrap();
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    assert!(!crate::recovery::prepared_target_snapshot_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    drop(published);
                    open_directory()
                        .set_times(std::fs::FileTimes::new().set_modified(original_time))
                        .unwrap();
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(crate::recovery::prepared_target_snapshot_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    drop(published);
                    let original_attributes = fs::metadata(&directory).unwrap().file_attributes();
                    let handle = open_directory();
                    stage_file::set_handle_attributes(
                        windows::Win32::Foundation::HANDLE(handle.as_raw_handle()),
                        directory_settable_attributes(
                            original_attributes | FILE_ATTRIBUTE_HIDDEN.0,
                        )
                        .unwrap(),
                    )
                    .unwrap();
                    drop(handle);
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    assert!(!crate::recovery::prepared_target_snapshot_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    drop(published);
                    let handle = open_directory();
                    stage_file::set_handle_attributes(
                        windows::Win32::Foundation::HANDLE(handle.as_raw_handle()),
                        directory_settable_attributes(original_attributes).unwrap(),
                    )
                    .unwrap();
                    drop(handle);
                    let data_path = final_path.join("data");
                    let mut permissions = fs::metadata(&data_path).unwrap().permissions();
                    permissions.set_readonly(true);
                    fs::set_permissions(&data_path, permissions).unwrap();
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    assert!(!crate::recovery::prepared_target_snapshot_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    drop(published);
                    let mut permissions = fs::metadata(&data_path).unwrap().permissions();
                    permissions.set_readonly(false);
                    fs::set_permissions(&data_path, permissions).unwrap();
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(!crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        8
                    ));
                    drop(published);
                    fs::write(final_path.join("data"), b"bad data").unwrap();
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(crate::recovery::prepared_target_identity_matches(
                        &mut recovered,
                        &user,
                        &published
                    ));
                    assert!(!crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    drop(published);
                    fs::write(final_path.join("data"), b"old data").unwrap();
                    fs::remove_dir(final_path.join("目录").join("空")).unwrap();
                    fs::create_dir(final_path.join("目录").join("different")).unwrap();
                    let mut published = acquire_leaf_directory(&final_path).unwrap();
                    assert!(!crate::recovery::prepared_target_content_matches(
                        &mut recovered,
                        &user,
                        &mut published,
                        limits(),
                        100,
                        100
                    ));
                    drop(published);
                    fs::remove_dir(final_path.join("目录").join("different")).unwrap();
                    fs::create_dir(final_path.join("目录").join("空")).unwrap();
                }
            }
            if mode == "no_stage_identity" {
                let unpublished = acquire_leaf_directory(&staged_path).unwrap();
                assert!(!crate::recovery::prepared_target_identity_matches(
                    &mut recovered,
                    &user,
                    &unpublished
                ));
                drop(unpublished);
            }
            if mode == "no_metadata_digest" {
                let mut unpublished = acquire_leaf_directory(&staged_path).unwrap();
                assert!(crate::recovery::prepared_target_content_matches(
                    &mut recovered,
                    &user,
                    &mut unpublished,
                    limits(),
                    100,
                    100
                ));
                assert!(!crate::recovery::prepared_target_snapshot_matches(
                    &mut recovered,
                    &user,
                    &mut unpublished,
                    limits(),
                    100,
                    100
                ));
                drop(unpublished);
            }
            drop(recovered);
            drop(target);
            drop(source);
            if mode == "success" {
                assert!(!staged_path.exists());
                assert_eq!(fs::read(final_path.join("data")).unwrap(), b"old data");
                fs::remove_file(final_path.join("data")).unwrap();
                let private_file = final_path.join("目录").join("私密");
                let mut permissions = fs::metadata(&private_file).unwrap().permissions();
                assert!(permissions.readonly());
                permissions.set_readonly(false);
                fs::set_permissions(&private_file, permissions).unwrap();
                fs::remove_file(final_path.join("目录").join("私密")).unwrap();
                fs::remove_dir(final_path.join("目录").join("空")).unwrap();
                fs::remove_dir(final_path.join("目录")).unwrap();
                fs::remove_dir(&final_path).unwrap();
            } else {
                assert_eq!(
                    fs::read(staged_path.join("data")).unwrap(),
                    if mode == "stage_changed" {
                        b"bad data"
                    } else {
                        b"old data"
                    }
                );
                fs::remove_file(staged_path.join("data")).unwrap();
                let private_file = staged_path.join("目录").join("私密");
                let mut permissions = fs::metadata(&private_file).unwrap().permissions();
                assert!(permissions.readonly());
                permissions.set_readonly(false);
                fs::set_permissions(&private_file, permissions).unwrap();
                fs::remove_file(staged_path.join("目录").join("私密")).unwrap();
                fs::remove_dir(staged_path.join("目录").join("空")).unwrap();
                fs::remove_dir(staged_path.join("目录")).unwrap();
                fs::remove_dir(&staged_path).unwrap();
                if mode == "collision" {
                    assert_eq!(
                        fs::read(final_path.join("sentinel")).unwrap(),
                        b"do not replace"
                    );
                    fs::remove_file(final_path.join("sentinel")).unwrap();
                    fs::remove_dir(&final_path).unwrap();
                }
            }
            fs::remove_file(target_path.join("quota-maestro-migration.journal")).unwrap();
            fs::remove_file(source_path.join("data")).unwrap();
            let mut permissions = fs::metadata(&private_source).unwrap().permissions();
            permissions.set_readonly(false);
            fs::set_permissions(&private_source, permissions).unwrap();
            fs::remove_file(source_path.join("目录").join("私密")).unwrap();
            fs::remove_dir(source_path.join("目录").join("空")).unwrap();
            fs::remove_dir(source_path.join("目录")).unwrap();
            finish(root, source_path, target_path);
        }
    }

    #[test]
    fn stages_root_nested_and_empty_directory_metadata() {
        use std::os::windows::{
            fs::{FileTimesExt, MetadataExt, OpenOptionsExt},
            io::AsRawHandle,
        };
        use std::time::{Duration, UNIX_EPOCH};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES,
        };

        let (root, source_path, target_path) = fixture();
        let nested = source_path.join("nested");
        let empty = nested.join("empty");
        fs::create_dir(&nested).unwrap();
        fs::create_dir(&empty).unwrap();
        fs::write(nested.join("data"), b"data").unwrap();
        let set_attributes = |path: &std::path::Path, attributes: u32| {
            let file = fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(path)
                .unwrap();
            stage_file::set_handle_attributes(
                windows::Win32::Foundation::HANDLE(file.as_raw_handle()),
                attributes,
            )
            .unwrap();
        };
        set_attributes(
            &source_path,
            FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_ARCHIVE.0,
        );
        set_attributes(
            &nested,
            FILE_ATTRIBUTE_READONLY.0 | FILE_ATTRIBUTE_NOT_CONTENT_INDEXED.0,
        );
        set_attributes(&empty, FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_HIDDEN.0);
        for (index, path) in [&source_path, &nested, &empty].into_iter().enumerate() {
            let file = fs::OpenOptions::new()
                .access_mode(FILE_WRITE_ATTRIBUTES.0)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS.0)
                .open(path)
                .unwrap();
            file.set_times(
                std::fs::FileTimes::new()
                    .set_created(UNIX_EPOCH + Duration::from_secs(1_000_000_000 + index as u64))
                    .set_modified(UNIX_EPOCH + Duration::from_secs(1_100_000_000 + index as u64)),
            )
            .unwrap();
        }
        let user = crate::user_context::current_user_context().unwrap();
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let barrier = barrier(&user);
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let target = acquire_leaf_directory(&target_path).unwrap();
        let stage = stage_tree(
            &mut source,
            &target,
            &user,
            &journal,
            &barrier,
            limits(),
            100,
            100,
        )
        .unwrap();
        let staged = target_path.join(stage.directory_name());
        drop(stage);
        for (old, new) in [
            (&source_path, &staged),
            (&nested, &staged.join("nested")),
            (&empty, &staged.join("nested").join("empty")),
        ] {
            let original = fs::metadata(old).unwrap();
            let copy = fs::metadata(new).unwrap();
            assert_eq!(original.created().unwrap(), copy.created().unwrap());
            assert_eq!(original.modified().unwrap(), copy.modified().unwrap());
            assert_eq!(original.file_attributes(), copy.file_attributes());
        }
        drop(target);
        drop(source);
        for path in [
            &source_path,
            &nested,
            &empty,
            &staged,
            &staged.join("nested"),
            &staged.join("nested").join("empty"),
        ] {
            set_attributes(path, FILE_ATTRIBUTE_NORMAL.0);
        }
        fs::remove_file(staged.join("nested").join("data")).unwrap();
        fs::remove_dir(staged.join("nested").join("empty")).unwrap();
        fs::remove_dir(staged.join("nested")).unwrap();
        fs::remove_dir(staged).unwrap();
        fs::remove_file(nested.join("data")).unwrap();
        fs::remove_dir(empty).unwrap();
        fs::remove_dir(nested).unwrap();
        finish(root, source_path, target_path);
    }

    #[test]
    fn stages_unknown_files_and_empty_directories_without_overwriting() {
        let (root, source_path, target_path) = fixture();
        fs::create_dir(source_path.join("历史 空格")).unwrap();
        fs::create_dir(source_path.join("历史 空格").join("empty")).unwrap();
        fs::write(source_path.join("unknown.bin"), b"first").unwrap();
        fs::write(source_path.join("历史 空格").join("opaque"), b"second").unwrap();
        grant_fixture_everyone_read(&target_path);
        let user = crate::user_context::current_user_context().unwrap();
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let barrier = barrier(&user);
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let target = acquire_leaf_directory(&target_path).unwrap();
        let stage = stage_tree(
            &mut source,
            &target,
            &user,
            &journal,
            &barrier,
            limits(),
            100,
            200,
        )
        .unwrap();
        assert_eq!(stage.file_count(), 2);
        assert_eq!(stage.byte_count(), 11);
        assert!(stage.barrier_still_valid());
        let acl = PrivateAcl::new(&user).unwrap();
        stage._directory.validate_private(&acl, &user).unwrap();
        let child = stage
            ._directory
            .open_private_child(OsStr::new("历史 空格"), &acl, &user)
            .unwrap();
        child.validate_private(&acl, &user).unwrap();
        let empty = child
            .open_private_child(OsStr::new("empty"), &acl, &user)
            .unwrap();
        empty.validate_private(&acl, &user).unwrap();
        drop(empty);
        drop(
            stage_file::open_private_stage_for_verify(&child, OsStr::new("opaque"), &acl, &user)
                .unwrap(),
        );
        drop(child);
        let staged = target_path.join(stage.directory_name());
        grant_fixture_everyone_read(&staged);
        assert!(stage._directory.validate_private(&acl, &user).is_err());
        drop(stage);
        assert_eq!(fs::read(staged.join("unknown.bin")).unwrap(), b"first");
        assert_eq!(
            fs::read(staged.join("历史 空格").join("opaque")).unwrap(),
            b"second"
        );
        assert!(staged.join("历史 空格").join("empty").is_dir());
        assert!(stage_tree(
            &mut source,
            &target,
            &user,
            &journal,
            &barrier,
            limits(),
            100,
            200
        )
        .is_err());
        assert_eq!(fs::read(staged.join("unknown.bin")).unwrap(), b"first");
        drop(target);
        drop(source);
        fs::remove_file(staged.join("unknown.bin")).unwrap();
        fs::remove_file(staged.join("历史 空格").join("opaque")).unwrap();
        fs::remove_dir(staged.join("历史 空格").join("empty")).unwrap();
        fs::remove_dir(staged.join("历史 空格")).unwrap();
        fs::remove_dir(staged).unwrap();
        fs::remove_file(source_path.join("unknown.bin")).unwrap();
        fs::remove_file(source_path.join("历史 空格").join("opaque")).unwrap();
        fs::remove_dir(source_path.join("历史 空格").join("empty")).unwrap();
        fs::remove_dir(source_path.join("历史 空格")).unwrap();
        finish(root, source_path, target_path);
    }

    #[test]
    fn barrier_loss_keeps_partial_stage_and_never_changes_source() {
        let (root, source_path, target_path) = fixture();
        fs::write(source_path.join("sample"), b"original").unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let mut barrier = barrier(&user);
        barrier.stop_after = Some(4);
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let target = acquire_leaf_directory(&target_path).unwrap();
        assert!(matches!(
            stage_tree(
                &mut source,
                &target,
                &user,
                &journal,
                &barrier,
                limits(),
                100,
                100
            ),
            Err(TreeStageError::BarrierLost)
        ));
        let staged = stage_path(&target_path, &journal);
        assert_eq!(fs::read(staged.join("sample")).unwrap(), b"original");
        assert_eq!(fs::read(source_path.join("sample")).unwrap(), b"original");
        drop(target);
        drop(source);
        fs::remove_file(staged.join("sample")).unwrap();
        fs::remove_dir(staged).unwrap();
        fs::remove_file(source_path.join("sample")).unwrap();
        finish(root, source_path, target_path);
    }

    #[test]
    fn same_size_source_change_is_caught_by_content_recheck() {
        let (root, source_path, target_path) = fixture();
        let original = source_path.join("sample");
        fs::write(&original, b"original").unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let mut barrier = barrier(&user);
        barrier.mutate = Some(original.clone());
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let target = acquire_leaf_directory(&target_path).unwrap();
        assert!(matches!(
            stage_tree(
                &mut source,
                &target,
                &user,
                &journal,
                &barrier,
                limits(),
                100,
                100
            ),
            Err(TreeStageError::File)
        ));
        let staged = stage_path(&target_path, &journal);
        assert_eq!(fs::read(&original).unwrap(), b"changed!");
        assert_eq!(fs::read(staged.join("sample")).unwrap(), b"original");
        drop(target);
        drop(source);
        fs::remove_file(staged.join("sample")).unwrap();
        fs::remove_dir(staged).unwrap();
        fs::remove_file(original).unwrap();
        finish(root, source_path, target_path);
    }

    #[test]
    fn refuses_source_descendant_and_overlapping_names_before_copy() {
        let (root, source_path, target_path) = fixture();
        let nested = source_path.join("nested");
        fs::create_dir(&nested).unwrap();
        let user = crate::user_context::current_user_context().unwrap();
        let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
        let barrier = barrier(&user);
        let mut source = acquire_leaf_directory(&source_path).unwrap();
        let nested_handle = acquire_leaf_directory(&nested).unwrap();
        assert!(stage_tree(
            &mut source,
            &nested_handle,
            &user,
            &journal,
            &barrier,
            limits(),
            100,
            100
        )
        .is_err());
        assert!(fs::read_dir(&nested).unwrap().next().is_none());
        drop(nested_handle);
        let staged = stage_path(&target_path, &journal);
        fs::create_dir(&staged).unwrap();
        fs::write(staged.join("keep"), b"untouched").unwrap();
        let target = acquire_leaf_directory(&target_path).unwrap();
        assert!(stage_tree(
            &mut source,
            &target,
            &user,
            &journal,
            &barrier,
            limits(),
            100,
            100
        )
        .is_err());
        assert_eq!(fs::read(staged.join("keep")).unwrap(), b"untouched");
        drop(target);
        drop(source);
        fs::remove_file(staged.join("keep")).unwrap();
        fs::remove_dir(staged).unwrap();
        fs::remove_dir(nested).unwrap();
        finish(root, source_path, target_path);
    }

    #[test]
    fn unsupported_stream_is_preserved_and_staging_remains_uncommitted() {
        let (root, source_path, target_path) = fixture();
        let file = source_path.join("sample");
        fs::write(&file, b"original").unwrap();
        let stream = PathBuf::from(format!("{}:extra", file.display()));
        if fs::write(&stream, b"private stream").is_ok() {
            let user = crate::user_context::current_user_context().unwrap();
            let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
            let barrier = barrier(&user);
            let mut source = acquire_leaf_directory(&source_path).unwrap();
            let target = acquire_leaf_directory(&target_path).unwrap();
            assert!(matches!(
                stage_tree(
                    &mut source,
                    &target,
                    &user,
                    &journal,
                    &barrier,
                    limits(),
                    100,
                    100
                ),
                Err(TreeStageError::File)
            ));
            let staged = stage_path(&target_path, &journal);
            assert!(fs::read_dir(&staged).unwrap().next().is_none());
            assert_eq!(fs::read(&stream).unwrap(), b"private stream");
            drop(target);
            drop(source);
            fs::remove_dir(staged).unwrap();
        }
        fs::remove_file(file).unwrap();
        finish(root, source_path, target_path);
    }
}
