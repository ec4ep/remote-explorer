//! Canonical bytes of proposals and batches: what a member's outbox freezes before the first
//! send (ADR-008 §2) and what travels, encrypted, to the hub. Big-endian, length-prefixed,
//! bounded; decoding consumes every byte or fails, and never panics on any input.
use crate::{
    Batch, BatchId, BlobId, Content, EntryId, EntryKind, MAX_SEQ, ModelError, Op, Proposal,
    ProposalId, Sha256,
};
use cpfs_core_types::DeviceId;
use cpfs_path_model::Name;

const MAGIC: &[u8; 4] = b"CPP1";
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
