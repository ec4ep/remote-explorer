#![cfg(test)]
//! The SQLite store passes the channel contract suite, keeps its data across a reopen, refuses
//! writes above its quota and drops stale upload sessions.
use cpfs_channel::{
    Channel, ChannelError, Opened, contract,
    proto::{Digest, ObjectName},
};
use cpfs_core_types::{Clock, DeviceId, FakeClock, MonoTime, WallTime};
use cpfs_depot::{
    FEED_COST, LocalDepot, OBJECT_COST, ROW_COST, SESSION_TTL, Store, TOMBSTONE_COST,
};
use std::{sync::Arc, time::Duration};

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}

fn clock() -> Arc<FakeClock> {
    Arc::new(FakeClock::new(
        WallTime::new(1_760_000_000_000, 0).unwrap(),
        MonoTime::from_elapsed(Duration::ZERO),
    ))
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn the_store_passes_the_contract() {
    let store = Arc::new(Store::in_memory(device(1), u64::MAX).unwrap());
    let c: Arc<dyn Clock> = clock();
    let handle = |n| LocalDepot::new(store.clone(), device(n), c.clone());
    block_on(contract::run_all(
        &handle(1),
        &handle(2),
        &handle(3),
        &contract::flat,
    ))
    .unwrap();
}

#[test]
fn objects_and_the_feed_survive_a_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("depot.db");
    let name = ObjectName::parse("it/seg-1").unwrap();
    {
        let store = Store::open(&path, device(1), u64::MAX).unwrap();
        store.create(device(2), &name, b"segment").unwrap();
    }
    let store = Store::open(&path, device(1), u64::MAX).unwrap();
    assert_eq!(store.get(&name, None).unwrap().bytes, b"segment");
    assert_eq!(store.changes(0, 10).unwrap().head, 1);
}

#[test]
fn writes_above_the_quota_are_refused_and_nothing_is_left_behind() {
    // Room for one small object and its bookkeeping, not two.
    let one = 8 + OBJECT_COST + FEED_COST + ROW_COST;
    let store = Store::in_memory(device(1), one + 100).unwrap();
    store
        .create(device(2), &ObjectName::parse("a").unwrap(), b"12345678")
        .unwrap();
    let before = store.stored_bytes().unwrap();
    assert_eq!(
        store.create(device(2), &ObjectName::parse("b").unwrap(), b"123"),
        Err(ChannelError::StorageFull)
    );
    let Opened::Session(id) = store
        .open_upload(
            device(2),
            &ObjectName::parse("c").unwrap(),
            300,
            Digest::of(&[0; 300]),
            0,
        )
        .unwrap()
    else {
        panic!("session");
    };
    assert_eq!(
        store.put_chunk(device(2), id, 0, &[0; 300], 0),
        Err(ChannelError::StorageFull)
    );
    assert_eq!(store.stored_bytes().unwrap(), before);
}

/// Metadata is charged too: empty objects cannot fill the disk for free (H6 review, M3).
#[test]
fn empty_objects_and_tombstones_cost_quota() {
    let store = Store::in_memory(device(1), 10 * (OBJECT_COST + FEED_COST)).unwrap();
    let mut made = 0;
    for i in 0..100 {
        if store
            .create(
                device(2),
                &ObjectName::parse(&format!("e{i}")).unwrap(),
                b"",
            )
            .is_err()
        {
            break;
        }
        made += 1;
    }
    assert!((1..=10).contains(&made), "{made}");
    let gone = ObjectName::parse("e0").unwrap();
    let before = store.stored_bytes().unwrap();
    store.delete(device(2), &gone, Digest::of(b"")).unwrap();
    assert!(store.stored_bytes().unwrap() >= before - OBJECT_COST + TOMBSTONE_COST);
    // Trust lists are never deleted, whoever asks (H6 review, L5).
    assert_eq!(
        store.delete(
            device(1),
            &ObjectName::parse("trust/tl-1").unwrap(),
            Digest::of(b"")
        ),
        Err(ChannelError::Forbidden)
    );
}

#[test]
fn stale_sessions_are_dropped_with_their_bytes() {
    let clock = clock();
    let store = Arc::new(Store::in_memory(device(1), u64::MAX).unwrap());
    let a = LocalDepot::new(store.clone(), device(2), clock.clone());
    let name = ObjectName::parse("big").unwrap();
    let data = vec![1u8; 2 * 256 * 1024];
    let Ok(Opened::Session(id)) =
        block_on(a.open_upload(&name, data.len() as u64, Digest::of(&data)))
    else {
        panic!("session");
    };
    assert_eq!(
        block_on(a.put_chunk(id, 0, &data[..256 * 1024])),
        Ok(256 * 1024)
    );
    clock.advance(SESSION_TTL + Duration::from_secs(1)).unwrap();
    // Any new session sweeps expired ones.
    block_on(a.open_upload(&ObjectName::parse("other").unwrap(), 1, Digest::of(b"x"))).unwrap();
    assert_eq!(block_on(a.upload_offset(id)), Err(ChannelError::NotFound));
    // Only the second session's bookkeeping is left: no payload of the first one.
    assert_eq!(store.stored_bytes().unwrap(), 0);
}

#[test]
fn ranges_span_storage_rows() {
    let store = Arc::new(Store::in_memory(device(1), u64::MAX).unwrap());
    let a = LocalDepot::new(store.clone(), device(2), clock());
    let data: Vec<u8> = (0..(9 * 1024 * 1024u32)).map(|i| (i % 253) as u8).collect();
    let name = ObjectName::parse("rows").unwrap();
    let Ok(Opened::Session(id)) =
        block_on(a.open_upload(&name, data.len() as u64, Digest::of(&data)))
    else {
        panic!("session");
    };
    let mut offset = 0;
    for part in data.chunks(3 * 1024 * 1024 + 7) {
        offset = block_on(a.put_chunk(id, offset, part)).unwrap();
    }
    block_on(a.commit_upload(id)).unwrap();
    let start = 4 * 1024 * 1024 - 3;
    let range = cpfs_channel::proto::ByteRange::new(start, start + 10).unwrap();
    let got = block_on(a.get(&name, Some(range))).unwrap();
    assert_eq!(got.bytes, data[start as usize..=(start + 10) as usize]);
    assert_eq!(block_on(a.get(&name, None)).unwrap().bytes, data);
}

/// Sessions of a revoked device go with their bytes and give back their quota (H6 review, L6).
#[test]
fn dropping_a_devices_sessions_frees_their_chunks() {
    let store = Store::in_memory(device(1), u64::MAX).unwrap();
    let data = vec![3u8; 512 * 1024];
    let Opened::Session(id) = store
        .open_upload(
            device(2),
            &ObjectName::parse("up").unwrap(),
            data.len() as u64,
            Digest::of(&data),
            0,
        )
        .unwrap()
    else {
        panic!("session");
    };
    store
        .put_chunk(device(2), id, 0, &data[..256 * 1024], 0)
        .unwrap();
    store
        .create(device(3), &ObjectName::parse("keep").unwrap(), b"k")
        .unwrap();
    let kept = store.stored_bytes().unwrap() - (256 * 1024 + ROW_COST);
    store.drop_sessions_of(&[device(2)]).unwrap();
    assert_eq!(store.stored_bytes().unwrap(), kept);
    assert_eq!(
        store.upload_offset(device(2), id),
        Err(ChannelError::NotFound)
    );
}
