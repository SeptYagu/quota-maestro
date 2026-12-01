//! Experimental recovery after the staged root was renamed but the journal
//! is still `prepared`. This is not connected to product startup.
//!
//! The caller must independently prove user/path/ACL trust, durable storage,
//! absence of a prior write grant and a continuous barrier covering *all*
//! old and new writers. No such complete proof or production authority store
//! exists yet. A successful return records `committed` only; it never grants
//! write access or replaces the required `write_possible` marker.

use crate::{
    directory_inventory::{directory_identity, Limits},
    gate::BarrierEvidence,
    journal::{Origin, Phase, StageIdentity},
    journal_log::JournalLog,
    leaf_guard::LeafDirectoryLease,
    recovery::prepared_target_snapshot_matches,
    stage_tree::fingerprint_existing_tree,
    user_context::UserContext,
};

/// Implementations must check existing state, be idempotent for the same
/// transaction and user, preserve contradictions, and durably flush the
/// authority record before returning success. Errors may have persisted it.
pub trait DurableAuthorityRecord {
    type Error;
    fn persist_new_authority_and_flush(
        &mut self,
        transaction: [u8; 16],
        user: [u8; 32],
        target: StageIdentity,
        content: [u8; 32],
        metadata: [u8; 32],
    ) -> Result<(), Self::Error>;
}

/// Independently verified facts. These flags do not establish the facts by
/// themselves; the barrier must keep them valid for this entire attempt.
pub struct CommitPrerequisites {
    pub user_and_paths_verified: bool,
    pub source_and_target_security_verified: bool,
    pub complete_metadata_verified: bool,
    pub history_and_authority_preflight_verified: bool,
    pub staging_absence_verified: bool,
    pub rename_and_storage_durable: bool,
    pub barrier_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommitRecoveryError {
    Refused,
    /// A write was attempted, or evidence was lost afterwards. Preserve both
    /// roots and inspect durable state before any retry or write grant.
    OutcomeUncertain,
}

/// One attempt only, including refusals; callers must perform a fresh recovery
/// audit rather than blindly retry after ambiguous writes.
#[derive(Default)]
pub struct PublishedCommitRecovery {
    attempted: bool,
}

impl PublishedCommitRecovery {
    pub fn attempt<B: BarrierEvidence, A: DurableAuthorityRecord>(
        &mut self,
        log: &mut JournalLog<'_>,
        user: &UserContext,
        source: &mut LeafDirectoryLease,
        target: &mut LeafDirectoryLease,
        barrier: &B,
        prerequisites: CommitPrerequisites,
        authority: &mut A,
        limits: Limits,
        max_file_bytes: u64,
        max_total_bytes: u64,
    ) -> Result<(), CommitRecoveryError> {
        if self.attempted {
            return Err(CommitRecoveryError::Refused);
        }
        self.attempted = true;
        if !prerequisites.user_and_paths_verified
            || !prerequisites.source_and_target_security_verified
            || !prerequisites.complete_metadata_verified
            || !prerequisites.history_and_authority_preflight_verified
            || !prerequisites.staging_absence_verified
            || !prerequisites.rename_and_storage_durable
        {
            return Err(CommitRecoveryError::Refused);
        }

        let generation = prerequisites.barrier_generation;
        let binding = user.user_binding();
        let held = || {
            barrier.is_held()
                && barrier.generation() == generation
                && barrier.current_user_matches(binding)
                && barrier.old_baseline_unchanged()
        };
        if !held() {
            return Err(CommitRecoveryError::Refused);
        }
        let journal = log
            .validated_current()
            .map_err(|_| CommitRecoveryError::Refused)?;
        if !journal.belongs_to(user)
            || journal.origin() != Origin::Legacy
            || journal.phase() != Phase::Prepared
        {
            return Err(CommitRecoveryError::Refused);
        }
        let transaction = journal.transaction_id();
        let identity = journal
            .stage_identity()
            .ok_or(CommitRecoveryError::Refused)?;
        let content = journal
            .stage_content_digest()
            .ok_or(CommitRecoveryError::Refused)?;
        let metadata = journal
            .stage_metadata_digest()
            .ok_or(CommitRecoveryError::Refused)?;
        if directory_identity(source.raw_directory_handle())
            .map_err(|_| CommitRecoveryError::Refused)?
            == directory_identity(target.raw_directory_handle())
                .map_err(|_| CommitRecoveryError::Refused)?
            || !held()
            || !prepared_target_snapshot_matches(
                log,
                user,
                target,
                limits,
                max_file_bytes,
                max_total_bytes,
            )
            || !held()
            || fingerprint_existing_tree(source, limits, max_file_bytes, max_total_bytes).ok()
                != Some((content, metadata))
            || !held()
            || !prepared_target_snapshot_matches(
                log,
                user,
                target,
                limits,
                max_file_bytes,
                max_total_bytes,
            )
            || !held()
        {
            return Err(CommitRecoveryError::Refused);
        }

        authority
            .persist_new_authority_and_flush(transaction, binding, identity, content, metadata)
            .map_err(|_| CommitRecoveryError::OutcomeUncertain)?;
        if !held()
            || !prepared_target_snapshot_matches(
                log,
                user,
                target,
                limits,
                max_file_bytes,
                max_total_bytes,
            )
            || !held()
            || fingerprint_existing_tree(source, limits, max_file_bytes, max_total_bytes).ok()
                != Some((content, metadata))
            || !held()
        {
            return Err(CommitRecoveryError::OutcomeUncertain);
        }
        log.advance(Phase::Committed)
            .map_err(|_| CommitRecoveryError::OutcomeUncertain)?;
        if !held() {
            return Err(CommitRecoveryError::OutcomeUncertain);
        }
        Ok(())
    }
}
