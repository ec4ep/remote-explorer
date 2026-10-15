//! SQLite storage of the local state (ADR-008). One database per device and OS user, one
//! writer per database, every batch of events committed in a single transaction.
use crate::{
    BlobId, Canonical, CanonicalParts, Content, ContentChange, EntryId, EntryKind, EntryState,
    Event, ExistChange, Group, History, Mark, ModelError, NameChange, ProposalId, RejectCode, Seq,
    Sha256, Status,
};
use cpfs_core_types::{Classify, DeviceId, ErrorClass, SyncItemId};
use cpfs_path_model::Name;
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    collections::BTreeSet,
    fmt,
    fs::{File, OpenOptions, TryLockError},
    path::Path,
    time::Duration,
};

pub const DB_FILE: &str = "state.db";
pub const LOCK_FILE: &str = "state.lock";

/// Forward-only migrations; `PRAGMA user_version` is the number applied (ADR-008 §4).
const MIGRATIONS: &[&str] = &["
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
"];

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
        let item = item.as_bytes().to_vec();
        let tx = self.conn.transaction()?;
        let mut entries = BTreeSet::new();
        for event in events {
            if let Some(id) = touched(event) {
                entries.insert(id);
            }
            match event {
                Event::Accept { seq, proposal, .. } | Event::Reject { seq, proposal, .. } => {
                    tx.execute(
                        "INSERT OR REPLACE INTO processed VALUES (?1, ?2, ?3)",
                        params![item, proposal.as_bytes(), int(seq.get())?],
                    )?;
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
                tx.execute(
                    "INSERT OR REPLACE INTO aliases VALUES (?1, ?2, ?3)",
                    params![item, entry.as_bytes(), target.as_bytes()],
                )?;
            }
        }
        for id in entries {
            Self::write_entry(&tx, &item, state, id)?;
        }
        tx.execute(
            "INSERT OR REPLACE INTO kv VALUES (?1, 'head', ?2)",
            params![item, int(state.head())?],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn write_entry(
        tx: &Transaction<'_>,
        item: &[u8],
        state: &Canonical,
        id: EntryId,
    ) -> Result<(), StoreError> {
        let e = state.entry(&id).ok_or(StoreError::Corrupt)?;
        let c = e.content;
        tx.execute(
            "INSERT OR REPLACE INTO entries VALUES
             (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            params![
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
            ],
        )?;
        for table in [
            "history_content",
            "history_name",
            "history_exist",
            "last_by",
        ] {
            tx.execute(
                &format!("DELETE FROM {table} WHERE item = ?1 AND entry = ?2"),
                params![item, id.as_bytes()],
            )?;
        }
        let history = state.history(&id).ok_or(StoreError::Corrupt)?;
        for (pos, h) in history.content.iter().enumerate() {
            tx.execute(
                "INSERT INTO history_content VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    item,
                    id.as_bytes(),
                    position(pos)?,
                    int(h.seq.get())?,
                    h.sha256.as_bytes(),
                    h.by.as_bytes()
                ],
            )?;
        }
        for (pos, h) in history.name.iter().enumerate() {
            tx.execute(
                "INSERT INTO history_name VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                params![
                    item,
                    id.as_bytes(),
                    position(pos)?,
                    int(h.seq.get())?,
                    h.name.as_str(),
                    h.parent.map(|p| p.as_bytes().to_vec()),
                    h.by.as_bytes()
                ],
            )?;
        }
        for (pos, h) in history.exist.iter().enumerate() {
            tx.execute(
                "INSERT INTO history_exist VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    item,
                    id.as_bytes(),
                    position(pos)?,
                    int(h.seq.get())?,
                    status_code(h.status),
                    h.by.as_bytes()
                ],
            )?;
        }
        if let Some(asked) = &history.created_as {
            tx.execute(
                "INSERT OR REPLACE INTO created_as VALUES (?1, ?2, ?3)",
                params![item, id.as_bytes(), asked.as_str()],
            )?;
        }
        for (device, group, s) in state.last_by_of(id) {
            tx.execute(
                "INSERT INTO last_by VALUES (?1, ?2, ?3, ?4, ?5)",
                params![
                    item,
                    device.as_bytes(),
                    id.as_bytes(),
                    group_code(group),
                    int(s.get())?
                ],
            )?;
        }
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
            ))
        })?;
        for row in rows {
            let (entry, s, n, parent, by) = row?;
            let h = histories
                .get_mut(&entry_id(entry)?)
                .ok_or(StoreError::Corrupt)?;
            h.name.push(NameChange {
                seq: seq(s)?,
                name: name(n)?,
                parent: parent.map(entry_id).transpose()?,
                by: device(by)?,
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
