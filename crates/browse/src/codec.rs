//! Bodies of summaries, operations, results and the local share list: a version byte, then
//! big-endian fixed-width numbers and length-prefixed UTF-8. Every count and length is checked
//! against its limit before anything is allocated; trailing bytes, unknown tags and booleans
//! other than 0 and 1 are refused, so each value has exactly one encoding.
use crate::{
    BlobRef, BrowseError, Entry, EntryKind, ItemInfo, Listed, OpId, OpKind, OpResult, Outcome,
    Perms, RemoteOp, Seen, Share, ShareInfo, Stamp, Summary,
};
use cpfs_core_types::{DeviceId, SyncItemId};

const VERSION: u8 = 1;
/// Entries in one listing (ADR-010 §2).
pub const MAX_ENTRIES: usize = 20_000;
/// A listing stops before its body passes this: the sealed result must stay below the 4 MiB of
/// a small object on the depot (`MAX_SMALL_OBJECT`), which is published in one request.
pub const MAX_LISTING_BYTES: usize = 3 * 1024 * 1024 + 512 * 1024;
/// Shares of one device, shared or kept unshared.
pub const MAX_SHARES: usize = 64;
pub const MAX_LABEL: usize = 256;
/// One file name, in bytes (Windows allows 255 UTF-16 units, up to 765 bytes of UTF-8).
pub const MAX_NAME: usize = 1024;
/// A path inside a share, in bytes (as `RelPath` allows).
pub const MAX_PATH: usize = 32_768;
/// A share's folder on this device, in bytes.
pub const MAX_LOCAL_PATH: usize = 4096;
/// An error code: `[a-z0-9._]`, like every `Classify` code.
pub const MAX_CODE: usize = 64;
/// Bytes of an encoded entry besides its name: length, kind, stamp.
const ENTRY_FIXED: usize = 4 + 1 + 32;

const PERM_MODIFY: u8 = 1;
const PERM_ATTACH: u8 = 2;

const OP_LIST: u8 = 1;
const OP_DOWNLOAD: u8 = 2;
const OP_UPLOAD: u8 = 3;
const OP_MKDIR: u8 = 4;
const OP_RENAME: u8 = 5;
const OP_DELETE: u8 = 6;
const OP_CREATE_ITEM: u8 = 7;
const OP_ATTACH: u8 = 8;
/// Sync items in the fleet's list, and items one device syncs.
pub const MAX_ITEMS: usize = 64;
const OUTCOME_LISTED: u8 = 1;
const OUTCOME_ERROR: u8 = 2;
const OUTCOME_DONE: u8 = 3;
const OUTCOME_BLOB: u8 = 4;

struct Writer(Vec<u8>);

impl Writer {
    fn new() -> Self {
        Self(vec![VERSION])
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u32(&mut self, v: u32) {
        self.0.extend(v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.0.extend(v.to_be_bytes());
    }
    fn i64(&mut self, v: i64) {
        self.0.extend(v.to_be_bytes());
    }
    fn raw(&mut self, v: &[u8]) {
        self.0.extend_from_slice(v);
    }
    fn flag(&mut self, v: bool) {
        self.u8(u8::from(v));
    }
    fn count(&mut self, n: usize, max: usize) -> Result<(), BrowseError> {
        if n > max {
            return Err(BrowseError::Limit);
        }
        self.u32(u32::try_from(n).map_err(|_| BrowseError::Limit)?);
        Ok(())
    }
    fn text(&mut self, v: &str, max: usize) -> Result<(), BrowseError> {
        self.count(v.len(), max)?;
        self.raw(v.as_bytes());
        Ok(())
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn new(bytes: &'a [u8]) -> Result<Self, BrowseError> {
        let mut r = Self { bytes, at: 0 };
        if r.u8()? != VERSION {
            return Err(BrowseError::Malformed);
        }
        Ok(r)
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8], BrowseError> {
        let end = self.at.checked_add(n).ok_or(BrowseError::Malformed)?;
        let slice = self.bytes.get(self.at..end).ok_or(BrowseError::Malformed)?;
        self.at = end;
        Ok(slice)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], BrowseError> {
        self.take(N)?.try_into().map_err(|_| BrowseError::Malformed)
    }
    fn u8(&mut self) -> Result<u8, BrowseError> {
        Ok(self.array::<1>()?[0])
    }
    fn u32(&mut self) -> Result<u32, BrowseError> {
        self.array().map(u32::from_be_bytes)
    }
    fn u64(&mut self) -> Result<u64, BrowseError> {
        self.array().map(u64::from_be_bytes)
    }
    fn i64(&mut self) -> Result<i64, BrowseError> {
        self.array().map(i64::from_be_bytes)
    }
    fn flag(&mut self) -> Result<bool, BrowseError> {
        match self.u8()? {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(BrowseError::Malformed),
        }
    }
    fn count(&mut self, max: usize) -> Result<usize, BrowseError> {
        let n = usize::try_from(self.u32()?).map_err(|_| BrowseError::Malformed)?;
        if n > max {
            return Err(BrowseError::Malformed);
        }
        Ok(n)
    }
    fn text(&mut self, max: usize) -> Result<String, BrowseError> {
        let n = self.count(max)?;
        String::from_utf8(self.take(n)?.to_vec()).map_err(|_| BrowseError::Malformed)
    }
    fn end(&self) -> Result<(), BrowseError> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(BrowseError::Malformed)
        }
    }
}

fn put_perms(w: &mut Writer, perms: Perms) {
    let mut flags = 0;
    if perms.modify {
        flags |= PERM_MODIFY;
    }
    if perms.attach {
        flags |= PERM_ATTACH;
    }
    w.u8(flags);
}

fn get_perms(r: &mut Reader<'_>) -> Result<Perms, BrowseError> {
    let flags = r.u8()?;
    if flags & !(PERM_MODIFY | PERM_ATTACH) != 0 {
        return Err(BrowseError::Malformed);
    }
    Ok(Perms {
        modify: flags & PERM_MODIFY != 0,
        attach: flags & PERM_ATTACH != 0,
    })
}

fn put_stamp(w: &mut Writer, stamp: &Stamp) {
    w.u64(stamp.dev);
    w.u64(stamp.ino);
    w.u64(stamp.size);
    w.i64(stamp.mtime_ns);
}

fn get_stamp(r: &mut Reader<'_>) -> Result<Stamp, BrowseError> {
    Ok(Stamp {
        dev: r.u64()?,
        ino: r.u64()?,
        size: r.u64()?,
        mtime_ns: r.i64()?,
    })
}

fn put_entry(w: &mut Writer, entry: &Entry) -> Result<(), BrowseError> {
    w.text(&entry.name, MAX_NAME)?;
    w.u8(kind_code(entry.kind));
    put_stamp(w, &entry.stamp);
    Ok(())
}

fn get_entry(r: &mut Reader<'_>) -> Result<Entry, BrowseError> {
    Ok(Entry {
        name: r.text(MAX_NAME)?,
        kind: entry_kind(r.u8()?)?,
        stamp: get_stamp(r)?,
    })
}

fn put_blob(w: &mut Writer, blob: &BlobRef) {
    w.u64(blob.size);
    w.raw(&blob.sha256);
}

fn get_blob(r: &mut Reader<'_>) -> Result<BlobRef, BrowseError> {
    Ok(BlobRef {
        size: r.u64()?,
        sha256: r.array()?,
    })
}

fn code_ok(code: &str) -> bool {
    !code.is_empty()
        && code.len() <= MAX_CODE
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_'))
}

pub fn encode_summary(summary: &Summary) -> Result<Vec<u8>, BrowseError> {
    let mut w = Writer::new();
    w.i64(summary.at_ms);
    w.count(summary.shares.len(), MAX_SHARES)?;
    for share in &summary.shares {
        w.raw(share.id.as_bytes());
        w.text(&share.label, MAX_LABEL)?;
        put_perms(&mut w, share.perms);
    }
    w.count(summary.items.len(), MAX_ITEMS)?;
    for item in &summary.items {
        w.raw(item.id.as_bytes());
        w.text(&item.label, MAX_LABEL)?;
    }
    w.count(summary.attached.len(), MAX_ITEMS)?;
    for item in &summary.attached {
        w.raw(item.as_bytes());
    }
    Ok(w.0)
}

pub fn decode_summary(bytes: &[u8]) -> Result<Summary, BrowseError> {
    let mut r = Reader::new(bytes)?;
    let at_ms = r.i64()?;
    let n = r.count(MAX_SHARES)?;
    let mut shares = Vec::with_capacity(n);
    for _ in 0..n {
        shares.push(ShareInfo {
            id: SyncItemId::from_bytes(r.array()?),
            label: r.text(MAX_LABEL)?,
            perms: get_perms(&mut r)?,
        });
    }
    let n = r.count(MAX_ITEMS)?;
    let mut items = Vec::with_capacity(n);
    for _ in 0..n {
        items.push(ItemInfo {
            id: SyncItemId::from_bytes(r.array()?),
            label: r.text(MAX_LABEL)?,
        });
    }
    let n = r.count(MAX_ITEMS)?;
    let mut attached = Vec::with_capacity(n);
    for _ in 0..n {
        attached.push(SyncItemId::from_bytes(r.array()?));
    }
    r.end()?;
    Ok(Summary {
        at_ms,
        shares,
        items,
        attached,
    })
}

/// The shares this device keeps (its private state, never published).
pub fn encode_shares(shares: &[Share]) -> Result<Vec<u8>, BrowseError> {
    let mut w = Writer::new();
    w.count(shares.len(), MAX_SHARES)?;
    for share in shares {
        w.raw(share.id.as_bytes());
        w.text(&share.label, MAX_LABEL)?;
        w.text(&share.path, MAX_LOCAL_PATH)?;
        put_perms(&mut w, share.perms);
        w.flag(share.shared);
    }
    Ok(w.0)
}

pub fn decode_shares(bytes: &[u8]) -> Result<Vec<Share>, BrowseError> {
    let mut r = Reader::new(bytes)?;
    let n = r.count(MAX_SHARES)?;
    let mut shares = Vec::with_capacity(n);
    for _ in 0..n {
        shares.push(Share {
            id: SyncItemId::from_bytes(r.array()?),
            label: r.text(MAX_LABEL)?,
            path: r.text(MAX_LOCAL_PATH)?,
            perms: get_perms(&mut r)?,
            shared: r.flag()?,
        });
    }
    r.end()?;
    Ok(shares)
}

pub fn encode_op(op: &RemoteOp) -> Result<Vec<u8>, BrowseError> {
    let mut w = Writer::new();
    w.raw(op.id.as_bytes());
    w.raw(op.from.as_bytes());
    w.raw(op.to.as_bytes());
    w.raw(op.share.as_bytes());
    w.i64(op.issued_ms);
    w.i64(op.expires_ms);
    match &op.kind {
        OpKind::List { dir } => {
            w.u8(OP_LIST);
            w.text(dir, MAX_PATH)?;
        }
        OpKind::Download { path, expect } => {
            w.u8(OP_DOWNLOAD);
            w.text(path, MAX_PATH)?;
            w.flag(expect.is_some());
            if let Some(stamp) = expect {
                put_stamp(&mut w, stamp);
            }
        }
        OpKind::Upload { dir, name, blob } => {
            w.u8(OP_UPLOAD);
            w.text(dir, MAX_PATH)?;
            w.text(name, MAX_NAME)?;
            put_blob(&mut w, blob);
        }
        OpKind::Mkdir { dir, name } => {
            w.u8(OP_MKDIR);
            w.text(dir, MAX_PATH)?;
            w.text(name, MAX_NAME)?;
        }
        OpKind::Rename {
            path,
            expect,
            to_dir,
            to_name,
        } => {
            w.u8(OP_RENAME);
            w.text(path, MAX_PATH)?;
            put_stamp(&mut w, expect);
            w.text(to_dir, MAX_PATH)?;
            w.text(to_name, MAX_NAME)?;
        }
        OpKind::Delete { path, expect } => {
            w.u8(OP_DELETE);
            w.text(path, MAX_PATH)?;
            put_stamp(&mut w, expect);
        }
        OpKind::CreateItem { label } => {
            w.u8(OP_CREATE_ITEM);
            w.text(label, MAX_LABEL)?;
        }
        OpKind::Attach { item, path } => {
            w.u8(OP_ATTACH);
            w.raw(item.as_bytes());
            w.text(path, MAX_PATH)?;
        }
    }
    Ok(w.0)
}

pub fn decode_op(bytes: &[u8]) -> Result<RemoteOp, BrowseError> {
    let mut r = Reader::new(bytes)?;
    let id = OpId::from_bytes(r.array()?);
    let from = DeviceId::from_bytes(r.array()?);
    let to = DeviceId::from_bytes(r.array()?);
    let share = SyncItemId::from_bytes(r.array()?);
    let issued_ms = r.i64()?;
    let expires_ms = r.i64()?;
    let kind = match r.u8()? {
        OP_LIST => OpKind::List {
            dir: r.text(MAX_PATH)?,
        },
        OP_DOWNLOAD => OpKind::Download {
            path: r.text(MAX_PATH)?,
            expect: if r.flag()? {
                Some(get_stamp(&mut r)?)
            } else {
                None
            },
        },
        OP_UPLOAD => OpKind::Upload {
            dir: r.text(MAX_PATH)?,
            name: r.text(MAX_NAME)?,
            blob: get_blob(&mut r)?,
        },
        OP_MKDIR => OpKind::Mkdir {
            dir: r.text(MAX_PATH)?,
            name: r.text(MAX_NAME)?,
        },
        OP_RENAME => OpKind::Rename {
            path: r.text(MAX_PATH)?,
            expect: get_stamp(&mut r)?,
            to_dir: r.text(MAX_PATH)?,
            to_name: r.text(MAX_NAME)?,
        },
        OP_DELETE => OpKind::Delete {
            path: r.text(MAX_PATH)?,
            expect: get_stamp(&mut r)?,
        },
        OP_CREATE_ITEM => OpKind::CreateItem {
            label: r.text(MAX_LABEL)?,
        },
        OP_ATTACH => OpKind::Attach {
            item: SyncItemId::from_bytes(r.array()?),
            path: r.text(MAX_PATH)?,
        },
        _ => return Err(BrowseError::Malformed),
    };
    r.end()?;
    Ok(RemoteOp {
        id,
        from,
        to,
        share,
        issued_ms,
        expires_ms,
        kind,
    })
}

fn kind_code(kind: EntryKind) -> u8 {
    match kind {
        EntryKind::File => 1,
        EntryKind::Dir => 2,
        EntryKind::Link => 3,
        EntryKind::Other => 4,
    }
}

fn entry_kind(code: u8) -> Result<EntryKind, BrowseError> {
    Ok(match code {
        1 => EntryKind::File,
        2 => EntryKind::Dir,
        3 => EntryKind::Link,
        4 => EntryKind::Other,
        _ => return Err(BrowseError::Malformed),
    })
}

pub fn encode_result(result: &OpResult) -> Result<Vec<u8>, BrowseError> {
    let mut w = Writer::new();
    w.raw(result.id.as_bytes());
    w.raw(result.asker.as_bytes());
    w.i64(result.done_ms);
    match &result.outcome {
        Outcome::Listed(listed) => {
            w.u8(OUTCOME_LISTED);
            w.flag(listed.truncated);
            w.u32(listed.not_utf8);
            w.count(listed.entries.len(), MAX_ENTRIES)?;
            for entry in &listed.entries {
                put_entry(&mut w, entry)?;
            }
        }
        Outcome::Done(entry) => {
            w.u8(OUTCOME_DONE);
            w.flag(entry.is_some());
            if let Some(entry) = entry {
                put_entry(&mut w, entry)?;
            }
        }
        Outcome::Blob(blob) => {
            w.u8(OUTCOME_BLOB);
            put_blob(&mut w, blob);
        }
        Outcome::Error(code) => {
            if !code_ok(code) {
                return Err(BrowseError::Limit);
            }
            w.u8(OUTCOME_ERROR);
            w.text(code, MAX_CODE)?;
        }
    }
    Ok(w.0)
}

pub fn decode_result(bytes: &[u8]) -> Result<OpResult, BrowseError> {
    let mut r = Reader::new(bytes)?;
    let id = OpId::from_bytes(r.array()?);
    let asker = DeviceId::from_bytes(r.array()?);
    let done_ms = r.i64()?;
    let outcome = match r.u8()? {
        OUTCOME_LISTED => {
            let truncated = r.flag()?;
            let not_utf8 = r.u32()?;
            let n = r.count(MAX_ENTRIES)?;
            // Never more room than the bytes left could fill.
            let mut entries = Vec::with_capacity(n.min(bytes.len() / ENTRY_FIXED));
            for _ in 0..n {
                entries.push(get_entry(&mut r)?);
            }
            Outcome::Listed(Listed {
                entries,
                truncated,
                not_utf8,
            })
        }
        OUTCOME_ERROR => {
            let code = r.text(MAX_CODE)?;
            if !code_ok(&code) {
                return Err(BrowseError::Malformed);
            }
            Outcome::Error(code)
        }
        OUTCOME_DONE => Outcome::Done(if r.flag()? {
            Some(get_entry(&mut r)?)
        } else {
            None
        }),
        OUTCOME_BLOB => Outcome::Blob(get_blob(&mut r)?),
        _ => return Err(BrowseError::Malformed),
    };
    r.end()?;
    Ok(OpResult {
        id,
        asker,
        done_ms,
        outcome,
    })
}

/// A directory's entries, in the order given, as many as one answer holds: at most
/// `MAX_ENTRIES`, and never above `MAX_LISTING_BYTES` encoded. A name longer than `MAX_NAME`
/// cannot be sent and is left out too; either way `truncated` says so.
pub fn fit_listing(entries: impl IntoIterator<Item = Entry>, not_utf8: usize) -> Listed {
    let mut listed = Listed {
        not_utf8: u32::try_from(not_utf8).unwrap_or(u32::MAX),
        ..Listed::default()
    };
    let mut size = 0;
    for entry in entries {
        if entry.name.len() > MAX_NAME {
            listed.truncated = true;
            continue;
        }
        let cost = ENTRY_FIXED + entry.name.len();
        if listed.entries.len() == MAX_ENTRIES || size + cost > MAX_LISTING_BYTES {
            listed.truncated = true;
            break;
        }
        size += cost;
        listed.entries.push(entry);
    }
    listed
}

/// Operations this device carried out and when each expires (its private state).
pub fn encode_seen(seen: &Seen) -> Result<Vec<u8>, BrowseError> {
    let mut w = Writer::new();
    let ops = seen.iter();
    w.count(ops.len(), crate::MAX_SEEN)?;
    for (from, id, expires_ms) in ops {
        w.raw(from.as_bytes());
        w.raw(id.as_bytes());
        w.i64(expires_ms);
    }
    Ok(w.0)
}

pub fn decode_seen(bytes: &[u8]) -> Result<Seen, BrowseError> {
    let mut r = Reader::new(bytes)?;
    let n = r.count(crate::MAX_SEEN)?;
    let mut seen = Seen::default();
    for _ in 0..n {
        let from = DeviceId::from_bytes(r.array()?);
        let id = OpId::from_bytes(r.array()?);
        let expires_ms = r.i64()?;
        if !seen.restore(from, id, expires_ms) {
            return Err(BrowseError::Malformed);
        }
    }
    r.end()?;
    Ok(seen)
}
