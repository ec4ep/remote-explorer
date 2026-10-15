//! A member's link to the depot for one item: reads the hub's segments in order, checking that
//! each continues the log it has, and sends the outbox in batches.
//! - `pull` commits nothing: the caller applies the events, settles its own proposals and commits
//!   all of it with the segment name and hash (`seg_name`, `seg_prev`) in one transaction.
//! - `push` reserves the batch position before the upload, so a crash after the upload never
//!   reuses it (the hub reads names in order); a batch sent twice is harmless, the hub answers
//!   repeated proposals with verdicts.
use crate::{Fleet, RuntimeError};
use cpfs_channel::{Channel, proto::ObjectName};
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{CryptoError, Identity, Scope};
use cpfs_index::{Batch, BatchId, Event, MemberWrite, Store};
use cpfs_transfer::{
    Context, Keyring, TransferError, batch_name, open_segment, parse_segment_name, seal_batch,
    segment_prefix,
};

/// Proposals per batch at most; fewer when they do not fit one envelope.
pub const BATCH_PROPOSALS: usize = 256;

/// Cursor: outbox position of the last proposal uploaded.
pub const SENT: &str = "sent";
/// Cursor: position of the next batch name.
pub const BATCH_POS: &str = "batch_pos";
/// Mark: name of the last segment applied.
pub const SEG_NAME: &str = "seg_name";
/// Mark: hash of the last segment applied.
pub const SEG_PREV: &str = "seg_prev";

/// A segment read from the depot, verified to continue the log.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Pulled {
    pub name: ObjectName,
    pub events: Vec<Event>,
    pub hash: [u8; 32],
}

pub struct Link<C> {
    channel: C,
    identity: Identity,
    item: SyncItemId,
    epoch: u64,
}

impl<C: Channel> Link<C> {
    pub fn new(channel: C, identity: Identity, item: SyncItemId, epoch: u64) -> Self {
        Self {
            channel,
            identity,
            item,
            epoch,
        }
    }

    fn device(&self) -> DeviceId {
        self.identity.public().device_id()
    }

    /// Segments after `after` (the last applied), continuing `head` and `prev`, at most one
    /// listing page. A missing next segment with a later one present is `Gap` when nothing could
    /// be read; anything that does not continue the log is `Fork`.
    pub async fn pull(
        &self,
        fleet: &Fleet,
        after: Option<&ObjectName>,
        mut head: u64,
        mut prev: [u8; 32],
    ) -> Result<Vec<Pulled>, RuntimeError> {
        let page = self
            .channel
            .list(&segment_prefix(self.item)?, after)
            .await?;
        let mut pulled = Vec::new();
        for entry in page {
            let Some(place) = parse_segment_name(&entry.name, self.item) else {
                continue;
            };
            if place.from <= head {
                return Err(RuntimeError::Fork);
            }
            if place.from != head + 1 {
                return if pulled.is_empty() {
                    Err(RuntimeError::Gap)
                } else {
                    Ok(pulled)
                };
            }
            let bytes = self.channel.get(&entry.name, None).await?.bytes;
            let (segment, hash) = open_segment(&bytes, fleet, self.item, place)?;
            if segment.prev != prev {
                return Err(RuntimeError::Fork);
            }
            (head, prev) = (place.to, hash);
            pulled.push(Pulled {
                name: entry.name,
                events: segment.events,
                hash,
            });
        }
        Ok(pulled)
    }

    /// Sends outbox proposals not sent yet, in one batch of at most `BATCH_PROPOSALS`, fewer
    /// when they do not fit one envelope. `applied_seq` is the head of this device's replica.
    /// Returns how many were sent.
    pub async fn push(
        &self,
        store: &mut Store,
        fleet: &Fleet,
        applied_seq: u64,
    ) -> Result<usize, RuntimeError> {
        let saved = store.load_member(self.item)?;
        let sent = saved.cursors.get(SENT).copied().unwrap_or(0);
        let pos = saved.cursors.get(BATCH_POS).copied().unwrap_or(0);
        let mut pending: Vec<_> = saved
            .outbox
            .into_iter()
            .filter(|(p, _)| *p > sent)
            .take(BATCH_PROPOSALS)
            .collect();
        if pending.is_empty() {
            return Ok(0);
        }
        let key = fleet
            .key(Scope::Item(self.item), self.epoch)
            .ok_or(RuntimeError::MissingKey)?;
        let at = Context {
            root: fleet.root(),
            item: self.item,
            epoch: self.epoch,
            trust_n: fleet.trust_n(),
        };
        let mut id = [0; 16];
        getrandom::fill(&mut id).map_err(|_| RuntimeError::Random)?;
        let (batch, sealed) = loop {
            let batch = Batch {
                id: BatchId::from_bytes(id),
                device: self.device(),
                applied_seq,
                proposals: pending.iter().map(|(_, p)| p.clone()).collect(),
            };
            match seal_batch(&self.identity, key, &at, &batch) {
                // Too large for one envelope: send the first half now, the rest next time.
                Err(TransferError::Crypto(CryptoError::Limit)) if pending.len() > 1 => {
                    pending.truncate(pending.len() / 2);
                }
                sealed => break (batch, sealed?),
            }
        };
        let last = pending.last().map_or(sent, |(p, _)| *p);
        store.commit_member(
            self.item,
            &MemberWrite {
                cursors: &[(BATCH_POS, pos + 1)],
                ..MemberWrite::default()
            },
        )?;
        let name = batch_name(self.device(), self.item, pos, batch.id)?;
        self.channel.create(&name, &sealed).await?;
        store.commit_member(
            self.item,
            &MemberWrite {
                cursors: &[(SENT, last)],
                ..MemberWrite::default()
            },
        )?;
        Ok(batch.proposals.len())
    }
}
