//! In-memory journal encoding and monotonic phase checks.
//!
//! The checksum detects accidental corruption only. It is not authentication,
//! anti-replay protection, proof of durable storage, or proof that an absent
//! write marker means writes never occurred. No filesystem operations are
//! performed here, and this prototype is not connected to production.

use crate::user_context::UserContext;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const SCHEMA_VERSION: u32 = 1;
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
    sequence: u64,
    phase: Phase,
}

impl std::fmt::Debug for Journal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Journal")
            .field("schema_version", &self.data.schema_version)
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
    pub fn new_for_user(user: &UserContext) -> Result<Self, JournalError> {
        Self::new_bound(*uuid::Uuid::new_v4().as_bytes(), user.user_binding())
    }

    fn new_bound(transaction_id: [u8; 16], user_binding: [u8; 32]) -> Result<Self, JournalError> {
        if transaction_id == [0; 16] || user_binding == [0; 32] {
            return Err(JournalError::Invalid);
        }
        Ok(Self {
            data: JournalData {
                schema_version: SCHEMA_VERSION,
                transaction_id,
                user_binding,
                sequence: 1,
                phase: Phase::Discovered,
            },
        })
    }

    pub fn phase(&self) -> Phase {
        self.data.phase
    }

    pub fn sequence(&self) -> u64 {
        self.data.sequence
    }

    pub fn transaction_id(&self) -> [u8; 16] {
        self.data.transaction_id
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
        if !valid {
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
        let reachable = match self.data.phase {
            Phase::Discovered => self.data.sequence == 1,
            Phase::LegacyAuthoritative => self.data.sequence == 2,
            Phase::Staged => matches!(self.data.sequence, 2 | 3),
            Phase::Prepared => matches!(self.data.sequence, 3 | 4),
            Phase::Committed => matches!(self.data.sequence, 4 | 5),
            Phase::WritePossible => matches!(self.data.sequence, 5 | 6),
            Phase::Verified => matches!(self.data.sequence, 6 | 7),
        };
        if self.data.schema_version != SCHEMA_VERSION
            || self.data.transaction_id == [0; 16]
            || self.data.user_binding == [0; 32]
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
        let record = Journal::new_bound([1; 16], [2; 32]).unwrap();
        let bytes = record.encode().unwrap();
        assert_eq!(Journal::decode_bound(&bytes, [2; 32]).unwrap(), record);
        assert_eq!(
            Journal::decode_bound(&bytes, [3; 32]),
            Err(JournalError::WrongUser)
        );
        assert_eq!(
            Journal::new_bound([0; 16], [2; 32]),
            Err(JournalError::Invalid)
        );
        let debug = format!("{record:?}");
        assert!(!debug.contains("user_binding"));
        assert!(!debug.contains("transaction_id"));
    }

    #[test]
    fn corruption_or_an_unsupported_record_is_not_accepted() {
        let record = Journal::new_bound([1; 16], [2; 32]).unwrap();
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
        let record = Journal::new_bound([1; 16], [2; 32]).unwrap();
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
        let old = Journal::new_bound([1; 16], [2; 32]).unwrap();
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
        let base = Journal::new_bound([1; 16], [2; 32]).unwrap();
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
        let first = Journal::new_bound([1; 16], [2; 32]).unwrap();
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
}
