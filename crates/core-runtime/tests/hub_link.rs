#![cfg(test)]
//! Hub and member links over the in-memory depot: proposals travel as sealed batches, the log
//! comes back as chained segments, and restarts, lost replies, bad batches, forks, gaps and a
//! newer trust list are each handled without losing or repeating an effect.
use cpfs_channel::{
    Channel, ChannelError,
    memory::{Fault, MemoryChannel, MemoryDepot, Op as DepotOp},
};
use cpfs_core_runtime::{Fleet, Hub, HubRound, Link, Pulled, RuntimeError};
use cpfs_core_types::{DeviceId, DeviceKind, FakeClock, MonoTime, SyncItemId, WallTime};
use cpfs_identity_crypto::{
    EpochKey, Identity, Member, MemberStatus, Scope, TrustState, sign_trust_list,
};
use cpfs_index::{
    BatchId, Canonical, EntryId, EntryKind, Event, MemberWrite, Op, Proposal, ProposalId, Store,
};
use cpfs_path_model::Name;
use cpfs_transfer::{Context, Segment, SegmentPlace, batch_name, seal_segment, segment_name};
use std::time::Duration;

const ITEM: SyncItemId = SyncItemId::from_bytes([7; 16]);
const KEY: [u8; 32] = [9; 32];

fn hub_id() -> Identity {
    Identity::from_secrets([1; 32], [2; 32])
}
fn member_id() -> Identity {
    Identity::from_secrets([3; 32], [4; 32])
}

fn clock() -> FakeClock {
    FakeClock::new(
        WallTime::new(1_760_000_000_000, 25_200).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    )
}

/// Trust lists 1..=`n`, all with the hub (root) and the member.
fn trust(n: u64) -> TrustState {
    let root = hub_id();
    let mut members = vec![
        Member {
            public: root.public(),
            kind: DeviceKind::Ubuntu,
            status: MemberStatus::Active,
        },
        Member {
            public: member_id().public(),
            kind: DeviceKind::Windows,
            status: MemberStatus::Active,
        },
    ];
    members.sort_by(|x, y| {
        x.public
            .device_id()
            .as_bytes()
            .cmp(y.public.device_id().as_bytes())
    });
    let mut state = TrustState::for_root(&root);
    for _ in 0..n {
        let list = sign_trust_list(&root, &state, &members).unwrap();
        state.apply(&list).unwrap();
    }
    state
}

fn fleet(n: u64) -> Fleet {
    let root = hub_id();
    let mut fleet = Fleet::new(root.public(), trust(n));
    let key = EpochKey::from_bytes(root.public().device_id(), Scope::Item(ITEM), 1, KEY).unwrap();
    fleet.add_key(Scope::Item(ITEM), 1, key);
    fleet.set_hub(ITEM, 1, root.public().device_id());
    fleet
}

fn devices() -> Vec<(DeviceId, DeviceKind)> {
    vec![
        (hub_id().public().device_id(), DeviceKind::Ubuntu),
        (member_id().public().device_id(), DeviceKind::Windows),
    ]
}

fn create(n: u8, name: &str) -> Proposal {
    Proposal {
        id: ProposalId::from_bytes([n; 32]),
        entry: EntryId::from_bytes([n; 16]),
        op: Op::Create {
            parent: None,
            name: Name::parse(name).unwrap(),
            kind: EntryKind::Dir,
            content: None,
            unseen: vec![],
        },
        base_content: 0,
        base_exist: 0,
        base_name: 0,
    }
}

fn queue(store: &mut Store, proposals: &[Proposal]) {
    store
        .commit_member(
            ITEM,
            &MemberWrite {
                queued: proposals,
                ..MemberWrite::default()
            },
        )
        .unwrap();
}

struct World {
    depot: MemoryDepot,
    hub: Hub<MemoryChannel>,
    hub_store: Store,
    link: Link<MemoryChannel>,
    member_store: Store,
    _dirs: (tempfile::TempDir, tempfile::TempDir),
}

fn world() -> World {
    let depot = MemoryDepot::new(hub_id().public().device_id());
    let (a, b) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let hub_store = Store::open(a.path()).unwrap();
    let member_store = Store::open(b.path()).unwrap();
    let hub = Hub::new(
        depot.handle(hub_id().public().device_id()),
        hub_id(),
        ITEM,
        1,
        1,
        &devices(),
        &hub_store,
    )
    .unwrap();
    let link = Link::new(
        depot.handle(member_id().public().device_id()),
        member_id(),
        ITEM,
        1,
    );
    World {
        depot,
        hub,
        hub_store,
        link,
        member_store,
        _dirs: (a, b),
    }
}

impl World {
    async fn round(&mut self, fleet: &Fleet) -> Result<HubRound, RuntimeError> {
        self.hub.round(&mut self.hub_store, fleet, &clock()).await
    }
    /// Every segment from the start, applied to a fresh replica.
    async fn replica(&self, fleet: &Fleet) -> (Canonical, Vec<Pulled>) {
        let mut replica = Canonical::new();
        let mut all = Vec::new();
        let (mut after, mut prev) = (None, [0; 32]);
        loop {
            let pulled = self
                .link
                .pull(fleet, after.as_ref(), replica.head(), prev)
                .await
                .unwrap();
            if pulled.is_empty() {
                return (replica, all);
            }
            for p in &pulled {
                for e in &p.events {
                    replica.apply(e).unwrap();
                }
                (after, prev) = (Some(p.name.clone()), p.hash);
            }
            all.extend(pulled);
        }
    }
    async fn segments(&self) -> usize {
        let prefix = cpfs_transfer::segment_prefix(ITEM).unwrap();
        self.depot
            .handle(hub_id().public().device_id())
            .list(&prefix, None)
            .await
            .unwrap()
            .len()
    }
}

#[tokio::test(flavor = "current_thread")]
async fn proposals_reach_the_hub_and_the_log_comes_back() {
    let mut w = world();
    let fleet = fleet(1);
    queue(
        &mut w.member_store,
        &[create(1, "Docs"), create(2, "Music")],
    );
    assert_eq!(w.link.push(&mut w.member_store, &fleet, 0).await, Ok(2));
    // Nothing left to send.
    assert_eq!(w.link.push(&mut w.member_store, &fleet, 0).await, Ok(0));
    assert_eq!(
        w.round(&fleet).await,
        Ok(HubRound {
            batches: 1,
            events: 2,
            segments: 1,
            deleted: 0
        })
    );
    let (replica, pulled) = w.replica(&fleet).await;
    assert_eq!(pulled.len(), 1);
    assert!(&replica == w.hub.state());
    assert!(matches!(pulled[0].events[0], Event::Accept { .. }));
    // A restarted hub neither takes the batch again nor republishes.
    drop(w.hub);
    w.hub = Hub::new(
        w.depot.handle(hub_id().public().device_id()),
        hub_id(),
        ITEM,
        1,
        1,
        &devices(),
        &w.hub_store,
    )
    .unwrap();
    assert_eq!(w.round(&fleet).await, Ok(HubRound::default()));
    assert!(&replica == w.hub.state());
    // The next segment chains to the first.
    queue(&mut w.member_store, &[create(3, "Photos")]);
    w.link.push(&mut w.member_store, &fleet, 2).await.unwrap();
    w.round(&fleet).await.unwrap();
    let (replica, pulled) = w.replica(&fleet).await;
    assert_eq!(pulled.len(), 2);
    assert_eq!(replica.head(), 3);
}

#[tokio::test(flavor = "current_thread")]
async fn lost_replies_neither_lose_nor_repeat_anything() {
    let mut w = world();
    let fleet = fleet(1);
    let hub = hub_id().public().device_id();
    let member = member_id().public().device_id();
    // The batch is stored but the member never hears it: it sends the proposal again, and the
    // hub answers the repeat with a verdict.
    queue(&mut w.member_store, &[create(1, "Docs")]);
    w.depot
        .inject(member, DepotOp::Create, Fault::After(ChannelError::Network));
    assert!(w.link.push(&mut w.member_store, &fleet, 0).await.is_err());
    assert_eq!(w.link.push(&mut w.member_store, &fleet, 0).await, Ok(1));
    // Publishing fails before, then succeeds but the reply is lost: one segment either way.
    w.depot
        .inject(hub, DepotOp::Create, Fault::Before(ChannelError::Network));
    assert!(w.round(&fleet).await.is_err());
    w.depot
        .inject(hub, DepotOp::Create, Fault::After(ChannelError::Network));
    assert!(w.round(&fleet).await.is_err());
    assert_eq!(w.segments().await, 1);
    assert_eq!(
        w.round(&fleet).await,
        Ok(HubRound {
            segments: 1,
            ..HubRound::default()
        })
    );
    assert_eq!(w.segments().await, 1);
    let (replica, pulled) = w.replica(&fleet).await;
    assert!(&replica == w.hub.state());
    let events = &pulled[0].events;
    assert!(matches!(events[0], Event::Accept { .. }));
    assert!(matches!(events[1], Event::Verdict { .. }));
    assert_eq!(events.len(), 2);
}

#[tokio::test(flavor = "current_thread")]
async fn a_batch_that_does_not_open_is_rejected_whole() {
    let mut w = world();
    let fleet = fleet(1);
    let member = member_id().public().device_id();
    let id = BatchId::from_bytes([5; 16]);
    let name = batch_name(member, ITEM, 0, id).unwrap();
    w.depot
        .handle(member)
        .create(&name, b"not an envelope")
        .await
        .unwrap();
    // Not a batch name at all: ignored.
    let stray = cpfs_channel::proto::ObjectName::parse(&format!(
        "{}zz",
        cpfs_transfer::batch_prefix(member, ITEM).unwrap().as_str()
    ))
    .unwrap();
    w.depot.handle(member).create(&stray, b"x").await.unwrap();
    assert_eq!(
        w.round(&fleet).await,
        Ok(HubRound {
            batches: 0,
            events: 1,
            segments: 1,
            deleted: 0
        })
    );
    let (_, pulled) = w.replica(&fleet).await;
    assert!(matches!(
        pulled[0].events[..],
        [Event::BatchReject { batch, device, .. }] if batch == id && device == member
    ));
}

#[tokio::test(flavor = "current_thread")]
async fn a_batch_under_a_newer_trust_list_waits_for_it() {
    let mut w = world();
    queue(&mut w.member_store, &[create(1, "Docs")]);
    w.link
        .push(&mut w.member_store, &fleet(2), 0)
        .await
        .unwrap();
    assert_eq!(w.round(&fleet(1)).await, Ok(HubRound::default()));
    assert_eq!(
        w.round(&fleet(2)).await,
        Ok(HubRound {
            batches: 1,
            events: 1,
            segments: 1,
            deleted: 0
        })
    );
}

#[tokio::test(flavor = "current_thread")]
async fn segments_that_do_not_continue_the_log_are_refused() {
    let mut w = world();
    let fleet = fleet(1);
    queue(&mut w.member_store, &[create(1, "Docs")]);
    w.link.push(&mut w.member_store, &fleet, 0).await.unwrap();
    w.round(&fleet).await.unwrap();
    let (replica, pulled) = w.replica(&fleet).await;
    let first = pulled[0].name.clone();
    let hub = hub_id();
    let at = Context {
        root: hub.public().device_id(),
        item: ITEM,
        epoch: 1,
        trust_n: 1,
    };
    let key = EpochKey::from_bytes(at.root, Scope::Item(ITEM), 1, KEY).unwrap();
    let verdict = |n: u64| Event::Verdict {
        seq: cpfs_index::Seq::new(n).unwrap(),
        proposal: ProposalId::from_bytes([1; 32]),
        of_seq: cpfs_index::Seq::new(1).unwrap(),
    };
    let publish = |segment: Segment| {
        let (place, sealed, _) = seal_segment(&hub, &key, &at, 1, &segment).unwrap();
        (segment_name(ITEM, place).unwrap(), sealed)
    };
    // seq 3 while the member is at 1: a gap.
    let (gap, sealed) = publish(Segment {
        prev: [0; 32],
        events: vec![verdict(3)],
    });
    w.depot.handle(at.root).create(&gap, &sealed).await.unwrap();
    assert_eq!(
        w.link
            .pull(&fleet, Some(&first), replica.head(), pulled[0].hash)
            .await,
        Err(RuntimeError::Gap)
    );
    // seq 2 that does not name the first segment: a fork.
    let (fork, sealed) = publish(Segment {
        prev: [7; 32],
        events: vec![verdict(2)],
    });
    w.depot
        .handle(at.root)
        .create(&fork, &sealed)
        .await
        .unwrap();
    assert_eq!(
        w.link
            .pull(&fleet, Some(&first), replica.head(), pulled[0].hash)
            .await,
        Err(RuntimeError::Fork)
    );
    // The hub itself finds a segment it did not write after its last one.
    queue(&mut w.member_store, &[create(2, "Music")]);
    w.link.push(&mut w.member_store, &fleet, 1).await.unwrap();
    assert_eq!(w.round(&fleet).await, Err(RuntimeError::Fork));
    // Overlap: a segment starting at or before the member's head.
    let place = SegmentPlace {
        term: 1,
        from: 1,
        to: 1,
    };
    assert!(segment_name(ITEM, place).unwrap() <= first);
    assert_eq!(
        w.link.pull(&fleet, None, replica.head(), [0; 32]).await,
        Err(RuntimeError::Fork)
    );
}
