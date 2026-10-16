//! Whether this device carries out an operation it received (ADR-010 §3). `open_op` already
//! checked the signature and that the sender is an active member; here: the operation is for
//! this device, within its lifetime, never seen before, on a folder this device shares now, and
//! its paths fit this device's name rules. Any rule that fails leaves the disk untouched.
use crate::{OpId, RemoteOp, Share};
use cpfs_core_types::DeviceId;
use cpfs_path_model::{Profile, RelPath, RootLength, ValidPath, validate};
use std::collections::BTreeMap;

/// An operation lives at most a day (ADR-010 §3).
pub const MAX_LIFETIME_MS: i64 = 24 * 3600 * 1000;
/// Clocks of two devices may differ this much (the depot's own window is 10 minutes).
pub const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;
/// Operations remembered at once; more within a day means a member is flooding this device.
pub const MAX_SEEN: usize = 10_000;

/// Operations this device carried out, each kept until it expired beyond any clock slack: none
/// runs twice, however often the depot shows it again.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Seen(BTreeMap<OpId, i64>);

impl Seen {
    pub fn contains(&self, id: OpId) -> bool {
        self.0.contains_key(&id)
    }

    /// Remembers an operation until it expires. A full list refuses (`op.busy`); it never
    /// forgets an operation that could still run.
    pub fn insert(&mut self, id: OpId, expires_ms: i64) -> Result<(), &'static str> {
        if self.0.len() >= MAX_SEEN && !self.0.contains_key(&id) {
            return Err("op.busy");
        }
        self.0.insert(id, expires_ms);
        Ok(())
    }

    /// Forgets operations that expired more than `CLOCK_SLACK_MS` ago: `admit` refuses them
    /// anyway, even after the clock went back by that much.
    pub fn prune(&mut self, now_ms: i64) {
        self.0
            .retain(|_, expires| expires.saturating_add(CLOCK_SLACK_MS) > now_ms);
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (OpId, i64)> + '_ {
        self.0.iter().map(|(id, expires)| (*id, *expires))
    }

    /// For decoding: false when `id` is there already.
    pub(crate) fn restore(&mut self, id: OpId, expires_ms: i64) -> bool {
        self.0.insert(id, expires_ms).is_none()
    }
}

/// The share an operation may run on, or the code of the rule it breaks.
pub fn admit<'s>(
    op: &RemoteOp,
    me: DeviceId,
    now_ms: i64,
    seen: &Seen,
    shares: &'s [Share],
) -> Result<&'s Share, &'static str> {
    if op.to != me {
        return Err("op.misrouted");
    }
    let lifetime = op.expires_ms.saturating_sub(op.issued_ms);
    if lifetime <= 0 || lifetime > MAX_LIFETIME_MS {
        return Err("op.lifetime");
    }
    if op.issued_ms > now_ms.saturating_add(CLOCK_SLACK_MS) {
        return Err("op.from_future");
    }
    if op.expires_ms <= now_ms {
        return Err("op.expired");
    }
    if seen.contains(op.id) {
        return Err("op.replayed");
    }
    shares
        .iter()
        .find(|s| s.shared && s.id == op.share)
        .ok_or("op.no_share")
}

/// A path of an operation under this device's name rules: `None` for the share's root (`""`).
/// `.cpfs*` names (the marker, the app trash) are never reachable (`RelPath`).
pub fn local_path<P: Profile>(wire: &str) -> Result<Option<ValidPath<P>>, &'static str> {
    use cpfs_core_types::Classify;
    if wire.is_empty() {
        return Ok(None);
    }
    let path = RelPath::parse(wire).map_err(|e| e.code())?;
    validate::<P>(path, RootLength::ZERO)
        .into_valid()
        .map(Some)
        .map_err(|problems| problems.first().map_or("path.invalid", |p| p.code()))
}
