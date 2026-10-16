#![cfg(test)]
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_index::{
    BlobId, Canonical, Content, DB_FILE, EntryId, EntryKind, EntryState, Event, Mark, MemberWrite,
    ProposalId, RejectCode, Seq, Sha256, Status, Store, StoreError,
};
use cpfs_path_model::Name;
use proptest::prelude::*;

fn dev(n: u8) -> DeviceId {
    DeviceId::from_bytes([n; 32])
}
fn seq(n: u64) -> Seq {
    Seq::new(n).unwrap()
}
fn id(n: u8) -> EntryId {
    EntryId::from_bytes([n; 16])
}
fn item(n: u8) -> SyncItemId {
    SyncItemId::from_bytes([n; 16])
}
fn mark(s: u64, by: u8) -> Mark {
    Mark {
        seq: seq(s),
        by: dev(by),
    }
}
fn state(
    parent: Option<EntryId>,
    name: &str,
    kind: EntryKind,
    s: u64,
    by: u8,
    blob: u8,
) -> EntryState {
    EntryState {
        parent,
        name: Name::parse(name).unwrap(),
        kind,
        status: Status::Live,
        content: (kind == EntryKind::File).then(|| Content {
            blob: BlobId::from_bytes([blob; 32]),
            sha256: Sha256::from_bytes([blob; 32]),
            size: 7,
            mtime_ms: -5,
        }),
        ver_content: mark(s, by),
        ver_name: mark(s, by),
        ver_exist: mark(s, by),
    }
}
fn accept(s: u64, entry: EntryId, by: u8, state: EntryState) -> Event {
    Event::Accept {
        seq: seq(s),
        proposal: ProposalId::from_bytes([s as u8; 32]),
        entry,
        by: dev(by),
        state,
        renamed_for_collision: false,
        requested_name: None,
    }
}

/// Applies events to `state` and saves them as one batch.
fn commit(store: &mut Store, item: SyncItemId, state: &mut Canonical, events: &[Event]) {
    for event in events {
        state.apply(event).unwrap();
    }
    store.save(item, state, events).unwrap();
}

fn sample() -> (Canonical, Vec<Vec<Event>>) {
    let mut c = Canonical::new();
    let mut batches = vec![vec![
        accept(1, id(1), 1, state(None, "Dir é", EntryKind::Dir, 1, 1, 0)),
        accept(
            2,
            id(2),
            2,
            state(Some(id(1)), "f.txt", EntryKind::File, 2, 2, 9),
        ),
    ]];
    for event in &batches[0] {
        c.apply(event).unwrap();
    }
    let mut moved = c.entry(&id(2)).unwrap().clone();
    moved.parent = None;
    moved.ver_name = mark(3, 3);
    let copy = state(
        Some(id(1)),
        "f.conflict-windows.txt",
        EntryKind::File,
        4,
        2,
        9,
    );
    let mut renamed_create = state(None, "g.conflict-android.txt", EntryKind::File, 6, 3, 8);
    renamed_create.ver_content = mark(6, 3);
    batches.push(vec![
        accept(3, id(2), 3, moved),
        Event::ConflictCopy {
            seq: seq(4),
            entry: id(3),
            from_entry: id(2),
            loser: dev(2),
            state: copy,
        },
        Event::Reject {
            seq: seq(5),
            proposal: ProposalId::from_bytes([50; 32]),
            entry: id(7),
            code: RejectCode::CreateMergedDir,
            existing: Some(id(1)),
        },
        Event::Accept {
            seq: seq(6),
            proposal: ProposalId::from_bytes([60; 32]),
            entry: id(4),
            by: dev(3),
            state: renamed_create,
            renamed_for_collision: true,
            requested_name: Some(Name::parse("g.txt").unwrap()),
        },
    ]);
    (c, batches)
}

#[test]
fn saved_state_reloads_identically_across_items_and_reopens() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    assert_eq!(store.schema_version().unwrap(), 5);
    let (mut c, batches) = sample();
    store.save(item(1), &c, &batches[0]).unwrap();
    commit(&mut store, item(1), &mut c, &batches[1]);
    let loaded = store.load(item(1)).unwrap();
    assert!(loaded == c);
    assert_eq!(loaded.alias(&id(7)), Some(id(1)));
    assert_eq!(
        loaded
            .history(&id(4))
            .unwrap()
            .created_as
            .as_ref()
            .map(Name::as_str),
        Some("g.txt")
    );
    assert!(
        store.load(item(2)).unwrap() == Canonical::new(),
        "items are separate"
    );
    drop(store);
    let reopened = Store::open(dir.path()).unwrap();
    assert!(reopened.load(item(1)).unwrap() == c);
}

/// The hub's log keeps the events it has not published yet, in seq order, across a reopen.
#[test]
fn logged_events_read_back_in_order() {
    let dir = tempfile::tempdir().unwrap();
    let (_, batches) = sample();
    let mut c = Canonical::new();
    {
        let mut store = Store::open(dir.path()).unwrap();
        for (n, events) in batches.iter().enumerate() {
            for event in events {
                c.apply(event).unwrap();
            }
            store
                .commit_member(
                    item(1),
                    &MemberWrite {
                        events,
                        state: Some(&c),
                        // Only the first batch is logged.
                        log: n == 0,
                        ..MemberWrite::default()
                    },
                )
                .unwrap();
        }
    }
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.log_after(item(1), 0, 100).unwrap(), batches[0]);
    assert_eq!(
        store.log_after(item(1), 1, 1).unwrap(),
        batches[0][1..2].to_vec()
    );
    assert!(store.log_after(item(2), 0, 100).unwrap().is_empty());
    assert!(store.load(item(1)).unwrap() == c);
    // A row whose bytes name another seq is corrupt.
    drop(store);
    let raw = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
    raw.execute("UPDATE log SET seq = seq + 100 WHERE seq = 1", [])
        .unwrap();
    drop(raw);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(
        store.log_after(item(1), 0, 100).err(),
        Some(StoreError::Corrupt)
    );
}

#[test]
fn one_writer_per_database() {
    let dir = tempfile::tempdir().unwrap();
    let first = Store::open(dir.path()).unwrap();
    assert_eq!(Store::open(dir.path()).err(), Some(StoreError::Locked));
    drop(first);
    assert!(Store::open(dir.path()).is_ok());
}

/// A version-1 index (canonical tables only) gains the member tables, after a backup, and keeps
/// its data (ADR-008 §4, expand only).
#[test]
fn a_version_one_index_is_upgraded_after_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let (mut c, batches) = sample();
    store.save(item(1), &c, &batches[0]).unwrap();
    commit(&mut store, item(1), &mut c, &batches[1]);
    drop(store);
    let raw = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
    raw.execute_batch(
        "DROP TABLE synced; DROP TABLE file_ids; DROP TABLE outbox; DROP TABLE cursors;
         DROP TABLE intents; DROP TABLE log; DROP TABLE marks; DROP INDEX last_by_entry;
         ALTER TABLE history_name DROP COLUMN forced; PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(raw);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.schema_version().unwrap(), 5);
    assert!(store.load(item(1)).unwrap() == c);
    assert!(dir.path().join(format!("{DB_FILE}.bak-1")).exists());
}

#[test]
fn a_newer_schema_is_never_read() {
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    let raw = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
    raw.pragma_update(None, "user_version", 99).unwrap();
    drop(raw);
    assert_eq!(Store::open(dir.path()).err(), Some(StoreError::NewerSchema));
}

#[test]
fn tampered_rows_are_reported_as_corrupt() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let (mut c, batches) = sample();
    store.save(item(1), &c, &batches[0]).unwrap();
    commit(&mut store, item(1), &mut c, &batches[1]);
    drop(store);
    let raw = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
    // Two live entries with one key in the same directory.
    raw.execute(
        "UPDATE entries SET name = 'F.TXT', parent = ?1 WHERE id = ?2",
        rusqlite::params![id(1).as_bytes(), id(3).as_bytes()],
    )
    .unwrap();
    raw.execute(
        "UPDATE entries SET name = 'f.txt', parent = ?1 WHERE id = ?2",
        rusqlite::params![id(1).as_bytes(), id(4).as_bytes()],
    )
    .unwrap();
    drop(raw);
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.load(item(1)).err(), Some(StoreError::Corrupt));
    let raw = rusqlite::Connection::open(dir.path().join(DB_FILE)).unwrap();
    raw.execute("UPDATE entries SET kind = 7", []).unwrap();
    drop(raw);
    assert_eq!(store.load(item(1)).err(), Some(StoreError::Corrupt));
}

#[test]
fn a_save_that_disagrees_with_the_state_writes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut store = Store::open(dir.path()).unwrap();
    let (c, batches) = sample();
    // Events of the second batch, but the state was never advanced: refused before writing.
    assert_eq!(
        store.save(item(1), &c, &batches[1]),
        Err(StoreError::Corrupt)
    );
    assert!(store.load(item(1)).unwrap() == Canonical::new());
}

#[cfg(unix)]
#[test]
fn database_and_lock_are_private_to_the_user() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    drop(Store::open(dir.path()).unwrap());
    for file in [DB_FILE, cpfs_index::LOCK_FILE] {
        let mode = std::fs::metadata(dir.path().join(file))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{file}");
    }
}

proptest! {
    /// Any sequence of accepted events, saved one at a time, reloads to the same state.
    #[test]
    fn every_saved_prefix_reloads_exactly(
        picks in prop::collection::vec((0u8..5, prop::option::of(0u8..5), 0usize..4, any::<bool>(), 0u8..3, 0usize..3), 1..25)
    ) {
        let dir = tempfile::tempdir().unwrap();
        let mut store = Store::open(dir.path()).unwrap();
        let mut c = Canonical::new();
        for (entry, parent, name, is_dir, by, status) in picks {
            let s = c.head() + 1;
            let kind = if is_dir { EntryKind::Dir } else { EntryKind::File };
            let mut st = state(parent.map(id), ["a", "B", "é", "e\u{301}"][name], kind, s, by, entry);
            st.status = [Status::Live, Status::Deleted, Status::Purged][status];
            let event = accept(s, id(entry), by, st);
            let mut next = c.clone();
            if next.apply(&event).is_err() {
                continue;
            }
            store.save(item(1), &next, std::slice::from_ref(&event)).unwrap();
            c = next;
            prop_assert!(store.load(item(1)).unwrap() == c);
        }
    }
}
