//! In-memory depot with the semantics of SPEC-channel CH3, for tests and `sim-harness`. Each
//! device gets its own handle on the shared state; faults can be injected before or after an
//! operation takes effect (a response lost after commit).
use crate::{
    CHUNK_GRANULARITY, ChangePage, Channel, ChannelError, Created, Fetched, Opened, SessionId,
    proto::{
        ByteRange, Change, ChangeOp, Digest, Entry, MAX_OBJECT, MAX_PAGE, MAX_SMALL_OBJECT,
        ObjectName, Prefix,
    },
};
use cpfs_core_types::DeviceId;
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    future::Future,
    sync::{Arc, Mutex},
};

/// Open sessions one device may hold (SPEC-channel CH4).
pub const MAX_SESSIONS_PER_DEVICE: usize = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    Create,
    OpenUpload,
    PutChunk,
    UploadOffset,
    CommitUpload,
    Get,
    List,
    Changes,
    Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    /// Fails without any effect.
    Before(ChannelError),
    /// Takes effect, then the response is lost.
    After(ChannelError),
}

struct Object {
    bytes: Vec<u8>,
    digest: Digest,
    seq: u64,
    creator: DeviceId,
}

struct Session {
    name: ObjectName,
    size: u64,
    digest: Digest,
    owner: DeviceId,
    data: Vec<u8>,
}

struct State {
    root: DeviceId,
    objects: BTreeMap<ObjectName, Object>,
    /// Every name ever published, live or deleted: names are never reused.
    used: BTreeSet<ObjectName>,
    sessions: BTreeMap<SessionId, Session>,
    feed: Vec<Change>,
    next_session: u64,
    /// Device, operation, matching operations still to let through, fault.
    faults: VecDeque<(DeviceId, Op, usize, Fault)>,
    /// Bytes returned by `get`, per device: shows what a resumed download did not fetch again.
    served: BTreeMap<[u8; 32], u64>,
    /// Bytes accepted by `put_chunk`, per device: shows what a resumed upload did not send again.
    received: BTreeMap<[u8; 32], u64>,
}

/// The shared depot. `handle(device)` gives one device's view.
#[derive(Clone)]
pub struct MemoryDepot(Arc<Mutex<State>>);

/// One device's connection to a [`MemoryDepot`].
#[derive(Clone)]
pub struct MemoryChannel {
    depot: MemoryDepot,
    device: DeviceId,
}

impl MemoryDepot {
    /// `root` is the trust root: it may delete any object (ADR-009 §3).
    pub fn new(root: DeviceId) -> Self {
        Self(Arc::new(Mutex::new(State {
            root,
            objects: BTreeMap::new(),
            used: BTreeSet::new(),
            sessions: BTreeMap::new(),
            feed: Vec::new(),
            next_session: 0,
            faults: VecDeque::new(),
            served: BTreeMap::new(),
            received: BTreeMap::new(),
        })))
    }
    pub fn handle(&self, device: DeviceId) -> MemoryChannel {
        MemoryChannel {
            depot: self.clone(),
            device,
        }
    }
    /// The next `op` by `device` fails this way, once.
    pub fn inject(&self, device: DeviceId, op: Op, fault: Fault) {
        self.inject_nth(device, op, 0, fault);
    }
    /// Like `inject`, after `skip` matching operations went through.
    pub fn inject_nth(&self, device: DeviceId, op: Op, skip: usize, fault: Fault) {
        self.with(|s| s.faults.push_back((device, op, skip, fault)));
    }
    /// Bytes `device` sent with `put_chunk` that were stored.
    pub fn received(&self, device: DeviceId) -> u64 {
        self.with(|s| s.received.get(device.as_bytes()).copied().unwrap_or(0))
    }
    /// Bytes `device` received from `get` so far.
    pub fn served(&self, device: DeviceId) -> u64 {
        self.with(|s| s.served.get(device.as_bytes()).copied().unwrap_or(0))
    }
    /// Upload sessions `device` has open.
    pub fn open_sessions(&self, device: DeviceId) -> usize {
        self.with(|s| s.sessions.values().filter(|x| x.owner == device).count())
    }
    /// Bytes stored in published objects.
    pub fn stored_bytes(&self) -> u64 {
        self.with(|s| s.objects.values().map(|o| o.bytes.len() as u64).sum())
    }
    fn with<T>(&self, f: impl FnOnce(&mut State) -> T) -> T {
        let mut state = match self.0.lock() {
            Ok(state) => state,
            Err(poisoned) => poisoned.into_inner(),
        };
        f(&mut state)
    }
}

impl State {
    fn publish(
        &mut self,
        name: &ObjectName,
        bytes: Vec<u8>,
        digest: Digest,
        creator: DeviceId,
    ) -> Created {
        let seq = self.feed.len() as u64 + 1;
        let entry = Entry {
            name: name.clone(),
            size: bytes.len() as u64,
            digest,
            seq,
            creator,
        };
        self.feed.push(Change {
            seq,
            op: ChangeOp::Created,
            entry,
        });
        self.objects.insert(
            name.clone(),
            Object {
                bytes,
                digest,
                seq,
                creator,
            },
        );
        self.used.insert(name.clone());
        Created { seq, fresh: true }
    }

    /// The outcome when `name` is already used: the same digest is a retry, anything else is
    /// taken (a deleted name stays taken).
    fn existing(&self, name: &ObjectName, digest: Digest) -> Option<Result<Created, ChannelError>> {
        match self.objects.get(name) {
            Some(o) if o.digest == digest => Some(Ok(Created {
                seq: o.seq,
                fresh: false,
            })),
            Some(_) => Some(Err(ChannelError::AlreadyExists)),
            None if self.used.contains(name) => Some(Err(ChannelError::AlreadyExists)),
            None => None,
        }
    }

    fn session(&mut self, id: SessionId, device: DeviceId) -> Result<&mut Session, ChannelError> {
        let session = self.sessions.get_mut(&id).ok_or(ChannelError::NotFound)?;
        if session.owner != device {
            return Err(ChannelError::Forbidden);
        }
        Ok(session)
    }

    fn create(
        &mut self,
        device: DeviceId,
        name: &ObjectName,
        bytes: &[u8],
    ) -> Result<Created, ChannelError> {
        if bytes.len() > MAX_SMALL_OBJECT {
            return Err(ChannelError::TooLarge);
        }
        let digest = Digest::of(bytes);
        if let Some(outcome) = self.existing(name, digest) {
            return outcome;
        }
        Ok(self.publish(name, bytes.to_vec(), digest, device))
    }

    fn open_upload(
        &mut self,
        device: DeviceId,
        name: &ObjectName,
        size: u64,
        digest: Digest,
    ) -> Result<Opened, ChannelError> {
        if size > MAX_OBJECT {
            return Err(ChannelError::TooLarge);
        }
        if let Some(outcome) = self.existing(name, digest) {
            return outcome.map(Opened::Present);
        }
        // The same upload asked again: its open session (SPEC-channel CH3).
        if let Some(id) = self.sessions.iter().find_map(|(id, s)| {
            (s.owner == device && s.name == *name && s.size == size && s.digest == digest)
                .then_some(*id)
        }) {
            return Ok(Opened::Session(id));
        }
        // An earlier attempt under this name with other bytes is abandoned; at the limit the
        // device's oldest session goes (SPEC-channel CH3).
        self.sessions
            .retain(|_, s| !(s.owner == device && s.name == *name));
        if self.sessions.values().filter(|s| s.owner == device).count() >= MAX_SESSIONS_PER_DEVICE
            && let Some(oldest) = self
                .sessions
                .iter()
                .find_map(|(id, s)| (s.owner == device).then_some(*id))
        {
            self.sessions.remove(&oldest);
        }
        self.next_session += 1;
        let mut id = [0; 16];
        id[8..].copy_from_slice(&self.next_session.to_be_bytes());
        let id = SessionId::from_bytes(id);
        self.sessions.insert(
            id,
            Session {
                name: name.clone(),
                size,
                digest,
                owner: device,
                data: Vec::new(),
            },
        );
        Ok(Opened::Session(id))
    }

    fn put_chunk(
        &mut self,
        device: DeviceId,
        id: SessionId,
        offset: u64,
        chunk: &[u8],
    ) -> Result<u64, ChannelError> {
        let session = self.session(id, device)?;
        let have = session.data.len() as u64;
        if offset != have {
            return Ok(have);
        }
        let end = have + chunk.len() as u64;
        if end > session.size {
            return Err(ChannelError::Limit);
        }
        // Only the last chunk may be smaller than the granularity (SPEC-channel CH3).
        if end < session.size && (chunk.len() as u64) < CHUNK_GRANULARITY {
            return Err(ChannelError::Limit);
        }
        session.data.extend_from_slice(chunk);
        Ok(session.data.len() as u64)
    }

    fn commit(&mut self, device: DeviceId, id: SessionId) -> Result<Created, ChannelError> {
        let session = self.session(id, device)?;
        if session.data.len() as u64 != session.size {
            return Err(ChannelError::Conflict);
        }
        let Some(session) = self.sessions.remove(&id) else {
            return Err(ChannelError::NotFound);
        };
        if Digest::of(&session.data) != session.digest {
            return Err(ChannelError::Conflict);
        }
        if let Some(outcome) = self.existing(&session.name, session.digest) {
            return outcome;
        }
        Ok(self.publish(&session.name, session.data, session.digest, device))
    }

    fn get(&self, name: &ObjectName, range: Option<ByteRange>) -> Result<Fetched, ChannelError> {
        let o = self.objects.get(name).ok_or(ChannelError::NotFound)?;
        let size = o.bytes.len() as u64;
        let bytes = match range {
            None => o.bytes.clone(),
            Some(r) if r.start >= size => return Err(ChannelError::RangeNotSatisfiable),
            Some(r) => {
                let end = r.end.min(size - 1);
                o.bytes[r.start as usize..=end as usize].to_vec()
            }
        };
        Ok(Fetched {
            bytes,
            digest: o.digest,
            size,
        })
    }

    fn list(&self, prefix: &Prefix, after: Option<&ObjectName>) -> Vec<Entry> {
        self.objects
            .iter()
            .filter(|(name, _)| name.starts_with(prefix) && after.is_none_or(|a| *name > a))
            .take(MAX_PAGE)
            .map(|(name, o)| Entry {
                name: name.clone(),
                size: o.bytes.len() as u64,
                digest: o.digest,
                seq: o.seq,
                creator: o.creator,
            })
            .collect()
    }

    fn changes(&self, after: u64, limit: usize) -> ChangePage {
        let start = usize::try_from(after)
            .unwrap_or(usize::MAX)
            .min(self.feed.len());
        ChangePage {
            changes: self.feed[start..]
                .iter()
                .take(limit.clamp(1, MAX_PAGE))
                .cloned()
                .collect(),
            head: self.feed.len() as u64,
        }
    }

    fn delete(
        &mut self,
        device: DeviceId,
        name: &ObjectName,
        digest: Digest,
    ) -> Result<(), ChannelError> {
        let o = self.objects.get(name).ok_or(ChannelError::NotFound)?;
        if o.digest != digest {
            return Err(ChannelError::Conflict);
        }
        if o.creator != device && device != self.root {
            return Err(ChannelError::Forbidden);
        }
        let entry = Entry {
            name: name.clone(),
            size: o.bytes.len() as u64,
            digest: o.digest,
            seq: o.seq,
            creator: o.creator,
        };
        self.objects.remove(name);
        let seq = self.feed.len() as u64 + 1;
        self.feed.push(Change {
            seq,
            op: ChangeOp::Deleted,
            entry,
        });
        Ok(())
    }
}

impl MemoryChannel {
    fn run<T>(
        &self,
        op: Op,
        f: impl FnOnce(&mut State, DeviceId) -> Result<T, ChannelError>,
    ) -> Result<T, ChannelError> {
        let device = self.device;
        self.depot.with(|state| {
            let at = state
                .faults
                .iter()
                .position(|(d, o, _, _)| *d == device && *o == op);
            let fault = match at {
                Some(i) if state.faults[i].2 > 0 => {
                    state.faults[i].2 -= 1;
                    None
                }
                Some(i) => state.faults.remove(i).map(|(_, _, _, fault)| fault),
                None => None,
            };
            match fault {
                Some(Fault::Before(error)) => Err(error),
                Some(Fault::After(error)) => f(state, device).and(Err(error)),
                None => f(state, device),
            }
        })
    }
}

impl Channel for MemoryChannel {
    fn create(
        &self,
        name: &ObjectName,
        bytes: &[u8],
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send {
        let result = self.run(Op::Create, |s, d| s.create(d, name, bytes));
        async move { result }
    }
    fn open_upload(
        &self,
        name: &ObjectName,
        size: u64,
        digest: Digest,
    ) -> impl Future<Output = Result<Opened, ChannelError>> + Send {
        let result = self.run(Op::OpenUpload, |s, d| s.open_upload(d, name, size, digest));
        async move { result }
    }
    fn put_chunk(
        &self,
        session: SessionId,
        offset: u64,
        chunk: &[u8],
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send {
        let result = self.run(Op::PutChunk, |s, d| {
            let before = s.sessions.get(&session).map_or(0, |x| x.data.len() as u64);
            let after = s.put_chunk(d, session, offset, chunk)?;
            *s.received.entry(*d.as_bytes()).or_insert(0) += after.saturating_sub(before);
            Ok(after)
        });
        async move { result }
    }
    fn upload_offset(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send {
        let result = self.run(Op::UploadOffset, |s, d| {
            s.session(session, d).map(|x| x.data.len() as u64)
        });
        async move { result }
    }
    fn commit_upload(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send {
        let result = self.run(Op::CommitUpload, |s, d| s.commit(d, session));
        async move { result }
    }
    fn get(
        &self,
        name: &ObjectName,
        range: Option<ByteRange>,
    ) -> impl Future<Output = Result<Fetched, ChannelError>> + Send {
        let result = self.run(Op::Get, |s, d| {
            let fetched = s.get(name, range)?;
            *s.served.entry(*d.as_bytes()).or_insert(0) += fetched.bytes.len() as u64;
            Ok(fetched)
        });
        async move { result }
    }
    fn list(
        &self,
        prefix: &Prefix,
        after: Option<&ObjectName>,
    ) -> impl Future<Output = Result<Vec<Entry>, ChannelError>> + Send {
        let result = self.run(Op::List, |s, _| Ok(s.list(prefix, after)));
        async move { result }
    }
    fn changes(
        &self,
        after: u64,
        limit: usize,
    ) -> impl Future<Output = Result<ChangePage, ChannelError>> + Send {
        let result = self.run(Op::Changes, |s, _| Ok(s.changes(after, limit)));
        async move { result }
    }
    fn delete(
        &self,
        name: &ObjectName,
        digest: Digest,
    ) -> impl Future<Output = Result<(), ChannelError>> + Send {
        let result = self.run(Op::Delete, |s, d| s.delete(d, name, digest));
        async move { result }
    }
}
