//! SQLite storage of the local state (ADR-008). One database per device and OS user, one
//! writer per database, every batch of events committed in a single transaction.
use crate::{
    BlobId, Canonical, CanonicalParts, Content, ContentChange, EntryId, EntryKind, EntryState,
    Event, ExistChange, Group, History, Mark, ModelError, NameChange, Proposal, ProposalId,
    RejectCode, Seq, Sha256, Status, Synced, decode_proposal, decode_segment, encode_proposal,
    encode_segment,
};
use cpfs_core_types::{Classify, DeviceId, ErrorClass, SyncItemId};
use cpfs_path_model::Name;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt,
    fs::{File, OpenOptions, TryLockError},
    path::Path,
    time::Duration,
};

pub const DB_FILE: &str = "state.db";
pub const LOCK_FILE: &str = "state.lock";
/// Cursor holding the last outbox position ever given (positions are never reused).
pub const OUTBOX_LAST: &str = "outbox.last";

/// Forward-only migrations; `PRAGMA user_version` is the number applied (ADR-008 §4).
const MIGRATIONS: &[&str] = &[
    "
CREATE TABLE kv (item BLOB NOT NULL, key TEXT NOT NULL, value INTEGER NOT NULL,
    PRIMARY KEY (item, key));
CREATE TABLE entries (item BLOB NOT NULL, id BLOB NOT NULL, parent BLOB, name TEXT NOT NULL,
    kind INTEGER NOT NULL, status INTEGER NOT NULL,
    blob BLOB, sha256 BLOB, size INTEGER, mtime_ms INTEGER,
    vc_seq INTEGER NOT NULL, vc_by BLOB NOT NULL, vn_seq INTEGER NOT NULL, vn_by BLOB NOT NULL,
    ve_seq INTEGER NOT NULL, ve_by BLOB NOT NULL,
    PRIMARY KEY (item, id));
CREATE TABLE history_content (item BLOB NOT NULL, entry BLOB NOT NULL, pos INTEGER NOT NULL,
    seq INTEGER NOT NULL, sha256 BLOB NOT NULL, by BLOB NOT NULL, PRIMARY KEY (item, entry, pos));
CREATE TABLE history_name (item BLOB NOT NULL, entry BLOB NOT NULL, pos INTEGER NOT NULL,
    seq INTEGER NOT NULL, name TEXT NOT NULL, parent BLOB, by BLOB NOT NULL,
    PRIMARY KEY (item, entry, pos));
CREATE TABLE history_exist (item BLOB NOT NULL, entry BLOB NOT NULL, pos INTEGER NOT NULL,
    seq INTEGER NOT NULL, status INTEGER NOT NULL, by BLOB NOT NULL,
    PRIMARY KEY (item, entry, pos));
CREATE TABLE created_as (item BLOB NOT NULL, entry BLOB NOT NULL, name TEXT NOT NULL,
    PRIMARY KEY (item, entry));
CREATE TABLE processed (item BLOB NOT NULL, proposal BLOB NOT NULL, seq INTEGER NOT NULL,
    PRIMARY KEY (item, proposal));
CREATE TABLE last_by (item BLOB NOT NULL, device BLOB NOT NULL, entry BLOB NOT NULL,
    grp INTEGER NOT NULL, seq INTEGER NOT NULL, PRIMARY KEY (item, device, entry, grp));
CREATE TABLE aliases (item BLOB NOT NULL, entry BLOB NOT NULL, target BLOB NOT NULL,
    PRIMARY KEY (item, entry));
",
    "
CREATE TABLE synced (item BLOB NOT NULL, entry BLOB NOT NULL, kind INTEGER NOT NULL,
    content_seq INTEGER NOT NULL, exist_seq INTEGER NOT NULL, live INTEGER NOT NULL, sha256 BLOB,
    name_seq INTEGER NOT NULL, parent BLOB, name TEXT NOT NULL,
    held_content INTEGER, held_exist INTEGER, PRIMARY KEY (item, entry));
CREATE TABLE file_ids (item BLOB NOT NULL, entry BLOB NOT NULL, file_id BLOB NOT NULL,
    PRIMARY KEY (item, entry), UNIQUE (item, file_id));
CREATE TABLE outbox (item BLOB NOT NULL, proposal BLOB NOT NULL, pos INTEGER NOT NULL,
    bytes BLOB NOT NULL, PRIMARY KEY (item, proposal));
CREATE TABLE cursors (item BLOB NOT NULL, name TEXT NOT NULL, value INTEGER NOT NULL,
    PRIMARY KEY (item, name));
CREATE TABLE intents (item BLOB NOT NULL, id INTEGER NOT NULL, kind TEXT NOT NULL,
    body BLOB NOT NULL, step INTEGER NOT NULL, PRIMARY KEY (item, id));
",
    "
CREATE TABLE log (item BLOB NOT NULL, seq INTEGER NOT NULL, bytes BLOB NOT NULL,
    PRIMARY KEY (item, seq));
CREATE TABLE marks (item BLOB NOT NULL, name TEXT NOT NULL, value BLOB NOT NULL,
    PRIMARY KEY (item, name));
",
    // Rewriting one entry deletes its `last_by` rows: without this index each delete scanned
    // the whole table (10 000 entries took 5 s to commit).
    "
CREATE INDEX last_by_entry ON last_by (item, entry);
",
    // D49: renames the hub made for a collision are told apart from names someone chose.
    "
ALTER TABLE history_name ADD COLUMN forced INTEGER NOT NULL DEFAULT 0;
",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StoreError {
    /// Another process holds the database (one agent per index, ADR-008 §1).
    Locked,
    /// Written by a newer app version; never read it (N6, ADR-008 §4).
    NewerSchema,
    Io,
    Sqlite,
    /// Stored rows break a canonical invariant.
    Corrupt,
}

impl Classify for StoreError {
    fn class(&self) -> ErrorClass {
        match self {
            Self::Locked | Self::NewerSchema | Self::Corrupt => ErrorClass::NeedsUser,
            Self::Io | Self::Sqlite => ErrorClass::Retryable,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Locked => "index.locked",
            Self::NewerSchema => "index.newer_schema",
            Self::Io => "index.io",
            Self::Sqlite => "index.sqlite",
            Self::Corrupt => "index.corrupt",
        }
    }
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for StoreError {}

impl From<rusqlite::Error> for StoreError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Sqlite
    }
}

impl From<ModelError> for StoreError {
    fn from(_: ModelError) -> Self {
        Self::Corrupt
    }
}

/// The open database, holding the writer lock for its lifetime.
pub struct Store {
    conn: Connection,
    _lock: File,
}

fn private_file(path: &Path) -> Result<File, StoreError> {
    let mut options = OpenOptions::new();
    options.create(true).read(true).write(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path).map_err(|_| StoreError::Io)
}

fn kind_code(kind: EntryKind) -> i64 {
    match kind {
        EntryKind::File => 1,
        EntryKind::Dir => 2,
    }
}
fn status_code(status: Status) -> i64 {
    match status {
        Status::Live => 1,
        Status::Deleted => 2,
        Status::Purged => 3,
    }
}
fn group_code(group: Group) -> i64 {
    match group {
        Group::ContentExist => 1,
        Group::Name => 2,
    }
}
fn kind_of(code: i64) -> Result<EntryKind, StoreError> {
    match code {
        1 => Ok(EntryKind::File),
        2 => Ok(EntryKind::Dir),
        _ => Err(StoreError::Corrupt),
    }
}
fn status_of(code: i64) -> Result<Status, StoreError> {
    match code {
        1 => Ok(Status::Live),
        2 => Ok(Status::Deleted),
        3 => Ok(Status::Purged),
        _ => Err(StoreError::Corrupt),
    }
}
fn group_of(code: i64) -> Result<Group, StoreError> {
    match code {
        1 => Ok(Group::ContentExist),
        2 => Ok(Group::Name),
        _ => Err(StoreError::Corrupt),
    }
}
fn bytes<const N: usize>(v: Vec<u8>) -> Result<[u8; N], StoreError> {
    v.try_into().map_err(|_| StoreError::Corrupt)
}
fn seq(v: i64) -> Result<Seq, StoreError> {
    Seq::new(u64::try_from(v).map_err(|_| StoreError::Corrupt)?).map_err(StoreError::from)
}
fn position(v: usize) -> Result<i64, StoreError> {
    i64::try_from(v).map_err(|_| StoreError::Corrupt)
}
fn uint(v: i64) -> Result<u64, StoreError> {
    u64::try_from(v).map_err(|_| StoreError::Corrupt)
}
fn int(v: u64) -> Result<i64, StoreError> {
    i64::try_from(v).map_err(|_| StoreError::Corrupt)
}
fn name(text: String) -> Result<Name, StoreError> {
    Name::parse(&text).map_err(|_| StoreError::Corrupt)
}
fn entry_id(v: Vec<u8>) -> Result<EntryId, StoreError> {
    Ok(EntryId::from_bytes(bytes(v)?))
}
fn device(v: Vec<u8>) -> Result<DeviceId, StoreError> {
    Ok(DeviceId::from_bytes(bytes(v)?))
}
fn mark(s: i64, by: Vec<u8>) -> Result<Mark, StoreError> {
    Ok(Mark {
        seq: seq(s)?,
        by: device(by)?,
    })
}

/// Entries named by an event, whose rows must be rewritten.
fn touched(event: &Event) -> Option<EntryId> {
    match event {
        Event::Accept { entry, .. }
        | Event::ConflictCopy { entry, .. }
        | Event::RenameForCollision { entry, .. }
        | Event::Undelete { entry, .. }
        | Event::Purge { entry, .. } => Some(*entry),
        Event::Reject { .. } | Event::BatchReject { .. } | Event::Verdict { .. } => None,
    }
}

/// The statements that rewrite one entry's rows, prepared once per save.
struct EntryWriter<'t> {
    entry: rusqlite::Statement<'t>,
    clear: [rusqlite::Statement<'t>; 4],
    content: rusqlite::Statement<'t>,
    name: rusqlite::Statement<'t>,
    exist: rusqlite::Statement<'t>,
    created: rusqlite::Statement<'t>,
    last_by: rusqlite::Statement<'t>,
}

impl<'t> EntryWriter<'t> {
    fn new(tx: &'t Transaction<'_>) -> Result<Self, StoreError> {
        let clear = |table: &str| {
            tx.prepare(&format!(
                "DELETE FROM {table} WHERE item = ?1 AND entry = ?2"
            ))
        };
        Ok(Self {
            entry: tx.prepare(
                "INSERT OR REPLACE INTO entries VALUES
                 (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?,
            clear: [
                clear("history_content")?,
                clear("history_name")?,
                clear("history_exist")?,
                clear("last_by")?,
            ],
            content: tx.prepare("INSERT INTO history_content VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?,
            name: tx.prepare("INSERT INTO history_name VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?,
            exist: tx.prepare("INSERT INTO history_exist VALUES (?1, ?2, ?3, ?4, ?5, ?6)")?,
            created: tx.prepare("INSERT OR REPLACE INTO created_as VALUES (?1, ?2, ?3)")?,
            last_by: tx.prepare("INSERT INTO last_by VALUES (?1, ?2, ?3, ?4, ?5)")?,
        })
    }

    fn write(&mut self, item: &[u8], state: &Canonical, id: EntryId) -> Result<(), StoreError> {
        let e = state.entry(&id).ok_or(StoreError::Corrupt)?;
        let c = e.content;
        self.entry.execute(params![
            item,
            id.as_bytes(),
            e.parent.map(|p| p.as_bytes().to_vec()),
            e.name.as_str(),
            kind_code(e.kind),
            status_code(e.status),
            c.map(|c| c.blob.as_bytes().to_vec()),
            c.map(|c| c.sha256.as_bytes().to_vec()),
            c.map(|c| int(c.size)).transpose()?,
            c.map(|c| c.mtime_ms),
            int(e.ver_content.seq.get())?,
            e.ver_content.by.as_bytes(),
            int(e.ver_name.seq.get())?,
            e.ver_name.by.as_bytes(),
            int(e.ver_exist.seq.get())?,
            e.ver_exist.by.as_bytes(),
        ])?;
        for stmt in &mut self.clear {
            stmt.execute(params![item, id.as_bytes()])?;
        }
        let history = state.history(&id).ok_or(StoreError::Corrupt)?;
        for (pos, h) in history.content.iter().enumerate() {
            self.content.execute(params![
                item,
                id.as_bytes(),
                position(pos)?,
                int(h.seq.get())?,
                h.sha256.as_bytes(),
                h.by.as_bytes()
            ])?;
        }
        for (pos, h) in history.name.iter().enumerate() {
            self.name.execute(params![
                item,
                id.as_bytes(),
                position(pos)?,
                int(h.seq.get())?,
                h.name.as_str(),
                h.parent.map(|p| p.as_bytes().to_vec()),
                h.by.as_bytes(),
                h.forced
            ])?;
        }
        for (pos, h) in history.exist.iter().enumerate() {
            self.exist.execute(params![
                item,
                id.as_bytes(),
                position(pos)?,
                int(h.seq.get())?,
                status_code(h.status),
                h.by.as_bytes()
            ])?;
        }
        if let Some(asked) = &history.created_as {
            self.created
                .execute(params![item, id.as_bytes(), asked.as_str()])?;
        }
        for (device, group, s) in state.last_by_of(id) {
            self.last_by.execute(params![
                item,
                device.as_bytes(),
                id.as_bytes(),
                group_code(group),
                int(s.get())?
            ])?;
        }
        Ok(())
    }
}

impl Store {
    /// Opens or creates `state.db` in `dir` with WAL and `synchronous=FULL` (every commit is
    /// fsynced, ADR-008 §1) and takes the writer lock.
    pub fn open(dir: &Path) -> Result<Self, StoreError> {
        let lock = private_file(&dir.join(LOCK_FILE))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(StoreError::Locked),
            Err(TryLockError::Error(_)) => return Err(StoreError::Io),
        }
        let db = dir.join(DB_FILE);
        drop(private_file(&db)?);
        let conn = Connection::open(&db)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "FULL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let mut store = Self { conn, _lock: lock };
        store.migrate(dir)?;
        Ok(store)
    }

    pub fn schema_version(&self) -> Result<u32, StoreError> {
        Ok(self
            .conn
            .pragma_query_value(None, "user_version", |row| row.get(0))?)
    }

    fn migrate(&mut self, dir: &Path) -> Result<(), StoreError> {
        let current = usize::try_from(self.schema_version()?).map_err(|_| StoreError::Corrupt)?;
        if current > MIGRATIONS.len() {
            return Err(StoreError::NewerSchema);
        }
        if current == MIGRATIONS.len() {
            return Ok(());
        }
        if current > 0 {
            // Backup before changing anything, through SQLite itself (ADR-008 §4).
            let backup = dir.join(format!("{DB_FILE}.bak-{current}"));
            let backup = backup.to_str().ok_or(StoreError::Io)?;
            self.conn.execute("VACUUM INTO ?1", [backup])?;
        }
        let tx = self.conn.transaction()?;
        for (index, sql) in MIGRATIONS.iter().enumerate().skip(current) {
            tx.execute_batch(sql)?;
            tx.pragma_update(None, "user_version", position(index + 1)?)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Persists the effect of `events`, already applied to `state`, in one transaction. A
    /// crash before commit leaves the previous state; replaying the same Drive objects is
    /// harmless (I4, ADR-008 §3).
    pub fn save(
        &mut self,
        item: SyncItemId,
        state: &Canonical,
        events: &[Event],
    ) -> Result<(), StoreError> {
        if events.last().is_some_and(|e| e.seq().get() != state.head()) {
            return Err(StoreError::Corrupt);
        }
        let tx = self.conn.transaction()?;
        Self::save_events(&tx, item, state, events)?;
        tx.commit()?;
        Ok(())
    }

    /// The canonical part of a save, inside the caller's transaction.
    fn save_events(
        tx: &Transaction<'_>,
        item: SyncItemId,
        state: &Canonical,
        events: &[Event],
    ) -> Result<(), StoreError> {
        let item = item.as_bytes().to_vec();
        let mut entries = BTreeSet::new();
        let mut processed = tx.prepare("INSERT OR REPLACE INTO processed VALUES (?1, ?2, ?3)")?;
        let mut alias = tx.prepare("INSERT OR REPLACE INTO aliases VALUES (?1, ?2, ?3)")?;
        for event in events {
            if let Some(id) = touched(event) {
                entries.insert(id);
            }
            match event {
                Event::Accept { seq, proposal, .. } | Event::Reject { seq, proposal, .. } => {
                    processed.execute(params![item, proposal.as_bytes(), int(seq.get())?])?;
                }
                _ => {}
            }
            if let Event::Reject {
                entry,
                code: RejectCode::CreateMergedDir,
                existing: Some(target),
                ..
            } = event
            {
                alias.execute(params![item, entry.as_bytes(), target.as_bytes()])?;
            }
        }
        // Statements are prepared once per save, not once per row (10 000 entries: 1.3 s → less).
        let mut writer = EntryWriter::new(tx)?;
        for id in entries {
            writer.write(&item, state, id)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO kv VALUES (?1, 'head', ?2)",
            params![item, int(state.head())?],
        )?;
        Ok(())
    }

    /// Loads the canonical state of `item`; an empty state if it was never saved.
    pub fn load(&self, item: SyncItemId) -> Result<Canonical, StoreError> {
        let item = item.as_bytes().to_vec();
        let head: Option<i64> = self
            .conn
            .query_row(
                "SELECT value FROM kv WHERE item = ?1 AND key = 'head'",
                [&item],
                |r| r.get(0),
            )
            .optional()?;
        let mut parts = CanonicalParts {
            head: head.map_or(Ok(0), |h| u64::try_from(h).map_err(|_| StoreError::Corrupt))?,
            ..CanonicalParts::default()
        };
        let mut stmt = self.conn.prepare(
            "SELECT id, parent, name, kind, status, blob, sha256, size, mtime_ms,
                    vc_seq, vc_by, vn_seq, vn_by, ve_seq, ve_by FROM entries WHERE item = ?1",
        )?;
        let rows = stmt.query_map([&item], |r| {
            Ok((
                (
                    r.get::<_, Vec<u8>>(0)?,
                    r.get::<_, Option<Vec<u8>>>(1)?,
                    r.get::<_, String>(2)?,
                ),
                (r.get::<_, i64>(3)?, r.get::<_, i64>(4)?),
                (
                    r.get::<_, Option<Vec<u8>>>(5)?,
                    r.get::<_, Option<Vec<u8>>>(6)?,
                    r.get::<_, Option<i64>>(7)?,
                    r.get::<_, Option<i64>>(8)?,
                ),
                (
                    (r.get::<_, i64>(9)?, r.get::<_, Vec<u8>>(10)?),
                    (r.get::<_, i64>(11)?, r.get::<_, Vec<u8>>(12)?),
                    (r.get::<_, i64>(13)?, r.get::<_, Vec<u8>>(14)?),
                ),
            ))
        })?;
        for row in rows {
            let ((id, parent, n), (kind, status), (blob, sha, size, mtime), (vc, vn, ve)) = row?;
            let content = match (blob, sha, size, mtime) {
                (Some(blob), Some(sha), Some(size), Some(mtime_ms)) => Some(Content {
                    blob: BlobId::from_bytes(bytes(blob)?),
                    sha256: Sha256::from_bytes(bytes(sha)?),
                    size: u64::try_from(size).map_err(|_| StoreError::Corrupt)?,
                    mtime_ms,
                }),
                (None, None, None, None) => None,
                _ => return Err(StoreError::Corrupt),
            };
            parts.entries.push((
                entry_id(id)?,
                EntryState {
                    parent: parent.map(entry_id).transpose()?,
                    name: name(n)?,
                    kind: kind_of(kind)?,
                    status: status_of(status)?,
                    content,
                    ver_content: mark(vc.0, vc.1)?,
                    ver_name: mark(vn.0, vn.1)?,
                    ver_exist: mark(ve.0, ve.1)?,
                },
            ));
        }
        let mut histories = std::collections::BTreeMap::<EntryId, History>::new();
        for (id, _) in &parts.entries {
            histories.insert(*id, History::default());
        }
        let history =
            |table: &str| format!("SELECT * FROM {table} WHERE item = ?1 ORDER BY entry, pos");
        let mut stmt = self.conn.prepare(&history("history_content"))?;
        let rows = stmt.query_map([&item], |r| {
            Ok((
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(3)?,
                r.get::<_, Vec<u8>>(4)?,
                r.get::<_, Vec<u8>>(5)?,
            ))
        })?;
        for row in rows {
            let (entry, s, sha, by) = row?;
            let h = histories
                .get_mut(&entry_id(entry)?)
                .ok_or(StoreError::Corrupt)?;
            h.content.push(ContentChange {
                seq: seq(s)?,
                sha256: Sha256::from_bytes(bytes(sha)?),
                by: device(by)?,
            });
        }
        let mut stmt = self.conn.prepare(&history("history_name"))?;
        let rows = stmt.query_map([&item], |r| {
            Ok((
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, Option<Vec<u8>>>(5)?,
                r.get::<_, Vec<u8>>(6)?,
                r.get::<_, bool>(7)?,
            ))
        })?;
        for row in rows {
            let (entry, s, n, parent, by, forced) = row?;
            let h = histories
                .get_mut(&entry_id(entry)?)
                .ok_or(StoreError::Corrupt)?;
            h.name.push(NameChange {
                seq: seq(s)?,
                name: name(n)?,
                parent: parent.map(entry_id).transpose()?,
                by: device(by)?,
                forced,
            });
        }
        let mut stmt = self.conn.prepare(&history("history_exist"))?;
        let rows = stmt.query_map([&item], |r| {
            Ok((
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, Vec<u8>>(5)?,
            ))
        })?;
        for row in rows {
            let (entry, s, status, by) = row?;
            let h = histories
                .get_mut(&entry_id(entry)?)
                .ok_or(StoreError::Corrupt)?;
            h.exist.push(ExistChange {
                seq: seq(s)?,
                status: status_of(status)?,
                by: device(by)?,
            });
        }
        let mut stmt = self
            .conn
            .prepare("SELECT entry, name FROM created_as WHERE item = ?1")?;
        let rows = stmt.query_map([&item], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, String>(1)?))
        })?;
        for row in rows {
            let (entry, n) = row?;
            histories
                .get_mut(&entry_id(entry)?)
                .ok_or(StoreError::Corrupt)?
                .created_as = Some(name(n)?);
        }
        parts.history = histories.into_iter().collect();
        let mut stmt = self
            .conn
            .prepare("SELECT proposal, seq FROM processed WHERE item = ?1")?;
        let rows = stmt.query_map([&item], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, i64>(1)?))
        })?;
        for row in rows {
            let (p, s) = row?;
            parts
                .processed
                .push((ProposalId::from_bytes(bytes(p)?), seq(s)?));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT device, entry, grp, seq FROM last_by WHERE item = ?1")?;
        let rows = stmt.query_map([&item], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, Vec<u8>>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })?;
        for row in rows {
            let (d, e, g, s) = row?;
            parts
                .last_by
                .push((device(d)?, entry_id(e)?, group_of(g)?, seq(s)?));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT entry, target FROM aliases WHERE item = ?1")?;
        let rows = stmt.query_map([&item], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })?;
        for row in rows {
            let (a, b) = row?;
            parts.aliases.push((entry_id(a)?, entry_id(b)?));
        }
        Ok(Canonical::restore(parts)?)
    }
}

/// What one sync round of a member changes, committed in one transaction (ADR-008 §3): canonical
/// events, layer (b), the file-id map, the outbox and the cursors. The depot feed cursor is
/// saved with the results it covers, never before (no change is skipped after a crash).
#[derive(Default)]
pub struct MemberWrite<'a> {
    /// Events already applied to `state` (empty: the canonical state is unchanged).
    pub events: &'a [Event],
    pub state: Option<&'a Canonical>,
    /// `None` removes the entry's layer (b).
    pub synced: &'a [(EntryId, Option<Synced>)],
    /// Platform file identity of an entry on this disk; `None` forgets it.
    pub file_ids: &'a [(EntryId, Option<Vec<u8>>)],
    /// Proposals frozen into the outbox, in send order.
    pub queued: &'a [Proposal],
    /// Proposals whose result arrived.
    pub done: &'a [ProposalId],
    pub cursors: &'a [(&'a str, u64)],
    /// Small byte values kept with the cursors (a segment hash, the name of the last object
    /// read).
    pub marks: &'a [(&'a str, &'a [u8])],
    /// The hub keeps `events` in its log until they are published and checkpointed.
    pub log: bool,
}

/// A member's persisted layer (b) and send state.
#[derive(Debug, Default, PartialEq)]
pub struct MemberState {
    pub synced: BTreeMap<EntryId, Synced>,
    pub file_ids: BTreeMap<EntryId, Vec<u8>>,
    /// Outbox in send order with each proposal's position, decoded from the frozen bytes.
    pub outbox: Vec<(u64, Proposal)>,
    pub cursors: BTreeMap<String, u64>,
    pub marks: BTreeMap<String, Vec<u8>>,
}

/// A multi-step disk operation in flight (ADR-008 §3): the runtime finishes or undoes it at
/// start-up, before the first scan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Intent {
    pub id: u64,
    pub kind: String,
    pub body: Vec<u8>,
    pub step: u32,
}

fn opt_int(v: Option<u64>) -> Result<Option<i64>, StoreError> {
    v.map(int).transpose()
}

impl Store {
    pub fn commit_member(
        &mut self,
        item: SyncItemId,
        write: &MemberWrite<'_>,
    ) -> Result<(), StoreError> {
        let tx = self.conn.transaction()?;
        if let Some(state) = write.state {
            if write
                .events
                .last()
                .is_some_and(|e| e.seq().get() != state.head())
            {
                return Err(StoreError::Corrupt);
            }
            Self::save_events(&tx, item, state, write.events)?;
        } else if !write.events.is_empty() {
            return Err(StoreError::Corrupt);
        }
        let it = item.as_bytes().as_slice();
        // Each statement is prepared once per write, not once per row.
        if write.log {
            let mut log = tx.prepare("INSERT INTO log VALUES (?1, ?2, ?3)")?;
            for event in write.events {
                log.execute(params![
                    it,
                    int(event.seq().get())?,
                    encode_segment(std::slice::from_ref(event))?
                ])?;
            }
        }
        let mut forget = tx.prepare("DELETE FROM synced WHERE item = ?1 AND entry = ?2")?;
        let mut remember = tx.prepare(
            "INSERT OR REPLACE INTO synced VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
        )?;
        for (entry, synced) in write.synced {
            match synced {
                None => {
                    forget.execute(params![it, entry.as_bytes()])?;
                }
                Some(b) => {
                    remember.execute(params![
                        it,
                        entry.as_bytes(),
                        kind_code(b.kind),
                        int(b.content_seq)?,
                        int(b.exist_seq)?,
                        b.live,
                        b.sha256.map(|s| s.as_bytes().to_vec()),
                        int(b.name_seq)?,
                        b.parent.map(|p| p.as_bytes().to_vec()),
                        b.name.as_str(),
                        opt_int(b.held_base.map(|h| h.0))?,
                        opt_int(b.held_base.map(|h| h.1))?,
                    ])?;
                }
            }
        }
        // All removals before any insert: two entries may swap file ids in one write.
        let mut unbind = tx.prepare("DELETE FROM file_ids WHERE item = ?1 AND entry = ?2")?;
        for (entry, _) in write.file_ids {
            unbind.execute(params![it, entry.as_bytes()])?;
        }
        let mut bind = tx.prepare("INSERT INTO file_ids VALUES (?1, ?2, ?3)")?;
        for (entry, file_id) in write.file_ids {
            if let Some(id) = file_id {
                bind.execute(params![it, entry.as_bytes(), id])?;
            }
        }
        let mut settled = tx.prepare("DELETE FROM outbox WHERE item = ?1 AND proposal = ?2")?;
        for id in write.done {
            settled.execute(params![it, id.as_bytes()])?;
        }
        // Positions only grow, also past proposals already settled and removed: the runtime
        // tracks what it sent by position.
        let next: i64 = tx.query_row(
            "SELECT max(coalesce((SELECT max(pos) FROM outbox WHERE item = ?1), 0),
                        coalesce((SELECT value FROM cursors WHERE item = ?1 AND name = ?2), 0)) + 1",
            params![it, OUTBOX_LAST],
            |r| r.get(0),
        )?;
        let mut last = next - 1;
        let mut queue = tx.prepare("INSERT OR IGNORE INTO outbox VALUES (?1, ?2, ?3, ?4)")?;
        for proposal in write.queued {
            let bytes = encode_proposal(proposal)?;
            // Frozen once: a proposal already queued keeps its first bytes (ADR-008 §2).
            let added = queue.execute(params![it, proposal.id.as_bytes(), last + 1, bytes])?;
            last += i64::try_from(added).map_err(|_| StoreError::Corrupt)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO cursors VALUES (?1, ?2, ?3)",
            params![it, OUTBOX_LAST, last],
        )?;
        for (name, value) in write.cursors {
            tx.execute(
                "INSERT OR REPLACE INTO cursors VALUES (?1, ?2, ?3)",
                params![it, name, int(*value)?],
            )?;
        }
        for (name, value) in write.marks {
            tx.execute(
                "INSERT OR REPLACE INTO marks VALUES (?1, ?2, ?3)",
                params![it, name, value],
            )?;
        }
        // Prepared statements borrow the transaction: released before it commits.
        drop((forget, remember, unbind, bind, settled, queue));
        tx.commit()?;
        Ok(())
    }

    /// Logged events with `seq > after`, oldest first, at most `limit`.
    pub fn log_after(
        &self,
        item: SyncItemId,
        after: u64,
        limit: usize,
    ) -> Result<Vec<Event>, StoreError> {
        let mut stmt = self.conn.prepare(
            "SELECT seq, bytes FROM log WHERE item = ?1 AND seq > ?2 ORDER BY seq LIMIT ?3",
        )?;
        let rows = stmt.query_map(
            params![item.as_bytes().as_slice(), int(after)?, position(limit)?],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?)),
        )?;
        let mut events = Vec::new();
        for row in rows {
            let (n, bytes) = row?;
            let mut one = decode_segment(&bytes)?;
            match (one.pop(), one.is_empty()) {
                (Some(event), true) if event.seq().get() == uint(n)? => events.push(event),
                _ => return Err(StoreError::Corrupt),
            }
        }
        Ok(events)
    }

    pub fn load_member(&self, item: SyncItemId) -> Result<MemberState, StoreError> {
        let it = item.as_bytes().as_slice();
        let mut state = MemberState::default();
        let mut stmt = self.conn.prepare(
            "SELECT entry, kind, content_seq, exist_seq, live, sha256, name_seq, parent, name,
                    held_content, held_exist FROM synced WHERE item = ?1",
        )?;
        let rows = stmt.query_map(params![it], |r| {
            Ok((
                r.get::<_, Vec<u8>>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, bool>(4)?,
                r.get::<_, Option<Vec<u8>>>(5)?,
                r.get::<_, i64>(6)?,
                r.get::<_, Option<Vec<u8>>>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, Option<i64>>(9)?,
                r.get::<_, Option<i64>>(10)?,
            ))
        })?;
        for row in rows {
            let (entry, kind, cs, es, live, sha, ns, parent, text, hc, he) = row?;
            let held_base = match (hc, he) {
                (Some(c), Some(e)) => Some((uint(c)?, uint(e)?)),
                (None, None) => None,
                _ => return Err(StoreError::Corrupt),
            };
            state.synced.insert(
                entry_id(entry)?,
                Synced {
                    kind: kind_of(kind)?,
                    content_seq: uint(cs)?,
                    exist_seq: uint(es)?,
                    live,
                    sha256: sha.map(|s| bytes(s).map(Sha256::from_bytes)).transpose()?,
                    name_seq: uint(ns)?,
                    parent: parent.map(entry_id).transpose()?,
                    name: name(text)?,
                    held_base,
                },
            );
        }
        let mut stmt = self
            .conn
            .prepare("SELECT entry, file_id FROM file_ids WHERE item = ?1")?;
        for row in stmt.query_map(params![it], |r| {
            Ok((r.get::<_, Vec<u8>>(0)?, r.get::<_, Vec<u8>>(1)?))
        })? {
            let (entry, id) = row?;
            state.file_ids.insert(entry_id(entry)?, id);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT pos, bytes FROM outbox WHERE item = ?1 ORDER BY pos")?;
        for row in stmt.query_map(params![it], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
        })? {
            let (pos, bytes) = row?;
            state.outbox.push((uint(pos)?, decode_proposal(&bytes)?));
        }
        let mut stmt = self
            .conn
            .prepare("SELECT name, value FROM cursors WHERE item = ?1")?;
        for row in stmt.query_map(params![it], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
        })? {
            let (key, value) = row?;
            state.cursors.insert(key, uint(value)?);
        }
        let mut stmt = self
            .conn
            .prepare("SELECT name, value FROM marks WHERE item = ?1")?;
        for row in stmt.query_map(params![it], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, Vec<u8>>(1)?))
        })? {
            let (key, value) = row?;
            state.marks.insert(key, value);
        }
        Ok(state)
    }

    /// Records an intent before its first disk step (committed, so a crash leaves it behind).
    pub fn begin_intent(
        &mut self,
        item: SyncItemId,
        kind: &str,
        body: &[u8],
    ) -> Result<u64, StoreError> {
        let it = item.as_bytes().as_slice();
        let tx = self.conn.transaction()?;
        let id: i64 = tx.query_row(
            "SELECT coalesce(max(id), 0) + 1 FROM intents WHERE item = ?1",
            params![it],
            |r| r.get(0),
        )?;
        tx.execute(
            "INSERT INTO intents VALUES (?1, ?2, ?3, ?4, 0)",
            params![it, id, kind, body],
        )?;
        tx.commit()?;
        uint(id)
    }

    /// Marks a step of the intent done.
    pub fn advance_intent(
        &mut self,
        item: SyncItemId,
        id: u64,
        step: u32,
    ) -> Result<(), StoreError> {
        let changed = self.conn.execute(
            "UPDATE intents SET step = ?3 WHERE item = ?1 AND id = ?2",
            params![item.as_bytes().as_slice(), int(id)?, step],
        )?;
        if changed == 1 {
            Ok(())
        } else {
            Err(StoreError::Corrupt)
        }
    }

    pub fn finish_intent(&mut self, item: SyncItemId, id: u64) -> Result<(), StoreError> {
        self.conn.execute(
            "DELETE FROM intents WHERE item = ?1 AND id = ?2",
            params![item.as_bytes().as_slice(), int(id)?],
        )?;
        Ok(())
    }

    /// Intents left by a crash, oldest first.
    pub fn open_intents(&self, item: SyncItemId) -> Result<Vec<Intent>, StoreError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, kind, body, step FROM intents WHERE item = ?1 ORDER BY id")?;
        let rows = stmt.query_map(params![item.as_bytes().as_slice()], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Vec<u8>>(2)?,
                r.get::<_, u32>(3)?,
            ))
        })?;
        rows.map(|row| {
            let (id, kind, body, step) = row?;
            Ok(Intent {
                id: uint(id)?,
                kind,
                body,
                step,
            })
        })
        .collect()
    }
}
