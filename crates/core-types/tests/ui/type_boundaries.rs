use cpfs_core_types::{DeviceId, DeviceKind, PeerWallTime, WallTime};
use std::time::Duration;

fn main() {
    let first = PeerWallTime::new(0);
    let second = PeerWallTime::new(1);
    let _order = first > second;
    let _max = first.max(second);
    [first, second].sort();
    let _add = first + Duration::from_secs(1);
    let _sub = first - second;
    let _local: WallTime = first.into();
    let _device_order = DeviceKind::Ubuntu < DeviceKind::Windows;
    [DeviceKind::Ubuntu, DeviceKind::Windows].sort();
    let _implicit_id = DeviceId::default();
}
