//! Pure, conservative decisions for a future per-user migration gate.
//!
//! This crate does not acquire a complete writer barrier or authorize data
//! migration. Callers must establish and continuously hold the evidenced
//! barriers, validate file handles and storage, and stop if evidence changes.
//! It is not connected to production startup.

#[cfg(windows)]
pub mod authority_store;
pub mod bounded_user_check;
#[cfg(windows)]
pub mod commit_recovery;
#[cfg(windows)]
pub mod directory_inventory;
pub mod gate;
pub mod journal;
pub mod journal_log;
pub mod leaf_guard;
#[cfg(windows)]
pub mod legacy_fallback;
#[cfg(windows)]
mod private_acl;
pub mod recovery;
#[cfg(windows)]
pub mod stage_file;
#[cfg(windows)]
pub mod stage_tree;
pub mod user_context;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    /// Absence is usable only when a complete search proves no prior record.
    Absent,
    /// A validated discovered journal exists, before a recorded staging phase.
    Discovered,
    LegacyAuthoritative,
    /// A validated staged or prepared transaction has not published a new root.
    PreCommit,
    /// A complete, durable transaction proves that writes were never opened.
    NewCommittedBeforeWrite,
    /// The durable write-possible marker exists, or writing has occurred.
    NewMayBeWritten,
    /// A missing, damaged, contradictory, or unsupported transaction.
    Uncertain,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    pub record: Record,
    /// A present, verified journal's origin. Callers must bind this to the
    /// journal; this pure function cannot validate evidence by itself.
    pub origin: Option<journal::Origin>,
    /// Transaction identified while collecting the evidence, if a record exists.
    pub transaction_id: Option<[u8; 16]>,
    /// The active user identity was obtained from a trusted token.
    pub user_identity_verified: bool,
    /// A present transaction is bound to the same verified user.
    pub record_matches_user: bool,
    pub record_absence_proven: bool,
    pub roots_checked: bool,
    pub old_root_exists: bool,
    pub new_root_exists: bool,
    pub staging_exists: bool,
    /// A pre-commit staging directory belongs to this transaction and user.
    pub staging_owned: bool,
    /// The old-root baseline remains intact, or its absence remains proven for a fresh user.
    pub old_root_unchanged_since_switch: bool,
    /// An actually held, validated barrier covers all relevant old writers.
    pub migration_barrier_held: bool,
    /// Generation observed while collecting root and ownership evidence.
    pub migration_barrier_generation: u64,
    /// The old-root fallback is proven safe against applicable concurrent writers.
    pub legacy_writing_safe: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Decision {
    Stop,
    /// Persist the legacy authority record before allowing any fallback writes.
    PrepareLegacyFallback,
    ContinueLegacy,
    InitializeFresh,
    StageFromLegacy,
    /// Resume or discard only the verified, transaction-owned staging area.
    RecoverPreCommit,
    /// Recover a committed transaction before opening the new-root write gate.
    RecoverBeforeWrite,
    ResumeNew,
}

/// Decide what may be prepared, never what may be written without further gates.
pub fn decide(evidence: Evidence) -> Decision {
    use Decision::*;
    use Record::*;

    if !evidence.user_identity_verified
        || !evidence.roots_checked
        || evidence.record == Uncertain
        || (evidence.record != Absent && !evidence.record_matches_user)
        || (evidence.record != Absent && evidence.transaction_id.is_none_or(|id| id == [0; 16]))
        || (evidence.record == Absent && evidence.transaction_id.is_some())
        || (evidence.record == Absent && evidence.origin.is_some())
        || (evidence.record != Absent && evidence.origin.is_none())
    {
        return Stop;
    }

    let origin_matches_root = match evidence.origin {
        Some(journal::Origin::Fresh) => !evidence.old_root_exists,
        Some(journal::Origin::Legacy) => evidence.old_root_exists,
        None => false,
    };

    match evidence.record {
        Absent if !evidence.record_absence_proven => Stop,
        Absent if evidence.staging_exists => Stop,
        Absent if evidence.new_root_exists => Stop,
        Absent if evidence.old_root_exists && evidence.migration_barrier_held => StageFromLegacy,
        Absent if evidence.old_root_exists && evidence.legacy_writing_safe => PrepareLegacyFallback,
        Absent if !evidence.old_root_exists && evidence.migration_barrier_held => InitializeFresh,
        Absent => Stop,
        Discovered if !origin_matches_root || evidence.new_root_exists => Stop,
        Discovered
            if evidence.staging_exists
                && evidence.staging_owned
                && evidence.migration_barrier_held =>
        {
            RecoverPreCommit
        }
        Discovered if evidence.staging_exists => Stop,
        Discovered if evidence.old_root_exists && evidence.migration_barrier_held => {
            StageFromLegacy
        }
        Discovered if evidence.old_root_exists && evidence.legacy_writing_safe => {
            PrepareLegacyFallback
        }
        Discovered if !evidence.old_root_exists && evidence.migration_barrier_held => {
            InitializeFresh
        }
        Discovered => Stop,
        LegacyAuthoritative
            if evidence.origin != Some(journal::Origin::Legacy)
                || !evidence.old_root_exists
                || evidence.new_root_exists
                || evidence.staging_exists =>
        {
            Stop
        }
        LegacyAuthoritative if evidence.migration_barrier_held => StageFromLegacy,
        LegacyAuthoritative if evidence.legacy_writing_safe => ContinueLegacy,
        LegacyAuthoritative => Stop,
        PreCommit
            if origin_matches_root
                && !evidence.new_root_exists
                && evidence.staging_exists
                && evidence.staging_owned
                && evidence.migration_barrier_held =>
        {
            RecoverPreCommit
        }
        NewCommittedBeforeWrite
            if origin_matches_root
                && evidence.new_root_exists
                && !evidence.staging_exists
                && evidence.old_root_unchanged_since_switch
                && evidence.migration_barrier_held =>
        {
            RecoverBeforeWrite
        }
        NewMayBeWritten
            if origin_matches_root
                && evidence.new_root_exists
                && !evidence.staging_exists
                && evidence.old_root_unchanged_since_switch
                && evidence.migration_barrier_held =>
        {
            ResumeNew
        }
        PreCommit | NewCommittedBeforeWrite | NewMayBeWritten | Uncertain => Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean() -> Evidence {
        Evidence {
            record: Record::Absent,
            origin: None,
            transaction_id: None,
            user_identity_verified: true,
            record_matches_user: true,
            record_absence_proven: true,
            roots_checked: true,
            old_root_exists: false,
            new_root_exists: false,
            staging_exists: false,
            staging_owned: false,
            old_root_unchanged_since_switch: true,
            migration_barrier_held: true,
            migration_barrier_generation: 1,
            legacy_writing_safe: false,
        }
    }

    #[test]
    fn unknown_or_conflicting_state_never_initializes_or_overwrites() {
        let base = clean();
        assert_eq!(
            decide(Evidence {
                roots_checked: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                user_identity_verified: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record_absence_proven: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                transaction_id: Some([1; 16]),
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                new_root_exists: true,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                staging_exists: true,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record: Record::Uncertain,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                migration_barrier_held: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(decide(base), Decision::InitializeFresh);
    }

    #[test]
    fn legacy_fallback_requires_a_durable_record_and_proven_writer_safety() {
        let base = Evidence {
            old_root_exists: true,
            migration_barrier_held: false,
            ..clean()
        };
        assert_eq!(decide(base), Decision::Stop);
        let safe = Evidence {
            legacy_writing_safe: true,
            ..base
        };
        assert_eq!(decide(safe), Decision::PrepareLegacyFallback);
        assert_eq!(
            decide(Evidence {
                record: Record::LegacyAuthoritative,
                origin: Some(journal::Origin::Legacy),
                transaction_id: None,
                ..safe
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record: Record::LegacyAuthoritative,
                origin: Some(journal::Origin::Legacy),
                transaction_id: Some([0; 16]),
                ..safe
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record: Record::LegacyAuthoritative,
                origin: Some(journal::Origin::Legacy),
                transaction_id: Some([1; 16]),
                ..safe
            }),
            Decision::ContinueLegacy
        );
        assert_eq!(
            decide(Evidence {
                record: Record::LegacyAuthoritative,
                origin: Some(journal::Origin::Legacy),
                transaction_id: Some([1; 16]),
                new_root_exists: true,
                ..safe
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record: Record::LegacyAuthoritative,
                origin: Some(journal::Origin::Legacy),
                transaction_id: Some([1; 16]),
                record_matches_user: false,
                ..safe
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                migration_barrier_held: true,
                ..base
            }),
            Decision::StageFromLegacy
        );
    }

    #[test]
    fn possible_new_writes_never_trigger_legacy_fallback() {
        let base = Evidence {
            old_root_exists: true,
            new_root_exists: true,
            record: Record::NewMayBeWritten,
            origin: Some(journal::Origin::Legacy),
            transaction_id: Some([1; 16]),
            ..clean()
        };
        assert_eq!(decide(base), Decision::ResumeNew);
        assert_eq!(
            decide(Evidence {
                migration_barrier_held: false,
                legacy_writing_safe: true,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                new_root_exists: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                old_root_exists: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                old_root_unchanged_since_switch: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record: Record::NewCommittedBeforeWrite,
                ..base
            }),
            Decision::RecoverBeforeWrite
        );
    }

    #[test]
    fn interrupted_staging_requires_owned_directory_and_barrier() {
        let base = Evidence {
            record: Record::PreCommit,
            origin: Some(journal::Origin::Legacy),
            transaction_id: Some([1; 16]),
            old_root_exists: true,
            staging_exists: true,
            staging_owned: true,
            ..clean()
        };
        assert_eq!(decide(base), Decision::RecoverPreCommit);
        assert_eq!(
            decide(Evidence {
                staging_owned: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                staging_exists: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                new_root_exists: true,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                migration_barrier_held: false,
                ..base
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                record_matches_user: false,
                ..base
            }),
            Decision::Stop
        );
    }

    #[test]
    fn fresh_transaction_recovers_only_while_legacy_root_remains_absent() {
        let staged = Evidence {
            record: Record::PreCommit,
            origin: Some(journal::Origin::Fresh),
            transaction_id: Some([1; 16]),
            staging_exists: true,
            staging_owned: true,
            ..clean()
        };
        assert_eq!(decide(staged), Decision::RecoverPreCommit);
        assert_eq!(
            decide(Evidence {
                old_root_exists: true,
                ..staged
            }),
            Decision::Stop
        );
        assert_eq!(
            decide(Evidence {
                migration_barrier_held: false,
                ..staged
            }),
            Decision::Stop
        );
        let committed = Evidence {
            record: Record::NewCommittedBeforeWrite,
            staging_exists: false,
            new_root_exists: true,
            ..staged
        };
        assert_eq!(decide(committed), Decision::RecoverBeforeWrite);
        let written = Evidence {
            record: Record::NewMayBeWritten,
            ..committed
        };
        assert_eq!(decide(written), Decision::ResumeNew);
        for record in [Record::NewCommittedBeforeWrite, Record::NewMayBeWritten] {
            assert_eq!(
                decide(Evidence {
                    record,
                    old_root_exists: true,
                    ..committed
                }),
                Decision::Stop
            );
            assert_eq!(
                decide(Evidence {
                    record,
                    old_root_unchanged_since_switch: false,
                    ..committed
                }),
                Decision::Stop
            );
            assert_eq!(
                decide(Evidence {
                    record,
                    origin: None,
                    ..committed
                }),
                Decision::Stop
            );
            assert_eq!(
                decide(Evidence {
                    record,
                    origin: Some(journal::Origin::Legacy),
                    ..committed
                }),
                Decision::Stop
            );
        }
        assert_eq!(
            decide(Evidence {
                origin: Some(journal::Origin::Fresh),
                ..clean()
            }),
            Decision::Stop
        );
    }

    #[test]
    fn every_combination_after_possible_new_writes_preserves_new_authority() {
        for roots_checked in [false, true] {
            for old_root_exists in [false, true] {
                for new_root_exists in [false, true] {
                    for migration_barrier_held in [false, true] {
                        for legacy_writing_safe in [false, true] {
                            let evidence = Evidence {
                                record: Record::NewMayBeWritten,
                                origin: Some(journal::Origin::Legacy),
                                transaction_id: Some([1; 16]),
                                user_identity_verified: true,
                                record_matches_user: true,
                                record_absence_proven: true,
                                roots_checked,
                                old_root_exists,
                                new_root_exists,
                                staging_exists: false,
                                staging_owned: false,
                                old_root_unchanged_since_switch: true,
                                migration_barrier_held,
                                migration_barrier_generation: 1,
                                legacy_writing_safe,
                            };
                            assert!(matches!(
                                decide(evidence),
                                Decision::Stop | Decision::ResumeNew
                            ));
                        }
                    }
                }
            }
        }
    }
}
