//! Whether this device carries out an operation it received (ADR-010 §3). `open_op` already
//! checked the signature and that the sender is an active member; here: the operation is for
//! this device, within its lifetime, never seen before, on a folder this device shares now, and
//! its paths fit this device's name rules. Any rule that fails leaves the disk untouched.
use crate::{OpId, OpKind, RemoteOp, Share};
use cpfs_core_types::DeviceId;
use cpfs_path_model::{Name, Profile, RelPath, RootLength, ValidPath, Warning, validate};
use std::collections::BTreeMap;

/// An operation lives at most a day (ADR-010 §3).
pub const MAX_LIFETIME_MS: i64 = 24 * 3600 * 1000;
/// Clocks of two devices may differ this much (the depot's own window is 10 minutes).
pub const CLOCK_SLACK_MS: i64 = 10 * 60 * 1000;
/// Operations remembered from one device at once: more within a day means it floods this device,
/// and then only its own operations wait (`op.busy`).
pub const MAX_SEEN_PER_DEVICE: usize = 4096;
/// Operations remembered at once, from all devices.
pub const MAX_SEEN: usize = 16_384;
/// The largest file one operation moves between devices. At the speeds measured through the
/// depot (H8: 0.12 MiB/s down to the company machine) this already takes over half an hour;
/// anything larger belongs in a sync folder.
pub const MAX_TRANSFER: u64 = 256 * 1024 * 1024;

/// Operations this device admitted, by sender and ID, each kept until it expired beyond any
/// clock slack: none runs twice, however often the depot shows it again, and an ID one device
/// copies from another device's operation never blocks that operation.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Seen {
    ops: BTreeMap<([u8; 32], OpId), i64>,
    /// How many operations of each sender `ops` holds.
    per_sender: BTreeMap<[u8; 32], usize>,
}

impl Seen {
    pub fn contains(&self, from: DeviceId, id: OpId) -> bool {
        self.ops.contains_key(&(*from.as_bytes(), id))
    }

    /// Whether any device's operation `id` is remembered (for content named by ID alone).
    pub fn contains_id(&self, id: OpId) -> bool {
        self.ops.keys().any(|(_, known)| *known == id)
    }

    fn add(&mut self, key: ([u8; 32], OpId), expires_ms: i64) -> bool {
        let fresh = self.ops.insert(key, expires_ms).is_none();
        if fresh {
            *self.per_sender.entry(key.0).or_insert(0) += 1;
        }
        fresh
    }

    /// Remembers an admitted operation until it expires, but never longer than an operation may
    /// live from now: no sender makes this list keep anything for more than a day. Full for
    /// this sender, or full altogether: refused (`op.busy`); nothing that could still run is
    /// ever forgotten early.
    pub fn insert(
        &mut self,
        from: DeviceId,
        id: OpId,
        expires_ms: i64,
        now_ms: i64,
    ) -> Result<(), &'static str> {
        let key = (*from.as_bytes(), id);
        if self.ops.contains_key(&key) {
            return Ok(());
        }
        let theirs = self.per_sender.get(&key.0).copied().unwrap_or(0);
        if theirs >= MAX_SEEN_PER_DEVICE || self.ops.len() >= MAX_SEEN {
            return Err("op.busy");
        }
        let longest = now_ms.saturating_add(MAX_LIFETIME_MS + CLOCK_SLACK_MS);
        self.add(key, expires_ms.min(longest));
        Ok(())
    }

    /// Forgets operations that expired more than `CLOCK_SLACK_MS` ago: `admit` refuses them
    /// anyway, even after the clock went back by that much.
    pub fn prune(&mut self, now_ms: i64) {
        let per_sender = &mut self.per_sender;
        self.ops.retain(|(sender, _), expires| {
            let keep = expires.saturating_add(CLOCK_SLACK_MS) > now_ms;
            if !keep && let Some(n) = per_sender.get_mut(sender) {
                *n = n.saturating_sub(1);
            }
            keep
        });
        self.per_sender.retain(|_, n| *n > 0);
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn iter(&self) -> impl ExactSizeIterator<Item = (DeviceId, OpId, i64)> + '_ {
        self.ops
            .iter()
            .map(|((from, id), expires)| (DeviceId::from_bytes(*from), *id, *expires))
    }

    /// For decoding: false when that operation is there already.
    pub(crate) fn restore(&mut self, from: DeviceId, id: OpId, expires_ms: i64) -> bool {
        self.add((*from.as_bytes(), id), expires_ms)
    }
}

/// The rules about address and time, checked before an operation is remembered: one that
/// breaks them never runs and is never kept, whatever expiry it claims.
pub fn timely(op: &RemoteOp, me: DeviceId, now_ms: i64) -> Result<(), &'static str> {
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
    Ok(())
}

/// The share an operation may run on (`None` for one about the fleet itself, a new sync item),
/// or the code of the rule it breaks.
pub fn admit<'s>(
    op: &RemoteOp,
    me: DeviceId,
    now_ms: i64,
    seen: &Seen,
    shares: &'s [Share],
) -> Result<Option<&'s Share>, &'static str> {
    timely(op, me, now_ms)?;
    if seen.contains(op.from, op.id) {
        return Err("op.replayed");
    }
    match &op.kind {
        OpKind::Upload { blob, .. } if blob.size > MAX_TRANSFER => return Err("op.too_large"),
        OpKind::CreateItem { .. } => return Ok(None),
        _ => {}
    }
    let share = shares
        .iter()
        .find(|s| s.shared && s.id == op.share)
        .ok_or("op.no_share")?;
    if op.kind.modifies() && !share.perms.modify {
        return Err("op.not_permitted");
    }
    if matches!(op.kind, OpKind::Attach { .. }) && !share.perms.attach {
        return Err("op.not_permitted");
    }
    Ok(Some(share))
}

/// A path of an operation under this device's name rules: `None` for the share's root (`""`).
/// `.cpfs*` names (the marker, the app trash) are never reachable (`RelPath`).
pub fn local_path<P: Profile>(wire: &str) -> Result<Option<ValidPath<P>>, &'static str> {
    use cpfs_core_types::Classify;
    if wire.is_empty() {
        return Ok(None);
    }
    let path = RelPath::parse(wire).map_err(|e| e.code())?;
    let verdict = validate::<P>(path, RootLength::ZERO);
    // A name shaped like an 8.3 short name can open another entry on Windows (`CPFS-R~1` is
    // `.cpfs-root`): never taken from another device (security review of S3, F3).
    if verdict.warnings().contains(&Warning::MayAliasShortName) {
        return Err("path.short_name");
    }
    verdict
        .into_valid()
        .map(Some)
        .map_err(|problems| problems.first().map_or("path.invalid", |p| p.code()))
}

/// The path of a new entry `name` in `dir`: `name` is one component, and the whole path follows
/// this device's name rules like any other.
pub fn local_child<P: Profile>(dir: &str, name: &str) -> Result<ValidPath<P>, &'static str> {
    use cpfs_core_types::Classify;
    Name::parse(name).map_err(|e| e.code())?;
    let wire = if dir.is_empty() {
        name.to_owned()
    } else {
        format!("{dir}/{name}")
    };
    local_path::<P>(&wire)?.ok_or("path.empty_name")
}
