//! The hub of one item (D5', ADR-002 §3): takes each member's batches from the depot in name
//! order, arbitrates them, commits the events with the intake cursor, then publishes the log in
//! segments that chain by hash.
//! - Events reach the log table in the same transaction as the state, so a crash before
//!   publishing loses nothing; publishing resumes from the `published` cursor.
//! - A segment whose reply was lost is found on the depot at the next attempt and adopted only
//!   if it holds exactly the logged events; anything else is a fork.
use crate::{Fleet, RuntimeError};
use cpfs_channel::{Channel, proto::ObjectName};
use cpfs_core_types::{Clock, DeviceId, DeviceKind, SyncItemId};
use cpfs_identity_crypto::{Identity, ObjectKind, Scope};
use cpfs_index::{Canonical, Event, MemberWrite, RejectCode, Store};
use cpfs_sync_engine::{Members, arbitrate};
use cpfs_transfer::{
    Context, Keyring, Segment, TransferError, batch_prefix, open_batch, open_segment,
    parse_batch_name, parse_segment_name, seal_segment, segment_name, segment_prefix,
};

/// Events per published segment: far below the envelope's 1 MiB body at the longest names.
pub const SEGMENT_EVENTS: usize = 256;
const PUBLISHED: &str = "published";
const PREV: &str = "seg_prev";
const LAST_SEGMENT: &str = "seg_name";

fn intake_mark(device: DeviceId) -> String {
    format!("in:{device}")
}

/// What one round did.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct HubRound {
    pub batches: usize,
    pub events: usize,
    pub segments: usize,
}

pub struct Hub<C> {
    channel: C,
    identity: Identity,
    item: SyncItemId,
    epoch: u64,
    term: u64,
    members: Members,
    devices: Vec<DeviceId>,
    state: Canonical,
}

fn name_mark(bytes: Option<&Vec<u8>>) -> Result<Option<ObjectName>, RuntimeError> {
    bytes
        .map(|b| {
            std::str::from_utf8(b)
                .ok()
                .and_then(|s| ObjectName::parse(s).ok())
                .ok_or(RuntimeError::Store(cpfs_index::StoreError::Corrupt))
        })
        .transpose()
}

impl<C: Channel> Hub<C> {
    /// `members` are the item's members with their kinds (from the authenticated item config);
    /// the hub reads batches from each of them, itself included.
    pub fn new(
        channel: C,
        identity: Identity,
        item: SyncItemId,
        epoch: u64,
        term: u64,
        members: &[(DeviceId, DeviceKind)],
        store: &Store,
    ) -> Result<Self, RuntimeError> {
        Ok(Self {
            channel,
            identity,
            item,
            epoch,
            term,
            members: Members::new(members.iter().copied()),
            devices: members.iter().map(|(d, _)| *d).collect(),
            state: store.load(item)?,
        })
    }

    pub fn state(&self) -> &Canonical {
        &self.state
    }

    fn context(&self, fleet: &Fleet) -> Context {
        Context {
            root: fleet.root(),
            item: self.item,
            epoch: self.epoch,
            trust_n: fleet.trust_n(),
        }
    }

    pub async fn round(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        clock: &dyn Clock,
    ) -> Result<HubRound, RuntimeError> {
        let mut round = HubRound::default();
        for device in self.devices.clone() {
            let result = self.intake(store, fleet, clock, device, &mut round).await;
            if result.is_err() {
                // The in-memory state may hold events the store refused: start again from disk.
                self.state = store.load(self.item)?;
            }
            result?;
        }
        self.publish(store, fleet, &mut round).await?;
        Ok(round)
    }

    async fn intake(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        clock: &dyn Clock,
        device: DeviceId,
        round: &mut HubRound,
    ) -> Result<(), RuntimeError> {
        let mark = intake_mark(device);
        let mut after = name_mark(store.load_member(self.item)?.marks.get(&mark))?;
        let prefix = batch_prefix(device, self.item)?;
        loop {
            let page = self.channel.list(&prefix, after.as_ref()).await?;
            if page.is_empty() {
                return Ok(());
            }
            for entry in page {
                let events = match parse_batch_name(&entry.name, device, self.item) {
                    // Not a batch name: nothing the hub reads.
                    None => Vec::new(),
                    Some((_, id)) => {
                        let opened = if entry.size > batch_limit() {
                            Err(TransferError::Mismatch)
                        } else {
                            let bytes = self.channel.get(&entry.name, None).await?.bytes;
                            open_batch(&bytes, fleet, self.item, device, id)
                        };
                        match opened {
                            Ok(batch) => {
                                let time = clock
                                    .wall()
                                    .and_then(|w| w.to_local_civil())
                                    .map_err(|_| RuntimeError::Clock)?;
                                round.batches += 1;
                                arbitrate(&mut self.state, &batch, &self.members, time)?
                            }
                            // A trust list or key this hub does not hold yet: wait for it.
                            Err(TransferError::TrustBehind | TransferError::MissingKey) => {
                                return Ok(());
                            }
                            Err(TransferError::Channel(e)) => return Err(e.into()),
                            // Not a batch this device could have sealed: refused as a whole.
                            Err(_) => {
                                let event = Event::BatchReject {
                                    seq: self.state.next_seq()?,
                                    batch: id,
                                    device,
                                    code: RejectCode::BatchInvalid,
                                };
                                self.state.apply(&event)?;
                                vec![event]
                            }
                        }
                    }
                };
                store.commit_member(
                    self.item,
                    &MemberWrite {
                        events: &events,
                        state: Some(&self.state),
                        log: true,
                        marks: &[(&mark, entry.name.as_str().as_bytes())],
                        ..MemberWrite::default()
                    },
                )?;
                round.events += events.len();
                after = Some(entry.name);
            }
        }
    }

    async fn publish(
        &mut self,
        store: &mut Store,
        fleet: &Fleet,
        round: &mut HubRound,
    ) -> Result<(), RuntimeError> {
        let saved = store.load_member(self.item)?;
        let mut published = saved.cursors.get(PUBLISHED).copied().unwrap_or(0);
        let mut prev: [u8; 32] = match saved.marks.get(PREV) {
            None => [0; 32],
            Some(b) => b
                .as_slice()
                .try_into()
                .map_err(|_| RuntimeError::Store(cpfs_index::StoreError::Corrupt))?,
        };
        let mut last = name_mark(saved.marks.get(LAST_SEGMENT))?;
        let key = fleet
            .key(Scope::Item(self.item), self.epoch)
            .ok_or(RuntimeError::MissingKey)?;
        loop {
            let events = store.log_after(self.item, published, SEGMENT_EVENTS)?;
            if events.is_empty() {
                return Ok(());
            }
            let segment = Segment { prev, events };
            let (name, hash, to) = match self.on_depot(fleet, last.as_ref(), published).await? {
                // Published by an earlier attempt whose reply was lost.
                Some((name, theirs, hash)) => {
                    let n = theirs.events.len();
                    if theirs.prev != segment.prev
                        || segment.events.get(..n) != Some(&theirs.events)
                    {
                        return Err(RuntimeError::Fork);
                    }
                    let to = theirs.events.last().map_or(published, |e| e.seq().get());
                    (name, hash, to)
                }
                None => {
                    let at = self.context(fleet);
                    let (place, sealed, hash) =
                        seal_segment(&self.identity, key, &at, self.term, &segment)?;
                    let name = segment_name(self.item, place)?;
                    self.channel.create(&name, &sealed).await?;
                    (name, hash, place.to)
                }
            };
            store.commit_member(
                self.item,
                &MemberWrite {
                    cursors: &[(PUBLISHED, to)],
                    marks: &[(PREV, &hash), (LAST_SEGMENT, name.as_str().as_bytes())],
                    ..MemberWrite::default()
                },
            )?;
            round.segments += 1;
            (published, prev, last) = (to, hash, Some(name));
        }
    }

    /// The segment after `published` if the depot already has it (this hub's own term only).
    async fn on_depot(
        &self,
        fleet: &Fleet,
        after: Option<&ObjectName>,
        published: u64,
    ) -> Result<Option<(ObjectName, Segment, [u8; 32])>, RuntimeError> {
        let page = self
            .channel
            .list(&segment_prefix(self.item)?, after)
            .await?;
        for entry in page {
            let Some(place) = parse_segment_name(&entry.name, self.item) else {
                continue;
            };
            if place.term != self.term || place.from != published + 1 {
                return Err(RuntimeError::Fork);
            }
            let bytes = self.channel.get(&entry.name, None).await?.bytes;
            let (segment, hash) = open_segment(&bytes, fleet, self.item, place)?;
            return Ok(Some((entry.name, segment, hash)));
        }
        Ok(None)
    }
}

/// Largest sealed batch: the envelope's body limit plus its framing.
fn batch_limit() -> u64 {
    (ObjectKind::Batch.body_limit() + 1024) as u64
}
