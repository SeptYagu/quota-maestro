//! Experimental legacy-authority fallback. This is not a product write gate.
//!
//! A legacy record alone does not stop uncoordinated old binaries. The caller
//! must independently prove path/user identity, absence of a new root or
//! earlier new-root writes, durable history, format compatibility, and safe
//! concurrency for every writer. None of those proofs is implemented here.

use crate::{
    authority_store::{AuthorityStore, LegacyReason},
    directory_inventory::directory_identity,
    journal::{Origin, Phase},
    journal_log::JournalLog,
    leaf_guard::LeafDirectoryLease,
    user_context::UserContext,
};

/// A user-level coordination lease and live checks that cover the fallback's
/// actual writers and root paths. This need not be the migration barrier, but
/// `legacy_concurrency_safe` must not be inferred merely from the lease.
pub trait LegacyFallbackGuard {
    fn coordination_held(&self) -> bool;
    fn generation(&self) -> u64;
    fn current_user_matches(&self, binding: [u8; 32]) -> bool;
    fn roots_and_staging_safe(&self) -> bool;
    fn legacy_concurrency_safe(&self) -> bool;
}

pub struct FallbackPrerequisites {
    pub user_paths_and_security_verified: bool,
    pub history_and_existing_authority_verified: bool,
    pub version_and_format_compatible: bool,
    pub storage_durability_verified: bool,
    pub coordination_generation: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FallbackError {
    Refused,
    /// A record write may have happened. Preserve all state and re-audit.
    OutcomeUncertain,
}

#[derive(Default)]
pub struct LegacyFallback {
    attempted: bool,
}

impl LegacyFallback {
    /// Persist the legacy record first, then advance the journal. Success is
    /// not permission to write; all processes still need a common write gate.
    pub fn prepare<G: LegacyFallbackGuard>(
        &mut self,
        log: &mut JournalLog<'_>,
        authority: &mut AuthorityStore<'_, '_>,
        user: &UserContext,
        legacy_root: &LeafDirectoryLease,
        guard: &G,
        prerequisites: FallbackPrerequisites,
        version: &str,
        reason: LegacyReason,
    ) -> Result<(), FallbackError> {
        if self.attempted {
            return Err(FallbackError::Refused);
        }
        self.attempted = true;
        if !authority.belongs_to(user)
            || !prerequisites.user_paths_and_security_verified
            || !prerequisites.history_and_existing_authority_verified
            || !prerequisites.version_and_format_compatible
            || !prerequisites.storage_durability_verified
        {
            return Err(FallbackError::Refused);
        }
        let binding = user.user_binding();
        let generation = prerequisites.coordination_generation;
        let safe = || {
            guard.coordination_held()
                && guard.generation() == generation
                && guard.current_user_matches(binding)
                && guard.roots_and_staging_safe()
                && guard.legacy_concurrency_safe()
        };
        if !safe() {
            return Err(FallbackError::Refused);
        }
        let journal = log
            .validated_current()
            .map_err(|_| FallbackError::Refused)?;
        if !journal.belongs_to(user)
            || journal.origin() != Origin::Legacy
            || journal.phase() != Phase::Discovered
        {
            return Err(FallbackError::Refused);
        }
        let transaction = journal.transaction_id();
        let identity = directory_identity(legacy_root.raw_directory_handle())
            .map_err(|_| FallbackError::Refused)?
            .as_stage_identity();
        if !safe() {
            return Err(FallbackError::Refused);
        }
        authority
            .persist_legacy_authority_and_flush(transaction, identity, version, reason)
            .map_err(|_| FallbackError::OutcomeUncertain)?;
        if !safe()
            || directory_identity(legacy_root.raw_directory_handle())
                .ok()
                .map(|id| id.as_stage_identity())
                != Some(identity)
            || !authority
                .matches_legacy(transaction, identity, version, reason)
                .unwrap_or(false)
            || !log.validated_current().is_ok_and(|current| {
                current.belongs_to(user)
                    && current.transaction_id() == transaction
                    && current.origin() == Origin::Legacy
                    && current.phase() == Phase::Discovered
            })
            || !safe()
        {
            return Err(FallbackError::OutcomeUncertain);
        }
        log.advance(Phase::LegacyAuthoritative)
            .map_err(|_| FallbackError::OutcomeUncertain)?;
        if !safe() {
            return Err(FallbackError::OutcomeUncertain);
        }
        Ok(())
    }
}

/// Recheck a recovered legacy record and matching journal. A match is merely
/// evidence, never a write permit; the caller must revalidate the same facts
/// continuously and separately prove history, paths, ACLs and durability.
pub fn recovered_record_matches<G: LegacyFallbackGuard>(
    log: &mut JournalLog<'_>,
    authority: &mut AuthorityStore<'_, '_>,
    user: &UserContext,
    root: &LeafDirectoryLease,
    guard: &G,
    generation: u64,
    version: &str,
    reason: LegacyReason,
) -> bool {
    let binding = user.user_binding();
    let safe = || {
        guard.coordination_held()
            && guard.generation() == generation
            && guard.current_user_matches(binding)
            && guard.roots_and_staging_safe()
            && guard.legacy_concurrency_safe()
    };
    if !authority.belongs_to(user) || !safe() {
        return false;
    }
    let transaction = match log.validated_current() {
        Ok(journal)
            if journal.belongs_to(user)
                && journal.origin() == Origin::Legacy
                && journal.phase() == Phase::LegacyAuthoritative =>
        {
            journal.transaction_id()
        }
        _ => return false,
    };
    let identity = match directory_identity(root.raw_directory_handle()) {
        Ok(value) => value.as_stage_identity(),
        Err(_) => return false,
    };
    authority
        .matches_legacy(transaction, identity, version, reason)
        .unwrap_or(false)
        && safe()
        && log.validated_current().is_ok_and(|journal| {
            journal.belongs_to(user)
                && journal.origin() == Origin::Legacy
                && journal.phase() == Phase::LegacyAuthoritative
                && journal.transaction_id() == transaction
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commit_recovery::DurableAuthorityRecord, journal::Journal,
        leaf_guard::acquire_leaf_directory, user_context::current_user_context,
    };
    use std::{cell::Cell, fs, path::PathBuf};

    struct Guard {
        binding: [u8; 32],
        target: PathBuf,
        calls: Cell<usize>,
        stop_at: Option<usize>,
        writer_safe: Cell<bool>,
    }
    impl LegacyFallbackGuard for Guard {
        fn coordination_held(&self) -> bool {
            let count = self.calls.get() + 1;
            self.calls.set(count);
            self.stop_at.is_none_or(|stop| count < stop)
        }
        fn generation(&self) -> u64 {
            5
        }
        fn current_user_matches(&self, binding: [u8; 32]) -> bool {
            binding == self.binding
        }
        fn roots_and_staging_safe(&self) -> bool {
            matches!(fs::symlink_metadata(&self.target), Err(error) if error.kind() == std::io::ErrorKind::NotFound)
        }
        fn legacy_concurrency_safe(&self) -> bool {
            self.writer_safe.get()
        }
    }

    #[test]
    fn fallback_persists_legacy_before_journal_and_rechecks_on_restart() {
        for mode in [
            "success",
            "unsafe_writer",
            "target_exists",
            "authority_conflict",
            "guard_lost_after_record",
        ] {
            let root = std::env::temp_dir()
                .join(format!("quota-legacy-fallback-{}", uuid::Uuid::new_v4()));
            let old_path = root.join("old");
            let state_path = root.join("state");
            let target_path = root.join("QuotaMaestro");
            fs::create_dir(&root).unwrap();
            fs::create_dir(&old_path).unwrap();
            fs::create_dir(&state_path).unwrap();
            fs::write(old_path.join("settings"), b"legacy settings").unwrap();
            if mode == "target_exists" {
                fs::create_dir(&target_path).unwrap();
            }
            let user = current_user_context().unwrap();
            let journal = Journal::new_for_user(&user, Origin::Legacy).unwrap();
            let guard = Guard {
                binding: user.user_binding(),
                target: target_path.clone(),
                calls: Cell::new(0),
                stop_at: if mode == "guard_lost_after_record" {
                    Some(3)
                } else {
                    None
                },
                writer_safe: Cell::new(mode != "unsafe_writer"),
            };
            let old = acquire_leaf_directory(&old_path).unwrap();
            let state = acquire_leaf_directory(&state_path).unwrap();
            let mut log = JournalLog::initialize(
                state.create_journal(&user).unwrap(),
                &user,
                journal.clone(),
            )
            .unwrap();
            let mut authority =
                AuthorityStore::create(state.create_authority(&user).unwrap(), &user).unwrap();
            let identity = directory_identity(old.raw_directory_handle())
                .unwrap()
                .as_stage_identity();
            if mode == "authority_conflict" {
                authority
                    .persist_new_authority_and_flush(
                        journal.transaction_id(),
                        user.user_binding(),
                        identity,
                        [4; 32],
                        [5; 32],
                    )
                    .unwrap();
            }
            let prerequisites = || FallbackPrerequisites {
                user_paths_and_security_verified: true,
                history_and_existing_authority_verified: true,
                version_and_format_compatible: true,
                storage_durability_verified: true,
                coordination_generation: 5,
            };
            let reason = LegacyReason::WriterBarrierUnavailable;
            let mut fallback = LegacyFallback::default();
            let outcome = fallback.prepare(
                &mut log,
                &mut authority,
                &user,
                &old,
                &guard,
                prerequisites(),
                "1.11.3",
                reason,
            );
            match mode {
                "success" => assert_eq!(outcome, Ok(())),
                "unsafe_writer" | "target_exists" => {
                    assert_eq!(outcome, Err(FallbackError::Refused))
                }
                _ => assert_eq!(outcome, Err(FallbackError::OutcomeUncertain)),
            }
            assert_eq!(
                fallback.prepare(
                    &mut log,
                    &mut authority,
                    &user,
                    &old,
                    &guard,
                    prerequisites(),
                    "1.11.3",
                    reason
                ),
                Err(FallbackError::Refused)
            );
            assert_eq!(
                log.current().unwrap().phase(),
                if mode == "success" {
                    Phase::LegacyAuthoritative
                } else {
                    Phase::Discovered
                }
            );
            if mode == "guard_lost_after_record" {
                assert!(authority
                    .matches_legacy(journal.transaction_id(), identity, "1.11.3", reason)
                    .unwrap());
            }
            if mode == "authority_conflict" {
                assert!(authority
                    .matches(journal.transaction_id(), identity, [4; 32], [5; 32])
                    .unwrap());
            }
            drop(log);
            drop(authority);
            if mode == "success" {
                let mut log =
                    JournalLog::recover(state.open_journal(&user).unwrap(), &user).unwrap();
                let mut authority =
                    AuthorityStore::open(state.open_authority(&user).unwrap(), &user).unwrap();
                assert!(recovered_record_matches(
                    &mut log,
                    &mut authority,
                    &user,
                    &old,
                    &guard,
                    5,
                    "1.11.3",
                    reason
                ));
                assert!(!recovered_record_matches(
                    &mut log,
                    &mut authority,
                    &user,
                    &old,
                    &guard,
                    5,
                    "1.11.4",
                    reason
                ));
                guard.writer_safe.set(false);
                assert!(!recovered_record_matches(
                    &mut log,
                    &mut authority,
                    &user,
                    &old,
                    &guard,
                    5,
                    "1.11.3",
                    reason
                ));
                guard.writer_safe.set(true);
                fs::create_dir(&target_path).unwrap();
                assert!(!recovered_record_matches(
                    &mut log,
                    &mut authority,
                    &user,
                    &old,
                    &guard,
                    5,
                    "1.11.3",
                    reason
                ));
                fs::remove_dir(&target_path).unwrap();
            }
            drop(state);
            drop(old);
            assert_eq!(
                fs::read(old_path.join("settings")).unwrap(),
                b"legacy settings"
            );
            if mode == "target_exists" {
                fs::remove_dir(&target_path).unwrap();
            }
            fs::remove_file(state_path.join("quota-maestro-migration.journal")).unwrap();
            fs::remove_file(state_path.join("quota-maestro-authority.record")).unwrap();
            fs::remove_file(old_path.join("settings")).unwrap();
            fs::remove_dir(state_path).unwrap();
            fs::remove_dir(old_path).unwrap();
            fs::remove_dir(root).unwrap();
        }
    }
}
