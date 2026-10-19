//! Coordination loops (CAPABILITY-MAP `core-runtime`, SPEC-core-runtime): the hub takes members'
//! batches from the depot, arbitrates them and publishes the log; a member reads the log and
//! sends its outbox. Every step commits to the index before the next one depends on it, so a
//! crash at any point resumes without losing or repeating an effect.
#![forbid(unsafe_code)]

#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod agent;
#[cfg(any(target_os = "linux", target_os = "android"))]
mod app_trash;
mod bootstrap;
mod config;
mod disk;
mod error;
mod fleet;
mod hub;
mod link;
mod member;
#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod remote;
#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod share_ops;
#[cfg(any(target_os = "linux", target_os = "android", windows))]
mod xfer;

#[cfg(any(target_os = "linux", target_os = "android", windows))]
pub use agent::{
    Agent, AgentStatus, DEVICE_KEY, ItemStatus, MemberView, UI_LIVE, UI_TOKEN, UiLive,
    claim_item_root, hold_ui_live, init_root, load_or_create_identity, load_or_create_ui_token,
    public_hex, ui_is_live, ui_proof,
};
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use app_trash::{KEEP_DAYS, Swept, TrashItem};
pub use bootstrap::{
    HEAD_EVERY, fetch_fleet_key, fetch_item_key, follow_heads, follow_trust, publish_fleet_key,
    publish_head, publish_item_key, publish_trust_list,
};
pub use config::{
    AgentConfig, UI_PORT, android_root_refused, loopback_route, parse_agent_config, parse_state_dir,
};
#[cfg(windows)]
pub use disk::WindowsDisk;
pub use disk::{ASIDE_PREFIX, Disk, DiskError, FileId, MAX_INLINE, Node, Scan, sha256, sha256_of};
#[cfg(any(target_os = "linux", target_os = "android", windows))]
pub use disk::{GuardedDisk, GuardedScratch};
#[cfg(any(target_os = "linux", target_os = "android"))]
pub use disk::{LinuxDisk, LinuxScratch};
pub use error::RuntimeError;
pub use fleet::Fleet;
pub use hub::{GC_GRACE, Hub, HubRound, SEGMENT_EVENTS};
pub use link::{
    BATCH_POS, BATCH_PROPOSALS, Link, Outgoing, Pulled, SEG_NAME, SEG_PREV, SENT, Sealed,
};
pub use member::Member;
/// What the hosts need of the browse crate's types, through this crate (CAPABILITY-MAP §3: only
/// `core-runtime` depends on `browse`).
pub mod browse {
    pub use cpfs_browse::{
        BlobRef, Entry, EntryKind, Listed, MAX_TRANSFER, OpId, OpKind, Perms, RemoteOp, Share,
        ShareId, ShareInfo, Stamp, Summary,
    };
}
#[cfg(any(target_os = "linux", target_os = "android", windows))]
pub use remote::{
    Audit, BUSY_FOR, Cached, LIST_LIFETIME_MS, OpState, OpView, PART, Remote, RemoteSetup,
    RemoteStatus, SUMMARY_EVERY, TRANSFER_BUDGET, TRANSFER_LIFETIME_MS,
};
