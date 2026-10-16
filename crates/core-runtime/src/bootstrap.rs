//! Joining the fleet through the depot (ADR-005, D42):
//! - the trust root publishes trust lists in order as `trust/tl-<n>`; every device follows them
//!   (the depot checks each list before storing it, every device checks it again);
//! - the hub wraps each item key to each member as `hub/i/<item>/kw/<epoch>/<member>`; a member
//!   unwraps only its own, issued by the hub of the item;
//! - the root wraps the fleet key (ADR-010 §4) likewise as `hub/fleet/kw/<epoch>/<member>`;
//! - the root signs a trust head `hub/th/<k>` (newest list, rising `k`, issue time) at least every
//!   6 hours; a device that has seen no fresh head for 72 hours stops (ADR-005 §2): a withheld
//!   revocation cannot last.
use crate::{Fleet, RuntimeError};
use cpfs_channel::{
    Channel, ChannelError,
    proto::{ObjectName, Prefix, number},
};
use cpfs_core_types::{Clock, DeviceId, SyncItemId};
use cpfs_identity_crypto::{
    CryptoError, Domain, Identity, Member, PublicIdentity, Scope, sign_trust_head, sign_trust_list,
    unwrap_key, wrap_key,
};
use cpfs_transfer::{Keyring, fleet_keywrap_name, keywrap_name};

const TRUST: &str = "trust/";
const HEADS: &str = "hub/th/";
/// Head counters already taken that `publish_head` steps over at most.
const MAX_HEAD_SKIP: usize = 1024;
/// The root signs a new head at least this often (ADR-005 §2).
pub const HEAD_EVERY: std::time::Duration = std::time::Duration::from_secs(6 * 3600);

fn head_name(k: u64) -> Result<ObjectName, RuntimeError> {
    Ok(ObjectName::parse(&format!("{HEADS}{k:016x}"))?)
}

/// The root signs and publishes the next trust head for its newest list.
pub async fn publish_head<C: Channel>(
    channel: &C,
    root: &Identity,
    fleet: &mut Fleet,
    clock: &dyn Clock,
) -> Result<u64, RuntimeError> {
    let wall = clock.wall().map_err(|_| RuntimeError::Clock)?;
    let mut k = fleet.trust().max_head_counter() + 1;
    // A head with this counter may exist already (a crash before it was recorded): counters
    // only need to rise, so the next free one is taken (review of R7a, HIGH-1).
    for _ in 0..MAX_HEAD_SKIP {
        let trust = fleet.trust();
        let head = sign_trust_head(root, trust.version(), k, trust.hash(), wall)?;
        match channel.create(&head_name(k)?, &head).await {
            Ok(_) => {
                fleet.trust_mut().accept_head(&head, &ClockRef(clock))?;
                return Ok(k);
            }
            Err(ChannelError::AlreadyExists) => k += 1,
            Err(e) => return Err(e.into()),
        }
    }
    Err(RuntimeError::Transfer(
        cpfs_transfer::TransferError::Channel(ChannelError::AlreadyExists),
    ))
}

/// Takes the newest head published after the one this device holds. Returns whether the device
/// is fresh (a head for its newest list, issued and received within 72 hours).
pub async fn follow_heads<C: Channel>(
    channel: &C,
    fleet: &mut Fleet,
    clock: &dyn Clock,
) -> Result<bool, RuntimeError> {
    let prefix = Prefix::parse(HEADS)?;
    // Only heads newer than the one held are listed.
    let held = fleet.trust().max_head_counter();
    let mut after = if held > 0 {
        Some(head_name(held)?)
    } else {
        None
    };
    let mut newest = None;
    for _ in 0..MAX_TRUST_PAGES {
        let page = channel.list(&prefix, after.as_ref()).await?;
        let Some(last) = page.last() else { break };
        after = Some(last.name.clone());
        newest = Some(last.name.clone());
    }
    if let Some(name) = newest {
        let bytes = channel.get(&name, None).await?.bytes;
        // An old or foreign head is simply not taken: freshness decides below.
        if let Err(e) = fleet.trust_mut().accept_head(&bytes, &ClockRef(clock))
            && !matches!(
                e,
                CryptoError::Replay | CryptoError::Stale | CryptoError::Domain
            )
        {
            return Err(e.into());
        }
    }
    Ok(fleet.trust().ensure_fresh(&ClockRef(clock)).is_ok())
}

/// `TrustState` takes a sized clock.
pub(crate) struct ClockRef<'a>(pub(crate) &'a dyn Clock);
impl Clock for ClockRef<'_> {
    fn wall(&self) -> Result<cpfs_core_types::WallTime, cpfs_core_types::TimeError> {
        self.0.wall()
    }
    fn mono(&self) -> cpfs_core_types::MonoTime {
        self.0.mono()
    }
}
/// Listing pages read for trust lists at most: a depot cannot keep a device listing forever.
const MAX_TRUST_PAGES: usize = 64;

fn trust_name(n: u64) -> Result<ObjectName, RuntimeError> {
    Ok(ObjectName::parse(&format!("{TRUST}tl-{n}"))?)
}

/// `trust/tl-<n>` with a canonical decimal `n ≥ 1`.
fn trust_number(name: &ObjectName) -> Option<u64> {
    let n = name.as_str().strip_prefix("trust/tl-")?;
    if n.starts_with('0') {
        return None;
    }
    number(n).ok().filter(|n| *n > 0)
}

/// Signs the next trust list with `members` and publishes it; this device follows it at once.
/// Retrying after a lost reply is harmless: the same list has the same bytes.
pub async fn publish_trust_list<C: Channel>(
    channel: &C,
    root: &Identity,
    fleet: &mut Fleet,
    members: &[Member],
) -> Result<u64, RuntimeError> {
    let list = sign_trust_list(root, fleet.trust(), members)?;
    let mut next = fleet.trust().clone();
    next.apply(&list)?;
    let n = next.version();
    channel.create(&trust_name(n)?, &list).await?;
    *fleet.trust_mut() = next;
    Ok(n)
}

/// Applies the published lists newer than this device's, in order, stopping at a missing
/// number. Returns the version reached.
pub async fn follow_trust<C: Channel>(channel: &C, fleet: &mut Fleet) -> Result<u64, RuntimeError> {
    let prefix = Prefix::parse(TRUST)?;
    let mut numbers = Vec::new();
    let mut after = None;
    for _ in 0..MAX_TRUST_PAGES {
        let page = channel.list(&prefix, after.as_ref()).await?;
        let Some(last) = page.last() else { break };
        after = Some(last.name.clone());
        numbers.extend(page.iter().filter_map(|e| trust_number(&e.name)));
    }
    numbers.sort_unstable();
    for n in numbers {
        if n <= fleet.trust_n() {
            continue;
        }
        if n != fleet.trust_n() + 1 {
            break;
        }
        let list = channel.get(&trust_name(n)?, None).await?.bytes;
        fleet.trust_mut().apply(&list)?;
    }
    Ok(fleet.trust_n())
}

/// The domain of an item key wrapped to `recipient`: bound to the root, item, epoch and member.
fn wrap_domain(root: DeviceId, item: SyncItemId, epoch: u64, recipient: DeviceId) -> Domain {
    let mut object = [0; 16];
    object.copy_from_slice(&recipient.as_bytes()[..16]);
    Domain {
        root,
        scope: Scope::Item(item),
        object,
        epoch,
        term: 0,
        trust_n: 0,
    }
}

fn fleet_wrap_domain(root: DeviceId, epoch: u64, recipient: DeviceId) -> Domain {
    let mut object = [0; 16];
    object.copy_from_slice(&recipient.as_bytes()[..16]);
    Domain {
        root,
        scope: Scope::Fleet,
        object,
        epoch,
        term: 0,
        trust_n: 0,
    }
}

/// The root wraps the fleet key of `epoch` to `recipient` (ADR-010 §4); a wrap already there is
/// left as it is. Returns whether this call made it: for a key just generated, a wrap already
/// there means another key of that epoch exists, which the caller must never replace.
pub async fn publish_fleet_key<C: Channel>(
    channel: &C,
    root: &Identity,
    fleet: &Fleet,
    epoch: u64,
    recipient: &PublicIdentity,
) -> Result<bool, RuntimeError> {
    let key = fleet
        .key(Scope::Fleet, epoch)
        .ok_or(RuntimeError::MissingKey)?;
    let domain = fleet_wrap_domain(fleet.root(), epoch, recipient.device_id());
    let bytes = wrap_key(root, recipient, key, &domain)?;
    let name = fleet_keywrap_name(epoch, recipient.device_id())?;
    match channel.create(&name, &bytes).await {
        Ok(created) => Ok(created.fresh),
        Err(ChannelError::AlreadyExists) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// A device takes the fleet key of `epoch` the root wrapped to it. `Ok(false)`: not published
/// (yet).
pub async fn fetch_fleet_key<C: Channel>(
    channel: &C,
    me: &Identity,
    fleet: &mut Fleet,
    epoch: u64,
) -> Result<bool, RuntimeError> {
    if fleet.key(Scope::Fleet, epoch).is_some() {
        return Ok(true);
    }
    let device = me.public().device_id();
    let bytes = match channel.get(&fleet_keywrap_name(epoch, device)?, None).await {
        Ok(fetched) => fetched.bytes,
        Err(ChannelError::NotFound) => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let root = fleet.member(fleet.root()).ok_or(RuntimeError::MissingKey)?;
    let domain = fleet_wrap_domain(fleet.root(), epoch, device);
    let key = unwrap_key(&bytes, me, &root, &domain)?;
    fleet.add_key(Scope::Fleet, epoch, key);
    Ok(true)
}

/// The hub wraps the key of `epoch` it holds to `recipient`. A wrap already there for that member
/// (an earlier attempt whose reply was lost) is left as it is.
pub async fn publish_item_key<C: Channel>(
    channel: &C,
    hub: &Identity,
    fleet: &Fleet,
    item: SyncItemId,
    epoch: u64,
    recipient: &PublicIdentity,
) -> Result<(), RuntimeError> {
    let key = fleet
        .key(Scope::Item(item), epoch)
        .ok_or(RuntimeError::MissingKey)?;
    let domain = wrap_domain(fleet.root(), item, epoch, recipient.device_id());
    let bytes = wrap_key(hub, recipient, key, &domain)?;
    let name = keywrap_name(item, epoch, recipient.device_id())?;
    match channel.create(&name, &bytes).await {
        Ok(_) | Err(ChannelError::AlreadyExists) => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// A member takes the key of `epoch` wrapped to it by the hub of `term`. `Ok(false)`: not
/// published yet.
pub async fn fetch_item_key<C: Channel>(
    channel: &C,
    me: &Identity,
    fleet: &mut Fleet,
    item: SyncItemId,
    epoch: u64,
    term: u64,
) -> Result<bool, RuntimeError> {
    if fleet.key(Scope::Item(item), epoch).is_some() {
        return Ok(true);
    }
    let device = me.public().device_id();
    let bytes = match channel.get(&keywrap_name(item, epoch, device)?, None).await {
        Ok(fetched) => fetched.bytes,
        Err(ChannelError::NotFound) => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    let hub = fleet.hub(item, term).ok_or(RuntimeError::MissingKey)?;
    let domain = wrap_domain(fleet.root(), item, epoch, device);
    let key = unwrap_key(&bytes, me, &hub, &domain)?;
    fleet.add_key(Scope::Item(item), epoch, key);
    Ok(true)
}
