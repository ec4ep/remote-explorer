//! A member of one item on one disk (ADR-003 §2-§8, SPEC-core-runtime R3c). Each round:
//! read the disk, apply the hub's new events and settle this device's own proposals, reconcile
//! every entry (place canonical changes, propose local ones), propose new local items, commit
//! all of it in one transaction, then send the outbox.
//! - Disk changes run before the commit; a crash between them is caught by the next round's
//!   reconcile, which compares the disk with layers (a) and (b) again.
//! - Content leaves the device as a blob uploaded before the proposal naming it is queued.
//! - Every disk change names what it expects (`Disk`); one that finds something else does
//!   nothing and is retried or reconciled in a later round.
use crate::{
    ASIDE_PREFIX, Disk, DiskError, FileId, Fleet, Link, MAX_INLINE, Node, Outgoing, RuntimeError,
    SEG_NAME, SEG_PREV, Sealed, sha256, sha256_of,
};
use cpfs_channel::{
    Channel, SessionId,
    proto::{Digest, ObjectName},
};
use cpfs_core_types::{
    CivilDateTime, Classify, Clock, DeviceId, DeviceKind, ErrorClass, MonoTime, SyncItemId,
};
use cpfs_index::{
    BlobId, Canonical, Content, EntryId, EntryKind, EntryState, Event, MemberWrite, Op, Proposal,
    ProposalId, Sha256, Status, Store, StoreError, Synced,
};
use cpfs_path_model::{Name, NameKey, conflict_name};
use cpfs_sync_engine::{
    AfterReject, ContentStep, Disk as Seen, NameStep, Observed, on_accept, on_reject, reconcile,
    unseen,
};
use cpfs_transfer::Progress;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Mutex, MutexGuard, PoisonError},
    time::Duration,
};

/// Mark holding the working files of transfers under way ([`Kept`]).
const KEPT: &str = "kept";

/// A working file recorded in the store before anything is written to it, so that after a
/// restart its transfer goes on, or the file is removed, instead of staying in the root (GF9).
#[derive(Clone, Debug, Eq, PartialEq)]
enum Kept {
    /// Being written: removed at start-up.
    Temp,
    /// The sealed ciphertext of `file` while it held `expect` (its length and digest, the epoch
    /// it was sealed under), and its depot session.
    Up {
        file: FileId,
        expect: [u8; 32],
        blob: [u8; 32],
        sha256: [u8; 32],
        size: u64,
        cipher_len: u64,
        cipher_digest: [u8; 32],
        epoch: u64,
        session: Option<[u8; 16]>,
    },
    /// The ciphertext of `blob` fetched so far.
    Down { blob: [u8; 32] },
}

/// Version of the `kept` record; an older one is kept aside, unread (`KEPT_UNREADABLE`).
const KEPT_VERSION: u8 = 2;
const KEPT_UNREADABLE: &str = "kept.unreadable";
/// Mark holding the content hashes of the files of the last scan, with the size and
/// modification time they were taken at (P3): a restart hashes only what changed since.
const HASHES: &str = "hashes";
const HASHES_VERSION: u8 = 1;
/// Bytes of one file in the `hashes` mark: dev, ino, size, mtime (ns), SHA-256.
const HASH_RECORD: usize = 8 + 8 + 8 + 16 + 32;

/// Finding: an entry whose name this disk cannot hold stays out of this device (ADR-006 §3).
const UNREPRESENTABLE: &str = "name.unrepresentable";
/// Finding: a file at a temporary name that no entry knows (the index was lost meanwhile).
const LEFT_ASIDE: &str = "entry left at a temporary name";

fn encode_kept(kept: &BTreeMap<Vec<u8>, Kept>) -> Vec<u8> {
    let mut out = vec![KEPT_VERSION];
    for (tag, what) in kept {
        let Ok(len) = u16::try_from(tag.len()) else {
            continue;
        };
        out.extend_from_slice(&len.to_be_bytes());
        out.extend_from_slice(tag);
        match what {
            Kept::Temp => out.push(0),
            Kept::Up {
                file,
                expect,
                blob,
                sha256,
                size,
                cipher_len,
                cipher_digest,
                epoch,
                session,
            } => {
                out.push(1);
                out.extend_from_slice(&file.dev.to_be_bytes());
                out.extend_from_slice(&file.ino.to_be_bytes());
                out.extend_from_slice(expect);
                out.extend_from_slice(blob);
                out.extend_from_slice(sha256);
                out.extend_from_slice(&size.to_be_bytes());
                out.extend_from_slice(&cipher_len.to_be_bytes());
                out.extend_from_slice(cipher_digest);
                out.extend_from_slice(&epoch.to_be_bytes());
                match session {
                    None => out.push(0),
                    Some(s) => {
                        out.push(1);
                        out.extend_from_slice(s);
                    }
                }
            }
            Kept::Down { blob } => {
                out.push(2);
                out.extend_from_slice(blob);
            }
        }
    }
    out
}

/// `None` for bytes `encode_kept` did not write.
fn decode_kept(bytes: &[u8]) -> Option<BTreeMap<Vec<u8>, Kept>> {
    fn take<'a>(rest: &mut &'a [u8], n: usize) -> Option<&'a [u8]> {
        let (head, tail) = rest.split_at_checked(n)?;
        *rest = tail;
        Some(head)
    }
    fn array<const N: usize>(rest: &mut &[u8]) -> Option<[u8; N]> {
        take(rest, N)?.try_into().ok()
    }
    let mut rest = bytes.strip_prefix(&[KEPT_VERSION])?;
    let mut kept = BTreeMap::new();
    while !rest.is_empty() {
        let len = u16::from_be_bytes(array(&mut rest)?);
        let tag = take(&mut rest, usize::from(len))?.to_vec();
        let what = match array::<1>(&mut rest)?[0] {
            0 => Kept::Temp,
            1 => Kept::Up {
                file: FileId {
                    dev: u64::from_be_bytes(array(&mut rest)?),
                    ino: u64::from_be_bytes(array(&mut rest)?),
                },
                expect: array(&mut rest)?,
                blob: array(&mut rest)?,
                sha256: array(&mut rest)?,
                size: u64::from_be_bytes(array(&mut rest)?),
                cipher_len: u64::from_be_bytes(array(&mut rest)?),
                cipher_digest: array(&mut rest)?,
                epoch: u64::from_be_bytes(array(&mut rest)?),
                session: match array::<1>(&mut rest)?[0] {
                    0 => None,
                    1 => Some(array(&mut rest)?),
                    _ => return None,
                },
            },
            2 => Kept::Down {
                blob: array(&mut rest)?,
            },
            _ => return None,
        };
        kept.insert(tag, what);
    }
    Some(kept)
}

/// A large upload under way: its sealed working file and the depot session, kept between
/// rounds so a failed attempt resumes instead of starting over.
struct Sending<S> {
    blob: BlobId,
    cipher: S,
    progress: Progress,
    sealed: Sealed,
    /// The working file was checked to hold `sealed` in this process (sealed here, or read back
    /// once after a restart): later rounds of the same upload need not read it all again.
    checked: bool,
}

/// Fetched content, ready to be placed.
enum Fetched<S> {
    Memory(Vec<u8>),
    /// A working file holding the verified plaintext, read from its start.
    Scratch(S),
}

impl<S: std::io::Read> Fetched<S> {
    fn reader(&mut self) -> Box<dyn std::io::Read + '_> {
        match self {
            Self::Memory(data) => Box::new(&data[..]),
            Self::Scratch(file) => Box::new(file),
        }
    }
}

fn random<const N: usize>() -> Result<[u8; N], RuntimeError> {
    let mut bytes = [0; N];
    getrandom::fill(&mut bytes).map_err(|_| RuntimeError::Random)?;
    Ok(bytes)
}

/// How long a replaced file keeps the bases from before (ADR-003 §7, editors that hold the
/// file in memory).
pub const HOLD: Duration = Duration::from_secs(10 * 60);

/// What one round needs besides the member itself.
struct Round<'a> {
    /// For recording working files as they are made, before the round's own commit.
    store: Mutex<&'a mut Store>,
    fleet: &'a Fleet,
    clock: &'a dyn Clock,
    now: CivilDateTime,
    /// When a hold set in this round ends.
    held_until: MonoTime,
}

impl<'a> Round<'a> {
    fn store(&self) -> MutexGuard<'_, &'a mut Store> {
        self.store.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

pub struct Member<C, D: Disk> {
    link: Link<C>,
    disk: D,
    device: DeviceId,
    kind: DeviceKind,
    replica: Canonical,
    synced: BTreeMap<EntryId, Synced>,
    file_of: BTreeMap<EntryId, FileId>,
    entry_of: BTreeMap<FileId, EntryId>,
    flying: BTreeMap<ProposalId, Proposal>,
    /// The disk as of the last scan, updated by every change this member makes.
    view: BTreeMap<FileId, Node>,
    /// The view by place: parent, then exact name.
    places: BTreeMap<Option<FileId>, BTreeMap<String, FileId>>,
    /// On a disk that ignores case (Windows, Android): the view by parent, then name key.
    keyed: BTreeMap<Option<FileId>, BTreeMap<NameKey, BTreeSet<FileId>>>,
    /// Content hash of each file, with the size and mtime it was computed for.
    hashes: BTreeMap<FileId, (u64, i128, Sha256)>,
    /// The `hashes` mark as last saved.
    hashes_saved: Vec<u8>,
    /// Entries moved aside to free a place, with the place they still logically have.
    staged: BTreeMap<FileId, (Option<FileId>, Name)>,
    seg_name: Option<ObjectName>,
    seg_prev: [u8; 32],
    dirty: BTreeSet<EntryId>,
    progress: bool,
    /// Files up to this size go through memory, larger ones through working files.
    inline: u64,
    /// Large uploads under way, by file and scanned hash.
    partial_up: BTreeMap<(FileId, [u8; 32]), Sending<D::Scratch>>,
    /// Large downloads under way, by blob: the ciphertext fetched so far.
    partial_down: BTreeMap<[u8; 32], D::Scratch>,
    /// Every working file not yet released, by its disk tag, as recorded in the store.
    kept: BTreeMap<Vec<u8>, Kept>,
    /// What the store holds for `kept`.
    kept_saved: Vec<u8>,
    /// A record this version cannot read, saved aside once rather than overwritten.
    kept_unreadable: Option<Vec<u8>>,
    /// When the hold of each replaced entry ends (ADR-003 §7). Kept in memory: after a restart a
    /// hold found in layer (b) runs again in full, which can only add a conflict copy.
    held_until: BTreeMap<EntryId, MonoTime>,
    /// Directories whose content the last scan could not read.
    unknown: BTreeSet<FileId>,
    /// What needs the user (each once): rejected batches, holds, files sync cannot read or
    /// place, leftover temp versions.
    pub findings: BTreeSet<String>,
}

impl<C: Channel, D: Disk> Member<C, D> {
    pub fn open(
        link: Link<C>,
        disk: D,
        device: DeviceId,
        kind: DeviceKind,
        store: &Store,
    ) -> Result<Self, RuntimeError> {
        let mut member = Self {
            link,
            disk,
            device,
            kind,
            replica: Canonical::new(),
            synced: BTreeMap::new(),
            file_of: BTreeMap::new(),
            entry_of: BTreeMap::new(),
            flying: BTreeMap::new(),
            view: BTreeMap::new(),
            places: BTreeMap::new(),
            keyed: BTreeMap::new(),
            hashes: BTreeMap::new(),
            hashes_saved: Vec::new(),
            staged: BTreeMap::new(),
            unknown: BTreeSet::new(),
            held_until: BTreeMap::new(),
            inline: MAX_INLINE,
            partial_up: BTreeMap::new(),
            partial_down: BTreeMap::new(),
            kept: BTreeMap::new(),
            kept_saved: Vec::new(),
            kept_unreadable: None,
            seg_name: None,
            seg_prev: [0; 32],
            dirty: BTreeSet::new(),
            progress: false,
            findings: BTreeSet::new(),
        };
        member.restore(store)?;
        member.resume(store)?;
        Ok(member)
    }

    /// Working files an earlier process recorded: its transfers go on from where they stopped,
    /// the rest are removed (each only while its name still holds that very file).
    fn resume(&mut self, store: &Store) -> Result<(), RuntimeError> {
        let saved = store.load_member(self.item())?;
        // A record this version cannot read is only a cache: the files are hashed again.
        if let Some(bytes) = saved.marks.get(HASHES)
            && let Some(hashes) = decode_hashes(bytes)
        {
            self.hashes = hashes;
            self.hashes_saved.clone_from(bytes);
        }
        let Some(bytes) = saved.marks.get(KEPT) else {
            return Ok(());
        };
        self.kept_saved.clone_from(bytes);
        let Some(kept) = decode_kept(bytes) else {
            self.findings.insert(KEPT_UNREADABLE.to_owned());
            self.kept_unreadable = Some(bytes.clone());
            return Ok(());
        };
        for (tag, what) in kept {
            let scratch = match self.disk.reopen_scratch(&tag) {
                Ok(Some(scratch)) => scratch,
                // Gone, or no longer that very file: nothing of ours to resume or remove.
                Ok(None) => continue,
                // Kept on record: the next start tries again.
                Err(e) => {
                    self.note(e);
                    self.kept.insert(tag, what);
                    continue;
                }
            };
            match what {
                Kept::Temp => {
                    self.release(scratch);
                    continue;
                }
                Kept::Up {
                    file,
                    expect,
                    blob,
                    sha256,
                    size,
                    cipher_len,
                    cipher_digest,
                    epoch,
                    session,
                } => {
                    let sending = Sending {
                        blob: BlobId::from_bytes(blob),
                        cipher: scratch,
                        progress: Progress {
                            session: session.map(SessionId::from_bytes),
                            ..Progress::default()
                        },
                        sealed: Sealed {
                            sha256: Sha256::from_bytes(sha256),
                            size,
                            cipher_len,
                            cipher_digest: Digest::from_bytes(cipher_digest),
                            epoch,
                        },
                        checked: false,
                    };
                    self.partial_up.insert((file, expect), sending);
                }
                Kept::Down { blob } => {
                    self.partial_down.insert(blob, scratch);
                }
            }
            self.kept.insert(tag, what);
        }
        Ok(())
    }

    /// Records `scratch` in the store at once (before it holds anything).
    fn keep(
        &mut self,
        round: &Round<'_>,
        scratch: &D::Scratch,
        what: Kept,
    ) -> Result<(), RuntimeError> {
        let tag = self.disk.scratch_tag(scratch);
        if tag.is_empty() {
            return Ok(());
        }
        self.kept.insert(tag, what);
        self.save_kept(&mut round.store())
    }

    fn save_kept(&mut self, store: &mut Store) -> Result<(), RuntimeError> {
        let bytes = encode_kept(&self.kept);
        if bytes == self.kept_saved || (self.kept.is_empty() && self.kept_saved.is_empty()) {
            return Ok(());
        }
        let mut marks: Vec<(&str, &[u8])> = vec![(KEPT, &bytes)];
        if let Some(old) = &self.kept_unreadable {
            marks.push((KEPT_UNREADABLE, old));
        }
        store.commit_member(
            self.item(),
            &MemberWrite {
                marks: &marks,
                ..MemberWrite::default()
            },
        )?;
        self.kept_saved = bytes;
        self.kept_unreadable = None;
        Ok(())
    }

    /// The hashes of the files as the scans found them; only real modification times, never
    /// the placeholder of a file sync just wrote (hashed again at the next scan).
    fn save_hashes(&mut self, store: &mut Store) -> Result<(), RuntimeError> {
        let bytes = encode_hashes(&self.hashes);
        if bytes == self.hashes_saved {
            return Ok(());
        }
        store.commit_member(
            self.item(),
            &MemberWrite {
                marks: &[(HASHES, &bytes)],
                ..MemberWrite::default()
            },
        )?;
        self.hashes_saved = bytes;
        Ok(())
    }

    /// Everything that survives a restart, from the store. Also run after a failed round: the
    /// round's changes in memory (applied events, settled proposals, new mappings) were not
    /// committed and must not be taken as done (review of R3c, C1).
    fn restore(&mut self, store: &Store) -> Result<(), RuntimeError> {
        let item = self.item();
        let saved = store.load_member(item)?;
        let corrupt = RuntimeError::Store(StoreError::Corrupt);
        self.file_of.clear();
        self.entry_of.clear();
        for (entry, bytes) in &saved.file_ids {
            let id = FileId::from_bytes(bytes).ok_or(corrupt)?;
            self.file_of.insert(*entry, id);
            self.entry_of.insert(id, *entry);
        }
        self.seg_name = saved
            .marks
            .get(SEG_NAME)
            .map(|b| {
                std::str::from_utf8(b)
                    .ok()
                    .and_then(|s| ObjectName::parse(s).ok())
                    .ok_or(corrupt)
            })
            .transpose()?;
        self.seg_prev = match saved.marks.get(SEG_PREV) {
            None => [0; 32],
            Some(b) => b.as_slice().try_into().map_err(|_| corrupt)?,
        };
        self.replica = store.load(item)?;
        self.synced = saved.synced;
        self.flying = saved.outbox.into_iter().map(|(_, p)| (p.id, p)).collect();
        Ok(())
    }

    /// Lowers the size above which files stream through working files (never above
    /// `MAX_INLINE`): less memory per file, at the cost of disk writes.
    pub fn with_inline_limit(mut self, limit: u64) -> Self {
        self.inline = limit.min(MAX_INLINE);
        self
    }

    pub fn link_mut(&mut self) -> &mut Link<C> {
        &mut self.link
    }

    /// Proposals sent or queued whose result has not arrived.
    pub fn pending(&self) -> usize {
        self.flying.len()
    }

    /// Whether the last round changed or attempted something on the disk.
    pub fn progressed(&self) -> bool {
        self.progress
    }

    pub fn replica(&self) -> &Canonical {
        &self.replica
    }

    pub fn disk(&self) -> &D {
        &self.disk
    }

    pub fn disk_mut(&mut self) -> &mut D {
        &mut self.disk
    }

    /// The disk back, as after the process stopped (simulated crashes keep the disk).
    pub fn into_disk(self) -> D {
        self.disk
    }

    /// One round. Returns whether anything happened or is still waiting on the hub. After an
    /// error the member's memory is restored from the store, so the next round redoes what was
    /// not committed.
    pub async fn sync(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        clock: &dyn Clock,
    ) -> Result<bool, RuntimeError> {
        let result = self.round(store, fleet, clock).await;
        // Also after a failed round: its cut transfers are what a restart resumes, and the
        // hashes it took stay true of the files.
        let kept = self.save_kept(store).and_then(|()| self.save_hashes(store));
        if result.is_err() {
            self.restore(store)?;
        }
        kept?;
        result
    }

    async fn round(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        clock: &dyn Clock,
    ) -> Result<bool, RuntimeError> {
        let now = clock
            .wall()
            .and_then(|w| w.to_local_civil())
            .map_err(|_| RuntimeError::Clock)?;
        let mono = clock.mono();
        let round = Round {
            store: Mutex::new(store),
            fleet,
            clock,
            now,
            held_until: mono.checked_add(HOLD).unwrap_or(mono),
        };
        self.progress = false;
        self.dirty.clear();
        // Every live entry is looked at again below: this finding holds only while one still
        // has a name this disk cannot hold.
        self.findings.remove(UNREPRESENTABLE);
        self.findings.remove(LEFT_ASIDE);
        self.release_holds(mono, round.held_until);
        self.refresh()?;
        let (events, done) = self.pull(&round).await?;
        self.drop_stale_downloads();
        let mut proposals = self.reconcile_all(&round).await?;
        proposals.extend(self.new_items(&round).await?);
        let store = round
            .store
            .into_inner()
            .unwrap_or_else(PoisonError::into_inner);
        for p in &proposals {
            self.flying.insert(p.id, p.clone());
        }
        let dirty: Vec<EntryId> = self.dirty.iter().copied().collect();
        let synced: Vec<_> = dirty
            .iter()
            .map(|e| (*e, self.synced.get(e).cloned()))
            .collect();
        let file_ids: Vec<_> = dirty
            .iter()
            .map(|e| (*e, self.file_of.get(e).map(|id| id.to_bytes())))
            .collect();
        let name = self.seg_name.as_ref().map(|n| n.as_str().as_bytes());
        let mut marks: Vec<(&str, &[u8])> = vec![(SEG_PREV, &self.seg_prev)];
        marks.extend(name.map(|n| (SEG_NAME, n)));
        store.commit_member(
            self.item(),
            &MemberWrite {
                events: &events,
                state: (!events.is_empty()).then_some(&self.replica),
                synced: &synced,
                file_ids: &file_ids,
                queued: &proposals,
                done: &done,
                marks: &marks,
                ..MemberWrite::default()
            },
        )?;
        // The whole outbox goes this round, one batch at a time.
        while self.link.push(store, fleet, self.replica.head()).await? > 0 {}
        Ok(!events.is_empty() || !proposals.is_empty() || self.progress || !self.flying.is_empty())
    }

    fn item(&self) -> SyncItemId {
        self.link.item()
    }

    /// Reads the disk again and hashes files whose size or mtime changed.
    fn refresh(&mut self) -> Result<(), RuntimeError> {
        let scan = self.disk.scan().map_err(disk_error)?;
        self.view = scan.nodes.clone();
        self.unknown = scan.unknown.clone();
        // The working files of this member's transfers are not leftovers.
        let left = scan
            .leftovers
            .iter()
            .filter(|tag| !self.kept.contains_key(*tag))
            .count();
        self.places.clear();
        self.keyed.clear();
        let nodes: Vec<(FileId, Node)> = self.view.iter().map(|(id, n)| (*id, n.clone())).collect();
        for (id, n) in &nodes {
            self.place_in(*id, n);
        }
        if left > 0 {
            self.findings
                .insert(format!("{left} version(s) left under a temp name"));
        }
        self.hashes.retain(|id, _| self.view.contains_key(id));
        let files: Vec<(FileId, u64, i128)> = self
            .view
            .iter()
            .filter(|(_, n)| !n.dir)
            .map(|(id, n)| (*id, n.size, n.mtime_ns))
            .collect();
        for (id, size, mtime) in files {
            if self
                .hashes
                .get(&id)
                .is_some_and(|(s, m, _)| (*s, *m) == (size, mtime))
            {
                continue;
            }
            // Hashed as a stream: memory does not grow with the file.
            let hashed = self.disk.reader(id).and_then(|mut r| {
                sha256_of(&mut r).map_err(|_| DiskError::Fs("fs.io", ErrorClass::Retryable))
            });
            match hashed {
                Ok(sha) => {
                    self.hashes.insert(id, (size, mtime, sha));
                }
                // Unreadable for now: the entry is unknown this round, never a delete (I9).
                Err(e) => {
                    self.hashes.remove(&id);
                    self.note(e);
                }
            }
        }
        self.staged.retain(|id, _| self.view.contains_key(id));
        self.drop_stale_uploads();
        self.rebind();
        // An entry still at a temporary name after a restart keeps the place layer (b) gives it.
        let aside: Vec<(FileId, EntryId)> = self
            .view
            .iter()
            .filter(|(id, n)| {
                n.name.as_str().starts_with(ASIDE_PREFIX) && !self.staged.contains_key(id)
            })
            .filter_map(|(id, _)| self.entry_of.get(id).map(|e| (*id, *e)))
            .collect();
        for (id, entry) in aside {
            if let Some(synced) = self.synced.get(&entry)
                && let Some(parent) = self.dir_file(synced.parent)
            {
                self.staged.insert(id, (parent, synced.name.clone()));
            }
        }
        Ok(())
    }

    /// ADR-003 §10 (fix #10b): a new file id at the very place an entry's file was (an editor
    /// saving through a temp file and a rename) is an edit of that entry, not a delete and a
    /// create. The place comes from layer (b), so this holds across a restart too.
    fn rebind(&mut self) {
        // Parents first, and again while anything moved: a recreated directory must be bound
        // before its children can be found in it (review of R3c, I2).
        loop {
            let mut lost: Vec<EntryId> = self
                .file_of
                .iter()
                .filter(|(_, id)| !self.view.contains_key(id))
                .map(|(e, _)| *e)
                .collect();
            lost.sort_by_key(|e| self.depth(*e));
            let before = lost.len();
            self.rebind_once(&lost);
            let after = self
                .file_of
                .values()
                .filter(|id| !self.view.contains_key(id))
                .count();
            if after == before {
                return;
            }
        }
    }

    fn rebind_once(&mut self, lost: &[EntryId]) {
        for entry in lost.iter().copied() {
            let Some(synced) = self.synced.get(&entry) else {
                continue;
            };
            let (Some(parent), name, dir) = (
                self.dir_file(synced.parent),
                synced.name.clone(),
                synced.kind == EntryKind::Dir,
            ) else {
                continue;
            };
            if let Some(id) = self.lookup(parent, name.as_str())
                && !self.entry_of.contains_key(&id)
                && self.view.get(&id).is_some_and(|n| n.dir == dir)
            {
                self.map(id, entry);
            }
        }
    }

    /// A disk step that did not happen. Only a step that may succeed by itself later counts as
    /// progress; anything else is told to the user once and does not keep the member busy.
    /// Ends the holds whose 10 minutes are over; a hold without a deadline (found after a
    /// restart) gets a full one from now.
    fn release_holds(&mut self, now: MonoTime, fresh: MonoTime) {
        let held: Vec<EntryId> = self
            .synced
            .iter()
            .filter(|(_, s)| s.held_base.is_some())
            .map(|(e, _)| *e)
            .collect();
        for entry in held {
            let until = *self.held_until.entry(entry).or_insert(fresh);
            if now.since(until).is_some()
                && let Some(s) = self.synced.get_mut(&entry)
            {
                s.held_base = None;
                self.held_until.remove(&entry);
                self.dirty.insert(entry);
            }
        }
        self.held_until
            .retain(|e, _| self.synced.get(e).is_some_and(|s| s.held_base.is_some()));
    }

    fn note(&mut self, e: DiskError) {
        if e.class() == ErrorClass::Retryable {
            self.progress = true;
        } else {
            self.findings.insert(e.code().to_owned());
        }
    }

    fn map(&mut self, id: FileId, entry: EntryId) {
        if let Some(old) = self.entry_of.insert(id, entry)
            && old != entry
        {
            self.file_of.remove(&old);
            self.dirty.insert(old);
        }
        if let Some(old) = self.file_of.insert(entry, id)
            && old != id
        {
            self.entry_of.remove(&old);
        }
        self.dirty.insert(entry);
    }

    fn unmap(&mut self, entry: EntryId) {
        if let Some(id) = self.file_of.remove(&entry) {
            self.entry_of.remove(&id);
        }
        self.dirty.insert(entry);
    }

    fn set_synced(&mut self, entry: EntryId, synced: Option<Synced>) {
        match synced {
            Some(s) => self.synced.insert(entry, s),
            None => self.synced.remove(&entry),
        };
        self.dirty.insert(entry);
    }

    fn take_content(&mut self, entry: EntryId, state: &EntryState) {
        if let Some(s) = self.synced.get_mut(&entry) {
            s.take_content(state);
            self.dirty.insert(entry);
        }
    }

    fn take_name(&mut self, entry: EntryId, state: &EntryState) {
        if let Some(s) = self.synced.get_mut(&entry) {
            s.take_name(state);
            self.dirty.insert(entry);
        }
    }

    /// The disk directory where entry `parent` sits; `Some(None)` is the root.
    fn dir_file(&self, parent: Option<EntryId>) -> Option<Option<FileId>> {
        match parent {
            None => Some(None),
            Some(entry) => self.file_of.get(&entry).map(|id| Some(*id)),
        }
    }

    fn lookup(&self, parent: Option<FileId>, name: &str) -> Option<FileId> {
        self.places.get(&parent).and_then(|m| m.get(name)).copied()
    }

    /// What holds the place `name` in `parent` on this disk, other than `id`: the same name, or
    /// on a disk that ignores case (Windows, Android) a name of the same key.
    fn occupant(&self, parent: Option<FileId>, name: &Name, id: Option<FileId>) -> Option<FileId> {
        let other = |o: &FileId| Some(*o) != id;
        if let Some(o) = self.lookup(parent, name.as_str()).filter(other) {
            return Some(o);
        }
        if self.kind == DeviceKind::Ubuntu {
            return None;
        }
        self.keyed
            .get(&parent)?
            .get(&NameKey::of(name))?
            .iter()
            .copied()
            .find(other)
    }

    /// Indexes `id` at the place of `node`.
    fn place_in(&mut self, id: FileId, node: &Node) {
        self.places
            .entry(node.parent)
            .or_default()
            .insert(node.name.as_str().to_owned(), id);
        if self.kind != DeviceKind::Ubuntu {
            self.keyed
                .entry(node.parent)
                .or_default()
                .entry(NameKey::of(&node.name))
                .or_default()
                .insert(id);
        }
    }

    fn children_of(&self, parent: Option<FileId>) -> Vec<FileId> {
        self.places
            .get(&parent)
            .map(|m| m.values().copied().collect())
            .unwrap_or_default()
    }

    fn subtree(&self, top: FileId) -> Vec<FileId> {
        let mut out = vec![top];
        let mut at = 0;
        while let Some(dir) = out.get(at).copied() {
            out.extend(self.children_of(Some(dir)));
            at += 1;
        }
        out
    }

    /// The view and its index by place change together.
    fn view_insert(&mut self, id: FileId, node: Node) {
        // The old place first: it may be the same one.
        if let Some(old) = self.view.insert(id, node.clone()) {
            self.unplace(id, &old);
        }
        self.place_in(id, &node);
    }

    fn view_remove(&mut self, id: FileId) -> Option<Node> {
        let node = self.view.remove(&id)?;
        self.unplace(id, &node);
        Some(node)
    }

    fn unplace(&mut self, id: FileId, node: &Node) {
        if let Some(m) = self.places.get_mut(&node.parent)
            && m.get(node.name.as_str()) == Some(&id)
        {
            m.remove(node.name.as_str());
        }
        if let Some(m) = self.keyed.get_mut(&node.parent) {
            let key = NameKey::of(&node.name);
            if let Some(ids) = m.get_mut(&key) {
                ids.remove(&id);
                if ids.is_empty() {
                    m.remove(&key);
                }
            }
        }
    }

    async fn pull(
        &mut self,
        round: &Round<'_>,
    ) -> Result<(Vec<Event>, Vec<ProposalId>), RuntimeError> {
        let pulled = match self
            .link
            .pull(
                round.fleet,
                self.seg_name.as_ref(),
                self.replica.head(),
                self.seg_prev,
            )
            .await
        {
            Ok(p) => p,
            // The next segment is not readable yet: nothing to apply this round.
            Err(RuntimeError::Gap) => Vec::new(),
            Err(e) => return Err(e),
        };
        let (mut events, mut done) = (Vec::new(), Vec::new());
        for segment in pulled {
            for event in &segment.events {
                self.replica.apply(event)?;
                if let Some(id) = self.own_result(event, round)? {
                    done.push(id);
                }
            }
            events.extend(segment.events);
            self.seg_name = Some(segment.name);
            self.seg_prev = segment.hash;
        }
        Ok((events, done))
    }

    /// Settles this device's own proposal named by `event`; returns its id when it was ours.
    fn own_result(
        &mut self,
        event: &Event,
        round: &Round<'_>,
    ) -> Result<Option<ProposalId>, RuntimeError> {
        match event {
            Event::Accept {
                proposal,
                state,
                requested_name,
                ..
            } => {
                let Some(p) = self.flying.remove(proposal) else {
                    return Ok(None);
                };
                let next = on_accept(
                    self.synced.get(&p.entry),
                    &p,
                    state,
                    requested_name.as_ref(),
                );
                self.set_synced(p.entry, Some(next));
                Ok(Some(p.id))
            }
            Event::Reject {
                proposal,
                code,
                existing,
                ..
            } => {
                let Some(p) = self.flying.remove(proposal) else {
                    return Ok(None);
                };
                let existing = existing
                    .and_then(|id| self.replica.entry(&id).cloned().map(|state| (id, state)));
                let after = on_reject(
                    self.synced.get(&p.entry),
                    &p,
                    *code,
                    existing.as_ref().map(|(id, state)| (*id, state)),
                );
                self.after_reject(&p, after, round);
                Ok(Some(p.id))
            }
            Event::BatchReject { device, code, .. } if *device == self.device => {
                self.findings
                    .insert(format!("batch reject {}", code.code()));
                Ok(None)
            }
            _ => Ok(None),
        }
    }

    fn after_reject(&mut self, p: &Proposal, after: AfterReject, round: &Round<'_>) {
        match after {
            AfterReject::KeepAsConflict => {
                // The user may have deleted or moved the file away meanwhile: nothing to keep.
                if let Some(id) = self.file_of.get(&p.entry).copied()
                    && self.view.contains_key(&id)
                {
                    self.keep_as_conflict(id, round.now);
                }
                self.unmap(p.entry);
                self.set_synced(p.entry, None);
            }
            // `proposal.stale`, `entry.unknown`: this device's record of the entry is behind
            // what it proposed before (an index lost while a proposal was on its way, R3). It
            // is dropped, and the next round compares the disk with the canonical state again,
            // from its latest version: the same is taken up, anything else goes out as a new
            // item, kept beside the canonical one (ADR-008 §6).
            AfterReject::Refetch | AfterReject::Recreate | AfterReject::Rebuild => {
                self.unmap(p.entry);
                self.set_synced(p.entry, None);
            }
            AfterReject::Synced(next) => self.set_synced(p.entry, Some(next)),
            AfterReject::Join { entry, synced } => {
                let id = self.file_of.get(&p.entry).copied();
                self.unmap(p.entry);
                // Joined to an entry this disk already holds elsewhere: the local item goes out
                // again as a new one.
                if let Some(id) = id
                    && !self.file_of.contains_key(&entry)
                {
                    self.map(id, entry);
                    self.set_synced(entry, Some(synced));
                }
            }
            AfterReject::Hold(code) => {
                self.findings.insert(format!("hold {}", code.code()));
            }
        }
    }

    /// ADR-003 §6: the losing local version moves to a conflict name and becomes a new item.
    fn keep_as_conflict(&mut self, id: FileId, now: CivilDateTime) {
        let Some(node) = self.view.get(&id).cloned() else {
            return;
        };
        let (parent, logical) = self
            .staged
            .get(&id)
            .cloned()
            .unwrap_or((node.parent, node.name.clone()));
        let taken: BTreeSet<String> = self
            .view
            .values()
            .filter(|n| n.parent == parent)
            .map(|n| NameKey::of(&n.name).as_str().to_owned())
            .collect();
        let Ok(name) = conflict_name(&logical, self.kind, now, |k| taken.contains(k.as_str()))
        else {
            self.findings.insert("conflict name".into());
            return;
        };
        if self.rename(id, parent, name) {
            self.staged.remove(&id);
        }
    }

    /// Renames on disk and in the view; `false` when the disk refused.
    fn rename(&mut self, id: FileId, parent: Option<FileId>, name: Name) -> bool {
        match self.disk.rename(id, parent, &name) {
            Ok(()) => {
                if let Some(mut n) = self.view_remove(id) {
                    n.parent = parent;
                    n.name = name;
                    self.view_insert(id, n);
                }
                true
            }
            Err(e) => {
                self.note(e);
                false
            }
        }
    }

    /// What the scanner sees for `entry`.
    fn observe(&mut self, entry: EntryId) -> Seen {
        let Some(id) = self.file_of.get(&entry).copied() else {
            return Seen::Absent;
        };
        let Some(node) = self.view.get(&id).cloned() else {
            if self.under_unknown(entry) {
                return Seen::Unknown;
            }
            self.unmap(entry);
            return Seen::Absent;
        };
        let (parent, name) = self
            .staged
            .get(&id)
            .cloned()
            .unwrap_or((node.parent, node.name));
        let parent = match parent {
            None => None,
            Some(p) => match self.entry_of.get(&p) {
                Some(e) => Some(*e),
                // Moved under a directory sync does not know yet: wait for that one.
                None => return Seen::Unknown,
            },
        };
        let (kind, sha256) = if node.dir {
            (EntryKind::Dir, None)
        } else {
            match self.hashes.get(&id) {
                Some((_, _, sha)) => (EntryKind::File, Some(*sha)),
                None => return Seen::Unknown,
            }
        };
        Seen::Present(Observed {
            kind,
            parent,
            name,
            sha256,
        })
    }

    /// Whether a directory above `entry` (by layer b) could not be read in this scan: then the
    /// entry is unknown, never absent (I9; review of R3c, I1).
    fn under_unknown(&self, entry: EntryId) -> bool {
        let mut at = self.synced.get(&entry).and_then(|s| s.parent);
        let mut steps = 0;
        while let Some(parent) = at {
            if self
                .file_of
                .get(&parent)
                .is_some_and(|id| self.unknown.contains(id))
            {
                return true;
            }
            at = self.synced.get(&parent).and_then(|s| s.parent);
            steps += 1;
            if steps > 255 {
                break;
            }
        }
        false
    }

    /// The content of the file `id` in `dir` when another file there, bound to an entry, holds
    /// the same content.
    fn held_elsewhere(&self, dir: Option<FileId>, id: FileId, node: &Node) -> Option<Sha256> {
        if node.dir {
            return None;
        }
        let (_, _, hash) = *self.hashes.get(&id)?;
        self.children_of(dir)
            .into_iter()
            .filter(|other| *other != id && self.entry_of.contains_key(other))
            .any(|other| self.hashes.get(&other).is_some_and(|(_, _, h)| *h == hash))
            .then_some(hash)
    }

    /// A free name in `dir` for a file found at a temporary name nobody knows: the name it
    /// carries, or "khôi phục <id>", with " (khôi phục)" added while that is taken.
    fn recovered_name(&self, dir: Option<FileId>, node: &Node) -> Option<Name> {
        let rest = node.name.as_str().strip_prefix(ASIDE_PREFIX)?;
        let hex = rest.get(..12)?;
        let leaf = match rest.get(12..) {
            Some(tail) if tail.starts_with('-') && tail.len() > 1 => tail[1..].to_owned(),
            _ => format!("khôi phục {hex}"),
        };
        (0..100u32)
            .filter_map(|attempt| Name::parse(&recovered(&leaf, attempt)).ok())
            .find(|name| {
                self.disk.holds(name)
                    && !name.as_str().starts_with(ASIDE_PREFIX)
                    && self.occupant(dir, name, None).is_none()
            })
    }

    /// Whether this disk can hold `state` and every folder above it.
    fn holdable(&self, state: &EntryState) -> bool {
        if !self.disk.holds(&state.name) {
            return false;
        }
        let mut at = state.parent;
        for _ in 0..=255 {
            let Some(parent) = at.and_then(|p| self.replica.entry(&p)) else {
                return true;
            };
            if !self.disk.holds(&parent.name) {
                return false;
            }
            at = parent.parent;
        }
        true
    }

    fn depth(&self, entry: EntryId) -> usize {
        let mut depth = 0;
        let mut at = self.replica.entry(&entry).and_then(|s| s.parent);
        while let Some(parent) = at {
            depth += 1;
            at = self.replica.entry(&parent).and_then(|s| s.parent);
            if depth > 255 {
                break;
            }
        }
        depth
    }

    async fn reconcile_all(&mut self, round: &Round<'_>) -> Result<Vec<Proposal>, RuntimeError> {
        let mut entries: BTreeSet<EntryId> = self.synced.keys().copied().collect();
        entries.extend(self.file_of.keys().copied());
        entries.extend(
            self.replica
                .entries()
                .filter(|(_, s)| s.status == Status::Live)
                .map(|(id, _)| *id),
        );
        // Parents are placed before children; deletes go children first.
        let mut order: Vec<EntryId> = entries.into_iter().collect();
        order.sort_by_key(|entry| self.depth(*entry));
        let mut proposals = Vec::new();
        let mut removes = Vec::new();
        let flying: BTreeSet<EntryId> = self.flying.values().map(|p| p.entry).collect();
        for entry in order {
            let in_flight = flying.contains(&entry);
            let seen = self.observe(entry);
            let canonical = self.replica.entry(&entry).cloned();
            let plan = reconcile(
                canonical.as_ref(),
                self.synced.get(&entry),
                &seen,
                in_flight,
            );
            if let ContentStep::Remove { expect } = plan.content {
                removes.push((entry, expect));
            } else {
                self.content_step(
                    entry,
                    canonical.as_ref(),
                    plan.content,
                    round,
                    &mut proposals,
                )
                .await?;
            }
            self.name_step(entry, canonical.as_ref(), plan.name, &mut proposals)?;
        }
        // Children first: each file is checked against what it must hold; a directory goes only
        // once nothing is left in it (review of R3c, I4).
        for (entry, expect) in removes.into_iter().rev() {
            self.remove(entry, expect, round.now);
        }
        self.unstage();
        // A directory delete goes after its children's (ADR-003 §5.1).
        proposals.sort_by_key(|p| {
            std::cmp::Reverse(matches!(p.op, Op::Delete).then(|| self.depth(p.entry)))
        });
        Ok(self.order_moves(proposals))
    }

    /// A move into a name that another proposal of the same batch frees (a move away or a
    /// delete) goes after it, so a chain of renames (b→c, then a→b) arrives as the user made it.
    /// A cycle (a↔b) keeps its order: the hub steps each holder that moves later in the batch
    /// aside, so every name ends where the user put it (D49).
    fn order_moves(&self, proposals: Vec<Proposal>) -> Vec<Proposal> {
        let freeing: BTreeSet<EntryId> = proposals
            .iter()
            .filter(|p| matches!(p.op, Op::Move { .. } | Op::Delete))
            .map(|p| p.entry)
            .collect();
        let mut placed: Vec<Proposal> = Vec::new();
        let mut waiting = proposals;
        loop {
            let before = waiting.len();
            let mut rest = Vec::new();
            for p in waiting {
                let blocked = match &p.op {
                    Op::Move { parent, name } => self
                        .replica
                        .live_named(*parent, name)
                        .is_some_and(|occupant| {
                            occupant != p.entry
                                && freeing.contains(&occupant)
                                && !placed.iter().any(|q| q.entry == occupant)
                        }),
                    _ => false,
                };
                if blocked {
                    rest.push(p);
                } else {
                    placed.push(p);
                }
            }
            if rest.is_empty() || rest.len() == before {
                placed.extend(rest);
                return placed;
            }
            waiting = rest;
        }
    }

    fn proposal(
        &self,
        entry: EntryId,
        op: Op,
        bases: (u64, u64, u64),
    ) -> Result<Proposal, RuntimeError> {
        Ok(Proposal {
            id: ProposalId::from_bytes(random()?),
            entry,
            op,
            base_content: bases.0,
            base_exist: bases.1,
            base_name: bases.2,
        })
    }

    /// Uploads the content of file `id` if it still hashes to `expect`.
    async fn upload(
        &mut self,
        id: FileId,
        expect: Sha256,
        round: &Round<'_>,
    ) -> Result<Option<Content>, RuntimeError> {
        let size = self.view.get(&id).map_or(0, |n| n.size);
        if size > self.inline {
            return self.upload_stream(id, size, expect, round).await;
        }
        let data = match self.disk.read(id) {
            Ok(data) if sha256(&data) == expect => data,
            // Changed since the scan: the next round sees the new content.
            Ok(_) => {
                self.progress = true;
                return Ok(None);
            }
            Err(e) => {
                self.note(e);
                return Ok(None);
            }
        };
        let blob = BlobId::from_bytes(random()?);
        let (sha256, size) = self
            .link
            .upload_blob(round.fleet, round.clock, blob, &data)
            .await?;
        let mtime_ms = self
            .view
            .get(&id)
            .map_or(0, |n| i64::try_from(n.mtime_ns / 1_000_000).unwrap_or(0));
        Ok(Some(Content {
            blob,
            sha256,
            size,
            mtime_ms,
        }))
    }

    /// `upload` for a file above `MAX_INLINE`: through a working file, never whole in memory.
    async fn upload_stream(
        &mut self,
        id: FileId,
        size: u64,
        expect: Sha256,
        round: &Round<'_>,
    ) -> Result<Option<Content>, RuntimeError> {
        // An earlier attempt for this very content left its sealed copy and session: go on,
        // unless the item key moved on since (a revocation): then it is sealed again.
        let earlier = self
            .partial_up
            .remove(&(id, *expect.as_bytes()))
            .and_then(|p| {
                if p.sealed.epoch == self.link.epoch() {
                    Some(p)
                } else {
                    self.release(p.cipher);
                    None
                }
            });
        let mut pending = match earlier {
            Some(p) => p,
            None => match self.seal_for_upload(id, size, expect, round)? {
                Some(p) => p,
                None => return Ok(None),
            },
        };
        let sealed = (pending.sealed.cipher_len, pending.sealed.cipher_digest);
        let sent = self
            .link
            .send_sealed(
                round.clock,
                pending.blob,
                &mut pending.cipher,
                sealed,
                !pending.checked,
                &mut pending.progress,
            )
            .await;
        pending.checked = !matches!(sent, Ok(false));
        match sent {
            // The working file no longer holds what was sealed: seal again next round.
            Ok(false) => {
                self.release(pending.cipher);
                self.progress = true;
                Ok(None)
            }
            Ok(true) => {
                let Sending { blob, cipher, .. } = pending;
                let (sha256, size) = (pending.sealed.sha256, pending.sealed.size);
                self.release(cipher);
                let mtime_ms = self
                    .view
                    .get(&id)
                    .map_or(0, |n| i64::try_from(n.mtime_ns / 1_000_000).unwrap_or(0));
                Ok(Some(Content {
                    blob,
                    sha256,
                    size,
                    mtime_ms,
                }))
            }
            // Kept for the next attempt, which resumes where this one stopped.
            Err(e) if e.class() == ErrorClass::Retryable => {
                let tag = self.disk.scratch_tag(&pending.cipher);
                if let Some(Kept::Up { session, .. }) = self.kept.get_mut(&tag) {
                    *session = pending.progress.session.map(|s| *s.as_bytes());
                }
                self.partial_up.insert((id, *expect.as_bytes()), pending);
                Err(e)
            }
            Err(e) => {
                self.release(pending.cipher);
                Err(e)
            }
        }
    }

    /// Encrypts file `id` into a new working file; `None` when it no longer holds `expect`.
    fn seal_for_upload(
        &mut self,
        id: FileId,
        size: u64,
        expect: Sha256,
        round: &Round<'_>,
    ) -> Result<Option<Sending<D::Scratch>>, RuntimeError> {
        let (mut source, mut cipher) = match (self.disk.reader(id), self.disk.scratch()) {
            (Ok(r), Ok(c)) => (r, c),
            (Err(e), Ok(c)) => {
                self.release(c);
                self.note(e);
                return Ok(None);
            }
            (_, Err(e)) => {
                self.note(e);
                return Ok(None);
            }
        };
        if let Err(e) = self.keep(round, &cipher, Kept::Temp) {
            self.release(cipher);
            return Err(e);
        }
        let blob = BlobId::from_bytes(random()?);
        let sealed = self.link.seal_stream(
            round.fleet,
            Outgoing { blob, size, expect },
            &mut source,
            &mut cipher,
        );
        match sealed {
            Ok(Some(sealed)) => {
                let up = Kept::Up {
                    file: id,
                    expect: *expect.as_bytes(),
                    blob: *blob.as_bytes(),
                    sha256: *sealed.sha256.as_bytes(),
                    size: sealed.size,
                    cipher_len: sealed.cipher_len,
                    cipher_digest: *sealed.cipher_digest.as_bytes(),
                    epoch: sealed.epoch,
                    session: None,
                };
                // Recorded before the first byte leaves: a restart reopens the same session.
                if let Err(e) = self.keep(round, &cipher, up) {
                    self.release(cipher);
                    return Err(e);
                }
                Ok(Some(Sending {
                    blob,
                    cipher,
                    progress: Progress::default(),
                    sealed,
                    checked: true,
                }))
            }
            Ok(None) => {
                self.release(cipher);
                self.progress = true;
                Ok(None)
            }
            Err(e) => {
                self.release(cipher);
                Err(e)
            }
        }
    }

    /// Uploads under way that can no longer be used: the file changed or went.
    fn drop_stale_uploads(&mut self) {
        let stale_up: Vec<(FileId, [u8; 32])> = self
            .partial_up
            .keys()
            .filter(|(id, sha)| {
                self.hashes
                    .get(id)
                    .is_none_or(|(_, _, now)| now.as_bytes() != sha)
            })
            .copied()
            .collect();
        for key in stale_up {
            if let Some(p) = self.partial_up.remove(&key) {
                self.release(p.cipher);
            }
        }
    }

    /// Downloads under way of content nothing names any more. Run after the round's segments
    /// are applied: a failed round's events are read again first.
    fn drop_stale_downloads(&mut self) {
        let stale_down: Vec<[u8; 32]> = self
            .partial_down
            .keys()
            .filter(|blob| self.replica.blob_refs(&BlobId::from_bytes(**blob)) == 0)
            .copied()
            .collect();
        for blob in stale_down {
            if let Some(c) = self.partial_down.remove(&blob) {
                self.release(c);
            }
        }
    }

    /// Removes a working file; one that cannot be removed stays as a leftover the user is told
    /// about.
    fn release(&mut self, scratch: D::Scratch) {
        self.kept.remove(&self.disk.scratch_tag(&scratch));
        if let Err(e) = self.disk.drop_scratch(scratch) {
            self.findings.insert(e.code().to_owned());
        }
    }

    /// The content of `content`, uploaded by `owner`: in memory up to `MAX_INLINE`, else in a
    /// verified working file (the ciphertext file is released at once). `Ok(None)`: not exactly
    /// the signed content, never placed (A1).
    async fn fetch_content(
        &mut self,
        round: &Round<'_>,
        owner: DeviceId,
        content: &Content,
    ) -> Result<Option<Fetched<D::Scratch>>, RuntimeError> {
        let rejected = |e: &RuntimeError| e.class() == ErrorClass::Rejected;
        // A blob the hub freed after a newer version: the newer events come next round.
        let gone = |e: &RuntimeError| {
            *e == RuntimeError::Transfer(cpfs_transfer::TransferError::Channel(
                cpfs_channel::ChannelError::NotFound,
            ))
        };
        if content.size <= self.inline {
            return match self
                .link
                .fetch_blob(round.fleet, round.clock, owner, content)
                .await
            {
                Ok(data) => Ok(Some(Fetched::Memory(data))),
                Err(e) if gone(&e) => {
                    self.progress = true;
                    Ok(None)
                }
                Err(e) if rejected(&e) => {
                    self.findings.insert(e.code().to_owned());
                    Ok(None)
                }
                Err(e) => Err(e),
            };
        }
        // An earlier attempt may have fetched part of it: go on from there.
        let mut cipher = match self.partial_down.remove(content.blob.as_bytes()) {
            Some(c) => c,
            None => match self.disk.scratch() {
                Ok(c) => {
                    let down = Kept::Down {
                        blob: *content.blob.as_bytes(),
                    };
                    if let Err(e) = self.keep(round, &c, down) {
                        self.release(c);
                        return Err(e);
                    }
                    c
                }
                Err(e) => {
                    self.note(e);
                    return Ok(None);
                }
            },
        };
        let mut plain = match self.disk.scratch() {
            Ok(p) => p,
            Err(e) => {
                self.partial_down.insert(*content.blob.as_bytes(), cipher);
                self.note(e);
                return Ok(None);
            }
        };
        if let Err(e) = self.keep(round, &plain, Kept::Temp) {
            self.release(plain);
            self.partial_down.insert(*content.blob.as_bytes(), cipher);
            return Err(e);
        }
        let fetched = self
            .link
            .fetch_stream(
                round.fleet,
                round.clock,
                owner,
                content,
                &mut cipher,
                &mut plain,
            )
            .await;
        match fetched {
            Ok(()) => {
                self.release(cipher);
                Ok(Some(Fetched::Scratch(plain)))
            }
            Err(e) => {
                self.release(plain);
                if gone(&e) {
                    self.release(cipher);
                    self.progress = true;
                    Ok(None)
                } else if rejected(&e) {
                    // Not the signed content: what was fetched is useless, start over later.
                    self.release(cipher);
                    self.findings.insert(e.code().to_owned());
                    Ok(None)
                } else {
                    self.partial_down.insert(*content.blob.as_bytes(), cipher);
                    Err(e)
                }
            }
        }
    }

    async fn content_step(
        &mut self,
        entry: EntryId,
        canonical: Option<&EntryState>,
        step: ContentStep,
        round: &Round<'_>,
        proposals: &mut Vec<Proposal>,
    ) -> Result<(), RuntimeError> {
        let name_seq = self.synced.get(&entry).map_or(0, |s| s.name_seq);
        // A name this disk cannot hold is never fetched nor made: the entry stays out here and
        // the user is told, until the name changes at its source (ADR-006 §3).
        if matches!(step, ContentStep::Fetch { .. } | ContentStep::MakeDir)
            && !self.file_of.contains_key(&entry)
            && canonical.is_some_and(|state| !self.holdable(state))
        {
            self.findings.insert(UNREPRESENTABLE.to_owned());
            return Ok(());
        }
        self.progress |= !matches!(step, ContentStep::None | ContentStep::Wait);
        match step {
            ContentStep::None | ContentStep::Wait | ContentStep::Remove { .. } => {}
            ContentStep::ProposeEdit {
                sha256,
                base_content,
                base_exist,
            } => {
                let Some(id) = self.file_of.get(&entry).copied() else {
                    return Ok(());
                };
                if let Some(content) = self.upload(id, sha256, round).await? {
                    let op = Op::Edit { content };
                    proposals.push(self.proposal(
                        entry,
                        op,
                        (base_content, base_exist, name_seq),
                    )?);
                }
            }
            ContentStep::ProposeDelete {
                base_content,
                base_exist,
            } => {
                proposals.push(self.proposal(
                    entry,
                    Op::Delete,
                    (base_content, base_exist, name_seq),
                )?);
            }
            ContentStep::Fetch { content, expect } => {
                let Some(state) = canonical else {
                    return Ok(());
                };
                let Some(mut fetched) = self
                    .fetch_content(round, state.ver_content.by, &content)
                    .await?
                else {
                    return Ok(());
                };
                let size = content.size;
                match self.file_of.get(&entry).copied() {
                    Some(id) => {
                        let on_disk = self.hashes.get(&id).map(|(_, _, sha)| *sha);
                        if let (Some(expect), true) = (expect, on_disk == expect) {
                            let replaced =
                                self.disk
                                    .replace(id, expect, &mut fetched.reader(), round.now);
                            match replaced {
                                Ok(Some(new)) => {
                                    let node = self.view_remove(id);
                                    self.hashes.remove(&id);
                                    if let Some(mut node) = node {
                                        node.size = size;
                                        node.mtime_ns = -1;
                                        self.view_insert(new, node);
                                    }
                                    self.hashes.insert(new, (size, -1, content.sha256));
                                    self.map(new, entry);
                                    // ADR-003 §7: an editor may still hold the old text; for 10
                                    // minutes a save from it is based on the version before.
                                    if let Some(s) = self.synced.get_mut(&entry) {
                                        s.replaced(state);
                                        self.dirty.insert(entry);
                                    }
                                    self.held_until.insert(entry, round.held_until);
                                }
                                // The user's version stays; reconcile proposes it next round.
                                Ok(None) => self.progress = true,
                                Err(e) => self.note(e),
                            }
                        }
                    }
                    None => self.place(entry, state, Some((&mut fetched.reader(), size))),
                }
                if let Fetched::Scratch(plain) = fetched {
                    self.release(plain);
                }
            }
            ContentStep::MakeDir => {
                let Some(state) = canonical else {
                    return Ok(());
                };
                if !self.file_of.contains_key(&entry) {
                    self.place(entry, state, None);
                } else {
                    self.take_content(entry, state);
                }
            }
            ContentStep::Adopt => {
                if let Some(state) = canonical {
                    self.take_content(entry, state);
                }
            }
        }
        Ok(())
    }

    /// Creates the entry at its canonical place; waits while the parent is missing or the name
    /// is taken by something that is not moving away.
    fn place(
        &mut self,
        entry: EntryId,
        state: &EntryState,
        data: Option<(&mut dyn std::io::Read, u64)>,
    ) {
        let Some(parent) = self.dir_file(state.parent) else {
            return;
        };
        if let Some(occupant) = self.occupant(parent, &state.name, None) {
            self.evict(parent, occupant);
        }
        let size = data.as_ref().map(|(_, size)| *size);
        let created = match data {
            None => self.disk.create_dir(parent, &state.name),
            Some((d, _)) => self.disk.create_file(parent, &state.name, d),
        };
        match created {
            Ok(id) => {
                // The time the file got as written: the next scan need not read it again (P3).
                let mtime = self.disk.written_mtime(id).unwrap_or(-1);
                self.view_insert(
                    id,
                    Node {
                        parent,
                        name: state.name.clone(),
                        dir: size.is_none(),
                        size: size.unwrap_or(0),
                        mtime_ns: mtime,
                    },
                );
                if let (Some(size), Some(content)) = (size, state.content) {
                    self.hashes.insert(id, (size, mtime, content.sha256));
                }
                self.map(id, entry);
                self.set_synced(entry, Some(Synced::of(state)));
            }
            Err(e) => self.note(e),
        }
    }

    /// Entries at a temporary name go back to their place once it is free.
    fn unstage(&mut self) {
        let staged: Vec<(FileId, (Option<FileId>, Name))> =
            self.staged.iter().map(|(i, p)| (*i, p.clone())).collect();
        for (id, (parent, name)) in staged {
            let gone = !self.view.contains_key(&id);
            let back = !gone
                && self.lookup(parent, name.as_str()).is_none()
                && self.rename(id, parent, name);
            if gone || back {
                self.staged.remove(&id);
            } else {
                self.progress = true;
            }
        }
    }

    /// Frees the place `occupant` holds in `parent` when the canonical state moved its entry
    /// elsewhere or deleted it: it goes to a temporary name until its own step runs (ADR-003
    /// §5.2).
    fn evict(&mut self, parent: Option<FileId>, occupant: FileId) {
        let Some(entry) = self.entry_of.get(&occupant).copied() else {
            return;
        };
        let moving = self.replica.entry(&entry).is_some_and(|state| {
            state.status != Status::Live
                || self.dir_file(state.parent) != Some(parent)
                || self.lookup(parent, state.name.as_str()) != Some(occupant)
        });
        if !moving || self.staged.contains_key(&occupant) {
            return;
        }
        let Some(node) = self.view.get(&occupant).cloned() else {
            return;
        };
        let suffix: [u8; 6] = random().unwrap_or([0; 6]);
        let hex: String = suffix.iter().map(|b| format!("{b:02x}")).collect();
        // The real name rides along when it fits: a device that loses its index meanwhile can
        // still give the entry back its name (R3).
        let named = Name::parse(&format!("{ASIDE_PREFIX}{hex}-{}", node.name.as_str()))
            .ok()
            .filter(|n| self.disk.holds(n));
        let Some(aside) = named.or_else(|| Name::parse(&format!("{ASIDE_PREFIX}{hex}")).ok())
        else {
            return;
        };
        if self.rename(occupant, parent, aside) {
            self.staged.insert(occupant, (node.parent, node.name));
        }
    }

    fn remove(&mut self, entry: EntryId, expect: Option<Sha256>, now: CivilDateTime) {
        let Some(id) = self.file_of.get(&entry).copied() else {
            return;
        };
        let Some(node) = self.view.get(&id).cloned() else {
            return;
        };
        let on_disk = if node.dir {
            None
        } else {
            self.hashes.get(&id).map(|(_, _, s)| *s)
        };
        if on_disk != expect {
            return;
        }
        // A directory goes only once the scan shows nothing in it: its children went first, and
        // one still there holds a version the user changed (proposed as such) or is not deleted
        // (ADR-003 §2). What the scan leaves out (ignored names, temp files) keeps it until the
        // disk's own check lets it go, which is reported.
        let inside = self.subtree(id);
        if inside.len() > 1 {
            return;
        }
        if let Err(e) = self.disk.trash(id, expect, now) {
            self.note(e);
            return;
        }
        self.progress = true;
        for gone in inside {
            self.view_remove(gone);
            self.hashes.remove(&gone);
            if let Some(gone_entry) = self.entry_of.get(&gone).copied() {
                self.unmap(gone_entry);
                if let Some(state) = self.replica.entry(&gone_entry).cloned() {
                    self.take_content(gone_entry, &state);
                }
            }
        }
    }

    fn name_step(
        &mut self,
        entry: EntryId,
        canonical: Option<&EntryState>,
        step: NameStep,
        proposals: &mut Vec<Proposal>,
    ) -> Result<(), RuntimeError> {
        // Renamed at its source to a name this disk cannot hold: the entry stays here at the
        // name it had, out of sync, until the name changes again (ADR-006 §3).
        if matches!(step, NameStep::Relocate { .. }) && canonical.is_some_and(|s| !self.holdable(s))
        {
            self.findings.insert(UNREPRESENTABLE.to_owned());
            return Ok(());
        }
        self.progress |= !matches!(step, NameStep::None | NameStep::Wait);
        match step {
            NameStep::None | NameStep::Wait => {}
            NameStep::ProposeMove {
                parent,
                name,
                base_name,
            } => {
                let (c, e) = self
                    .synced
                    .get(&entry)
                    .map_or((0, 0), |s| (s.content_seq, s.exist_seq));
                proposals.push(self.proposal(
                    entry,
                    Op::Move { parent, name },
                    (c, e, base_name),
                )?);
            }
            NameStep::Relocate { parent, name } => {
                let (Some(id), Some(dir)) =
                    (self.file_of.get(&entry).copied(), self.dir_file(parent))
                else {
                    return Ok(());
                };
                if let Some(occupant) = self.occupant(dir, &name, Some(id)) {
                    self.evict(dir, occupant);
                }
                if self.rename(id, dir, name) {
                    self.staged.remove(&id);
                    if let Some(state) = canonical {
                        self.take_name(entry, state);
                    }
                }
            }
            NameStep::Adopt => {
                if let Some(state) = canonical {
                    self.take_name(entry, state);
                }
            }
        }
        Ok(())
    }

    /// Items on disk that no entry maps yet: `create`, parents first, once the parent's entry is
    /// known canonically or created in the same round.
    async fn new_items(&mut self, round: &Round<'_>) -> Result<Vec<Proposal>, RuntimeError> {
        let mut proposals = Vec::new();
        let mut queue: Vec<Option<FileId>> = vec![None];
        let mut round_dirs = BTreeSet::new();
        while let Some(dir) = queue.pop() {
            let children: Vec<(FileId, Node)> = self
                .children_of(dir)
                .into_iter()
                .filter_map(|id| self.view.get(&id).map(|n| (id, n.clone())))
                .collect();
            for (id, node) in children {
                if self.entry_of.contains_key(&id) {
                    if node.dir {
                        queue.push(Some(id));
                    }
                    continue;
                }
                // Only sync moves entries to such a name, and it knows them: an unknown one is a
                // leftover for the user, never a new item to send everywhere. One whose content
                // another file of this folder holds for its entry (the index was lost while it
                // was aside, R3) is a copy: it goes to the trash, kept there (I2).
                if node.name.as_str().starts_with(ASIDE_PREFIX) {
                    if let Some(hash) = self.held_elsewhere(dir, id, &node) {
                        match self.disk.trash(id, Some(hash), round.now) {
                            Ok(()) => {
                                self.view_remove(id);
                                self.progress = true;
                                continue;
                            }
                            Err(e) => self.note(e),
                        }
                    }
                    // Otherwise it takes back the name it had (or one beside it) and is a file of
                    // this device like any other.
                    if let Some(name) = self.recovered_name(dir, &node)
                        && self.rename(id, dir, name)
                    {
                        self.progress = true;
                        continue;
                    }
                    self.findings.insert(LEFT_ASIDE.to_owned());
                    continue;
                }
                let parent = match dir {
                    None => None,
                    Some(d) => match self.entry_of.get(&d).copied() {
                        Some(p) if self.replica.entry(&p).is_some() || round_dirs.contains(&p) => {
                            Some(p)
                        }
                        _ => continue,
                    },
                };
                let synced = &self.synced;
                let unseen = unseen(&self.replica, parent, &node.name, |e| synced.get(&e));
                let entry = EntryId::from_bytes(random()?);
                let (kind, content) = if node.dir {
                    (EntryKind::Dir, None)
                } else {
                    let Some((_, _, sha)) = self.hashes.get(&id).copied() else {
                        continue;
                    };
                    match self.upload(id, sha, round).await? {
                        Some(content) => (EntryKind::File, Some(content)),
                        None => continue,
                    }
                };
                let op = Op::Create {
                    parent,
                    name: node.name.clone(),
                    kind,
                    content,
                    unseen,
                };
                proposals.push(self.proposal(entry, op, (0, 0, 0))?);
                self.map(id, entry);
                if node.dir {
                    round_dirs.insert(entry);
                    queue.push(Some(id));
                }
            }
        }
        Ok(proposals)
    }
}

fn encode_hashes(hashes: &BTreeMap<FileId, (u64, i128, Sha256)>) -> Vec<u8> {
    let mut out = vec![HASHES_VERSION];
    for (id, (size, mtime, sha)) in hashes.iter().filter(|(_, (_, m, _))| *m >= 0) {
        out.extend(id.dev.to_be_bytes());
        out.extend(id.ino.to_be_bytes());
        out.extend(size.to_be_bytes());
        out.extend(mtime.to_be_bytes());
        out.extend(sha.as_bytes());
    }
    out
}

fn decode_hashes(bytes: &[u8]) -> Option<BTreeMap<FileId, (u64, i128, Sha256)>> {
    let (&version, rest) = bytes.split_first()?;
    if version != HASHES_VERSION || rest.len() % HASH_RECORD != 0 {
        return None;
    }
    let mut out = BTreeMap::new();
    for record in rest.chunks(HASH_RECORD) {
        let (dev, record) = record.split_first_chunk::<8>()?;
        let (ino, record) = record.split_first_chunk::<8>()?;
        let (size, record) = record.split_first_chunk::<8>()?;
        let (mtime, record) = record.split_first_chunk::<16>()?;
        let sha: [u8; 32] = record.try_into().ok()?;
        let id = FileId {
            dev: u64::from_be_bytes(*dev),
            ino: u64::from_be_bytes(*ino),
        };
        let entry = (
            u64::from_be_bytes(*size),
            i128::from_be_bytes(*mtime),
            Sha256::from_bytes(sha),
        );
        out.insert(id, entry);
    }
    Some(out)
}

/// `leaf`, then "stem (khôi phục).ext", "stem (khôi phục 2).ext"…
fn recovered(leaf: &str, attempt: u32) -> String {
    if attempt == 0 {
        return leaf.to_owned();
    }
    let (stem, ext) = match leaf.rfind('.') {
        Some(dot) if dot > 0 => leaf.split_at(dot),
        _ => (leaf, ""),
    };
    let tag = if attempt == 1 {
        "khôi phục".to_owned()
    } else {
        format!("khôi phục {attempt}")
    };
    format!("{stem} ({tag}){ext}")
}

fn disk_error(e: DiskError) -> RuntimeError {
    RuntimeError::Disk(e)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_survive_a_restart_and_a_damaged_record_is_dropped() {
        let mut hashes = BTreeMap::new();
        hashes.insert(
            FileId { dev: 1, ino: 2 },
            (3, 4_000_000_005, Sha256::from_bytes([6; 32])),
        );
        hashes.insert(
            FileId { dev: 1, ino: 9 },
            (0, -1, Sha256::from_bytes([7; 32])),
        );
        let bytes = encode_hashes(&hashes);
        // The placeholder of a file sync just wrote is not kept.
        assert_eq!(bytes.len(), 1 + HASH_RECORD);
        let back = decode_hashes(&bytes).unwrap();
        assert_eq!(back.len(), 1);
        assert_eq!(
            back.get(&FileId { dev: 1, ino: 2 }),
            hashes.get(&FileId { dev: 1, ino: 2 })
        );
        assert!(decode_hashes(&bytes[..bytes.len() - 1]).is_none());
        assert!(decode_hashes(&[2]).is_none());
        assert!(decode_hashes(&[]).is_none());
        assert_eq!(decode_hashes(&[HASHES_VERSION]).unwrap().len(), 0);
    }

    #[test]
    fn the_record_of_working_files_reads_back_and_refuses_anything_else() {
        let mut kept = BTreeMap::new();
        kept.insert(b"t1".to_vec(), Kept::Temp);
        kept.insert(
            b"t2".to_vec(),
            Kept::Up {
                file: FileId { dev: 3, ino: 9 },
                expect: [1; 32],
                blob: [2; 32],
                sha256: [3; 32],
                size: 4_000_000,
                cipher_len: 4_000_500,
                cipher_digest: [9; 32],
                epoch: 2,
                session: Some([4; 16]),
            },
        );
        kept.insert(
            b"t3".to_vec(),
            Kept::Up {
                file: FileId { dev: 3, ino: 10 },
                expect: [5; 32],
                blob: [6; 32],
                sha256: [7; 32],
                size: 1,
                cipher_len: 60,
                cipher_digest: [10; 32],
                epoch: 1,
                session: None,
            },
        );
        kept.insert(b"t4".to_vec(), Kept::Down { blob: [8; 32] });
        let bytes = encode_kept(&kept);
        assert_eq!(decode_kept(&bytes), Some(kept));
        assert_eq!(decode_kept(&[KEPT_VERSION]), Some(BTreeMap::new()));
        // A record of the first version is not read as this one.
        assert_eq!(decode_kept(&[1]), None);
        assert_eq!(decode_kept(&[]), None);
        assert_eq!(decode_kept(&[3]), None);
        assert_eq!(decode_kept(&[KEPT_VERSION, 0, 1, b'x', 9]), None);
        assert_eq!(decode_kept(&bytes[..bytes.len() - 1]), None);
    }
}
