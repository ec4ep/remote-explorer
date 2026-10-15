use cpfs_core_types::{CivilDateTime, Clock, CorrelationId, DeviceId, DeviceKind, MonoTime, PeerWallTime, SyncItemId, SystemClock, WallTime};
use std::time::Duration;

fn send_sync<T: Send + Sync>() {}

fn main() {
    send_sync::<CivilDateTime>();
    send_sync::<WallTime>();
    send_sync::<PeerWallTime>();
    send_sync::<MonoTime>();
    send_sync::<SystemClock>();
    send_sync::<DeviceKind>();
    send_sync::<DeviceId>();
    send_sync::<SyncItemId>();
    send_sync::<CorrelationId>();
    let clock = SystemClock::new(|_| Ok(25200));
    let _time = clock.wall();
    let _mono = clock.mono().since(MonoTime::from_elapsed(Duration::ZERO));
    let _priority = DeviceKind::Ubuntu.outranks(DeviceKind::Windows);
    let _peer_equal = PeerWallTime::new(1) == PeerWallTime::new(1);
    let _id = DeviceId::from_bytes([0; 32]);
}
