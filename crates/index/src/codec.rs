//! Canonical bytes of proposals and batches: what a member's outbox freezes before the first
//! send (ADR-008 §2) and what travels, encrypted, to the hub. Big-endian, length-prefixed,
//! bounded; decoding consumes every byte or fails, and never panics on any input.
use crate::{
    Batch, BatchId, BlobId, Content, EntryId, EntryKind, EntryState, Event, MAX_SEQ, Mark,
    ModelError, Op, Proposal, ProposalId, RejectCode, Seq, Sha256, Status,
};
use cpfs_core_types::DeviceId;
use cpfs_path_model::Name;

const MAGIC: &[u8; 4] = b"CPP1";
const SEGMENT_MAGIC: &[u8; 4] = b"CPS1";
/// Events in one log segment.
pub const MAX_SEGMENT_EVENTS: usize = 4096;
/// Proposals in one batch.
pub const MAX_PROPOSALS: usize = 4096;
/// Entries named in one create's `unseen` list.
pub const MAX_UNSEEN: usize = 1024;
const MAX_NAME_BYTES: usize = 1024;

struct Writer(Vec<u8>);

impl Writer {
    fn bytes(&mut self, b: &[u8]) {
        self.0.extend_from_slice(b);
    }
    fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    fn u16(&mut self, v: u16) {
        self.bytes(&v.to_be_bytes());
    }
    fn u64(&mut self, v: u64) {
        self.bytes(&v.to_be_bytes());
    }
    fn parent(&mut self, p: Option<EntryId>) {
        match p {
            None => self.u8(0),
            Some(id) => {
                self.u8(1);
                self.bytes(id.as_bytes());
            }
        }
    }
    fn name(&mut self, n: &Name) -> Result<(), ModelError> {
        let len = u16::try_from(n.as_str().len()).map_err(|_| ModelError::Invariant)?;
        self.u16(len);
        self.bytes(n.as_str().as_bytes());
        Ok(())
    }
    fn content(&mut self, c: &Content) {
        self.bytes(c.blob.as_bytes());
        self.bytes(c.sha256.as_bytes());
        self.u64(c.size);
        self.bytes(&c.mtime_ms.to_be_bytes());
    }
}

struct Reader<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], ModelError> {
        let end = self.at.checked_add(n).ok_or(ModelError::Invariant)?;
        let out = self.bytes.get(self.at..end).ok_or(ModelError::Invariant)?;
        self.at = end;
        Ok(out)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N], ModelError> {
        self.take(N)?.try_into().map_err(|_| ModelError::Invariant)
    }
    fn u8(&mut self) -> Result<u8, ModelError> {
        Ok(self.array::<1>()?[0])
    }
    fn u16(&mut self) -> Result<u16, ModelError> {
        Ok(u16::from_be_bytes(self.array()?))
    }
    fn u64(&mut self) -> Result<u64, ModelError> {
        Ok(u64::from_be_bytes(self.array()?))
    }
    /// A base or applied seq: 0 (never seen) up to the last valid seq.
    fn seq(&mut self) -> Result<u64, ModelError> {
        let v = self.u64()?;
        if v > MAX_SEQ {
            return Err(ModelError::Sequence);
        }
        Ok(v)
    }
    fn parent(&mut self) -> Result<Option<EntryId>, ModelError> {
        match self.u8()? {
            0 => Ok(None),
            1 => Ok(Some(EntryId::from_bytes(self.array()?))),
            _ => Err(ModelError::Invariant),
        }
    }
    fn name(&mut self) -> Result<Name, ModelError> {
        let len = usize::from(self.u16()?);
        if len > MAX_NAME_BYTES {
            return Err(ModelError::Invariant);
        }
        let text = std::str::from_utf8(self.take(len)?).map_err(|_| ModelError::Invariant)?;
        Name::parse(text).map_err(|_| ModelError::Invariant)
    }
    fn content(&mut self) -> Result<Content, ModelError> {
        Ok(Content {
            blob: BlobId::from_bytes(self.array()?),
            sha256: Sha256::from_bytes(self.array()?),
            size: self.u64()?,
            mtime_ms: i64::from_be_bytes(self.array()?),
        })
    }
    fn done(&self) -> Result<(), ModelError> {
        if self.at == self.bytes.len() {
            Ok(())
        } else {
            Err(ModelError::Invariant)
        }
    }
}

fn write_proposal(w: &mut Writer, p: &Proposal) -> Result<(), ModelError> {
    w.bytes(p.id.as_bytes());
    w.bytes(p.entry.as_bytes());
    w.u64(p.base_content);
    w.u64(p.base_exist);
    w.u64(p.base_name);
    match &p.op {
        Op::Create {
            parent,
            name,
            kind,
            content,
            unseen,
        } => {
            w.u8(1);
            w.parent(*parent);
            w.name(name)?;
            w.u8(match kind {
                EntryKind::File => 1,
                EntryKind::Dir => 2,
            });
            match content {
                None => w.u8(0),
                Some(c) => {
                    w.u8(1);
                    w.content(c);
                }
            }
            if unseen.len() > MAX_UNSEEN {
                return Err(ModelError::Invariant);
            }
            w.u16(u16::try_from(unseen.len()).map_err(|_| ModelError::Invariant)?);
            for id in unseen {
                w.bytes(id.as_bytes());
            }
        }
        Op::Edit { content } => {
            w.u8(2);
            w.content(content);
        }
        Op::Move { parent, name } => {
            w.u8(3);
            w.parent(*parent);
            w.name(name)?;
        }
        Op::Delete => w.u8(4),
        Op::Purge => w.u8(5),
    }
    Ok(())
}

fn read_proposal(r: &mut Reader<'_>) -> Result<Proposal, ModelError> {
    let id = ProposalId::from_bytes(r.array()?);
    let entry = EntryId::from_bytes(r.array()?);
    let (base_content, base_exist, base_name) = (r.seq()?, r.seq()?, r.seq()?);
    let op = match r.u8()? {
        1 => {
            let parent = r.parent()?;
            let name = r.name()?;
            let kind = match r.u8()? {
                1 => EntryKind::File,
                2 => EntryKind::Dir,
                _ => return Err(ModelError::Invariant),
            };
            let content = match r.u8()? {
                0 => None,
                1 => Some(r.content()?),
                _ => return Err(ModelError::Invariant),
            };
            if (kind == EntryKind::File) != content.is_some() {
                return Err(ModelError::Invariant);
            }
            let count = usize::from(r.u16()?);
            if count > MAX_UNSEEN {
                return Err(ModelError::Invariant);
            }
            let unseen = (0..count)
                .map(|_| r.array().map(EntryId::from_bytes))
                .collect::<Result<_, _>>()?;
            Op::Create {
                parent,
                name,
                kind,
                content,
                unseen,
            }
        }
        2 => Op::Edit {
            content: r.content()?,
        },
        3 => Op::Move {
            parent: r.parent()?,
            name: r.name()?,
        },
        4 => Op::Delete,
        5 => Op::Purge,
        _ => return Err(ModelError::Invariant),
    };
    Ok(Proposal {
        id,
        entry,
        op,
        base_content,
        base_exist,
        base_name,
    })
}

/// The canonical bytes of one proposal (an outbox row).
pub fn encode_proposal(p: &Proposal) -> Result<Vec<u8>, ModelError> {
    let mut w = Writer(Vec::new());
    write_proposal(&mut w, p)?;
    Ok(w.0)
}

pub fn decode_proposal(bytes: &[u8]) -> Result<Proposal, ModelError> {
    let mut r = Reader { bytes, at: 0 };
    let p = read_proposal(&mut r)?;
    r.done()?;
    Ok(p)
}

/// The canonical bytes of a batch.
pub fn encode_batch(b: &Batch) -> Result<Vec<u8>, ModelError> {
    if b.proposals.len() > MAX_PROPOSALS || b.applied_seq > MAX_SEQ {
        return Err(ModelError::Invariant);
    }
    let mut w = Writer(Vec::new());
    w.bytes(MAGIC);
    w.bytes(b.id.as_bytes());
    w.bytes(b.device.as_bytes());
    w.u64(b.applied_seq);
    w.u16(u16::try_from(b.proposals.len()).map_err(|_| ModelError::Invariant)?);
    for p in &b.proposals {
        write_proposal(&mut w, p)?;
    }
    Ok(w.0)
}

pub fn decode_batch(bytes: &[u8]) -> Result<Batch, ModelError> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4)? != MAGIC {
        return Err(ModelError::Invariant);
    }
    let id = BatchId::from_bytes(r.array()?);
    let device = DeviceId::from_bytes(r.array()?);
    let applied_seq = r.seq()?;
    let count = usize::from(r.u16()?);
    if count > MAX_PROPOSALS {
        return Err(ModelError::Invariant);
    }
    let proposals = (0..count)
        .map(|_| read_proposal(&mut r))
        .collect::<Result<_, _>>()?;
    r.done()?;
    Ok(Batch {
        id,
        device,
        applied_seq,
        proposals,
    })
}

/// Every reject code, for decoding; wire numbers come from `reject_number`.
const REJECT_CODES: [RejectCode; 17] = [
    RejectCode::EntryUnknown,
    RejectCode::EntryPurged,
    RejectCode::EntryExists,
    RejectCode::ConflictLost,
    RejectCode::DeleteEditedConcurrently,
    RejectCode::DeleteNotEmpty,
    RejectCode::NameLost,
    RejectCode::MoveDeleted,
    RejectCode::MoveCycle,
    RejectCode::MoveParent,
    RejectCode::CreateParent,
    RejectCode::CreateDuplicate,
    RejectCode::CreateMergedDir,
    RejectCode::PurgeNewerVersion,
    RejectCode::ProposalStale,
    RejectCode::BatchUnknownDevice,
    RejectCode::BatchInvalid,
];

/// Exhaustive, so a new code cannot be added without a wire number.
fn reject_number(code: RejectCode) -> u8 {
    match code {
        RejectCode::EntryUnknown => 1,
        RejectCode::EntryPurged => 2,
        RejectCode::EntryExists => 3,
        RejectCode::ConflictLost => 4,
        RejectCode::DeleteEditedConcurrently => 5,
        RejectCode::DeleteNotEmpty => 6,
        RejectCode::NameLost => 7,
        RejectCode::MoveDeleted => 8,
        RejectCode::MoveCycle => 9,
        RejectCode::MoveParent => 10,
        RejectCode::CreateParent => 11,
        RejectCode::CreateDuplicate => 12,
        RejectCode::CreateMergedDir => 13,
        RejectCode::PurgeNewerVersion => 14,
        RejectCode::ProposalStale => 15,
        RejectCode::BatchUnknownDevice => 16,
        RejectCode::BatchInvalid => 17,
    }
}

impl Writer {
    fn mark(&mut self, m: &Mark) {
        self.u64(m.seq.get());
        self.bytes(m.by.as_bytes());
    }
    fn state(&mut self, s: &EntryState) -> Result<(), ModelError> {
        self.parent(s.parent);
        self.name(&s.name)?;
        self.u8(match s.kind {
            EntryKind::File => 1,
            EntryKind::Dir => 2,
        });
        self.u8(match s.status {
            Status::Live => 1,
            Status::Deleted => 2,
            Status::Purged => 3,
        });
        match &s.content {
            None => self.u8(0),
            Some(c) => {
                self.u8(1);
                self.content(c);
            }
        }
        self.mark(&s.ver_content);
        self.mark(&s.ver_name);
        self.mark(&s.ver_exist);
        Ok(())
    }
}

impl Reader<'_> {
    fn mark(&mut self) -> Result<Mark, ModelError> {
        Ok(Mark {
            seq: Seq::new(self.u64()?)?,
            by: DeviceId::from_bytes(self.array()?),
        })
    }
    fn state(&mut self) -> Result<EntryState, ModelError> {
        let parent = self.parent()?;
        let name = self.name()?;
        let kind = match self.u8()? {
            1 => EntryKind::File,
            2 => EntryKind::Dir,
            _ => return Err(ModelError::Invariant),
        };
        let status = match self.u8()? {
            1 => Status::Live,
            2 => Status::Deleted,
            3 => Status::Purged,
            _ => return Err(ModelError::Invariant),
        };
        let content = match self.u8()? {
            0 => None,
            1 => Some(self.content()?),
            _ => return Err(ModelError::Invariant),
        };
        if kind == EntryKind::Dir && content.is_some() {
            return Err(ModelError::Invariant);
        }
        Ok(EntryState {
            parent,
            name,
            kind,
            status,
            content,
            ver_content: self.mark()?,
            ver_name: self.mark()?,
            ver_exist: self.mark()?,
        })
    }
    fn reject(&mut self) -> Result<RejectCode, ModelError> {
        let n = self.u8()?;
        REJECT_CODES
            .iter()
            .copied()
            .find(|c| reject_number(*c) == n)
            .ok_or(ModelError::Invariant)
    }
    fn opt_entry(&mut self) -> Result<Option<EntryId>, ModelError> {
        self.parent()
    }
}

fn write_event(w: &mut Writer, e: &Event) -> Result<(), ModelError> {
    match e {
        Event::Accept {
            proposal,
            entry,
            by,
            state,
            renamed_for_collision,
            requested_name,
            ..
        } => {
            w.u8(1);
            w.bytes(proposal.as_bytes());
            w.bytes(entry.as_bytes());
            w.bytes(by.as_bytes());
            w.state(state)?;
            w.u8(u8::from(*renamed_for_collision));
            match requested_name {
                None => w.u8(0),
                Some(n) => {
                    w.u8(1);
                    w.name(n)?;
                }
            }
        }
        Event::Reject {
            proposal,
            entry,
            code,
            existing,
            ..
        } => {
            w.u8(2);
            w.bytes(proposal.as_bytes());
            w.bytes(entry.as_bytes());
            w.u8(reject_number(*code));
            w.parent(*existing);
        }
        Event::BatchReject {
            batch,
            device,
            code,
            ..
        } => {
            w.u8(3);
            w.bytes(batch.as_bytes());
            w.bytes(device.as_bytes());
            w.u8(reject_number(*code));
        }
        Event::ConflictCopy {
            entry,
            from_entry,
            loser,
            state,
            ..
        } => {
            w.u8(4);
            w.bytes(entry.as_bytes());
            w.bytes(from_entry.as_bytes());
            w.bytes(loser.as_bytes());
            w.state(state)?;
        }
        Event::RenameForCollision { entry, state, .. } => {
            w.u8(5);
            w.bytes(entry.as_bytes());
            w.state(state)?;
        }
        Event::Undelete { entry, state, .. } => {
            w.u8(6);
            w.bytes(entry.as_bytes());
            w.state(state)?;
        }
        Event::Purge { entry, state, .. } => {
            w.u8(7);
            w.bytes(entry.as_bytes());
            w.state(state)?;
        }
        Event::Verdict {
            proposal, of_seq, ..
        } => {
            w.u8(8);
            w.bytes(proposal.as_bytes());
            w.u64(of_seq.get());
        }
    }
    Ok(())
}

fn read_event(r: &mut Reader<'_>, seq: Seq) -> Result<Event, ModelError> {
    Ok(match r.u8()? {
        1 => {
            let proposal = ProposalId::from_bytes(r.array()?);
            let entry = EntryId::from_bytes(r.array()?);
            let by = DeviceId::from_bytes(r.array()?);
            let state = r.state()?;
            let renamed_for_collision = match r.u8()? {
                0 => false,
                1 => true,
                _ => return Err(ModelError::Invariant),
            };
            let requested_name = match r.u8()? {
                0 => None,
                1 => Some(r.name()?),
                _ => return Err(ModelError::Invariant),
            };
            Event::Accept {
                seq,
                proposal,
                entry,
                by,
                state,
                renamed_for_collision,
                requested_name,
            }
        }
        2 => Event::Reject {
            seq,
            proposal: ProposalId::from_bytes(r.array()?),
            entry: EntryId::from_bytes(r.array()?),
            code: r.reject()?,
            existing: r.opt_entry()?,
        },
        3 => Event::BatchReject {
            seq,
            batch: BatchId::from_bytes(r.array()?),
            device: DeviceId::from_bytes(r.array()?),
            code: r.reject()?,
        },
        4 => Event::ConflictCopy {
            seq,
            entry: EntryId::from_bytes(r.array()?),
            from_entry: EntryId::from_bytes(r.array()?),
            loser: DeviceId::from_bytes(r.array()?),
            state: r.state()?,
        },
        5 => Event::RenameForCollision {
            seq,
            entry: EntryId::from_bytes(r.array()?),
            state: r.state()?,
        },
        6 => Event::Undelete {
            seq,
            entry: EntryId::from_bytes(r.array()?),
            state: r.state()?,
        },
        7 => Event::Purge {
            seq,
            entry: EntryId::from_bytes(r.array()?),
            state: r.state()?,
        },
        8 => Event::Verdict {
            seq,
            proposal: ProposalId::from_bytes(r.array()?),
            of_seq: Seq::new(r.u64()?)?,
        },
        _ => return Err(ModelError::Invariant),
    })
}

/// A log segment: consecutive events starting at `first`. Each event's `seq` is implied by its
/// position, so a segment can never skip or repeat one.
pub fn encode_segment(events: &[Event]) -> Result<Vec<u8>, ModelError> {
    let first = events.first().ok_or(ModelError::Invariant)?.seq();
    if events.len() > MAX_SEGMENT_EVENTS {
        return Err(ModelError::Invariant);
    }
    let mut w = Writer(Vec::new());
    w.bytes(SEGMENT_MAGIC);
    w.u64(first.get());
    w.u16(u16::try_from(events.len()).map_err(|_| ModelError::Invariant)?);
    for (expected, e) in (first.get()..).zip(events) {
        if e.seq().get() != expected {
            return Err(ModelError::Sequence);
        }
        write_event(&mut w, e)?;
    }
    Ok(w.0)
}

pub fn decode_segment(bytes: &[u8]) -> Result<Vec<Event>, ModelError> {
    let mut r = Reader { bytes, at: 0 };
    if r.take(4)? != SEGMENT_MAGIC {
        return Err(ModelError::Invariant);
    }
    let first = r.u64()?;
    let count = usize::from(r.u16()?);
    if count == 0 || count > MAX_SEGMENT_EVENTS {
        return Err(ModelError::Invariant);
    }
    let mut events = Vec::with_capacity(count);
    for i in 0..count {
        let seq = Seq::new(first.checked_add(i as u64).ok_or(ModelError::Sequence)?)?;
        events.push(read_event(&mut r, seq)?);
    }
    r.done()?;
    Ok(events)
}
