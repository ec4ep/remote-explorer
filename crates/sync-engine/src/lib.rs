//! Pure, deterministic arbitration of proposals into canonical events (ADR-003 §4-§6,
//! SPEC-sync-engine). No IO, no clock reads, no randomness: the hub's time is an input used
//! only to compose conflict names (R11).
#![forbid(unsafe_code)]

mod arbitrate;
mod member;

pub use arbitrate::arbitrate;
use cpfs_core_types::{Classify, DeviceId, DeviceKind, ErrorClass};
use cpfs_index::ModelError;
pub use member::{
    AfterReject, ContentStep, Disk, NameStep, Observed, Plan, on_accept, on_reject, reconcile,
    unseen,
};
use std::{collections::BTreeMap, fmt};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EngineError {
    /// The engine produced an event the canonical model refused: a bug, never data.
    Model(ModelError),
    /// No free conflict name (path-model gave up after its suffixes).
    ConflictName,
}

impl Classify for EngineError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Model(_) => ErrorClass::Invariant,
            Self::ConflictName => ErrorClass::NeedsUser,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Model(_) => "engine.model",
            Self::ConflictName => "engine.conflict_name",
        }
    }
}

impl fmt::Display for EngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for EngineError {}

impl From<ModelError> for EngineError {
    fn from(error: ModelError) -> Self {
        Self::Model(error)
    }
}

/// Device kinds of everyone who ever wrote to the item, from the authenticated item config.
#[derive(Clone, Debug, Default)]
pub struct Members(BTreeMap<[u8; 32], DeviceKind>);

impl Members {
    pub fn new(members: impl IntoIterator<Item = (DeviceId, DeviceKind)>) -> Self {
        Self(
            members
                .into_iter()
                .map(|(id, kind)| (*id.as_bytes(), kind))
                .collect(),
        )
    }
    pub fn kind(&self, device: &DeviceId) -> Option<DeviceKind> {
        self.0.get(device.as_bytes()).copied()
    }
}

/// D3: a different kind wins by role; the same kind by the larger DeviceId bytes, so every
/// pair is decided and the result never depends on arrival order. An author no longer in
/// the config never wins.
pub fn wins(p: DeviceId, q: DeviceId, members: &Members) -> bool {
    match (members.kind(&p), members.kind(&q)) {
        (Some(pk), Some(qk)) if pk != qk => pk.outranks(qk),
        (Some(_), Some(_)) => p.as_bytes() > q.as_bytes(),
        (Some(_), None) => true,
        (None, _) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wins_is_a_strict_total_order_on_known_devices() {
        let u = DeviceId::from_bytes([1; 32]);
        let w = DeviceId::from_bytes([2; 32]);
        let a1 = DeviceId::from_bytes([3; 32]);
        let a2 = DeviceId::from_bytes([4; 32]);
        let gone = DeviceId::from_bytes([9; 32]);
        let members = Members::new([
            (u, DeviceKind::Ubuntu),
            (w, DeviceKind::Windows),
            (a1, DeviceKind::Android),
            (a2, DeviceKind::Android),
        ]);
        let all = [u, w, a1, a2];
        for p in all {
            assert!(!wins(p, p, &members));
            for q in all {
                if p != q {
                    assert_ne!(wins(p, q, &members), wins(q, p, &members));
                }
            }
            assert!(wins(p, gone, &members) && !wins(gone, p, &members));
        }
        assert!(wins(u, w, &members) && wins(w, a1, &members) && wins(u, a2, &members));
        assert!(wins(a2, a1, &members));
        assert_eq!(EngineError::ConflictName.class(), ErrorClass::NeedsUser);
        assert_eq!(
            EngineError::from(ModelError::Invariant).code(),
            "engine.model"
        );
        assert_eq!(
            EngineError::ConflictName.to_string(),
            "engine.conflict_name"
        );
    }
}
