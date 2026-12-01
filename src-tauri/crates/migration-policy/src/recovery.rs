//! Bridge a recovered journal to conservative recovery decisions.
//!
//! This does not establish trusted paths, durable ordering, anti-replay,
//! writer exclusion or user identity. No observation is gathered here and no
//! decision authorizes writes. In particular, a complete journal prefix alone
//! cannot prove that a later write marker was never persisted. The caller must
//! independently prove that the recovered history is complete and current.
//! This experimental module is not connected to production startup.

use crate::{
    decide, journal::Phase, journal_log::JournalLog, user_context::UserContext, Decision, Evidence,
    Record,
};

/// Independently collected, current evidence; these flags are not verified by
/// this module. They must be protected by the actual coordination barrier.
pub struct RecoveryObservation {
    pub user_identity_verified: bool,
    /// A separate trusted mechanism has ruled out missing later records and
    /// rollback to a complete older prefix. A checksum or file flush is not it.
    pub history_complete_and_current: bool,
    /// Required for legacy fallback: supplemental version, reason and identity
    /// evidence required by the migration plan is independently validated.
    pub legacy_fallback_details_verified: bool,
    pub roots_checked: bool,
    pub old_root_exists: bool,
    pub new_root_exists: bool,
    pub staging_exists: bool,
    pub staging_owned: bool,
    pub old_root_unchanged_since_switch: bool,
    pub migration_barrier_held: bool,
    pub migration_barrier_generation: u64,
    pub legacy_writing_safe: bool,
}

/// Revalidate the open journal, bind its actual phase and user, and return a
/// proposed recovery action. A missing/damaged/unopenable journal must be
/// handled as `Stop` by the caller, never as a fresh installation.
pub fn decide_recovered(
    log: &mut JournalLog<'_>,
    user: &UserContext,
    observation: RecoveryObservation,
) -> Decision {
    if !observation.history_complete_and_current {
        return Decision::Stop;
    }
    let journal = match log.validated_current() {
        Ok(value) if value.belongs_to(user) => value,
        _ => return Decision::Stop,
    };
    let record = match journal.phase() {
        Phase::Discovered => Record::Discovered,
        Phase::LegacyAuthoritative if observation.legacy_fallback_details_verified => {
            Record::LegacyAuthoritative
        }
        Phase::LegacyAuthoritative => return Decision::Stop,
        Phase::Staged | Phase::Prepared => Record::PreCommit,
        Phase::Committed => Record::NewCommittedBeforeWrite,
        Phase::WritePossible | Phase::Verified => Record::NewMayBeWritten,
    };
    decide(Evidence {
        record,
        origin: Some(journal.origin()),
        transaction_id: Some(journal.transaction_id()),
        user_identity_verified: observation.user_identity_verified,
        record_matches_user: true,
        record_absence_proven: false,
        roots_checked: observation.roots_checked,
        old_root_exists: observation.old_root_exists,
        new_root_exists: observation.new_root_exists,
        staging_exists: observation.staging_exists,
        staging_owned: observation.staging_owned,
        old_root_unchanged_since_switch: observation.old_root_unchanged_since_switch,
        migration_barrier_held: observation.migration_barrier_held,
        migration_barrier_generation: observation.migration_barrier_generation,
        legacy_writing_safe: observation.legacy_writing_safe,
    })
}

/// Compare a held directory's file ID with the stage identity recorded in the
/// prepared journal. This is one clue only: file IDs can be reused, and this
/// does not validate the directory's path, contents, ACL, anti-replay,
/// durability, current user or writer barrier. It does not authorize recovery.
#[cfg(windows)]
pub fn prepared_target_identity_matches(
    log: &mut JournalLog<'_>,
    user: &UserContext,
    target: &crate::leaf_guard::LeafDirectoryLease,
) -> bool {
    let journal = match log.validated_current() {
        Ok(journal) if journal.belongs_to(user) && journal.phase() == Phase::Prepared => journal,
        _ => return false,
    };
    let Some(expected) = journal.stage_identity() else {
        return false;
    };
    crate::directory_inventory::directory_identity(target.raw_directory_handle())
        .is_ok_and(|actual| actual.as_stage_identity() == expected)
}

/// Re-read an already-held target and compare its identity and content/layout
/// digest with the prepared journal. Matching is evidence only, not permission
/// to write: ACLs, all metadata, anti-replay, trusted paths, durability and a
/// continuous writer barrier remain separate requirements.
#[cfg(windows)]
pub fn prepared_target_content_matches(
    log: &mut JournalLog<'_>,
    user: &UserContext,
    target: &mut crate::leaf_guard::LeafDirectoryLease,
    limits: crate::directory_inventory::Limits,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> bool {
    if !prepared_target_identity_matches(log, user, target) {
        return false;
    }
    let digest = match log.validated_current() {
        Ok(journal) => match journal.stage_content_digest() {
            Some(value) => value,
            None => return false,
        },
        Err(_) => return false,
    };
    match crate::stage_tree::fingerprint_existing_tree(
        target,
        limits,
        max_file_bytes,
        max_total_bytes,
    ) {
        Ok((actual, _)) if actual == digest => {
            prepared_target_identity_matches(log, user, target)
                && log
                    .validated_current()
                    .is_ok_and(|journal| journal.stage_content_digest() == Some(digest))
        }
        _ => false,
    }
}

/// Compare identity, content and selected metadata from one bounded scan.
/// This still does not validate ACLs, access times, unsupported metadata,
/// trusted ancestry, storage durability, anti-replay or a writer barrier.
#[cfg(windows)]
pub fn prepared_target_snapshot_matches(
    log: &mut JournalLog<'_>,
    user: &UserContext,
    target: &mut crate::leaf_guard::LeafDirectoryLease,
    limits: crate::directory_inventory::Limits,
    max_file_bytes: u64,
    max_total_bytes: u64,
) -> bool {
    if !prepared_target_identity_matches(log, user, target) {
        return false;
    }
    let (content, metadata) = match log.validated_current() {
        Ok(journal) => match (
            journal.stage_content_digest(),
            journal.stage_metadata_digest(),
        ) {
            (Some(content), Some(metadata)) => (content, metadata),
            _ => return false,
        },
        Err(_) => return false,
    };
    match crate::stage_tree::fingerprint_existing_tree(
        target,
        limits,
        max_file_bytes,
        max_total_bytes,
    ) {
        Ok(actual) if actual == (content, metadata) => {
            prepared_target_identity_matches(log, user, target)
                && log.validated_current().is_ok_and(|journal| {
                    journal.stage_content_digest() == Some(content)
                        && journal.stage_metadata_digest() == Some(metadata)
                })
        }
        _ => false,
    }
}
