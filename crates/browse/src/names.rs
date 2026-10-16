//! Where remote operations live on the depot (ADR-010 §2–§3). Each device writes only under its
//! own `dev/<device>/` (the depot's gate), so the name of an object says who wrote it:
//! - `dev/<from>/ops/<to>/<id>`: an operation of `from` for `to`;
//! - `dev/<to>/opres/<from>/<id>`: its result, written by the device that carried it out;
//! - `dev/<device>/browse/s-<n>`: the device's share summary, `n` counting up (a name is never
//!   used twice on the depot, so each summary takes the next one and the older ones go);
//! - `dev/<device>/xfer/<id>`: a file's content for operation `id`, put there by `device` (the
//!   sender of an `Upload`, the target of a `Download`).
use crate::OpId;
use cpfs_channel::{
    ChannelError,
    proto::{ObjectName, Prefix, hex_array},
};
use cpfs_core_types::DeviceId;

pub fn op_name(from: DeviceId, to: DeviceId, id: OpId) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!("dev/{from}/ops/{to}/{}", id.hex()))
}

/// The operations `from` sent to `to`.
pub fn op_prefix(from: DeviceId, to: DeviceId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{from}/ops/{to}/"))
}

/// Every operation `from` sent, to any device.
pub fn sent_prefix(from: DeviceId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{from}/ops/"))
}

pub fn result_name(
    target: DeviceId,
    asker: DeviceId,
    id: OpId,
) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!("dev/{target}/opres/{asker}/{}", id.hex()))
}

/// The results `target` wrote for `asker`.
pub fn result_prefix(target: DeviceId, asker: DeviceId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{target}/opres/{asker}/"))
}

/// Every result `target` wrote, for any device.
pub fn answered_prefix(target: DeviceId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{target}/opres/"))
}

pub fn summary_name(device: DeviceId, n: u64) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!("dev/{device}/browse/s-{n:016x}"))
}

pub fn summary_prefix(device: DeviceId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{device}/browse/"))
}

pub fn xfer_name(creator: DeviceId, id: OpId) -> Result<ObjectName, ChannelError> {
    ObjectName::parse(&format!("dev/{creator}/xfer/{}", id.hex()))
}

/// Every file content `creator` put on the depot for an operation.
pub fn xfer_prefix(creator: DeviceId) -> Result<Prefix, ChannelError> {
    Prefix::parse(&format!("dev/{creator}/xfer/"))
}

/// What a name on the depot is, when it is one of the names above.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    Op {
        from: DeviceId,
        to: DeviceId,
        id: OpId,
    },
    Result {
        target: DeviceId,
        asker: DeviceId,
        id: OpId,
    },
    Summary {
        device: DeviceId,
        n: u64,
    },
    Xfer {
        creator: DeviceId,
        id: OpId,
    },
}

pub fn place(name: &ObjectName) -> Option<Place> {
    let device = |text: &str| DeviceId::parse(text).ok();
    let parts: Vec<&str> = name.as_str().split('/').collect();
    match parts.as_slice() {
        ["dev", from, "ops", to, id] => Some(Place::Op {
            from: device(from)?,
            to: device(to)?,
            id: OpId::parse_hex(id)?,
        }),
        ["dev", target, "opres", asker, id] => Some(Place::Result {
            target: device(target)?,
            asker: device(asker)?,
            id: OpId::parse_hex(id)?,
        }),
        ["dev", owner, "browse", summary] => Some(Place::Summary {
            device: device(owner)?,
            n: u64::from_be_bytes(hex_array(summary.strip_prefix("s-")?).ok()?),
        }),
        ["dev", creator, "xfer", id] => Some(Place::Xfer {
            creator: device(creator)?,
            id: OpId::parse_hex(id)?,
        }),
        _ => None,
    }
}
