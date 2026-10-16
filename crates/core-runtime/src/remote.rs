//! Shares and remote operations of one agent (ADR-010, D54):
//! - the folders this device shares, kept in its private state, each with its marker on disk;
//! - the summary of them it publishes for the other devices, and the newest of theirs;
//! - the operations it carries out for the other devices, through its bounded path layer;
//! - the operations the local UI asks of the other devices, and their answers.
//!
//! The agent's loop and the local UI share one `Remote`: the UI reads and queues under a lock
//! that is never held across a depot request, and the loop makes every request (`round`). New
//! operations and answers reach a device through the depot's change feed, one request a round.
use crate::{
    RuntimeError,
    agent::{Here, private_dir},
};
use cpfs_browse::{
    Entry, EntryKind, Listed, MAX_LABEL, MAX_LOCAL_PATH, MAX_PATH, MAX_SHARES, OpId, OpKind,
    OpResult, Outcome, Perms, Place, RemoteOp, Seen, Share, ShareId, Stamp, Summary, admit,
    answered_prefix, decode_seen, decode_shares, encode_seen, encode_shares, fit_listing,
    local_path, op_name, op_prefix, open_op, open_result, open_summary, place, result_name,
    seal_op, seal_result, seal_summary, sent_prefix, summary_name, summary_prefix,
};
use cpfs_channel::{
    Channel, ChannelError,
    proto::{ChangeOp, Digest, Entry as Stored, MAX_PAGE, ObjectName, Prefix},
};
use cpfs_core_types::{Classify, DeviceId, ErrorClass, MonoTime, SyncItemId};
use cpfs_identity_crypto::Identity;
use cpfs_index::{MemberWrite, Store};
use cpfs_path_model::{Name, NameKey};
use cpfs_platform_adapters::guarded_fs::{GuardError, GuardedRoot, Kind, Meta};
use cpfs_transfer::Keyring;
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// The remote features keep their marks in a store of their own, under this key.
const BOOK: SyncItemId = SyncItemId::from_bytes([0; 16]);
/// The marker of the state directory: no share ever reaches into it (the device key is there).
const STATE: SyncItemId = SyncItemId::from_bytes([0xff; 16]);
const SHARES_MARK: &str = "remote.shares";
const SEEN_MARK: &str = "remote.seen";
const SUMMARY_MARK: &str = "remote.summary";
/// A listing asked for lives this long: the other device answers within it, or is away.
pub const LIST_LIFETIME_MS: i64 = 10 * 60 * 1000;
/// The summary goes out again this often even unchanged: its time tells the others this device
/// is alive.
pub const SUMMARY_EVERY: Duration = Duration::from_secs(15 * 60);
/// After an operation from or for this device, its loop comes back soon for this long.
pub const BUSY_FOR: Duration = Duration::from_secs(10 * 60);
/// Operations the local UI queued and the loop has not finished.
const MAX_OUTBOUND: usize = 64;
/// Finished operations the UI can still look up.
const MAX_DONE: usize = 256;
/// Entries of all cached listings together (each entry is under 100 bytes in memory, plus its
/// name).
const MAX_CACHED_ENTRIES: usize = 200_000;
/// Objects that could not be opened yet (a newer trust list or fleet key on its way), and how
/// many rounds each is tried again.
const MAX_DEFERRED: usize = 256;
const DEFER_ROUNDS: u32 = 60;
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
    /// On the depot, waiting for the other device.
    Sent,
    /// The listing came; it is in the cache (`Remote::cached`).
    Listed,
    /// The other device did nothing: its code says why (`op.*`, `path.*`, `fs.*`).
    Refused(String),
    /// Never sent, or no answer before it expired (`op.no_answer`).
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

/// What the local UI shows about the remote features.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct RemoteStatus {
    /// The round after the start caught up with the depot: operations reach this device.
    pub following: bool,
    pub shared: usize,
    /// Operations of this device still waiting for their answer.
    pub waiting: usize,
    /// Objects refused since the start: forged, broken, or from a device no longer trusted.
    pub refused: u64,
}

struct Outbound {
    view: OpView,
    issued_ms: i64,
    expires_ms: i64,
    /// The sealed operation, kept until the depot has it: a retry sends the same bytes.
    sealed: Option<Vec<u8>>,
    /// Where it is on the depot once sent.
    placed: Option<(ObjectName, Digest)>,
}

type ListingKey = (DeviceId, ShareId, String);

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
    /// Results this device wrote, until their operation can never run again.
    answered: Vec<(ObjectName, Digest, OpId)>,
    /// Results the depot did not take yet.
    unsent: Vec<(ObjectName, Vec<u8>, OpId)>,
    deferred: Vec<(ObjectName, u32)>,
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
        let mut entries: usize = self
            .listings
            .iter()
            .map(|(_, c)| c.listed.entries.len())
            .sum();
        while entries > MAX_CACHED_ENTRIES && self.listings.len() > 1 {
            if let Some((_, oldest)) = self.listings.pop_front() {
                entries -= oldest.listed.entries.len();
            }
        }
    }

    fn defer(&mut self, name: &ObjectName, tries: u32) {
        if tries < DEFER_ROUNDS && self.deferred.len() < MAX_DEFERRED {
            self.deferred.push((name.clone(), tries + 1));
        }
    }
}

/// What one round of the remote features needs from the agent.
pub(crate) struct Round<'a, C, K> {
    pub channel: &'a C,
    pub identity: &'a Identity,
    pub keyring: &'a K,
    /// The fleet key epoch new objects are sealed under.
    pub epoch: u64,
    /// The active members of the trust list besides this device.
    pub others: Vec<DeviceId>,
    pub now_ms: i64,
    pub mono: MonoTime,
}

pub struct Remote {
    me: DeviceId,
    state_dir: PathBuf,
    /// The sync roots of this device and their items: sharing one takes the item's ID, and
    /// nothing inside one can be shared (its marker would cut that part out of sync).
    roots: Vec<(PathBuf, SyncItemId)>,
    book: Mutex<Book>,
}

impl Remote {
    /// Opens the remote state under `state_dir`, which gets a marker of its own first: no share
    /// ever reaches into it (GF3, `NestedRoot`).
    pub fn open(
        state_dir: &Path,
        me: DeviceId,
        roots: &[(PathBuf, SyncItemId)],
    ) -> Result<Self, String> {
        let state = std::fs::canonicalize(state_dir).map_err(|e| format!("state_dir: {e}"))?;
        claim(&state, STATE).map_err(|code| format!("state_dir: {code}"))?;
        let dir = state.join("remote");
        private_dir(&dir)?;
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
        let roots = roots
            .iter()
            .filter_map(|(path, item)| std::fs::canonicalize(path).ok().map(|p| (p, *item)))
            .collect();
        Ok(Self {
            me,
            state_dir: state,
            roots,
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
                unsent: Vec::new(),
                deferred: Vec::new(),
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

    /// Queues a listing of `dir` in a share of `to`; one still on its way for the same folder is
    /// reused. Returns the operation and what the last answer said, shown until the new one.
    pub fn ask_list(
        &self,
        to: DeviceId,
        share: ShareId,
        dir: &str,
    ) -> Result<(OpId, Option<Cached>), &'static str> {
        if to == self.me {
            return Err("op.to_self");
        }
        if dir.len() > MAX_PATH {
            return Err("path.path_too_long");
        }
        let kind = OpKind::List {
            dir: dir.to_owned(),
        };
        let mut book = self.lock();
        let cached = book.cached(&(to, share, dir.to_owned()));
        book.asked = true;
        if let Some(pending) = book
            .outbound
            .iter()
            .find(|o| o.view.to == to && o.view.share == share && o.view.kind == kind)
        {
            return Ok((pending.view.id, cached));
        }
        if book.outbound.len() >= MAX_OUTBOUND {
            return Err("op.busy");
        }
        let id = OpId::from_bytes(new_id()?);
        book.outbound.push(Outbound {
            view: OpView {
                id,
                to,
                share,
                kind,
                state: OpState::Queued,
            },
            issued_ms: 0,
            expires_ms: 0,
            sealed: None,
            placed: None,
        });
        Ok((id, cached))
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
    /// due, send what the UI queued, follow the feed (operations for this device, answers for
    /// it, the others' summaries), then tidy what this device left on the depot. Returns whether
    /// the loop should come back soon.
    pub(crate) async fn round<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<bool, RuntimeError> {
        if self.lock().cursor.is_none() {
            self.catch_up(at).await?;
        }
        self.publish(at).await?;
        self.send(at).await?;
        self.follow(at).await?;
        self.retry(at).await?;
        self.tidy(at).await?;
        let mut book = self.lock();
        if std::mem::take(&mut book.asked) {
            book.busy_until = at.mono.checked_add(BUSY_FOR);
        }
        let busy = book
            .busy_until
            .is_some_and(|until| at.mono.since(until).is_none());
        Ok(busy || !book.outbound.is_empty())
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
                self.found(at, &found.name, 0).await?;
            }
            // Names sort by number: the last summary is the newest.
            if let Some(newest) = list_all(at.channel, &summary_prefix(other)?).await?.last() {
                self.found(at, &newest.name, 0).await?;
            }
        }
        // This device's own objects from before: operations nobody waits for any more, answers
        // to operations that can never run again, and its summaries.
        for stale in list_all(at.channel, &sent_prefix(self.me)?).await? {
            delete(at.channel, &stale.name, stale.digest).await?;
        }
        for answer in list_all(at.channel, &answered_prefix(self.me)?).await? {
            if let Some(Place::Result { id, .. }) = place(&answer.name) {
                self.lock().answered.push((answer.name, answer.digest, id));
            }
        }
        let mine = list_all(at.channel, &summary_prefix(self.me)?).await?;
        let mut book = self.lock();
        for summary in mine {
            if let Some(Place::Summary { n, .. }) = place(&summary.name) {
                book.summary_n = book.summary_n.max(n);
                book.summaries_placed.push((summary.name, summary.digest));
            }
        }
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
        tries: u32,
    ) -> Result<(), RuntimeError> {
        let done = match place(name) {
            Some(Place::Op { from, to, id }) if to == self.me && at.others.contains(&from) => {
                self.serve(at, from, id, name).await
            }
            Some(Place::Result { target, asker, id }) if asker == self.me => {
                self.answer(at, target, id, name).await
            }
            Some(Place::Summary { device, n }) if at.others.contains(&device) => {
                self.learn(at, device, n, name).await
            }
            _ => Ok(()),
        };
        match done {
            Err(RuntimeError::Browse(e)) => {
                let mut book = self.lock();
                if e.class() == ErrorClass::Retryable {
                    book.defer(name, tries);
                } else {
                    book.refused += 1;
                }
                Ok(())
            }
            other => other,
        }
    }

    /// An operation for this device: opened, admitted, remembered, carried out, answered.
    async fn serve<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
        from: DeviceId,
        id: OpId,
        name: &ObjectName,
    ) -> Result<(), RuntimeError> {
        if self.lock().seen.contains(id) {
            return Ok(());
        }
        let Some(bytes) = fetch(at.channel, name).await? else {
            return Ok(());
        };
        let op = open_op(&bytes, at.keyring, from, self.me, id)?;
        let admitted = {
            let mut book = self.lock();
            book.seen.prune(at.now_ms);
            let admitted = admit(&op, self.me, at.now_ms, &book.seen, &book.shares).cloned();
            if admitted == Err("op.replayed") {
                return Ok(());
            }
            // Remembered before it runs: after a crash it never runs twice.
            let admitted = book.seen.insert(op.id, op.expires_ms).and(admitted);
            book.save_seen()?;
            book.busy_until = at.mono.checked_add(BUSY_FOR);
            admitted
        };
        let outcome = match admitted {
            Ok(share) => execute(&share, &op.kind),
            Err(code) => Outcome::Error(code.to_owned()),
        };
        let result = OpResult {
            id,
            asker: from,
            done_ms: at.now_ms,
            outcome,
        };
        let sealed = seal_result(at.identity, at.keyring, at.epoch, &result)?;
        let answer = result_name(self.me, from, id)?;
        self.lock().unsent.push((answer, sealed, id));
        self.deliver(at).await
    }

    /// Answers the depot did not take yet, oldest first.
    async fn deliver<C: Channel, K: Keyring>(
        &self,
        at: &Round<'_, C, K>,
    ) -> Result<(), RuntimeError> {
        loop {
            let Some((name, sealed, id)) = self.lock().unsent.first().cloned() else {
                return Ok(());
            };
            match at.channel.create(&name, &sealed).await {
                Ok(_) | Err(ChannelError::AlreadyExists) => {}
                Err(e) if e.class() == ErrorClass::Retryable => return Err(e.into()),
                // Refused for good (too large, say): the asker sees no answer and gives up.
                Err(_) => {
                    self.lock().unsent.retain(|(n, _, _)| *n != name);
                    continue;
                }
            }
            let mut book = self.lock();
            book.unsent.retain(|(n, _, _)| *n != name);
            book.answered.push((name, Digest::of(&sealed), id));
        }
    }

    /// An answer to an operation of this device: kept for the UI, and the operation goes.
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
            .any(|o| o.view.id == id && o.view.to == target && o.placed.is_some());
        if !waiting {
            return Ok(());
        }
        let Some(bytes) = fetch(at.channel, name).await? else {
            return Ok(());
        };
        let result = open_result(&bytes, at.keyring, target, self.me, id)?;
        let placed = {
            let mut book = self.lock();
            let Some(i) = book.outbound.iter().position(|o| o.view.id == id) else {
                return Ok(());
            };
            let mut finished = book.outbound.remove(i);
            finished.view.state = match (result.outcome, &finished.view.kind) {
                (Outcome::Listed(listed), OpKind::List { dir }) => {
                    let key = (target, finished.view.share, dir.clone());
                    book.cache(
                        key,
                        Cached {
                            listed,
                            at_ms: result.done_ms,
                        },
                    );
                    OpState::Listed
                }
                (Outcome::Error(code), _) => OpState::Refused(code),
            };
            let placed = finished.placed.take();
            book.finish(finished.view);
            placed
        };
        if let Some((name, digest)) = placed {
            delete(at.channel, &name, digest).await?;
        }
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
            (summary, book.version, book.summary_n + 1)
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
                Err(ChannelError::AlreadyExists) => n += 1,
                Err(e) => return Err(e.into()),
            }
        }
        let Some(newest) = placed else {
            return Err(ChannelError::AlreadyExists.into());
        };
        {
            let mut book = self.lock();
            book.summary_n = n;
            book.save(&[(SUMMARY_MARK, &n.to_be_bytes())])?;
            book.published = Some(version);
            book.summary_at = Some(at.mono);
            book.summaries_placed.push(newest.clone());
        }
        loop {
            let older = self
                .lock()
                .summaries_placed
                .iter()
                .find(|(name, _)| *name != newest.0)
                .cloned();
            let Some((name, digest)) = older else {
                return Ok(());
            };
            delete(at.channel, &name, digest).await?;
            self.lock().summaries_placed.retain(|(n, _)| *n != name);
        }
    }

    /// What the UI queued, in order; answers not delivered yet after them.
    async fn send<C: Channel, K: Keyring>(&self, at: &Round<'_, C, K>) -> Result<(), RuntimeError> {
        loop {
            let next = {
                let mut book = self.lock();
                let Some(o) = book.outbound.iter_mut().find(|o| o.placed.is_none()) else {
                    break;
                };
                if o.issued_ms == 0 {
                    o.issued_ms = at.now_ms;
                    o.expires_ms = at.now_ms.saturating_add(LIST_LIFETIME_MS);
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
        self.deliver(at).await
    }

    /// An operation of this device that will not be answered: failed, for the UI to show.
    fn give_up(&self, id: OpId, code: &str) {
        let mut book = self.lock();
        if let Some(i) = book.outbound.iter().position(|o| o.view.id == id) {
            let mut finished = book.outbound.remove(i);
            finished.view.state = OpState::Failed(code.to_owned());
            book.finish(finished.view);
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
                    self.found(at, &change.entry.name, 0).await?;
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
        let deferred = std::mem::take(&mut self.lock().deferred);
        let mut rest = deferred.into_iter();
        while let Some((name, tries)) = rest.next() {
            if let Err(e) = self.found(at, &name, tries).await {
                let mut book = self.lock();
                book.deferred.push((name, tries));
                book.deferred.extend(rest);
                return Err(e);
            }
        }
        Ok(())
    }

    /// Operations of this device nobody answered in time leave the depot; so do its answers to
    /// operations that can never run again.
    async fn tidy<C: Channel, K: Keyring>(&self, at: &Round<'_, C, K>) -> Result<(), RuntimeError> {
        loop {
            let late = {
                let mut book = self.lock();
                let Some(i) = book.outbound.iter().position(|o| {
                    o.placed.is_some() && o.expires_ms.saturating_add(CLOCK_SLACK_MS) <= at.now_ms
                }) else {
                    break;
                };
                let mut finished = book.outbound.remove(i);
                finished.view.state = OpState::Failed("op.no_answer".into());
                let placed = finished.placed.take();
                book.finish(finished.view);
                placed
            };
            if let Some((name, digest)) = late {
                delete(at.channel, &name, digest).await?;
            }
        }
        loop {
            let stale = {
                let mut book = self.lock();
                book.seen.prune(at.now_ms);
                let Some(i) = book
                    .answered
                    .iter()
                    .position(|(_, _, id)| !book.seen.contains(*id))
                else {
                    return Ok(());
                };
                book.answered.remove(i)
            };
            delete(at.channel, &stale.0, stale.1).await?;
        }
    }
}

/// The browse crate's slack between two devices' clocks, for operations of this device.
const CLOCK_SLACK_MS: i64 = cpfs_browse::CLOCK_SLACK_MS;

fn share_record(id: ShareId, label: String, path: String, perms: Perms) -> Share {
    Share {
        id,
        label,
        path,
        perms,
        shared: true,
    }
}

/// The folder's marker for `id`: found, or written now when there is none. Another item's or
/// share's marker is never replaced (`fs.marker_mismatch`).
fn claim(root: &Path, id: SyncItemId) -> Result<(), &'static str> {
    let allow = [root.to_path_buf()];
    match GuardedRoot::<Here>::open(root, &allow, id) {
        Ok(_) => Ok(()),
        Err(GuardError::MarkerMissing) => GuardedRoot::<Here>::init(root, &allow, id)
            .map(drop)
            .map_err(|e| e.code()),
        Err(e) => Err(e.code()),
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

/// Carries out an admitted operation on this device's disk, through the bounded path layer.
fn execute(share: &Share, kind: &OpKind) -> Outcome {
    let done = match kind {
        OpKind::List { dir } => list(share, dir),
    };
    done.unwrap_or_else(|code| Outcome::Error(code.to_owned()))
}

/// One directory of a share: `.cpfs*` entries (the marker, the app trash) are never shown, and
/// a nested root can be seen but not entered (GF3).
fn list(share: &Share, dir: &str) -> Result<Outcome, &'static str> {
    let dir = local_path::<Here>(dir)?;
    let path = PathBuf::from(&share.path);
    let root = GuardedRoot::<Here>::open(&path, std::slice::from_ref(&path), share.id)
        .map_err(|e| e.code())?;
    let listing = root.list(dir.as_ref()).map_err(|e| e.code())?;
    let entries = listing
        .entries
        .into_iter()
        .filter(|(name, _)| !hidden(name))
        .map(|(name, meta)| entry(name, &meta));
    Ok(Outcome::Listed(fit_listing(entries, listing.not_utf8)))
}

fn hidden(name: &str) -> bool {
    Name::parse(name).is_ok_and(|n| NameKey::of(&n).as_str().starts_with(".cpfs"))
}

fn entry(name: String, meta: &Meta) -> Entry {
    Entry {
        name,
        kind: match meta.kind {
            Kind::File => EntryKind::File,
            Kind::Dir => EntryKind::Dir,
            Kind::Symlink => EntryKind::Link,
            Kind::Other => EntryKind::Other,
        },
        stamp: Stamp {
            dev: meta.ident.dev,
            ino: meta.ident.ino,
            size: meta.size,
            mtime_ns: i64::try_from(meta.mtime_ns).unwrap_or(if meta.mtime_ns < 0 {
                i64::MIN
            } else {
                i64::MAX
            }),
        },
    }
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

/// Removes an object of this device; one already gone is fine.
async fn delete<C: Channel>(
    channel: &C,
    name: &ObjectName,
    digest: Digest,
) -> Result<(), RuntimeError> {
    match channel.delete(name, digest).await {
        Ok(()) | Err(ChannelError::NotFound) => Ok(()),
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
