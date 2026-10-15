#![cfg(test)]
//! The SQLite store passes the channel contract suite, keeps its data across a reopen, refuses
//! writes above its quota and drops stale upload sessions.
use cpfs_channel::{
    Channel, ChannelError, Opened, contract,
    proto::{Digest, ObjectName},
};
use cpfs_core_types::{Clock, DeviceId, FakeClock, MonoTime, WallTime};
use cpfs_depot::{LocalDepot, SESSION_TTL, Store};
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
    block_on(contract::run_all(&handle(1), &handle(2), &handle(3))).unwrap();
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
    let store = Store::in_memory(device(1), 10).unwrap();
    let small = ObjectName::parse("a").unwrap();
    store.create(device(2), &small, b"12345678").unwrap();
    assert_eq!(
        store.create(device(2), &ObjectName::parse("b").unwrap(), b"123"),
        Err(ChannelError::StorageFull)
    );
    let Opened::Session(id) = store
        .open_upload(
            device(2),
            &ObjectName::parse("c").unwrap(),
            3,
            Digest::of(b"abc"),
            0,
        )
        .unwrap()
    else {
        panic!("session");
    };
    assert_eq!(
        store.put_chunk(device(2), id, 0, b"abc", 0),
        Err(ChannelError::StorageFull)
    );
    assert_eq!(store.stored_bytes().unwrap(), 8);
}

#[test]
fn stale_sessions_are_dropped_with_their_bytes() {
    let clock = clock();
    let store = Arc::new(Store::in_memory(device(1), u64::MAX).unwrap());
    let a = LocalDepot::new(store.clone(), device(2), clock.clone());
    let name = ObjectName::parse("big").unwrap();
    let Ok(Opened::Session(id)) = block_on(a.open_upload(&name, 4, Digest::of(b"abcd"))) else {
        panic!("session");
    };
    assert_eq!(block_on(a.put_chunk(id, 0, b"ab")), Ok(2));
    clock.advance(SESSION_TTL + Duration::from_secs(1)).unwrap();
    // Any new session sweeps expired ones.
    block_on(a.open_upload(&ObjectName::parse("other").unwrap(), 1, Digest::of(b"x"))).unwrap();
    assert_eq!(block_on(a.upload_offset(id)), Err(ChannelError::NotFound));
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
