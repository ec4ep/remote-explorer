//! Shares and remote operations of one agent (ADR-010, D54):
//! - the folders this device shares, kept in its private state, each with its marker on disk;
//! - the summary of them it publishes for the other devices, and the newest of theirs;
//! - the operations it carries out for the other devices, through its bounded path layer
//!   (`share_ops`), with a log of them for its own UI;
//! - the operations the local UI asks of the other devices, and their answers;
//! - file content moving both ways, a little every round (`xfer`).
//!
//! The agent's loop and the local UI share one `Remote`: the UI reads and queues under a lock
//! that is never held across a depot request, and the loop makes every request (`round`). New
//! operations and answers reach a device through the depot's change feed, one request a round.
use crate::{
    RuntimeError,
    agent::{Here, private_dir},
    share_ops::{self, Sealing},
    xfer::{Area, Incoming, Outgoing, claim},
};
use cpfs_browse::{
    BlobRef, BrowseError, Entry, Listed, MAX_LABEL, MAX_LOCAL_PATH, MAX_PATH, MAX_SHARES,
    MAX_TRANSFER, OpId, OpKind, OpResult, Outcome, Perms, Place, RemoteOp, Seen, Share, ShareId,
    Summary, admit, answered_prefix, decode_op, decode_seen, decode_shares, encode_op, encode_seen,
    encode_shares, op_name, op_prefix, open_op, open_result, open_summary, place, result_name,
    seal_op, seal_result, seal_summary, sent_prefix, summary_name, summary_prefix, timely,
    xfer_name, xfer_prefix,
};
use cpfs_channel::{
    Channel, ChannelError,
    proto::{ChangeOp, Digest, Entry as Stored, MAX_PAGE, ObjectName, Prefix},
};
use cpfs_core_types::{CivilDateTime, Classify, Clock, DeviceId, ErrorClass, MonoTime, SyncItemId};
use cpfs_identity_crypto::Identity;
use cpfs_index::{MemberWrite, Store};
use cpfs_path_model::ValidPath;
use cpfs_platform_adapters::guarded_fs::Scratch;
use cpfs_transfer::Keyring;
use std::{
    collections::VecDeque,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// The remote features keep their marks in a store of their own, under this key.
const BOOK: SyncItemId = SyncItemId::from_bytes([0; 16]);
/// The marker of the state directory: no share ever reaches into it (the device key is there).
const STATE: SyncItemId = SyncItemId::from_bytes([0xff; 16]);
const SHARES_MARK: &str = "remote.shares";
const SEEN_MARK: &str = "remote.seen";
const SUMMARY_MARK: &str = "remote.summary";
const AUDIT_MARK: &str = "remote.audit";
/// A listing or a change asked for lives this long: the other device answers within it, or is
/// away.
pub const LIST_LIFETIME_MS: i64 = 10 * 60 * 1000;
/// A transfer lives this long: content crosses the depot at the speeds of H8.
pub const TRANSFER_LIFETIME_MS: i64 = 6 * 3600 * 1000;
/// The summary goes out again this often even unchanged: its time tells the others this device
/// is alive.
pub const SUMMARY_EVERY: Duration = Duration::from_secs(15 * 60);
/// After an operation from or for this device, its loop comes back soon for this long.
pub const BUSY_FOR: Duration = Duration::from_secs(10 * 60);
/// The time a round gives the transfers, so the sync rounds keep their pace.
pub const TRANSFER_BUDGET: Duration = Duration::from_secs(10);
/// Bytes of a file the UI reads or sends at once.
pub const PART: usize = 4 * 1024 * 1024;
/// A downloaded file waits this long for the UI to save it.
const READY_FOR: Duration = Duration::from_secs(3600);
/// An upload whose content stops arriving from the UI is given up after this.
const ARRIVING_FOR: Duration = Duration::from_secs(30 * 60);
/// Operations the local UI queued and the loop has not finished.
const MAX_OUTBOUND: usize = 64;
/// Finished operations the UI can still look up.
const MAX_DONE: usize = 256;
/// Bytes of all cached listings together, counting each entry as its name and 64 bytes.
const MAX_CACHED_BYTES: usize = 32 * 1024 * 1024;
/// Objects that could not be opened yet (a newer trust list or fleet key on its way), and how
/// many rounds each is tried again.
const MAX_DEFERRED: usize = 256;
const DEFER_ROUNDS: u32 = 8;
/// What an object may weigh on the depot before it is fetched at all: an operation, a result
/// (one small object), a summary of at most `MAX_SHARES` shares.
const OP_BYTES: u64 = 1024 * 1024 + 1024;
const RESULT_BYTES: u64 = cpfs_channel::proto::MAX_SMALL_OBJECT as u64;
const SUMMARY_BYTES: u64 = 64 * 1024;
/// Answers to this device's own operations, not sent yet, kept across a restart (listings aside:
/// they are asked again).
const UNSENT_MARK: &str = "remote.unsent";
/// Transfers each direction moves in one round, one after the other.
const MAX_TRANSFERS: usize = 4;
/// Operations of other devices kept in this device's log.
const MAX_AUDIT: usize = 200;
/// Feed pages read in one round; the rest waits for the next.
const FEED_PAGES: usize = 8;
/// Listing pages read for one prefix at most.
const LIST_PAGES: usize = 16;
/// Summary numbers stepped over when some are taken already.
const SUMMARY_SKIP: u64 = 64;

/// Where an operation the local UI asked for stands.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum OpState {
    /// Waiting for the agent's next round to send it.
    Queued,
    /// The content of an upload arriving from the local UI.
    Preparing { received: u64, size: u64 },
    /// The content of an upload on its way to the depot; the operation goes after it.
    Sending,
    /// On the depot, waiting for the other device.
    Sent,
    /// The content of a download on its way here (ciphertext bytes).
    Receiving { done: u64, total: u64 },
    /// A downloaded file waiting for the UI to save it (`file_part`).
    Ready { size: u64 },
    /// The listing came; it is in the cache (`Remote::cached`).
    Listed,
    /// Carried out on the other device: the entry as it is there now (none after a delete).
    Done(Option<Entry>),
    /// The other device did nothing: its code says why (`op.*`, `path.*`, `fs.*`).
    Refused(String),
    /// Never sent, no answer before it expired (`op.no_answer`), or its content did not come.
    Failed(String),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpView {
    pub id: OpId,
    pub to: DeviceId,
    pub share: ShareId,
    pub kind: OpKind,
    pub state: OpState,
}

/// A listing as an answer brought it, and when the other device made it (Unix ms, its clock).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cached {
    pub listed: Listed,
    pub at_ms: i64,
}

/// An operation another device asked of this one, as this device's own UI shows it: names stay
/// on this device, and logs never carry them. Listings are not kept, only what reads content or
/// changes a share.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Audit {
    pub op: RemoteOp,
    /// Unix ms on this device's clock.
    pub done_ms: i64,
    /// `done`, or why not (`op.*`, `path.*`, `fs.*`).
    pub outcome: String,
}

/// What the local UI shows about the remote features.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RemoteStatus {
    /// The round after the start caught up with the depot: operations reach this device.
    pub following: bool,
    pub shared: usize,
    /// Operations of this device still waiting for their answer.
    pub waiting: usize,
    /// File content moving to or from the depot now.
    pub transfers: usize,
    /// Objects refused since the start: forged, broken, or from a device no longer trusted.
    pub refused: u64,
}

/// The content an operation of this device carries (an upload's file).
enum Payload {
    None,
    /// Arriving from the local UI, part after part.
    Arriving {
        plain: Scratch,
        size: u64,
        received: u64,
        touched: MonoTime,
    },
    /// All here: the loop seals it and sends it before the operation.
    Arrived {
        plain: Scratch,
        size: u64,
    },
    /// Sealed and on its way to the depot (the transfer runs outside the book).
    Moving,
    /// On the depot under this device's name: it goes once the operation is answered.
    Placed {
        name: ObjectName,
        digest: Digest,
    },
}

struct Outbound {
    view: OpView,
    /// When the UI asked for it.
    asked: MonoTime,
    issued_ms: i64,
    expires_ms: i64,
    /// The sealed operation, kept until the depot has it: a retry sends the same bytes.
    sealed: Option<Vec<u8>>,
    /// Where it is on the depot once sent.
    placed: Option<(ObjectName, Digest)>,
    payload: Payload,
}

/// What content on its way to the depot is for.
enum Sending {
    /// A file another device asked for (`Download`): the answer goes once it is up.
    Answer(Box<RemoteOp>),
    /// This device's upload: its operation goes once it is up.
    Ask,
}

/// A file another device sent (`Upload`), to write into one of this device's shares.
struct Placing {
    op: RemoteOp,
    share: Share,
    path: ValidPath<Here>,
}

/// What content on its way from the depot is for.
enum Receiving {
    Place(Box<Placing>),
    /// A file this device asked for, for its UI to save.
    Keep,
}

type ListingKey = (DeviceId, ShareId, String);

/// An answer this device sealed and the depot has not taken yet.
#[derive(Clone)]
struct Unsent {
    name: ObjectName,
    sealed: Vec<u8>,
    asker: DeviceId,
    id: OpId,
    /// Kept in the store until sent (all but listings).
    durable: bool,
}

/// The durable answers among `unsent`: name, asker, operation, sealed bytes.
fn encode_unsent(unsent: &[Unsent]) -> Result<Vec<u8>, BrowseError> {
    let mut bytes = Vec::new();
    for u in unsent.iter().filter(|u| u.durable) {
        let name = u.name.as_str().as_bytes();
        bytes.extend(
            u16::try_from(name.len())
                .map_err(|_| BrowseError::Limit)?
                .to_be_bytes(),
        );
        bytes.extend(name);
        bytes.extend(u.asker.as_bytes());
        bytes.extend(u.id.as_bytes());
        bytes.extend(
            u32::try_from(u.sealed.len())
                .map_err(|_| BrowseError::Limit)?
                .to_be_bytes(),
        );
        bytes.extend(&u.sealed);
    }
    Ok(bytes)
}

fn decode_unsent(mut bytes: &[u8]) -> Result<Vec<Unsent>, BrowseError> {
    fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], BrowseError> {
        if bytes.len() < n {
            return Err(BrowseError::Malformed);
        }
        let (head, rest) = bytes.split_at(n);
        *bytes = rest;
        Ok(head)
    }
    let mut unsent = Vec::new();
    while !bytes.is_empty() {
        let n = u16::from_be_bytes(
            take(&mut bytes, 2)?
                .try_into()
                .map_err(|_| BrowseError::Malformed)?,
        );
        let name = std::str::from_utf8(take(&mut bytes, usize::from(n))?)
            .map_err(|_| BrowseError::Malformed)
            .and_then(|text| ObjectName::parse(text).map_err(BrowseError::from))?;
        let asker = DeviceId::from_bytes(
            take(&mut bytes, 32)?
                .try_into()
                .map_err(|_| BrowseError::Malformed)?,
        );
        let id = OpId::from_bytes(
            take(&mut bytes, 16)?
                .try_into()
                .map_err(|_| BrowseError::Malformed)?,
        );
        let len = u32::from_be_bytes(
            take(&mut bytes, 4)?
                .try_into()
                .map_err(|_| BrowseError::Malformed)?,
        );
        let sealed = take(
            &mut bytes,
            usize::try_from(len).map_err(|_| BrowseError::Malformed)?,
        )?
        .to_vec();
        unsent.push(Unsent {
            name,
            sealed,
            asker,
            id,
            durable: true,
        });
    }
    Ok(unsent)
}

struct Book {
    store: Store,
    shares: Vec<Share>,
    /// Counts changes to `shares`; the summary says which one it shows.
    version: u64,
    published: Option<u64>,
    seen: Seen,
    /// The number of the newest summary this device published.
    summary_n: u64,
    summary_at: Option<MonoTime>,
    /// Summaries of this device on the depot: all but the newest go.
    summaries_placed: Vec<(ObjectName, Digest)>,
    /// The feed position read up to; `None` until the round after a start caught up.
    cursor: Option<u64>,
    outbound: Vec<Outbound>,
    done: VecDeque<OpView>,
    listings: VecDeque<(ListingKey, Cached)>,
    others: Vec<(DeviceId, u64, Summary)>,
    /// Results and served content this device wrote, with the operation they answer (its
    /// sender when known), until it can never run again.
    answered: Vec<(ObjectName, Digest, Option<DeviceId>, OpId)>,
    /// Results the depot did not take yet, with the operation they answer.
    unsent: Vec<Unsent>,
    /// Objects waiting for a newer trust list or fleet key: name, size, tries, and the
    /// (trust list, fleet epoch) they waited at; tried again only once one of them grew.
    deferred: Vec<(ObjectName, u64, u32, (u64, u64))>,
    /// This device's objects to remove from the depot; each goes from here only once removed.
    doomed: VecDeque<(ObjectName, Digest)>,
    sending: VecDeque<(Outgoing, Sending)>,
    receiving: VecDeque<(Incoming, Receiving)>,
    /// Downloaded files, until the UI saved them or they waited too long.
    ready: Vec<(OpId, Scratch, u64, MonoTime)>,
    audit: VecDeque<Audit>,
    refused: u64,
    /// The UI asked something since the last round.
    asked: bool,
    busy_until: Option<MonoTime>,
}

impl Book {
    fn save(&mut self, marks: &[(&str, &[u8])]) -> Result<(), RuntimeError> {
        self.store.commit_member(
            BOOK,
            &MemberWrite {
                marks,
                ..MemberWrite::default()
            },
        )?;
        Ok(())
    }

    /// Saves `shares` and takes them, or changes nothing.
    fn commit_shares(&mut self, shares: Vec<Share>) -> Result<(), &'static str> {
        let bytes = encode_shares(&shares).map_err(|e| e.code())?;
        self.save(&[(SHARES_MARK, &bytes)]).map_err(|e| e.code())?;
        self.shares = shares;
        self.version += 1;
        Ok(())
    }

    fn save_seen(&mut self) -> Result<(), RuntimeError> {
        let bytes = encode_seen(&self.seen)?;
        self.save(&[(SEEN_MARK, &bytes)])
    }

    fn finish(&mut self, view: OpView) {
        if self.done.len() == MAX_DONE {
            self.done.pop_front();
        }
        self.done.push_back(view);
    }

    fn cached(&self, key: &ListingKey) -> Option<Cached> {
        self.listings
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, c)| c.clone())
    }

    fn cache(&mut self, key: ListingKey, cached: Cached) {
        self.listings.retain(|(k, _)| *k != key);
        self.listings.push_back((key, cached));
        let weight = |c: &Cached| -> usize {
            c.listed
                .entries
                .iter()
                .map(|e| e.name.len().saturating_add(64))
                .sum()
        };
        let mut bytes: usize = self.listings.iter().map(|(_, c)| weight(c)).sum();
        while bytes > MAX_CACHED_BYTES && self.listings.len() > 1 {
            if let Some((_, oldest)) = self.listings.pop_front() {
                bytes = bytes.saturating_sub(weight(&oldest));
            }
        }
    }

    fn defer(&mut self, name: &ObjectName, size: u64, tries: u32, at: (u64, u64)) {
        if tries < DEFER_ROUNDS
            && self.deferred.len() < MAX_DEFERRED
            && !self.deferred.iter().any(|(n, ..)| n == name)
        {
            self.deferred.push((name.clone(), size, tries + 1, at));
        }
    }

    /// Answers of operations other than listings are kept until the depot took them: a crash
    /// between doing a change and telling its sender loses nothing.
    fn save_unsent(&mut self) -> Result<(), RuntimeError> {
        let bytes = encode_unsent(&self.unsent)?;
        self.save(&[(UNSENT_MARK, &bytes)])
    }

    /// Keeps an operation of another device in this device's log (a listing is not kept).
    fn record(
        &mut self,
        op: &RemoteOp,
        done_ms: i64,
        outcome: &Outcome,
    ) -> Result<(), RuntimeError> {
        if matches!(op.kind, OpKind::List { .. }) {
            return Ok(());
        }
        if self.audit.len() == MAX_AUDIT {
            self.audit.pop_front();
        }
        self.audit.push_back(Audit {
            op: op.clone(),
            done_ms,
            outcome: match outcome {
                Outcome::Error(code) => code.clone(),
                _ => "done".to_owned(),
            },
        });
        let bytes = encode_audit(&self.audit)?;
        self.save(&[(AUDIT_MARK, &bytes)])
    }

    /// Ends an operation of this device: its view goes to `done` with `state`, its working
    /// files go back to `area`; returns what it left on the depot, to remove.
    fn retire(&mut self, area: &Area, o: Outbound, state: OpState) -> Vec<(ObjectName, Digest)> {
        let mut left: Vec<(ObjectName, Digest)> = o.placed.into_iter().collect();
        match o.payload {
            Payload::Arriving { plain, .. } | Payload::Arrived { plain, .. } => area.release(plain),
            Payload::Placed { name, digest } => left.push((name, digest)),
            Payload::None | Payload::Moving => {}
        }
        self.finish(OpView { state, ..o.view });
        left
    }
}

/// The log of other devices' operations: each entry is its operation's body, the time and the
/// outcome.
fn encode_audit(audit: &VecDeque<Audit>) -> Result<Vec<u8>, BrowseError> {
    let mut out = Vec::new();
    for entry in audit {
        let op = encode_op(&entry.op)?;
        out.extend(
            u32::try_from(op.len())
                .map_err(|_| BrowseError::Limit)?
                .to_be_bytes(),
        );
        out.extend(op);
        out.extend(entry.done_ms.to_be_bytes());
        out.push(u8::try_from(entry.outcome.len()).map_err(|_| BrowseError::Limit)?);
        out.extend(entry.outcome.as_bytes());
    }
    Ok(out)
}

fn decode_audit(mut bytes: &[u8]) -> Result<VecDeque<Audit>, BrowseError> {
    fn take<'a>(bytes: &mut &'a [u8], n: usize) -> Result<&'a [u8], BrowseError> {
        if bytes.len() < n {
            return Err(BrowseError::Malformed);
        }
        let (head, rest) = bytes.split_at(n);
        *bytes = rest;
        Ok(head)
    }
    let mut audit = VecDeque::new();
    while !bytes.is_empty() && audit.len() < MAX_AUDIT {
        let len = u32::from_be_bytes(
            take(&mut bytes, 4)?
                .try_into()
                .map_err(|_| BrowseError::Malformed)?,
        );
        let op = decode_op(take(
            &mut bytes,
            usize::try_from(len).map_err(|_| BrowseError::Malformed)?,
        )?)?;
        let done_ms = i64::from_be_bytes(
            take(&mut bytes, 8)?
                .try_into()
                .map_err(|_| BrowseError::Malformed)?,
        );
        let n = usize::from(take(&mut bytes, 1)?[0]);
        let outcome =
            String::from_utf8(take(&mut bytes, n)?.to_vec()).map_err(|_| BrowseError::Malformed)?;
        audit.push_back(Audit {
            op,
            done_ms,
            outcome,
        });
    }
    Ok(audit)
}

/// What one round of the remote features needs from the agent.
pub(crate) struct Round<'a, C, K> {
    pub channel: &'a C,
    pub identity: &'a Identity,
    pub keyring: &'a K,
    pub clock: &'a dyn Clock,
    /// The fleet key epoch new objects are sealed under.
    pub epoch: u64,
    /// The active members of the trust list besides this device.
    pub others: Vec<DeviceId>,
    pub now_ms: i64,
    pub mono: MonoTime,
    /// The local time a delete records in the trash.
    pub civil: CivilDateTime,
}

/// What `Remote::open` needs to know of its device.
pub struct RemoteSetup<'a> {
    pub state_dir: &'a Path,
    pub me: DeviceId,
    /// The sync roots of this device and their items.
    pub roots: &'a [(PathBuf, SyncItemId)],
    /// The freedesktop trash (Linux); Windows and Android keep theirs in each root.
    pub trash: &'a Path,
    pub clock: Arc<dyn Clock>,
}

pub struct Remote {
    me: DeviceId,
    state_dir: PathBuf,
    /// The sync roots of this device and their items: sharing one takes the item's ID, and
    /// nothing inside one can be shared (its marker would cut that part out of sync).
    roots: Vec<(PathBuf, SyncItemId)>,
    trash: PathBuf,
    clock: Arc<dyn Clock>,
    area: Area,
    book: Mutex<Book>,
}

impl Remote {
    /// Opens the remote state under `state_dir`, which gets a marker of its own first: no share
    /// ever reaches into it (GF3, `NestedRoot`).
    pub fn open(setup: RemoteSetup<'_>) -> Result<Self, String> {
        let state =
            std::fs::canonicalize(setup.state_dir).map_err(|e| format!("state_dir: {e}"))?;
        claim(&state, STATE).map_err(|code| format!("state_dir: {code}"))?;
        let dir = state.join("remote");
        private_dir(&dir)?;
        let area = Area::open(&dir.join("xfer"))?;
        let failed = |e: &dyn std::fmt::Display| format!("remote state: {e}");
        let store = Store::open(&dir).map_err(|e| failed(&e))?;
        let saved = store.load_member(BOOK).map_err(|e| failed(&e))?;
        let shares = match saved.marks.get(SHARES_MARK) {
            Some(bytes) => decode_shares(bytes).map_err(|e| failed(&e))?,
            None => Vec::new(),
        };
        let seen = match saved.marks.get(SEEN_MARK) {
            Some(bytes) => decode_seen(bytes).map_err(|e| failed(&e))?,
            None => Seen::default(),
        };
        let summary_n = match saved.marks.get(SUMMARY_MARK) {
            Some(bytes) => u64::from_be_bytes(
                bytes
                    .as_slice()
                    .try_into()
                    .map_err(|_| failed(&"summary"))?,
            ),
            None => 0,
        };
        let audit = match saved.marks.get(AUDIT_MARK) {
            Some(bytes) => decode_audit(bytes).map_err(|e| failed(&e))?,
            None => VecDeque::new(),
        };
        let unsent = match saved.marks.get(UNSENT_MARK) {
            Some(bytes) => decode_unsent(bytes).map_err(|e| failed(&e))?,
            None => Vec::new(),
        };
        let roots = setup
            .roots
            .iter()
            .filter_map(|(path, item)| std::fs::canonicalize(path).ok().map(|p| (p, *item)))
            .collect();
        Ok(Self {
            me: setup.me,
            state_dir: state,
            roots,
            trash: setup.trash.to_path_buf(),
            clock: setup.clock,
            area,
            book: Mutex::new(Book {
                store,
                shares,
                version: 0,
                published: None,
                seen,
                summary_n,
                summary_at: None,
                summaries_placed: Vec::new(),
                cursor: None,
                outbound: Vec::new(),
                done: VecDeque::new(),
                listings: VecDeque::new(),
                others: Vec::new(),
                answered: Vec::new(),
                unsent,
                deferred: Vec::new(),
                doomed: VecDeque::new(),
                sending: VecDeque::new(),
                receiving: VecDeque::new(),
                ready: Vec::new(),
                audit,
                refused: 0,
                asked: false,
                busy_until: None,
            }),
        })
    }

    /// A panic elsewhere never locks the UI out: the book holds no half-made change across a
    /// call that can panic.
    fn lock(&self) -> MutexGuard<'_, Book> {
        self.book.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn status(&self) -> RemoteStatus {
        let book = self.lock();
        RemoteStatus {
            following: book.cursor.is_some(),
            shared: book.shares.iter().filter(|s| s.shared).count(),
            waiting: book.outbound.len(),
            transfers: book.sending.len() + book.receiving.len(),
            refused: book.refused,
        }
    }

    /// The folders this device shares or shared, in the order they were first shared.
    pub fn shares(&self) -> Vec<Share> {
        self.lock().shares.clone()
    }

    /// Shares `folder`, a user action: its marker is written, or found from an earlier time. A
    /// sync root is shared under its item's ID.
    pub fn share(&self, folder: &Path, label: &str, perms: Perms) -> Result<ShareId, &'static str> {
        let path = std::fs::canonicalize(folder).map_err(|_| "share.not_found")?;
        let text = path.to_str().ok_or("share.not_utf8")?.to_owned();
        if text.len() > MAX_LOCAL_PATH {
            return Err("share.path_too_long");
        }
        let label = check_label(label)?;
        if path.starts_with(&self.state_dir) {
            return Err("share.inside_state");
        }
        if self
            .roots
            .iter()
            .any(|(root, _)| path != *root && path.starts_with(root))
        {
            return Err("share.inside_sync_root");
        }
        let mut book = self.lock();
        let mut shares = book.shares.clone();
        let id = match shares.iter().position(|s| s.path == text) {
            Some(known) => {
                let id = shares.remove(known).id;
                shares.insert(known, share_record(id, label, text, perms));
                id
            }
            None if shares.len() >= MAX_SHARES => return Err("share.too_many"),
            None => {
                let id = match self.roots.iter().find(|(root, _)| *root == path) {
                    Some((_, item)) => *item,
                    None => SyncItemId::from_bytes(new_id()?),
                };
                shares.push(share_record(id, label, text, perms));
                id
            }
        };
        // The record first: a marker is never written for an ID this device could forget.
        let before = book.shares.clone();
        book.commit_shares(shares)?;
        if let Err(code) = claim(&path, id) {
            book.commit_shares(before)?;
            return Err(code);
        }
        Ok(id)
    }

    /// A new label or new permissions for a share.
    pub fn update_share(
        &self,
        id: ShareId,
        label: Option<&str>,
        perms: Option<Perms>,
    ) -> Result<(), &'static str> {
        let label = label.map(check_label).transpose()?;
        let mut book = self.lock();
        let mut shares = book.shares.clone();
        let share = shares
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or("share.unknown")?;
        if let Some(label) = label {
            share.label = label;
        }
        if let Some(perms) = perms {
            share.perms = perms;
        }
        book.commit_shares(shares)
    }

    /// Stops sharing: nothing on disk changes, and the record stays for the next time.
    pub fn unshare(&self, id: ShareId) -> Result<(), &'static str> {
        let mut book = self.lock();
        let mut shares = book.shares.clone();
        shares
            .iter_mut()
            .find(|s| s.id == id)
            .ok_or("share.unknown")?
            .shared = false;
        book.commit_shares(shares)
    }

    /// The newest summary of each other device heard from.
    pub fn summaries(&self) -> Vec<(DeviceId, Summary)> {
        self.lock()
            .others
            .iter()
            .map(|(device, _, summary)| (*device, summary.clone()))
            .collect()
    }

    /// What other devices asked of this one, newest last.
    pub fn audit(&self) -> Vec<Audit> {
        self.lock().audit.iter().cloned().collect()
    }

    /// Queues an operation on a share of `to` (an upload starts with `begin_upload`); one still
    /// on its way that asks exactly the same is reused.
    pub fn ask(&self, to: DeviceId, share: ShareId, kind: OpKind) -> Result<OpId, &'static str> {
        if to == self.me {
            return Err("op.to_self");
        }
        if matches!(kind, OpKind::Upload { .. }) {
            return Err("op.kind");
        }
        let mut book = self.lock();
        self.drop_unsent(&mut book);
        book.asked = true;
        if let Some(pending) = book
            .outbound
            .iter()
            .find(|o| o.view.to == to && o.view.share == share && o.view.kind == kind)
        {
            return Ok(pending.view.id);
        }
        if book.outbound.len() >= MAX_OUTBOUND {
            return Err("op.busy");
        }
        let id = OpId::from_bytes(new_id()?);
        book.outbound.push(outbound(
            id,
            to,
            share,
            kind,
            Payload::None,
            self.clock.mono(),
        ));
        Ok(id)
    }

    /// Queues a listing of `dir` in a share of `to`. Returns the operation and what the last
    /// answer said, shown until the new one.
    pub fn ask_list(
        &self,
        to: DeviceId,
        share: ShareId,
        dir: &str,
    ) -> Result<(OpId, Option<Cached>), &'static str> {
        if dir.len() > MAX_PATH {
            return Err("path.path_too_long");
        }
        let id = self.ask(
            to,
            share,
            OpKind::List {
                dir: dir.to_owned(),
            },
        )?;
        Ok((id, self.cached(to, share, dir)))
    }

    /// Starts an upload of `size` bytes as `name` in `dir` of a share of `to`: the content
    /// comes from the UI with `upload_part`, then the loop sends it and the operation.
    pub fn begin_upload(
        &self,
        to: DeviceId,
        share: ShareId,
        dir: &str,
        name: &str,
        size: u64,
    ) -> Result<OpId, &'static str> {
        if to == self.me {
            return Err("op.to_self");
        }
        if size > MAX_TRANSFER {
            return Err("op.too_large");
        }
        if dir.len() > MAX_PATH || name.len() > cpfs_browse::MAX_NAME {
            return Err("path.path_too_long");
        }
        let mut book = self.lock();
        self.drop_unsent(&mut book);
        if book.outbound.len() >= MAX_OUTBOUND {
            return Err("op.busy");
        }
        let plain = self.area.scratch().map_err(|e| e.code())?;
        let id = OpId::from_bytes(new_id()?);
        let kind = OpKind::Upload {
            dir: dir.to_owned(),
            name: name.to_owned(),
            blob: BlobRef {
                size,
                sha256: [0; 32],
            },
        };
        let payload = if size == 0 {
            Payload::Arrived { plain, size }
        } else {
            Payload::Arriving {
                plain,
                size,
                received: 0,
                touched: self.clock.mono(),
            }
        };
        let mut o = outbound(id, to, share, kind, payload, self.clock.mono());
        if size > 0 {
            o.view.state = OpState::Preparing { received: 0, size };
        }
        book.outbound.push(o);
        book.asked = true;
        Ok(id)
    }

    /// The next part of an upload's content, at `offset` (what arrived so far). Returns the
    /// bytes received; the last part hands the content to the loop.
    pub fn upload_part(&self, id: OpId, offset: u64, bytes: &[u8]) -> Result<u64, &'static str> {
        let mono = self.clock.mono();
        let mut book = self.lock();
        let o = book
            .outbound
            .iter_mut()
            .find(|o| o.view.id == id)
            .ok_or("op.unknown")?;
        let Payload::Arriving {
            plain,
            size,
            received,
            touched,
        } = &mut o.payload
        else {
            return Err("op.not_receiving");
        };
        if offset != *received {
            return Err("op.offset");
        }
        let after = received
            .checked_add(bytes.len() as u64)
            .filter(|n| n <= size)
            .ok_or("op.too_large")?;
        plain.file().write_all(bytes).map_err(|_| "fs.io")?;
        *received = after;
        *touched = mono;
        let size = *size;
        o.view.state = OpState::Preparing {
            received: after,
            size,
        };
        if after == size {
            let Payload::Arriving { mut plain, .. } =
                std::mem::replace(&mut o.payload, Payload::Moving)
            else {
                return Err("op.not_receiving");
            };
            plain
                .file()
                .flush()
                .and_then(|()| plain.file().seek(SeekFrom::Start(0)).map(drop))
                .map_err(|_| "fs.io")?;
            o.payload = Payload::Arrived { plain, size };
            o.view.state = OpState::Queued;
            book.asked = true;
        }
        Ok(after)
    }

    /// Part `part` of a downloaded file (`PART` bytes each, the last one shorter), with the
    /// whole size.
    pub fn file_part(&self, id: OpId, part: u64) -> Result<(Vec<u8>, u64), &'static str> {
        let mut book = self.lock();
        let (_, plain, size, _) = book
            .ready
            .iter_mut()
            .find(|(ready, ..)| *ready == id)
            .ok_or("op.no_file")?;
        let size = *size;
        let start = part.checked_mul(PART as u64).ok_or("op.part")?;
        if start > size || (start == size && size > 0) {
            return Err("op.part");
        }
        let len = usize::try_from((size - start).min(PART as u64)).map_err(|_| "op.part")?;
        let mut bytes = vec![0; len];
        plain
            .file()
            .seek(SeekFrom::Start(start))
            .and_then(|_| plain.file().read_exact(&mut bytes))
            .map_err(|_| "fs.io")?;
        Ok((bytes, size))
    }

    /// The UI saved a downloaded file: its working copy goes.
    pub fn release_file(&self, id: OpId) -> bool {
        let mut book = self.lock();
        let Some(i) = book.ready.iter().position(|(ready, ..)| *ready == id) else {
            return false;
        };
        let (_, plain, _, _) = book.ready.remove(i);
        self.area.release(plain);
        true
    }

    /// Operations queued long ago and never sent (the loop could not run): failed, so the
    /// queue never fills with what nobody waits for.
    fn drop_unsent(&self, book: &mut Book) {
        let now = self.clock.mono();
        let stale = Duration::from_millis(u64::try_from(LIST_LIFETIME_MS).unwrap_or(u64::MAX));
        while let Some(i) = book.outbound.iter().position(|o| {
            o.view.state == OpState::Queued
                && o.issued_ms == 0
                && now.since(o.asked).is_some_and(|d| d >= stale)
        }) {
            let o = book.outbound.remove(i);
            let left = book.retire(&self.area, o, OpState::Failed("op.not_sent".to_owned()));
            book.doomed.extend(left);
        }
    }

    /// The loop cannot run the remote features now (`code` says why): what waits to be sent
    /// fails with that reason, for the UI to show at once.
    pub fn idle(&self, code: &str) {
        let mut book = self.lock();
        while let Some(i) = book
            .outbound
            .iter()
            .position(|o| o.view.state == OpState::Queued && o.placed.is_none())
        {
            let o = book.outbound.remove(i);
            let left = book.retire(&self.area, o, OpState::Failed(code.to_owned()));
            book.doomed.extend(left);
        }
    }

    /// The last listing an answer brought for this folder.
    pub fn cached(&self, to: DeviceId, share: ShareId, dir: &str) -> Option<Cached> {
        self.lock().cached(&(to, share, dir.to_owned()))
    }

    /// An operation of this device, on its way or finished not long ago.
    pub fn op(&self, id: OpId) -> Option<OpView> {
        let book = self.lock();
        book.outbound
            .iter()
            .map(|o| &o.view)
            .chain(book.done.iter())
            .find(|v| v.id == id)
            .cloned()
    }

    /// One round: catch up after a start, publish the summary when the shares changed or it is
    /// due, seal and send what the UI queued, follow the feed (operations for this device,
    /// answers for it, the others' summaries), move file content within the time budget, then
    /// tidy what this device left on the depot. Returns whether the loop should come back soon.
    pub(crate) async fn round<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<bool, RuntimeError> {
        if self.lock().cursor.is_none() {
            self.catch_up(at).await?;
        }
        self.publish(at).await?;
        self.prepare(at)?;
        self.send(at).await?;
        self.follow(at).await?;
        self.retry(at).await?;
        self.transfer(at).await?;
        self.deliver(at).await?;
        self.tidy(at).await?;
        let mut book = self.lock();
        if std::mem::take(&mut book.asked) {
            book.busy_until = at.mono.checked_add(BUSY_FOR);
        }
        let busy = book
            .busy_until
            .is_some_and(|until| at.mono.since(until).is_none());
        Ok(busy
            || !book.outbound.is_empty()
            || !book.sending.is_empty()
            || !book.receiving.is_empty())
    }

    /// After a start: what came while this device was away, found by listing, then the feed
    /// from where it stands now.
    async fn catch_up<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        let head = at.channel.changes(0, 1).await?.head;
        for &other in &at.others {
            for found in list_all(at.channel, &op_prefix(other, self.me)?).await? {
                self.found(at, &found.name, found.size, 0).await?;
            }
            // Names sort by number: the last summary is the newest.
            if let Some(newest) = list_all(at.channel, &summary_prefix(other)?).await?.last() {
                self.found(at, &newest.name, newest.size, 0).await?;
            }
        }
        // This device's own objects from before: operations and content nobody waits for any
        // more (no transfer survives a restart), answers and served content kept only while
        // their operation could run, and its summaries.
        let mut gone = Vec::new();
        for stale in list_all(at.channel, &sent_prefix(self.me)?).await? {
            gone.push((stale.name, stale.digest));
        }
        for content in list_all(at.channel, &xfer_prefix(self.me)?).await? {
            let served = match place(&content.name) {
                Some(Place::Xfer { id, .. }) if self.lock().seen.contains_id(id) => Some(id),
                _ => None,
            };
            match served {
                Some(id) => self
                    .lock()
                    .answered
                    .push((content.name, content.digest, None, id)),
                None => gone.push((content.name, content.digest)),
            }
        }
        for answer in list_all(at.channel, &answered_prefix(self.me)?).await? {
            if let Some(Place::Result { asker, id, .. }) = place(&answer.name) {
                self.lock()
                    .answered
                    .push((answer.name, answer.digest, Some(asker), id));
            }
        }
        // Only a summary this device sealed sets its count: a number the depot merely lists
        // could be anything.
        let mut highest = None;
        for summary in list_all(at.channel, &summary_prefix(self.me)?).await? {
            if let Some(Place::Summary { n, .. }) = place(&summary.name)
                && summary.size <= SUMMARY_BYTES
                && let Some(bytes) = fetch(at.channel, &summary.name).await?
                && open_summary(&bytes, at.keyring, self.me, n).is_ok()
            {
                highest = highest.max(Some(n));
            }
            self.lock()
                .summaries_placed
                .push((summary.name, summary.digest));
        }
        let mut book = self.lock();
        if let Some(n) = highest {
            book.summary_n = book.summary_n.max(n);
        }
        book.doomed.extend(gone);
        book.cursor = Some(head);
        Ok(())
    }

    /// An object that appeared on the depot: an operation for this device, an answer for it, or
    /// another device's summary. One that does not open is refused for good, except when a newer
    /// trust list or fleet key is on its way: then it is tried again in later rounds.
    async fn found<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        name: &ObjectName,
        size: u64,
        tries: u32,
    ) -> Result<(), RuntimeError> {
        // What the depot says an object weighs decides whether it is fetched at all.
        let fits = |limit: u64| size <= limit;
        let done = match place(name) {
            Some(Place::Op { from, to, id }) if to == self.me && at.others.contains(&from) => {
                if !fits(OP_BYTES) {
                    return self.refuse();
                }
                self.serve(at, from, id, name).await
            }
            Some(Place::Result { target, asker, id }) if asker == self.me => {
                if !fits(RESULT_BYTES) {
                    return self.refuse();
                }
                self.answer(at, target, id, name).await
            }
            Some(Place::Summary { device, n }) if at.others.contains(&device) => {
                if !fits(SUMMARY_BYTES) {
                    return self.refuse();
                }
                self.learn(at, device, n, name).await
            }
            _ => Ok(()),
        };
        match done {
            Err(RuntimeError::Browse(e)) => {
                let mut book = self.lock();
                if e.class() == ErrorClass::Retryable {
                    book.defer(name, size, tries, (at.keyring.trust_n(), at.epoch));
                } else {
                    book.refused += 1;
                }
                Ok(())
            }
            other => other,
        }
    }

    /// An object refused for good: counted, never opened.
    fn refuse(&self) -> Result<(), RuntimeError> {
        self.lock().refused += 1;
        Ok(())
    }

    /// An operation for this device: opened, admitted, remembered, then carried out at once
    /// (listings and changes) or through a transfer (content).
    async fn serve<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        from: DeviceId,
        id: OpId,
        name: &ObjectName,
    ) -> Result<(), RuntimeError> {
        if self.lock().seen.contains(from, id) {
            return Ok(());
        }
        let Some(bytes) = fetch(at.channel, name).await? else {
            return Ok(());
        };
        let op = open_op(&bytes, at.keyring, from, self.me, id)?;
        // Address and time first: an operation that breaks them never runs and is never
        // remembered, whatever expiry it claims; one long expired has nobody left to answer.
        if let Err(code) = timely(&op, self.me, at.now_ms) {
            if op.expires_ms.saturating_add(CLOCK_SLACK_MS) <= at.now_ms {
                return Ok(());
            }
            return self.reply(at, &op, Outcome::Error(code.to_owned()));
        }
        let admitted = {
            let mut book = self.lock();
            book.seen.prune(at.now_ms);
            let admitted = admit(&op, self.me, at.now_ms, &book.seen, &book.shares).cloned();
            if admitted == Err("op.replayed") {
                return Ok(());
            }
            // Remembered before it runs: after a crash it never runs twice.
            let admitted = book
                .seen
                .insert(op.from, op.id, op.expires_ms, at.now_ms)
                .and(admitted);
            book.save_seen()?;
            book.busy_until = at.mono.checked_add(BUSY_FOR);
            admitted
        };
        let share = match admitted {
            Ok(share) => share,
            Err(code) => return self.reply(at, &op, Outcome::Error(code.to_owned())),
        };
        let now = |done: Result<Outcome, &'static str>| {
            done.unwrap_or_else(|code| Outcome::Error(code.to_owned()))
        };
        match &op.kind {
            OpKind::List { dir } => self.reply(at, &op, now(share_ops::list(&share, dir))),
            OpKind::Mkdir { dir, name } => {
                self.reply(at, &op, now(share_ops::mkdir(&share, dir, name)))
            }
            OpKind::Rename {
                path,
                expect,
                to_dir,
                to_name,
            } => self.reply(
                at,
                &op,
                now(share_ops::rename(&share, path, expect, to_dir, to_name)),
            ),
            OpKind::Delete { path, expect } => self.reply(
                at,
                &op,
                now(share_ops::delete(
                    &share,
                    path,
                    expect,
                    &self.trash,
                    at.civil,
                )),
            ),
            OpKind::Download { path, expect } => {
                let sealing = Sealing {
                    area: &self.area,
                    keyring: at.keyring,
                    epoch: at.epoch,
                    me: self.me,
                };
                match share_ops::download(&share, path, expect.as_ref(), op.id, &sealing) {
                    Ok(job) => {
                        self.lock()
                            .sending
                            .push_back((job, Sending::Answer(Box::new(op.clone()))));
                        Ok(())
                    }
                    Err(code) => self.reply(at, &op, Outcome::Error(code.to_owned())),
                }
            }
            OpKind::Upload { dir, name, blob } => {
                let incoming = share_ops::upload_target(&share, dir, name).and_then(|path| {
                    let source = xfer_name(op.from, op.id).map_err(|_| "op.name")?;
                    Incoming::new(&self.area, op.id, source, *blob)
                        .map(|job| (job, path))
                        .map_err(|e| e.code())
                });
                match incoming {
                    Ok((job, path)) => {
                        self.lock().receiving.push_back((
                            job,
                            Receiving::Place(Box::new(Placing {
                                op: op.clone(),
                                share,
                                path,
                            })),
                        ));
                        Ok(())
                    }
                    Err(code) => self.reply(at, &op, Outcome::Error(code.to_owned())),
                }
            }
        }
    }

    /// The answer to an operation of another device: logged, sealed, and queued for the depot
    /// (`deliver` sends it).
    fn reply<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        op: &RemoteOp,
        outcome: Outcome,
    ) -> Result<(), RuntimeError> {
        let result = OpResult {
            id: op.id,
            asker: op.from,
            done_ms: at.now_ms,
            outcome,
        };
        let sealed = seal_result(at.identity, at.keyring, at.epoch, &result)?;
        let answer = result_name(self.me, op.from, op.id)?;
        let durable = !matches!(op.kind, OpKind::List { .. });
        let mut book = self.lock();
        book.record(op, at.now_ms, &result.outcome)?;
        book.unsent.push(Unsent {
            name: answer,
            sealed,
            asker: op.from,
            id: op.id,
            durable,
        });
        if durable {
            book.save_unsent()?;
        }
        Ok(())
    }

    /// Answers the depot did not take yet, oldest first.
    async fn deliver<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        loop {
            let Some(next) = self.lock().unsent.first().cloned() else {
                return Ok(());
            };
            let taken = match at.channel.create(&next.name, &next.sealed).await {
                Ok(_) | Err(ChannelError::AlreadyExists) => true,
                Err(e) if e.class() == ErrorClass::Retryable => return Err(e.into()),
                // Refused for good (too large, say): the asker sees no answer and gives up.
                Err(_) => false,
            };
            let mut book = self.lock();
            book.unsent.retain(|u| u.name != next.name);
            if next.durable {
                book.save_unsent()?;
            }
            if taken {
                book.answered.push((
                    next.name,
                    Digest::of(&next.sealed),
                    Some(next.asker),
                    next.id,
                ));
            }
        }
    }

    /// An answer to an operation of this device: kept for the UI, a download's content fetched
    /// next, and what the operation left on the depot goes.
    async fn answer<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        target: DeviceId,
        id: OpId,
        name: &ObjectName,
    ) -> Result<(), RuntimeError> {
        let waiting = self
            .lock()
            .outbound
            .iter()
            .any(|o| o.view.id == id && o.view.to == target && o.view.state == OpState::Sent);
        if !waiting {
            return Ok(());
        }
        let Some(bytes) = fetch(at.channel, name).await? else {
            return Ok(());
        };
        let result = open_result(&bytes, at.keyring, target, self.me, id)?;
        let left = {
            let mut book = self.lock();
            let Some(i) = book.outbound.iter().position(|o| o.view.id == id) else {
                return Ok(());
            };
            let mut o = book.outbound.remove(i);
            match (result.outcome, &o.view.kind) {
                (Outcome::Listed(listed), OpKind::List { dir }) => {
                    let key = (target, o.view.share, dir.clone());
                    book.cache(
                        key,
                        Cached {
                            listed,
                            at_ms: result.done_ms,
                        },
                    );
                    book.retire(&self.area, o, OpState::Listed)
                }
                (Outcome::Blob(blob), OpKind::Download { .. }) => {
                    // The content comes next; the operation waits for it, off the depot.
                    let incoming = xfer_name(target, id)
                        .map_err(RuntimeError::from)
                        .and_then(|source| Incoming::new(&self.area, id, source, blob));
                    match incoming {
                        Ok(job) => {
                            o.view.state = OpState::Receiving {
                                done: 0,
                                total: job.total(),
                            };
                            book.receiving.push_back((job, Receiving::Keep));
                            let placed: Vec<_> = o.placed.take().into_iter().collect();
                            book.outbound.push(o);
                            placed
                        }
                        Err(e) => book.retire(&self.area, o, OpState::Failed(e.code().to_owned())),
                    }
                }
                (Outcome::Done(entry), _) => book.retire(&self.area, o, OpState::Done(entry)),
                (Outcome::Error(code), _) => book.retire(&self.area, o, OpState::Refused(code)),
                // An answer that does not fit the operation.
                (Outcome::Listed(_) | Outcome::Blob(_), _) => {
                    book.retire(&self.area, o, OpState::Failed("browse.mismatch".to_owned()))
                }
            }
        };
        self.lock().doomed.extend(left);
        Ok(())
    }

    /// Another device's summary, when it is newer than the one held.
    async fn learn<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        device: DeviceId,
        n: u64,
        name: &ObjectName,
    ) -> Result<(), RuntimeError> {
        let newer = !self
            .lock()
            .others
            .iter()
            .any(|(d, have, _)| *d == device && *have >= n);
        if !newer {
            return Ok(());
        }
        let Some(bytes) = fetch(at.channel, name).await? else {
            return Ok(());
        };
        let summary = open_summary(&bytes, at.keyring, device, n)?;
        let mut book = self.lock();
        book.others.retain(|(d, _, _)| *d != device);
        book.others.push((device, n, summary));
        Ok(())
    }

    /// This device's summary, when its shares changed or the last one is getting old; the
    /// earlier ones go once it is up.
    async fn publish<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        let (summary, version, mut n) = {
            let book = self.lock();
            let old = book
                .summary_at
                .is_none_or(|t| at.mono.since(t).is_none_or(|d| d >= SUMMARY_EVERY));
            if !old && book.published == Some(book.version) {
                return Ok(());
            }
            let summary = Summary {
                at_ms: at.now_ms,
                shares: book
                    .shares
                    .iter()
                    .filter(|s| s.shared)
                    .map(Share::info)
                    .collect(),
            };
            let next = book
                .summary_n
                .checked_add(1)
                .ok_or(RuntimeError::Browse(BrowseError::Limit))?;
            (summary, book.version, next)
        };
        let mut placed = None;
        for _ in 0..SUMMARY_SKIP {
            let sealed = seal_summary(at.identity, at.keyring, at.epoch, n, &summary)?;
            let name = summary_name(self.me, n)?;
            match at.channel.create(&name, &sealed).await {
                Ok(_) => {
                    placed = Some((name, Digest::of(&sealed)));
                    break;
                }
                // Taken by an earlier run that could not record it: the next number.
                Err(ChannelError::AlreadyExists) => {
                    n = n
                        .checked_add(1)
                        .ok_or(RuntimeError::Browse(BrowseError::Limit))?;
                }
                Err(e) => return Err(e.into()),
            }
        }
        let Some(newest) = placed else {
            return Err(ChannelError::AlreadyExists.into());
        };
        let mut book = self.lock();
        book.summary_n = n;
        book.save(&[(SUMMARY_MARK, &n.to_be_bytes())])?;
        book.published = Some(version);
        book.summary_at = Some(at.mono);
        // The earlier ones go, now that this one is up.
        let older = std::mem::take(&mut book.summaries_placed);
        book.doomed.extend(older);
        book.summaries_placed.push(newest);
        Ok(())
    }

    /// Uploads whose content arrived from the UI: sealed under the fleet key and handed to the
    /// transfers; the operation goes once the content is on the depot.
    fn prepare<C: Channel, K: Keyring>(&self, at: &Round<'_, C, K>) -> Result<(), RuntimeError> {
        loop {
            let mut book = self.lock();
            let Some(o) = book
                .outbound
                .iter_mut()
                .find(|o| matches!(o.payload, Payload::Arrived { .. }))
            else {
                return Ok(());
            };
            let id = o.view.id;
            let Payload::Arrived { mut plain, size } =
                std::mem::replace(&mut o.payload, Payload::Moving)
            else {
                return Ok(());
            };
            let sealed = xfer_name(self.me, id)
                .map_err(RuntimeError::from)
                .and_then(|name| {
                    Outgoing::seal(
                        &self.area,
                        plain.file(),
                        size,
                        at.keyring,
                        at.epoch,
                        id,
                        name,
                    )
                });
            self.area.release(plain);
            match sealed {
                Ok(job) => {
                    o.view.state = OpState::Sending;
                    book.sending.push_back((job, Sending::Ask));
                }
                Err(e) => {
                    let Some(i) = book.outbound.iter().position(|o| o.view.id == id) else {
                        return Ok(());
                    };
                    let o = book.outbound.remove(i);
                    book.retire(&self.area, o, OpState::Failed(e.code().to_owned()));
                }
            }
        }
    }

    /// What the UI queued, in order, once its content (if any) is on the depot.
    async fn send<C: Channel, K: Keyring>(&self, at: &Round<'_, C, K>) -> Result<(), RuntimeError> {
        loop {
            let next = {
                let mut book = self.lock();
                let Some(o) = book.outbound.iter_mut().find(|o| {
                    o.view.state == OpState::Queued
                        && matches!(o.payload, Payload::None | Payload::Placed { .. })
                }) else {
                    return Ok(());
                };
                if o.issued_ms == 0 {
                    let lifetime = match o.view.kind {
                        OpKind::Download { .. } | OpKind::Upload { .. } => TRANSFER_LIFETIME_MS,
                        _ => LIST_LIFETIME_MS,
                    };
                    o.issued_ms = at.now_ms;
                    o.expires_ms = at.now_ms.saturating_add(lifetime);
                }
                (
                    RemoteOp {
                        id: o.view.id,
                        from: self.me,
                        to: o.view.to,
                        share: o.view.share,
                        issued_ms: o.issued_ms,
                        expires_ms: o.expires_ms,
                        kind: o.view.kind.clone(),
                    },
                    o.sealed.clone(),
                )
            };
            let (op, sealed) = next;
            if op.expires_ms <= at.now_ms {
                self.give_up(op.id, "op.expired");
                continue;
            }
            let sealed = match sealed {
                Some(bytes) => bytes,
                None => {
                    let bytes = seal_op(at.identity, at.keyring, at.epoch, &op)?;
                    if let Some(o) = self.lock().outbound.iter_mut().find(|o| o.view.id == op.id) {
                        o.sealed = Some(bytes.clone());
                    }
                    bytes
                }
            };
            let name = op_name(self.me, op.to, op.id)?;
            match at.channel.create(&name, &sealed).await {
                Ok(_) => {
                    let mut book = self.lock();
                    if let Some(o) = book.outbound.iter_mut().find(|o| o.view.id == op.id) {
                        o.placed = Some((name, Digest::of(&sealed)));
                        o.sealed = None;
                        o.view.state = OpState::Sent;
                    }
                }
                Err(e) if e.class() == ErrorClass::Retryable => return Err(e.into()),
                Err(e) => self.give_up(op.id, e.code()),
            }
        }
    }

    /// An operation of this device that will not be answered: failed, for the UI to show; what
    /// it left on the depot goes.
    fn give_up(&self, id: OpId, code: &str) {
        let mut book = self.lock();
        if let Some(i) = book.outbound.iter().position(|o| o.view.id == id) {
            let o = book.outbound.remove(i);
            let left = book.retire(&self.area, o, OpState::Failed(code.to_owned()));
            book.doomed.extend(left);
        }
    }

    /// The feed from the cursor on: at most `FEED_PAGES` pages a round. A page is read again
    /// after an error, and every step is idempotent (seen operations, waiting answers, newer
    /// summaries only).
    async fn follow<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        for _ in 0..FEED_PAGES {
            let Some(after) = self.lock().cursor else {
                return Ok(());
            };
            let page = at.channel.changes(after, MAX_PAGE).await?;
            let Some(last) = page.changes.last().map(|c| c.seq) else {
                return Ok(());
            };
            for change in &page.changes {
                if change.op == ChangeOp::Created {
                    self.found(at, &change.entry.name, change.entry.size, 0)
                        .await?;
                }
            }
            self.lock().cursor = Some(last);
            if last >= page.head {
                return Ok(());
            }
        }
        Ok(())
    }

    /// Objects that waited for a newer trust list or fleet key.
    async fn retry<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        // Only once a newer trust list or fleet key arrived: before that, nothing new could
        // open them, and fetching them again would only cost the link.
        let now = (at.keyring.trust_n(), at.epoch);
        let deferred = std::mem::take(&mut self.lock().deferred);
        let (ready, waiting): (Vec<_>, Vec<_>) =
            deferred.into_iter().partition(|(.., since)| *since != now);
        self.lock().deferred.extend(waiting);
        let mut rest = ready.into_iter();
        while let Some((name, size, tries, since)) = rest.next() {
            if let Err(e) = self.found(at, &name, size, tries).await {
                let mut book = self.lock();
                book.deferred.push((name, size, tries, since));
                book.deferred.extend(rest);
                return Err(e);
            }
        }
        Ok(())
    }

    /// File content on its way, both directions, within `TRANSFER_BUDGET`: each transfer is
    /// taken out of the book while it moves and goes back unless it finished.
    async fn transfer<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        let deadline = at.mono.checked_add(TRANSFER_BUDGET).unwrap_or(at.mono);
        let over = || at.clock.mono().since(deadline).is_some();
        for _ in 0..MAX_TRANSFERS {
            let Some((mut job, why)) = self.lock().sending.pop_front() else {
                break;
            };
            match job.step(at.channel, at.clock, deadline).await {
                Ok(true) => self.sent(at, job, why)?,
                Ok(false) => self.lock().sending.push_back((job, why)),
                Err(e) if e.class() == ErrorClass::Retryable => {
                    self.lock().sending.push_front((job, why));
                    return Err(e);
                }
                Err(e) => self.not_sent(at, job, why, e.code()).await?,
            }
            if over() {
                break;
            }
        }
        for _ in 0..MAX_TRANSFERS {
            let Some((mut job, why)) = self.lock().receiving.pop_front() else {
                break;
            };
            let id = job.id;
            match job.step(at.channel, at.clock, deadline).await {
                Ok(true) => self.received(at, job, why)?,
                Ok(false) => {
                    let mut book = self.lock();
                    if let Some(o) = book.outbound.iter_mut().find(|o| o.view.id == id) {
                        o.view.state = OpState::Receiving {
                            done: job.done,
                            total: job.total(),
                        };
                    }
                    book.receiving.push_back((job, why));
                }
                Err(e) if e.class() == ErrorClass::Retryable => {
                    self.lock().receiving.push_front((job, why));
                    return Err(e);
                }
                Err(e) => self.not_received(at, job, why, e.code())?,
            }
            if over() {
                break;
            }
        }
        Ok(())
    }

    /// Content is up: a download's answer goes, or an upload's operation can go.
    fn sent<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        job: Outgoing,
        why: Sending,
    ) -> Result<(), RuntimeError> {
        let (name, digest, blob, id) = (job.name().clone(), job.digest(), job.blob, job.id);
        job.finish(&self.area);
        match why {
            Sending::Answer(op) => {
                self.lock().answered.push((name, digest, Some(op.from), id));
                self.reply(at, &op, Outcome::Blob(blob))
            }
            Sending::Ask => {
                let mut book = self.lock();
                match book.outbound.iter_mut().find(|o| o.view.id == id) {
                    Some(o) => {
                        if let OpKind::Upload { blob: named, .. } = &mut o.view.kind {
                            *named = blob;
                        }
                        o.payload = Payload::Placed { name, digest };
                        o.view.state = OpState::Queued;
                    }
                    // Its operation ended meanwhile: the content waits for the catch-up of the
                    // next start, like anything this device no longer tracks.
                    None => book.answered.push((name, digest, None, id)),
                }
                Ok(())
            }
        }
    }

    /// Content could not go up for good: the asker is told, or this device's upload failed.
    async fn not_sent<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        job: Outgoing,
        why: Sending,
        code: &str,
    ) -> Result<(), RuntimeError> {
        let id = job.id;
        job.finish(&self.area);
        match why {
            Sending::Answer(op) => self.reply(at, &op, Outcome::Error(code.to_owned())),
            Sending::Ask => {
                self.give_up(id, code);
                Ok(())
            }
        }
    }

    /// Content is here, whole: decrypted, then written into a share (an upload from another
    /// device) or kept for the UI (this device's download).
    fn received<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        job: Incoming,
        why: Receiving,
    ) -> Result<(), RuntimeError> {
        let (id, size) = (job.id, job.blob.size);
        let opened = job.open(&self.area, at.keyring);
        match why {
            Receiving::Place(placing) => {
                let Placing { op, share, path } = *placing;
                let outcome = match opened {
                    Ok(mut plain) => {
                        let placed = share_ops::place(&share, &path, &mut plain);
                        self.area.release(plain);
                        placed.unwrap_or_else(|code| Outcome::Error(code.to_owned()))
                    }
                    Err(e) => Outcome::Error(e.code().to_owned()),
                };
                self.reply(at, &op, outcome)
            }
            Receiving::Keep => {
                let mut book = self.lock();
                let Some(i) = book.outbound.iter().position(|o| o.view.id == id) else {
                    if let Ok(plain) = opened {
                        self.area.release(plain);
                    }
                    return Ok(());
                };
                let o = book.outbound.remove(i);
                let state = match opened {
                    Ok(plain) => {
                        book.ready.push((id, plain, size, at.mono));
                        OpState::Ready { size }
                    }
                    Err(e) => OpState::Failed(e.code().to_owned()),
                };
                book.retire(&self.area, o, state);
                Ok(())
            }
        }
    }

    /// Content could not come for good: the sender is told, or this device's download failed.
    fn not_received<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        job: Incoming,
        why: Receiving,
        code: &str,
    ) -> Result<(), RuntimeError> {
        let id = job.id;
        job.finish(&self.area);
        match why {
            Receiving::Place(placing) => {
                self.reply(at, &placing.op, Outcome::Error(code.to_owned()))
            }
            Receiving::Keep => {
                let mut book = self.lock();
                if let Some(i) = book.outbound.iter().position(|o| o.view.id == id) {
                    let o = book.outbound.remove(i);
                    book.retire(&self.area, o, OpState::Failed(code.to_owned()));
                }
                Ok(())
            }
        }
    }

    /// Operations of this device nobody answered in time leave the depot, and uploads whose
    /// content stopped arriving are given up; so do its answers and served content once their
    /// operation can never run again, and downloaded files the UI did not save in time.
    async fn tidy<C: Channel, K: Keyring>(&self, at: &Round<'_, C, K>) -> Result<(), RuntimeError> {
        {
            let mut book = self.lock();
            while let Some(i) = book.outbound.iter().position(|o| {
                let late = o.view.state == OpState::Sent
                    && o.expires_ms.saturating_add(CLOCK_SLACK_MS) <= at.now_ms;
                let abandoned = matches!(o.payload, Payload::Arriving { touched, .. }
                    if at.mono.since(touched).is_some_and(|d| d >= ARRIVING_FOR));
                late || abandoned
            }) {
                let o = book.outbound.remove(i);
                let code = if o.view.state == OpState::Sent {
                    "op.no_answer"
                } else {
                    "op.abandoned"
                };
                let left = book.retire(&self.area, o, OpState::Failed(code.to_owned()));
                book.doomed.extend(left);
            }
            let mut kept = Vec::new();
            for (id, plain, size, since) in std::mem::take(&mut book.ready) {
                if at.mono.since(since).is_some_and(|d| d >= READY_FOR) {
                    self.area.release(plain);
                } else {
                    kept.push((id, plain, size, since));
                }
            }
            book.ready = kept;
            book.seen.prune(at.now_ms);
            let book = &mut *book;
            let (stale, live): (Vec<_>, Vec<_>) = std::mem::take(&mut book.answered)
                .into_iter()
                .partition(|(_, _, asker, id)| match asker {
                    Some(asker) => !book.seen.contains(*asker, *id),
                    None => !book.seen.contains_id(*id),
                });
            book.answered = live;
            book.doomed
                .extend(stale.into_iter().map(|(name, digest, ..)| (name, digest)));
        }
        self.sweep(at).await
    }

    /// Removes this device's objects that are due to go, oldest first. One is let go only once
    /// it is gone (or can never be removed); a passing failure keeps the rest for the next
    /// round.
    async fn sweep<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        loop {
            let Some((name, digest)) = self.lock().doomed.front().cloned() else {
                return Ok(());
            };
            match at.channel.delete(&name, digest).await {
                // Gone already, or not this device's to remove (a name the depot made up):
                // nothing more to do.
                Ok(())
                | Err(ChannelError::NotFound | ChannelError::Forbidden | ChannelError::Conflict) => {
                    self.lock().doomed.pop_front();
                }
                Err(e) if e.class() == ErrorClass::Retryable => return Err(e.into()),
                // Refused for another reason: reported once, never tried again.
                Err(e) => {
                    self.lock().doomed.pop_front();
                    return Err(e.into());
                }
            }
        }
    }
}

/// The browse crate's slack between two devices' clocks, for operations of this device.
const CLOCK_SLACK_MS: i64 = cpfs_browse::CLOCK_SLACK_MS;

fn outbound(
    id: OpId,
    to: DeviceId,
    share: ShareId,
    kind: OpKind,
    payload: Payload,
    asked: MonoTime,
) -> Outbound {
    Outbound {
        view: OpView {
            id,
            to,
            share,
            kind,
            state: OpState::Queued,
        },
        asked,
        issued_ms: 0,
        expires_ms: 0,
        sealed: None,
        placed: None,
        payload,
    }
}

fn share_record(id: ShareId, label: String, path: String, perms: Perms) -> Share {
    Share {
        id,
        label,
        path,
        perms,
        shared: true,
    }
}

fn check_label(label: &str) -> Result<String, &'static str> {
    let label = label.trim();
    if label.is_empty() || label.len() > MAX_LABEL || label.chars().any(char::is_control) {
        Err("share.label")
    } else {
        Ok(label.to_owned())
    }
}

fn new_id() -> Result<[u8; 16], &'static str> {
    let mut id = [0; 16];
    getrandom::fill(&mut id).map_err(|_| "runtime.random")?;
    Ok(id)
}

/// An object's bytes; `None` when it is gone (its writer removed it).
async fn fetch<C: Channel>(
    channel: &C,
    name: &ObjectName,
) -> Result<Option<Vec<u8>>, RuntimeError> {
    match channel.get(name, None).await {
        Ok(fetched) => Ok(Some(fetched.bytes)),
        Err(ChannelError::NotFound) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// Everything under `prefix`, at most `LIST_PAGES` pages: a depot cannot keep a device listing
/// forever.
async fn list_all<C: Channel>(channel: &C, prefix: &Prefix) -> Result<Vec<Stored>, RuntimeError> {
    let mut all: Vec<Stored> = Vec::new();
    for _ in 0..LIST_PAGES {
        let page = channel.list(prefix, all.last().map(|e| &e.name)).await?;
        let full = page.len() == MAX_PAGE;
        all.extend(page);
        if !full {
            break;
        }
    }
    Ok(all)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn op(n: u8) -> RemoteOp {
        RemoteOp {
            id: OpId::from_bytes([n; 16]),
            from: DeviceId::from_bytes([1; 32]),
            to: DeviceId::from_bytes([2; 32]),
            share: SyncItemId::from_bytes([3; 16]),
            issued_ms: 10,
            expires_ms: 20,
            kind: OpKind::Mkdir {
                dir: "a".into(),
                name: "Mới".into(),
            },
        }
    }

    #[test]
    fn answers_not_sent_yet_come_back_after_a_restart() {
        let name = |n: u8| {
            result_name(
                DeviceId::from_bytes([2; 32]),
                DeviceId::from_bytes([1; 32]),
                OpId::from_bytes([n; 16]),
            )
            .unwrap()
        };
        let unsent = vec![
            Unsent {
                name: name(1),
                sealed: vec![1, 2, 3],
                asker: DeviceId::from_bytes([1; 32]),
                id: OpId::from_bytes([1; 16]),
                durable: true,
            },
            // A listing's answer is asked again rather than kept.
            Unsent {
                name: name(2),
                sealed: vec![4],
                asker: DeviceId::from_bytes([1; 32]),
                id: OpId::from_bytes([2; 16]),
                durable: false,
            },
        ];
        let back = decode_unsent(&encode_unsent(&unsent).unwrap()).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(
            (
                &back[0].name,
                &back[0].sealed,
                back[0].asker,
                back[0].id,
                back[0].durable
            ),
            (
                &unsent[0].name,
                &unsent[0].sealed,
                unsent[0].asker,
                unsent[0].id,
                true
            )
        );
        let bytes = encode_unsent(&unsent).unwrap();
        for cut in 1..bytes.len() {
            assert!(decode_unsent(&bytes[..cut]).is_err(), "{cut}");
        }
        assert!(decode_unsent(&[0, 2, b'A', b'B']).is_err());
    }

    #[test]
    fn the_log_of_other_devices_operations_survives_a_restart() {
        let audit: VecDeque<Audit> = (1..=3)
            .map(|n| Audit {
                op: op(n),
                done_ms: i64::from(n),
                outcome: if n == 2 {
                    "fs.exists".into()
                } else {
                    "done".into()
                },
            })
            .collect();
        let bytes = encode_audit(&audit).unwrap();
        assert_eq!(decode_audit(&bytes).unwrap(), audit);
        // Cut short: an error, or (on the edge of an entry) the entries before the cut.
        let mut shorter = 0;
        for cut in 1..bytes.len() {
            if let Ok(prefix) = decode_audit(&bytes[..cut]) {
                assert!(prefix.len() < audit.len(), "{cut}");
                assert!(prefix.iter().zip(&audit).all(|(a, b)| a == b), "{cut}");
                shorter += 1;
            }
        }
        assert_eq!(shorter, 2);
        assert_eq!(decode_audit(&[]).unwrap(), VecDeque::new());
    }
}
