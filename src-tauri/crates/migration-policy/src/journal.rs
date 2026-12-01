//! In-memory journal encoding and monotonic phase checks.
//!
//! The checksum detects accidental corruption only. It is not authentication,
//! anti-replay protection, proof of durable storage, or proof that an absent
//! write marker means writes never occurred. No filesystem operations are
//! performed here, and this prototype is not connected to production.

use crate::user_context::UserContext;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

// Version 1 lacked an origin and is rejected. Versions 2 through 4 remain
// readable but lack the newer metadata fingerprint required for publication.
const SCHEMA_VERSION: u32 = 5;
const CONTENT_SCHEMA_VERSION: u32 = 4;
const IDENTITY_SCHEMA_VERSION: u32 = 3;
const LEGACY_SCHEMA_VERSION: u32 = 2;
const MAX_RECORD_BYTES: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Phase {
    Discovered,
    LegacyAuthoritative,
    Staged,
    Prepared,
    Committed,
    WritePossible,
    Verified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Origin {
    Fresh,
    Legacy,
}

/// File-system identity of the staged root, not proof of its contents,
/// ownership, persistence, or resistance to file-ID reuse.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StageIdentity {
    pub(crate) volume: u64,
    pub(crate) id: [u8; 16],
}

#[derive(Clone, PartialEq, Eq)]
pub struct Journal {
    data: JournalData,
}

// Private wire type: callers cannot deserialize an unchecked Journal directly.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct JournalData {
    schema_version: u32,
    transaction_id: [u8; 16],
    user_binding: [u8; 32],
    origin: Origin,
    sequence: u64,
    phase: Phase,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage_identity: Option<StageIdentity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage_content_digest: Option<[u8; 32]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    stage_metadata_digest: Option<[u8; 32]>,
}

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Journal")
            .field("schema_version", &self.data.schema_version)
            .field("origin", &self.data.origin)
            .field("sequence", &self.data.sequence)
            .field("phase", &self.data.phase)
            .finish_non_exhaustive()
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Envelope {
    journal: JournalData,
    checksum: [u8; 32],
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JournalError {
    Invalid,
    WrongUser,
    Corrupt,
    InvalidTransition,
}

impl Journal {
    /// Bind to the verified process context; the caller must still confirm
    /// that this account is the intended interactive user.
    pub fn new_for_user(user: &UserContext, origin: Origin) -> Result<Self, JournalError> {
        Self::new_bound(
            *uuid::Uuid::new_v4().as_bytes(),
            user.user_binding(),
            origin,
        )
    }

    fn new_bound(
        transaction_id: [u8; 16],
        user_binding: [u8; 32],
        origin: Origin,
    ) -> Result<Self, JournalError> {
        if transaction_id == [0; 16] || user_binding == [0; 32] {
            return Err(JournalError::Invalid);
        }
        Ok(Self {
            data: JournalData {
                schema_version: SCHEMA_VERSION,
                transaction_id,
                user_binding,
                origin,
                sequence: 1,
                phase: Phase::Discovered,
                stage_identity: None,
                stage_content_digest: None,
                stage_metadata_digest: None,
            },
        })
    }

    pub fn phase(&self) -> Phase {
        self.data.phase
    }

    pub fn origin(&self) -> Origin {
        self.data.origin
    }

    pub fn sequence(&self) -> u64 {
        self.data.sequence
    }

    pub fn transaction_id(&self) -> [u8; 16] {
        self.data.transaction_id
    }

    pub fn stage_identity(&self) -> Option<StageIdentity> {
        self.data.stage_identity
    }

    pub fn stage_content_digest(&self) -> Option<[u8; 32]> {
        self.data.stage_content_digest
    }

    pub fn stage_metadata_digest(&self) -> Option<[u8; 32]> {
        self.data.stage_metadata_digest
    }

    pub(crate) fn advance_staged_with_identity(
        &self,
        identity: StageIdentity,
    ) -> Result<Self, JournalError> {
        if !matches!(
            self.data.schema_version,
            SCHEMA_VERSION | CONTENT_SCHEMA_VERSION | IDENTITY_SCHEMA_VERSION
        ) || identity.id == [0; 16]
        {
            return Err(JournalError::Invalid);
        }
        let mut next = self.advance(Phase::Staged)?;
        next.data.stage_identity = Some(identity);
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn advance_staged_with_evidence(
        &self,
        identity: StageIdentity,
        digest: [u8; 32],
    ) -> Result<Self, JournalError> {
        if !matches!(
            self.data.schema_version,
            SCHEMA_VERSION | CONTENT_SCHEMA_VERSION
        ) || digest == [0; 32]
        {
            return Err(JournalError::Invalid);
        }
        let mut next = self.advance_staged_with_identity(identity)?;
        next.data.stage_content_digest = Some(digest);
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn advance_staged_with_metadata(
        &self,
        identity: StageIdentity,
        content: [u8; 32],
        metadata: [u8; 32],
    ) -> Result<Self, JournalError> {
        if self.data.schema_version != SCHEMA_VERSION || metadata == [0; 32] {
            return Err(JournalError::Invalid);
        }
        let mut next = self.advance_staged_with_evidence(identity, content)?;
        next.data.stage_metadata_digest = Some(metadata);
        next.validate()?;
        Ok(next)
    }

    pub(crate) fn belongs_to(&self, user: &UserContext) -> bool {
        self.data.user_binding == user.user_binding()
    }

    /// This is only an in-memory transition. A caller must durably persist the
    /// result and hold all required barriers before taking any dependent action.
    pub fn advance(&self, next: Phase) -> Result<Self, JournalError> {
        let valid = matches!(
            (self.data.phase, next),
            (
                Phase::Discovered,
                Phase::LegacyAuthoritative | Phase::Staged
            ) | (Phase::LegacyAuthoritative, Phase::Staged)
                | (Phase::Staged, Phase::Prepared)
                | (Phase::Prepared, Phase::Committed)
                | (Phase::Committed, Phase::WritePossible)
                | (Phase::WritePossible, Phase::Verified)
        );
        if !valid || (self.data.origin == Origin::Fresh && next == Phase::LegacyAuthoritative) {
            return Err(JournalError::InvalidTransition);
        }
        let sequence = self
            .data
            .sequence
            .checked_add(1)
            .ok_or(JournalError::Invalid)?;
        Ok(Self {
            data: JournalData {
                phase: next,
                sequence,
                ..self.data.clone()
            },
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>, JournalError> {
        self.validate()?;
        let payload = serde_json::to_vec(&self.data).map_err(|_| JournalError::Invalid)?;
        let checksum: [u8; 32] = Sha256::digest(&payload).into();
        serde_json::to_vec(&Envelope {
            journal: self.data.clone(),
            checksum,
        })
        .map_err(|_| JournalError::Invalid)
    }

    pub fn decode_for_user(bytes: &[u8], user: &UserContext) -> Result<Self, JournalError> {
        Self::decode_bound(bytes, user.user_binding())
    }

    fn decode_bound(bytes: &[u8], expected_user: [u8; 32]) -> Result<Self, JournalError> {
        if bytes.is_empty() || bytes.len() > MAX_RECORD_BYTES || expected_user == [0; 32] {
            return Err(JournalError::Invalid);
        }
        let envelope: Envelope =
            serde_json::from_slice(bytes).map_err(|_| JournalError::Corrupt)?;
        let journal = Self {
            data: envelope.journal,
        };
        let payload = serde_json::to_vec(&journal.data).map_err(|_| JournalError::Corrupt)?;
        let checksum: [u8; 32] = Sha256::digest(&payload).into();
        if checksum != envelope.checksum {
            return Err(JournalError::Corrupt);
        }
        journal.validate()?;
        if journal.data.user_binding != expected_user {
            return Err(JournalError::WrongUser);
        }
        Ok(journal)
    }

    fn validate(&self) -> Result<(), JournalError> {
        // Each successful transition increments the sequence once. The optional
        // legacy-authoritative step accounts for the two valid paths.
        let legacy_reachable = match self.data.phase {
            Phase::Discovered => self.data.sequence == 1,
            Phase::LegacyAuthoritative => self.data.sequence == 2,
            Phase::Staged => matches!(self.data.sequence, 2 | 3),
            Phase::Prepared => matches!(self.data.sequence, 3 | 4),
            Phase::Committed => matches!(self.data.sequence, 4 | 5),
            Phase::WritePossible => matches!(self.data.sequence, 5 | 6),
            Phase::Verified => matches!(self.data.sequence, 6 | 7),
        };
        let reachable = match self.data.origin {
            Origin::Legacy => legacy_reachable,
            Origin::Fresh => match self.data.phase {
                Phase::Discovered => self.data.sequence == 1,
                Phase::LegacyAuthoritative => false,
                Phase::Staged => self.data.sequence == 2,
                Phase::Prepared => self.data.sequence == 3,
                Phase::Committed => self.data.sequence == 4,
                Phase::WritePossible => self.data.sequence == 5,
                Phase::Verified => self.data.sequence == 6,
            },
        };
        if !matches!(
            self.data.schema_version,
            SCHEMA_VERSION
                | CONTENT_SCHEMA_VERSION
                | IDENTITY_SCHEMA_VERSION
                | LEGACY_SCHEMA_VERSION
        ) || self.data.transaction_id == [0; 16]
            || self.data.user_binding == [0; 32]
            || (self.data.schema_version == LEGACY_SCHEMA_VERSION
                && self.data.stage_identity.is_some())
            || (self.data.schema_version < CONTENT_SCHEMA_VERSION
                && self.data.stage_content_digest.is_some())
            || (self.data.schema_version != SCHEMA_VERSION
                && self.data.stage_metadata_digest.is_some())
            || (self.data.stage_content_digest.is_some() && self.data.stage_identity.is_none())
            || self.data.stage_content_digest == Some([0; 32])
            || (self.data.stage_metadata_digest.is_some()
                && self.data.stage_content_digest.is_none())
            || self.data.stage_metadata_digest == Some([0; 32])
            || self
                .data
                .stage_identity
                .is_some_and(|identity| identity.id == [0; 16])
            || (self.data.stage_identity.is_some()
                && matches!(
                    self.data.phase,
                    Phase::Discovered | Phase::LegacyAuthoritative
                ))
            || !reachable
        {
            return Err(JournalError::Invalid);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_is_bound_to_the_expected_user() {
        let record = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        let bytes = record.encode().unwrap();
        assert_eq!(Journal::decode_bound(&bytes, [2; 32]).unwrap(), record);
        assert_eq!(
            Journal::decode_bound(&bytes, [3; 32]),
            Err(JournalError::WrongUser)
        );
        assert_eq!(
            Journal::new_bound([0; 16], [2; 32], Origin::Legacy),
            Err(JournalError::Invalid)
        );
        let debug = format!("{record:?}");
        assert!(!debug.contains("user_binding"));
        assert!(!debug.contains("transaction_id"));
    }

    #[test]
    fn version_two_remains_readable_but_cannot_gain_stage_identity() {
        let mut old = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        old.data.schema_version = LEGACY_SCHEMA_VERSION;
        let bytes = old.encode().unwrap();
        assert_eq!(Journal::decode_bound(&bytes, [2; 32]).unwrap(), old);
        let identity = StageIdentity {
            volume: 17,
            id: [3; 16],
        };
        assert_eq!(
            old.advance_staged_with_identity(identity),
            Err(JournalError::Invalid)
        );
        old.data.stage_identity = Some(identity);
        assert_eq!(old.encode(), Err(JournalError::Invalid));
    }

    #[test]
    fn version_three_identity_is_readable_but_not_a_content_fingerprint() {
        let mut old = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        old.data.schema_version = IDENTITY_SCHEMA_VERSION;
        let identity = StageIdentity {
            volume: 17,
            id: [3; 16],
        };
        assert!(old.advance_staged_with_evidence(identity, [4; 32]).is_err());
        let staged = old.advance_staged_with_identity(identity).unwrap();
        let prepared = staged.advance(Phase::Prepared).unwrap();
        assert_eq!(
            Journal::decode_bound(&prepared.encode().unwrap(), [2; 32]).unwrap(),
            prepared
        );
        assert_eq!(prepared.stage_content_digest(), None);
    }

    #[test]
    fn version_four_content_is_readable_but_not_a_metadata_fingerprint() {
        let mut old = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        old.data.schema_version = CONTENT_SCHEMA_VERSION;
        let identity = StageIdentity {
            volume: 17,
            id: [3; 16],
        };
        assert!(old
            .advance_staged_with_metadata(identity, [4; 32], [5; 32])
            .is_err());
        let prepared = old
            .advance_staged_with_evidence(identity, [4; 32])
            .unwrap()
            .advance(Phase::Prepared)
            .unwrap();
        assert_eq!(
            Journal::decode_bound(&prepared.encode().unwrap(), [2; 32]).unwrap(),
            prepared
        );
        assert_eq!(prepared.stage_metadata_digest(), None);
    }

    #[test]
    fn older_full_journal_sequences_remain_readable() {
        let user = UserContext::for_test([8; 32]);
        let identity = StageIdentity {
            volume: 17,
            id: [3; 16],
        };
        for version in [
            LEGACY_SCHEMA_VERSION,
            IDENTITY_SCHEMA_VERSION,
            CONTENT_SCHEMA_VERSION,
        ] {
            let mut first = Journal::new_for_user(&user, Origin::Legacy).unwrap();
            first.data.schema_version = version;
            let staged = match version {
                LEGACY_SCHEMA_VERSION => first.advance(Phase::Staged).unwrap(),
                IDENTITY_SCHEMA_VERSION => first.advance_staged_with_identity(identity).unwrap(),
                CONTENT_SCHEMA_VERSION => first
                    .advance_staged_with_evidence(identity, [4; 32])
                    .unwrap(),
                _ => unreachable!(),
            };
            let prepared = staged.advance(Phase::Prepared).unwrap();
            let mut bytes = b"QMJRNL01".to_vec();
            for record in [first, staged, prepared.clone()] {
                let encoded = record.encode().unwrap();
                bytes.extend_from_slice(&(encoded.len() as u32).to_le_bytes());
                bytes.extend_from_slice(&encoded);
            }
            assert_eq!(
                crate::journal_log::decode_for_test(&bytes, &user).unwrap(),
                prepared
            );
            assert_eq!(prepared.stage_metadata_digest(), None);
        }
    }

    #[test]
    fn staged_identity_is_bound_to_ordered_transaction_phases() {
        let first = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        let identity = StageIdentity {
            volume: 17,
            id: [3; 16],
        };
        assert_eq!(
            first.advance_staged_with_identity(StageIdentity {
                volume: 17,
                id: [0; 16]
            }),
            Err(JournalError::Invalid)
        );
        let staged = first.advance_staged_with_identity(identity).unwrap();
        let prepared = staged.advance(Phase::Prepared).unwrap();
        assert_eq!(prepared.stage_identity(), Some(identity));
        assert_eq!(
            Journal::decode_bound(&prepared.encode().unwrap(), [2; 32]).unwrap(),
            prepared
        );
        assert!(prepared.advance_staged_with_identity(identity).is_err());
    }

    #[test]
    fn corruption_or_an_unsupported_record_is_not_accepted() {
        let record = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        let encoded = String::from_utf8(record.encode().unwrap()).unwrap();
        let tampered = encoded.replace("\"sequence\":1", "\"sequence\":2");
        assert_ne!(tampered, encoded);
        assert_eq!(
            Journal::decode_bound(tampered.as_bytes(), [2; 32]),
            Err(JournalError::Corrupt)
        );
        assert!(Journal::decode_bound(&[b' '; MAX_RECORD_BYTES + 1], [2; 32]).is_err());
        assert!(Journal::decode_bound(b"{", [2; 32]).is_err());
    }

    #[test]
    fn phases_cannot_skip_the_write_marker_or_return_to_legacy() {
        let record = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        assert_eq!(
            record.advance(Phase::Committed),
            Err(JournalError::InvalidTransition)
        );
        let staged = record.advance(Phase::Staged).unwrap();
        let prepared = staged.advance(Phase::Prepared).unwrap();
        let committed = prepared.advance(Phase::Committed).unwrap();
        assert_eq!(
            committed.advance(Phase::Verified),
            Err(JournalError::InvalidTransition)
        );
        let written = committed.advance(Phase::WritePossible).unwrap();
        assert_eq!(
            written.advance(Phase::LegacyAuthoritative),
            Err(JournalError::InvalidTransition)
        );
        let verified = written.advance(Phase::Verified).unwrap();
        assert_eq!(verified.sequence(), 6);
        assert_eq!(verified.phase(), Phase::Verified);
        assert_eq!(
            verified.advance(Phase::Committed),
            Err(JournalError::InvalidTransition)
        );
    }

    #[test]
    fn an_old_valid_record_is_not_proof_against_replay() {
        let old = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        let new = old.advance(Phase::Staged).unwrap();
        assert!(new.sequence() > old.sequence());
        // Detecting replacement by this older valid record needs separate,
        // durable evidence; the checksum cannot provide that guarantee.
        assert_eq!(
            Journal::decode_bound(&old.encode().unwrap(), [2; 32]).unwrap(),
            old
        );
    }

    #[test]
    fn inconsistent_phase_and_sequence_are_rejected_even_with_valid_checksum() {
        let base = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        for (phase, sequence) in [
            (Phase::Discovered, 2),
            (Phase::LegacyAuthoritative, 1),
            (Phase::Staged, 4),
            (Phase::Prepared, 2),
            (Phase::Committed, 3),
            (Phase::WritePossible, 4),
            (Phase::Verified, 5),
        ] {
            let data = JournalData {
                phase,
                sequence,
                ..base.data.clone()
            };
            let payload = serde_json::to_vec(&data).unwrap();
            let checksum = Sha256::digest(&payload).into();
            let encoded = serde_json::to_vec(&Envelope {
                journal: data,
                checksum,
            })
            .unwrap();
            assert_eq!(
                Journal::decode_bound(&encoded, [2; 32]),
                Err(JournalError::Invalid)
            );
        }
    }

    #[test]
    fn both_reachable_phase_sequences_round_trip() {
        let first = Journal::new_bound([1; 16], [2; 32], Origin::Legacy).unwrap();
        for initial in [
            first.clone(),
            first.advance(Phase::LegacyAuthoritative).unwrap(),
        ] {
            let mut journal = initial;
            for phase in [
                Phase::Staged,
                Phase::Prepared,
                Phase::Committed,
                Phase::WritePossible,
                Phase::Verified,
            ] {
                journal = journal.advance(phase).unwrap();
                assert_eq!(
                    Journal::decode_bound(&journal.encode().unwrap(), [2; 32]).unwrap(),
                    journal
                );
            }
        }
    }

    #[test]
    fn fresh_origin_cannot_become_legacy_and_allows_only_its_own_sequence() {
        let mut journal = Journal::new_bound([1; 16], [2; 32], Origin::Fresh).unwrap();
        assert_eq!(
            journal.advance(Phase::LegacyAuthoritative),
            Err(JournalError::InvalidTransition)
        );
        for phase in [
            Phase::Staged,
            Phase::Prepared,
            Phase::Committed,
            Phase::WritePossible,
            Phase::Verified,
        ] {
            journal = journal.advance(phase).unwrap();
            let restored = Journal::decode_bound(&journal.encode().unwrap(), [2; 32]).unwrap();
            assert_eq!(restored.origin(), Origin::Fresh);
            assert_eq!(restored, journal);
        }
        let invalid = Journal {
            data: JournalData {
                sequence: 7,
                ..journal.data.clone()
            },
        };
        assert_eq!(invalid.encode(), Err(JournalError::Invalid));
    }

    #[test]
    fn prior_schema_cannot_be_reinterpreted_as_a_fresh_transaction() {
        let record = Journal::new_bound([1; 16], [2; 32], Origin::Fresh).unwrap();
        let data = JournalData {
            schema_version: 1,
            ..record.data.clone()
        };
        let checksum = Sha256::digest(serde_json::to_vec(&data).unwrap()).into();
        let encoded = serde_json::to_vec(&Envelope {
            journal: data,
            checksum,
        })
        .unwrap();
        assert_eq!(
            Journal::decode_bound(&encoded, [2; 32]),
            Err(JournalError::Invalid)
        );

        #[derive(Serialize)]
        struct VersionOne {
            schema_version: u32,
            transaction_id: [u8; 16],
            user_binding: [u8; 32],
            sequence: u64,
            phase: Phase,
        }
        #[derive(Serialize)]
        struct OldEnvelope {
            journal: VersionOne,
            checksum: [u8; 32],
        }
        let old = VersionOne {
            schema_version: 1,
            transaction_id: [1; 16],
            user_binding: [2; 32],
            sequence: 1,
            phase: Phase::Discovered,
        };
        let checksum = Sha256::digest(serde_json::to_vec(&old).unwrap()).into();
        let bytes = serde_json::to_vec(&OldEnvelope {
            journal: old,
            checksum,
        })
        .unwrap();
        assert_eq!(
            Journal::decode_bound(&bytes, [2; 32]),
            Err(JournalError::Corrupt)
        );
    }
}
