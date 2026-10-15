use cpfs_core_types::{PeerWallTime, WallTime};

fn main() {
    let first = PeerWallTime::new(1);
    let second = PeerWallTime::new(0);
    let _order = first.unix_ms() > second.unix_ms();
    let _local = WallTime::new(first.unix_ms(), 0);
}
