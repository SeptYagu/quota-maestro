//! Pure, conservative decisions for a future per-user migration gate.
//!
//! This crate performs no file operations, acquires no locks, and does not
//! itself authorize a write. Callers must establish and continuously hold the
//! evidenced barriers, persist transitions in the documented order, and stop
//! if any evidence changes. It is not connected to production startup.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Record {
    /// Absence is usable only when a complete search proves no prior record.
    Absent,
    LegacyAuthoritative,
    /// A complete, durable transaction proves that writes were never opened.
    NewCommittedBeforeWrite,
    /// The durable write-possible marker exists, or writing has occurred.
    NewMayBeWritten,
    /// A missing, damaged, contradictory, or unsupported transaction.
    Uncertain,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Evidence {
    pub record: Record,
    pub record_absence_proven: bool,
    pub roots_checked: bool,
    pub old_root_exists: bool,
    pub new_root_exists: bool,
    /// The old-root baseline remains intact after a switch, when applicable.
    pub old_root_unchanged_since_switch: bool,
    /// An actually held, validated barrier covers all relevant old writers.
    pub migration_barrier_held: bool,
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
    /// Recover a committed transaction before opening the new-root write gate.
    RecoverBeforeWrite,
    ResumeNew,
}

/// Decide what may be prepared, never what may be written without further gates.
pub fn decide(evidence: Evidence) -> Decision {
    use Decision::*;
    use Record::*;

    if !evidence.roots_checked || evidence.record == Uncertain {
        return Stop;
    }

    match evidence.record {
        Absent if !evidence.record_absence_proven => Stop,
        Absent if evidence.new_root_exists => Stop,
        Absent if evidence.old_root_exists && evidence.migration_barrier_held => StageFromLegacy,
        Absent if evidence.old_root_exists && evidence.legacy_writing_safe => PrepareLegacyFallback,
        Absent if !evidence.old_root_exists && evidence.migration_barrier_held => InitializeFresh,
        Absent => Stop,
        LegacyAuthoritative if !evidence.old_root_exists || evidence.new_root_exists => Stop,
        LegacyAuthoritative if evidence.migration_barrier_held => StageFromLegacy,
        LegacyAuthoritative if evidence.legacy_writing_safe => ContinueLegacy,
        LegacyAuthoritative => Stop,
        NewCommittedBeforeWrite
            if evidence.old_root_exists
                && evidence.new_root_exists
                && evidence.old_root_unchanged_since_switch
                && evidence.migration_barrier_held =>
        {
            RecoverBeforeWrite
        }
        NewMayBeWritten
            if evidence.old_root_exists
                && evidence.new_root_exists
                && evidence.old_root_unchanged_since_switch
                && evidence.migration_barrier_held =>
        {
            ResumeNew
        }
        NewCommittedBeforeWrite | NewMayBeWritten | Uncertain => Stop,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clean() -> Evidence {
        Evidence {
            record: Record::Absent,
            record_absence_proven: true,
            roots_checked: true,
            old_root_exists: false,
            new_root_exists: false,
            old_root_unchanged_since_switch: true,
            migration_barrier_held: true,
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
                record_absence_proven: false,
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
                ..safe
            }),
            Decision::ContinueLegacy
        );
        assert_eq!(
            decide(Evidence {
                record: Record::LegacyAuthoritative,
                new_root_exists: true,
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
    fn every_combination_after_possible_new_writes_preserves_new_authority() {
        for roots_checked in [false, true] {
            for old_root_exists in [false, true] {
                for new_root_exists in [false, true] {
                    for migration_barrier_held in [false, true] {
                        for legacy_writing_safe in [false, true] {
                            let evidence = Evidence {
                                record: Record::NewMayBeWritten,
                                record_absence_proven: true,
                                roots_checked,
                                old_root_exists,
                                new_root_exists,
                                old_root_unchanged_since_switch: true,
                                migration_barrier_held,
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
