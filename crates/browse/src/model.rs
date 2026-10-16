//! What devices tell each other about their shares and ask of them (ADR-010 §1–§3).
use cpfs_channel::proto::{hex, hex_array};
use cpfs_core_types::{DeviceId, SyncItemId};
use std::fmt;

/// A shared folder: a new random ID, or the item's ID when the folder is a sync root (ADR-010
/// §1). It is also what the folder's `.cpfs-root` marker holds.
pub type ShareId = SyncItemId;

/// What other devices may do in a share beyond seeing it (listing, reading, downloading).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Perms {
    /// Create folders, upload new files, rename or move within the share, delete to the trash.
    pub modify: bool,
    /// Attach a sync folder here (ADR-010 §6, a later phase).
    pub attach: bool,
}

/// A share as the other devices see it: never its path on disk.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ShareInfo {
    pub id: ShareId,
    pub label: String,
    pub perms: Perms,
}

/// A sync item of the fleet, as the trust root lists it (ADR-010 §6).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ItemInfo {
    pub id: SyncItemId,
    pub label: String,
}

/// A device's shares, published on the depot under the fleet key (ADR-010 §2). The trust
/// root's summary also lists the fleet's sync items; every device says which it syncs.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Summary {
    /// When it was published, Unix ms on the publishing device's clock.
    pub at_ms: i64,
    pub shares: Vec<ShareInfo>,
    /// The sync items of the fleet (only the trust root's summary is believed for these).
    pub items: Vec<ItemInfo>,
    /// The sync items this device has a folder for.
    pub attached: Vec<SyncItemId>,
}

/// A share as this device keeps it, never published as such.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Share {
    pub id: ShareId,
    pub label: String,
    /// The folder as the user chose it.
    pub path: String,
    pub perms: Perms,
    /// An unshared folder keeps its record, and its marker on disk, for the next time.
    pub shared: bool,
}

impl Share {
    pub fn info(&self) -> ShareInfo {
        ShareInfo {
            id: self.id,
            label: self.label.clone(),
            perms: self.perms,
        }
    }
}

/// One remote operation: 16 random bytes from the device that asks.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct OpId([u8; 16]);

impl OpId {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
    pub fn hex(&self) -> String {
        hex(&self.0)
    }
    /// Lower-case hex, exactly 32 digits.
    pub fn parse_hex(text: &str) -> Option<Self> {
        hex_array(text).ok().map(Self)
    }
}

impl fmt::Debug for OpId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "OpId({})", self.hex())
    }
}

/// An entry as it was when listed: a modifying operation names the version its sender saw, and
/// the target refuses when the entry changed since (ADR-010 §3, `expect`).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Stamp {
    pub dev: u64,
    pub ino: u64,
    pub size: u64,
    /// Unix ns.
    pub mtime_ns: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EntryKind {
    File,
    Dir,
    /// A symbolic link: listed, never followed.
    Link,
    Other,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub stamp: Stamp,
}

/// A file's content on the depot, sealed under the fleet key, as a signed operation or result
/// names it: the receiver checks the decrypted content against this size and SHA-256. Where it
/// lies follows from the operation (`xfer_name`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct BlobRef {
    pub size: u64,
    pub sha256: [u8; 32],
}

/// What a device asks of another (ADR-010 §3). A path is relative to the share's root,
/// `/`-separated, and `""` is the root itself; a name is one component. The target checks both
/// against its own name rules (`local_path`, `local_child`).
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpKind {
    /// The entries of one directory, one level.
    List { dir: String },
    /// A file's content, put on the depot by the target; only while the file is still `expect`,
    /// when given.
    Download { path: String, expect: Option<Stamp> },
    /// A new file `name` in `dir`, from content the sender put on the depot; never over an
    /// existing entry.
    Upload {
        dir: String,
        name: String,
        blob: BlobRef,
    },
    /// A new folder `name` in `dir`.
    Mkdir { dir: String, name: String },
    /// Renames or moves an entry within the share, only while it is still `expect`; never over
    /// an existing entry.
    Rename {
        path: String,
        expect: Stamp,
        to_dir: String,
        to_name: String,
    },
    /// Moves an entry to the target's trash, only while it is still `expect`; nothing is ever
    /// deleted for good from another device.
    Delete { path: String, expect: Stamp },
    /// To the trust root: a new sync item, with the operation's `share` as its ID (ADR-010 §6).
    CreateItem { label: String },
    /// A folder of the share (an empty one, or one to merge) becomes the target's folder of a
    /// sync item; needs the share's `attach` permission.
    Attach { item: SyncItemId, path: String },
}

impl OpKind {
    /// For logs and the local UI: the operation, never its path.
    pub fn code(&self) -> &'static str {
        match self {
            Self::List { .. } => "list",
            Self::Download { .. } => "download",
            Self::Upload { .. } => "upload",
            Self::Mkdir { .. } => "mkdir",
            Self::Rename { .. } => "rename",
            Self::Delete { .. } => "delete",
            Self::CreateItem { .. } => "create_item",
            Self::Attach { .. } => "attach",
        }
    }

    /// Whether the share's `modify` permission is needed (ADR-010 §1).
    pub fn modifies(&self) -> bool {
        matches!(
            self,
            Self::Upload { .. } | Self::Mkdir { .. } | Self::Rename { .. } | Self::Delete { .. }
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RemoteOp {
    pub id: OpId,
    pub from: DeviceId,
    pub to: DeviceId,
    pub share: ShareId,
    /// Unix ms on the sender's clock.
    pub issued_ms: i64,
    pub expires_ms: i64,
    pub kind: OpKind,
}

/// One directory's entries, as many as one answer holds.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Listed {
    pub entries: Vec<Entry>,
    /// Some entries were left out: more than `MAX_ENTRIES`, or above the size of one answer.
    pub truncated: bool,
    /// Names that are not UTF-8: left out, only counted.
    pub not_utf8: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Outcome {
    Listed(Listed),
    /// Nothing was done; the code says why (`op.*`, `path.*`, `fs.*`).
    Error(String),
    /// Carried out: the entry as it is now (none after a delete).
    Done(Option<Entry>),
    /// The file's content is on the depot (`Download`).
    Blob(BlobRef),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpResult {
    pub id: OpId,
    /// The device that asked: a result answers one operation of one device.
    pub asker: DeviceId,
    /// Unix ms on the target's clock.
    pub done_ms: i64,
    pub outcome: Outcome,
}
