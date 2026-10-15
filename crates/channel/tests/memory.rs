#![cfg(test)]
//! The in-memory depot passes the contract suite, and its injected faults behave as documented.
use cpfs_channel::{
    Channel, ChannelError, Created, contract,
    memory::{Fault, MemoryDepot, Op},
    proto::{Digest, ObjectName},
};
use cpfs_core_types::DeviceId;

fn device(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
        .block_on(f)
}

#[test]
fn the_memory_depot_passes_the_contract() {
    let depot = MemoryDepot::new(device(1));
    let (root, a, b) = (
        depot.handle(device(1)),
        depot.handle(device(2)),
        depot.handle(device(3)),
    );
    block_on(contract::run_all(&root, &a, &b, &contract::flat)).unwrap();
}

#[test]
fn a_response_lost_after_commit_is_recovered_by_retrying() {
    let depot = MemoryDepot::new(device(1));
    let a = depot.handle(device(2));
    let name = ObjectName::parse("it/seg-1").unwrap();
    depot.inject(device(2), Op::Create, Fault::After(ChannelError::Network));
    assert_eq!(block_on(a.create(&name, b"s")), Err(ChannelError::Network));
    // The retry sees the object it already created: no duplicate, same seq.
    assert_eq!(
        block_on(a.create(&name, b"s")),
        Ok(Created {
            seq: 1,
            fresh: false
        })
    );
    depot.inject(
        device(2),
        Op::Delete,
        Fault::Before(ChannelError::Unavailable),
    );
    assert_eq!(
        block_on(a.delete(&name, Digest::of(b"s"))),
        Err(ChannelError::Unavailable)
    );
    assert!(
        block_on(a.get(&name, None)).is_ok(),
        "a fault before the effect changes nothing"
    );
    // Faults are per device.
    depot.inject(device(3), Op::Get, Fault::Before(ChannelError::Server));
    assert!(block_on(a.get(&name, None)).is_ok());
    assert_eq!(depot.stored_bytes(), 1);
}
