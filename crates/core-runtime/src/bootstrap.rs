//! Joining the fleet through the depot (ADR-005, D42):
//! - the trust root publishes trust lists in order as `trust/tl-<n>`; every device follows them
//!   (the depot checks each list before storing it, every device checks it again);
//! - the hub wraps each item key to each member as `hub/i/<item>/kw/<epoch>/<member>`; a member
//!   unwraps only its own, issued by the hub of the item.
use crate::{Fleet, RuntimeError};
use cpfs_channel::{
    Channel, ChannelError,
    proto::{ObjectName, Prefix, number},
};
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{
    Domain, Identity, Member, PublicIdentity, Scope, sign_trust_list, unwrap_key, wrap_key,
};
use cpfs_transfer::{Keyring, keywrap_name};

const TRUST: &str = "trust/";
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
