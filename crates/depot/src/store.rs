//! The depot's storage: one SQLite file holding objects as chunks, upload sessions, the change
//! feed and the replay window (SPEC-channel CH4). Nothing outside this file is ever written,
//! renamed or deleted, so the depot needs no path layer. Semantics match the in-memory depot of
//! `cpfs-channel`, and both pass the same contract suite.
use cpfs_channel::{
    CHUNK_GRANULARITY, ChangePage, Channel, ChannelError, Created, Fetched, MAX_CHUNK, Opened,
    SessionId,
    proto::{
        ByteRange, Change, ChangeOp, Digest, Entry, Hasher, MAX_OBJECT, MAX_PAGE, MAX_SMALL_OBJECT,
        ObjectName, Prefix,
    },
};
use cpfs_core_types::{Clock, DeviceId};
use rusqlite::{Connection, OptionalExtension, Transaction, params};
use std::{
    collections::HashMap,
    future::Future,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

/// Rows of `chunks` hold at most this many bytes.
const ROW: usize = 4 * 1024 * 1024;
/// Open sessions one device may hold.
pub const MAX_SESSIONS_PER_DEVICE: i64 = 16;
/// An upload session untouched this long is dropped with its bytes (ADR-004 §3: resumable for a
/// week).
pub const SESSION_TTL: Duration = Duration::from_secs(7 * 24 * 3600);
const SCHEMA_VERSION: i64 = 1;

const SCHEMA: &str = "
CREATE TABLE kv(key TEXT PRIMARY KEY, value INTEGER NOT NULL);
CREATE TABLE objects(name TEXT PRIMARY KEY, size INTEGER NOT NULL, digest BLOB NOT NULL,
    seq INTEGER NOT NULL, creator BLOB NOT NULL, blob INTEGER NOT NULL UNIQUE);
CREATE TABLE used(name TEXT PRIMARY KEY);
CREATE TABLE sessions(id BLOB PRIMARY KEY, name TEXT NOT NULL, size INTEGER NOT NULL,
    digest BLOB NOT NULL, owner BLOB NOT NULL, blob INTEGER NOT NULL UNIQUE,
    received INTEGER NOT NULL, touched INTEGER NOT NULL);
CREATE TABLE chunks(blob INTEGER NOT NULL, start INTEGER NOT NULL, data BLOB NOT NULL,
    PRIMARY KEY(blob, start));
CREATE TABLE feed(seq INTEGER PRIMARY KEY, op INTEGER NOT NULL, name TEXT NOT NULL,
    size INTEGER NOT NULL, digest BLOB NOT NULL, entry_seq INTEGER NOT NULL, creator BLOB NOT NULL);
CREATE TABLE nonces(device BLOB NOT NULL, nonce BLOB NOT NULL, ts INTEGER NOT NULL,
    PRIMARY KEY(device, nonce));
CREATE INDEX nonces_ts ON nonces(ts);
INSERT INTO kv VALUES ('next_blob', 1);
";

/// Storage failures are the depot's problem, never the caller's data: `Server` (retryable).
fn db<T>(result: rusqlite::Result<T>) -> Result<T, ChannelError> {
    result.map_err(|_| ChannelError::Server)
}

fn as_i64(n: u64) -> Result<i64, ChannelError> {
    i64::try_from(n).map_err(|_| ChannelError::Limit)
}

fn as_u64(n: i64) -> Result<u64, ChannelError> {
    u64::try_from(n).map_err(|_| ChannelError::Server)
}

fn device_of(bytes: Vec<u8>) -> Result<DeviceId, ChannelError> {
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| ChannelError::Server)?;
    Ok(DeviceId::from_bytes(bytes))
}

fn digest_of(bytes: Vec<u8>) -> Result<Digest, ChannelError> {
    let bytes: [u8; 32] = bytes.try_into().map_err(|_| ChannelError::Server)?;
    Ok(Digest::from_bytes(bytes))
}

struct Object {
    size: u64,
    digest: Digest,
    seq: u64,
    creator: DeviceId,
    blob: i64,
}

struct Session {
    name: ObjectName,
    size: u64,
    digest: Digest,
    owner: DeviceId,
    blob: i64,
    received: u64,
}

pub struct Store {
    conn: Mutex<Connection>,
    root: DeviceId,
    max_bytes: u64,
    /// Running digest of each open session, so a commit never re-reads its bytes under the
    /// lock (H6 review, M5). Lost on restart: a commit then hashes the stored chunks once.
    hashes: Mutex<HashMap<SessionId, (u64, Hasher)>>,
}

impl Store {
    /// Opens or creates the depot file; refuses a schema newer than this build (ADR-008 §4).
    pub fn open(path: &Path, root: DeviceId, max_bytes: u64) -> Result<Self, ChannelError> {
        Self::init(db(Connection::open(path))?, root, max_bytes)
    }

    /// A depot that lives only in memory (tests).
    pub fn in_memory(root: DeviceId, max_bytes: u64) -> Result<Self, ChannelError> {
        Self::init(db(Connection::open_in_memory())?, root, max_bytes)
    }

    fn init(conn: Connection, root: DeviceId, max_bytes: u64) -> Result<Self, ChannelError> {
        db(conn.pragma_update(None, "auto_vacuum", "INCREMENTAL"))?;
        db(conn.pragma_update(None, "journal_mode", "WAL"))?;
        db(conn.pragma_update(None, "synchronous", "FULL"))?;
        db(conn.busy_timeout(Duration::from_secs(5)))?;
        let version: i64 = db(conn.pragma_query_value(None, "user_version", |r| r.get(0)))?;
        match version {
            0 => {
                db(conn.execute_batch(SCHEMA))?;
                db(conn.pragma_update(None, "user_version", SCHEMA_VERSION))?;
            }
            SCHEMA_VERSION => {}
            _ => return Err(ChannelError::Config),
        }
        Ok(Self {
            conn: Mutex::new(conn),
            root,
            max_bytes,
            hashes: Mutex::new(HashMap::new()),
        })
    }

    pub fn root(&self) -> DeviceId {
        self.root
    }

    fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn write<T>(
        &self,
        f: impl FnOnce(&Transaction<'_>) -> Result<T, ChannelError>,
    ) -> Result<T, ChannelError> {
        let mut conn = self.lock();
        let tx = db(conn.transaction())?;
        let out = f(&tx)?;
        db(tx.commit())?;
        Ok(out)
    }

    /// Bytes held by published objects and open sessions.
    pub fn stored_bytes(&self) -> Result<u64, ChannelError> {
        let conn = self.lock();
        stored(&conn)
    }

    /// Records a request nonce; `false` when it was seen in the window (a replay). Nonces are
    /// forgotten two windows behind the newest timestamp ever recorded, never behind the clock:
    /// a clock that jumps back cannot reopen a window (H6 review, L7).
    pub fn remember_nonce(
        &self,
        device: DeviceId,
        nonce: &[u8; 16],
        ts_ms: i64,
        window_ms: u64,
    ) -> Result<bool, ChannelError> {
        let keep = i64::try_from(window_ms.saturating_mul(2)).unwrap_or(i64::MAX);
        self.write(|tx| {
            db(tx.execute(
                "DELETE FROM nonces WHERE ts < max(?1, coalesce((SELECT max(ts) FROM nonces), ?1)) - ?2",
                params![ts_ms, keep],
            ))?;
            let added = db(tx.execute(
                "INSERT OR IGNORE INTO nonces(device, nonce, ts) VALUES (?1, ?2, ?3)",
                params![device.as_bytes().as_slice(), nonce.as_slice(), ts_ms],
            ))?;
            Ok(added == 1)
        })
    }

    /// Join tickets `creator` has outstanding.
    pub fn tickets_of(&self, creator: DeviceId) -> Result<u64, ChannelError> {
        let conn = self.lock();
        let n: i64 = db(conn.query_row(
            "SELECT count(*) FROM objects WHERE creator = ?1 AND substr(name, 1, 5) = 'join/'
               AND substr(name, -7) = '/ticket'",
            params![creator.as_bytes().as_slice()],
            |r| r.get(0),
        ))?;
        as_u64(n)
    }

    /// Drops the open sessions of `devices` with their bytes (revoked devices, H6 review, L6).
    pub fn drop_sessions_of(&self, devices: &[DeviceId]) -> Result<(), ChannelError> {
        self.write(|tx| {
            for device in devices {
                let owner = device.as_bytes().as_slice();
                db(tx.execute(
                    "DELETE FROM chunks WHERE blob IN (SELECT blob FROM sessions WHERE owner = ?1)",
                    params![owner],
                ))?;
                db(tx.execute("DELETE FROM sessions WHERE owner = ?1", params![owner]))?;
            }
            Ok(())
        })
    }

    /// Periodic upkeep: drop stale sessions, forget their running digests, return free pages.
    pub fn maintain(&self, now_ms: i64) -> Result<(), ChannelError> {
        let live: Vec<String> = self.write(|tx| {
            expire_sessions(tx, now_ms)?;
            let mut stmt = db(tx.prepare("SELECT id FROM sessions"))?;
            let ids = db(stmt.query_map([], |r| r.get::<_, String>(0)))?;
            ids.map(db).collect()
        })?;
        lock_map(&self.hashes).retain(|id, _| live.contains(&id.hex()));
        self.reclaim(1024)
    }

    pub fn create(
        &self,
        device: DeviceId,
        name: &ObjectName,
        bytes: &[u8],
    ) -> Result<Created, ChannelError> {
        if bytes.len() > MAX_SMALL_OBJECT {
            return Err(ChannelError::TooLarge);
        }
        let digest = Digest::of(bytes);
        self.write(|tx| {
            if let Some(outcome) = existing(tx, name, digest)? {
                return outcome;
            }
            reserve(
                tx,
                self.max_bytes,
                bytes.len() as u64,
                rows_for(bytes.len()),
                1,
            )?;
            let blob = next_blob(tx)?;
            write_chunks(tx, blob, 0, bytes)?;
            publish(tx, name, bytes.len() as u64, digest, device, blob)
        })
    }

    pub fn open_upload(
        &self,
        device: DeviceId,
        name: &ObjectName,
        size: u64,
        digest: Digest,
        now_ms: i64,
    ) -> Result<Opened, ChannelError> {
        if size > MAX_OBJECT {
            return Err(ChannelError::TooLarge);
        }
        let id = SessionId::from_bytes(random()?);
        self.write(|tx| {
            expire_sessions(tx, now_ms)?;
            if let Some(outcome) = existing(tx, name, digest)? {
                return outcome.map(Opened::Present);
            }
            let open: i64 = db(tx.query_row(
                "SELECT count(*) FROM sessions WHERE owner = ?1",
                params![device.as_bytes().as_slice()],
                |r| r.get(0),
            ))?;
            if open >= MAX_SESSIONS_PER_DEVICE {
                return Err(ChannelError::Limit);
            }
            let blob = next_blob(tx)?;
            db(tx.execute(
                "INSERT INTO sessions(id, name, size, digest, owner, blob, received, touched)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 0, ?7)",
                params![
                    id.hex(),
                    name.as_str(),
                    as_i64(size)?,
                    digest.as_bytes().as_slice(),
                    device.as_bytes().as_slice(),
                    blob,
                    now_ms
                ],
            ))?;
            Ok(Opened::Session(id))
        })
        .inspect(|opened| {
            if let Opened::Session(id) = opened {
                lock_map(&self.hashes).insert(*id, (0, Hasher::default()));
            }
        })
    }

    pub fn put_chunk(
        &self,
        device: DeviceId,
        id: SessionId,
        offset: u64,
        chunk: &[u8],
        now_ms: i64,
    ) -> Result<u64, ChannelError> {
        self.write(|tx| {
            let s = session(tx, id, device)?;
            if offset != s.received {
                return Ok(s.received);
            }
            let end = s.received + chunk.len() as u64;
            if end > s.size {
                return Err(ChannelError::Limit);
            }
            // Only the last chunk may be small: tiny chunks would cost a row each (M3).
            if end < s.size && (chunk.len() as u64) < CHUNK_GRANULARITY {
                return Err(ChannelError::Limit);
            }
            reserve(
                tx,
                self.max_bytes,
                chunk.len() as u64,
                rows_for(chunk.len()),
                0,
            )?;
            write_chunks(tx, s.blob, s.received, chunk)?;
            db(tx.execute(
                "UPDATE sessions SET received = ?1, touched = ?2 WHERE id = ?3",
                params![as_i64(end)?, now_ms, id.hex()],
            ))?;
            let mut hashes = lock_map(&self.hashes);
            if let Some((at, hasher)) = hashes.get_mut(&id).filter(|(at, _)| *at == s.received) {
                hasher.update(chunk);
                *at = end;
            }
            Ok(end)
        })
    }

    pub fn upload_offset(&self, device: DeviceId, id: SessionId) -> Result<u64, ChannelError> {
        let conn = self.lock();
        session(&conn, id, device).map(|s| s.received)
    }

    pub fn commit_upload(&self, device: DeviceId, id: SessionId) -> Result<Created, ChannelError> {
        self.write(|tx| {
            let s = session(tx, id, device)?;
            if s.received != s.size {
                return Err(ChannelError::Conflict);
            }
            let running = lock_map(&self.hashes).remove(&id);
            let actual = match running {
                Some((at, hasher)) if at == s.size => hasher.finish(),
                // After a restart the running digest is gone: hash the stored chunks once.
                _ => digest_blob(tx, s.blob)?,
            };
            db(tx.execute("DELETE FROM sessions WHERE id = ?1", params![id.hex()]))?;
            if actual != s.digest {
                drop_blob(tx, s.blob)?;
                return Err(ChannelError::Conflict);
            }
            if let Some(outcome) = existing(tx, &s.name, s.digest)? {
                drop_blob(tx, s.blob)?;
                return outcome;
            }
            reserve(tx, self.max_bytes, 0, 0, 1)?;
            publish(tx, &s.name, s.size, s.digest, s.owner, s.blob)
        })
    }

    pub fn get(
        &self,
        name: &ObjectName,
        range: Option<ByteRange>,
    ) -> Result<Fetched, ChannelError> {
        let conn = self.lock();
        let o = object(&conn, name)?.ok_or(ChannelError::NotFound)?;
        let (start, end) = match range {
            None if o.size == 0 => {
                return Ok(Fetched {
                    bytes: Vec::new(),
                    digest: o.digest,
                    size: 0,
                });
            }
            None => (0, o.size - 1),
            Some(r) if r.start >= o.size => return Err(ChannelError::RangeNotSatisfiable),
            Some(r) => (r.start, r.end.min(o.size - 1)),
        };
        let bytes = read_blob(&conn, o.blob, start, end)?;
        Ok(Fetched {
            bytes,
            digest: o.digest,
            size: o.size,
        })
    }

    pub fn entry(&self, name: &ObjectName) -> Result<Option<Entry>, ChannelError> {
        let conn = self.lock();
        Ok(object(&conn, name)?.map(|o| Entry {
            name: name.clone(),
            size: o.size,
            digest: o.digest,
            seq: o.seq,
            creator: o.creator,
        }))
    }

    pub fn list(
        &self,
        prefix: &Prefix,
        after: Option<&ObjectName>,
    ) -> Result<Vec<Entry>, ChannelError> {
        let conn = self.lock();
        // Names with a prefix are contiguous in name order: scan from the lower bound and stop at
        // the first name past the prefix.
        let low = match after {
            Some(a) if a.as_str() > prefix.as_str() => a.as_str(),
            _ => prefix.as_str(),
        };
        let mut stmt = db(conn.prepare(
            "SELECT name, size, digest, seq, creator FROM objects
             WHERE name >= ?1 ORDER BY name LIMIT ?2",
        ))?;
        let rows = db(
            stmt.query_map(params![low, as_i64(MAX_PAGE as u64 + 1)?], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                ))
            }),
        )?;
        let mut out = Vec::new();
        for row in rows {
            let (name, size, digest, seq, creator) = db(row)?;
            let name = ObjectName::parse(&name).map_err(|_| ChannelError::Server)?;
            if !name.starts_with(prefix) {
                break;
            }
            if after.is_some_and(|a| name <= *a) {
                continue;
            }
            out.push(Entry {
                name,
                size: as_u64(size)?,
                digest: digest_of(digest)?,
                seq: as_u64(seq)?,
                creator: device_of(creator)?,
            });
            if out.len() == MAX_PAGE {
                break;
            }
        }
        Ok(out)
    }

    pub fn changes(&self, after: u64, limit: usize) -> Result<ChangePage, ChannelError> {
        let conn = self.lock();
        let head: i64 =
            db(conn.query_row("SELECT coalesce(max(seq), 0) FROM feed", [], |r| r.get(0)))?;
        let mut stmt = db(conn.prepare(
            "SELECT seq, op, name, size, digest, entry_seq, creator FROM feed
             WHERE seq > ?1 ORDER BY seq LIMIT ?2",
        ))?;
        let limit = limit.clamp(1, MAX_PAGE);
        let rows = db(
            stmt.query_map(params![as_i64(after)?, as_i64(limit as u64)?], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, Vec<u8>>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, Vec<u8>>(6)?,
                ))
            }),
        )?;
        let mut changes = Vec::new();
        for row in rows {
            let (seq, op, name, size, digest, entry_seq, creator) = db(row)?;
            changes.push(Change {
                seq: as_u64(seq)?,
                op: if op == 0 {
                    ChangeOp::Created
                } else {
                    ChangeOp::Deleted
                },
                entry: Entry {
                    name: ObjectName::parse(&name).map_err(|_| ChannelError::Server)?,
                    size: as_u64(size)?,
                    digest: digest_of(digest)?,
                    seq: as_u64(entry_seq)?,
                    creator: device_of(creator)?,
                },
            });
        }
        Ok(ChangePage {
            changes,
            head: as_u64(head)?,
        })
    }

    pub fn delete(
        &self,
        device: DeviceId,
        name: &ObjectName,
        digest: Digest,
    ) -> Result<(), ChannelError> {
        // Trust lists are never deleted: membership is rebuilt from them (H6 review, L5).
        if name.as_str().starts_with("trust/") {
            return Err(ChannelError::Forbidden);
        }
        self.write(|tx| {
            let o = object(tx, name)?.ok_or(ChannelError::NotFound)?;
            if o.digest != digest {
                return Err(ChannelError::Conflict);
            }
            if o.creator != device && device != self.root {
                return Err(ChannelError::Forbidden);
            }
            db(tx.execute(
                "DELETE FROM objects WHERE name = ?1",
                params![name.as_str()],
            ))?;
            drop_blob(tx, o.blob)?;
            let seq = next_seq(tx)?;
            db(tx.execute(
                "INSERT INTO feed(seq, op, name, size, digest, entry_seq, creator)
                 VALUES (?1, 1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    seq,
                    name.as_str(),
                    as_i64(o.size)?,
                    o.digest.as_bytes().as_slice(),
                    as_i64(o.seq)?,
                    o.creator.as_bytes().as_slice()
                ],
            ))?;
            Ok(())
        })
    }

    /// Returns freed pages to the file system in small steps (auto_vacuum = INCREMENTAL).
    pub fn reclaim(&self, pages: u32) -> Result<(), ChannelError> {
        let conn = self.lock();
        db(conn.execute_batch(&format!("PRAGMA incremental_vacuum({pages});")))
    }
}

fn lock_map<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn random() -> Result<[u8; 16], ChannelError> {
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).map_err(|_| ChannelError::Server)?;
    Ok(bytes)
}

/// Bytes charged against the quota: payloads plus a fixed cost per object, per tombstone, per
/// feed entry and per chunk row, so metadata cannot grow without bound (H6 review, M3).
pub const OBJECT_COST: u64 = 1024;
pub const TOMBSTONE_COST: u64 = 256;
pub const FEED_COST: u64 = 128;
pub const ROW_COST: u64 = 128;

fn stored(conn: &Connection) -> Result<u64, ChannelError> {
    let total: i64 = db(conn.query_row(
        "SELECT (SELECT coalesce(sum(size), 0) FROM objects)
              + (SELECT coalesce(sum(received), 0) FROM sessions)
              + (SELECT count(*) FROM objects) * ?1
              + ((SELECT count(*) FROM used) - (SELECT count(*) FROM objects)) * ?2
              + (SELECT count(*) FROM feed) * ?3
              + (SELECT count(*) FROM chunks) * ?4",
        params![
            as_i64(OBJECT_COST)?,
            as_i64(TOMBSTONE_COST)?,
            as_i64(FEED_COST)?,
            as_i64(ROW_COST)?
        ],
        |r| r.get(0),
    ))?;
    as_u64(total)
}

/// Charges `bytes` of payload stored in `rows` new chunk rows, plus `objects` new objects.
fn reserve(
    conn: &Connection,
    max_bytes: u64,
    bytes: u64,
    rows: u64,
    objects: u64,
) -> Result<(), ChannelError> {
    let more = bytes
        .saturating_add(rows.saturating_mul(ROW_COST))
        .saturating_add(objects.saturating_mul(OBJECT_COST + FEED_COST));
    if stored(conn)?.saturating_add(more) > max_bytes {
        return Err(ChannelError::StorageFull);
    }
    Ok(())
}

fn rows_for(len: usize) -> u64 {
    len.div_ceil(ROW) as u64
}

fn next_blob(tx: &Transaction<'_>) -> Result<i64, ChannelError> {
    let blob: i64 = db(
        tx.query_row("SELECT value FROM kv WHERE key = 'next_blob'", [], |r| {
            r.get(0)
        }),
    )?;
    db(tx.execute(
        "UPDATE kv SET value = value + 1 WHERE key = 'next_blob'",
        [],
    ))?;
    Ok(blob)
}

fn next_seq(tx: &Transaction<'_>) -> Result<i64, ChannelError> {
    db(
        tx.query_row("SELECT coalesce(max(seq), 0) + 1 FROM feed", [], |r| {
            r.get(0)
        }),
    )
}

fn write_chunks(
    tx: &Transaction<'_>,
    blob: i64,
    start: u64,
    bytes: &[u8],
) -> Result<(), ChannelError> {
    for (i, part) in bytes.chunks(ROW).enumerate() {
        let at = start + (i * ROW) as u64;
        db(tx.execute(
            "INSERT INTO chunks(blob, start, data) VALUES (?1, ?2, ?3)",
            params![blob, as_i64(at)?, part],
        ))?;
    }
    Ok(())
}

fn drop_blob(tx: &Transaction<'_>, blob: i64) -> Result<(), ChannelError> {
    db(tx.execute("DELETE FROM chunks WHERE blob = ?1", params![blob])).map(drop)
}

/// Bytes `start..=end` of a blob, at most one chunk. Rows hold at most `ROW` bytes, so only rows
/// starting after `start - ROW` can overlap: a read costs the rows of its range, not of its offset.
fn read_blob(conn: &Connection, blob: i64, start: u64, end: u64) -> Result<Vec<u8>, ChannelError> {
    read_rows(conn, blob, start, end).map(|(bytes, _)| bytes)
}

fn read_rows(
    conn: &Connection,
    blob: i64,
    start: u64,
    end: u64,
) -> Result<(Vec<u8>, usize), ChannelError> {
    if end - start >= MAX_CHUNK {
        return Err(ChannelError::TooLarge);
    }
    let low = as_i64(start)? - ROW as i64;
    let mut stmt = db(conn.prepare(
        "SELECT start, data FROM chunks WHERE blob = ?1 AND start > ?2 AND start <= ?3 ORDER BY start",
    ))?;
    let rows = db(stmt.query_map(params![blob, low, as_i64(end)?], |r| {
        Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
    }))?;
    let mut out =
        Vec::with_capacity(usize::try_from(end - start + 1).map_err(|_| ChannelError::Server)?);
    let mut rows_read = 0;
    for row in rows {
        let (at, data) = db(row)?;
        rows_read += 1;
        let at = as_u64(at)?;
        let last = at + data.len() as u64;
        if last <= start {
            continue;
        }
        let from = usize::try_from(start.saturating_sub(at)).map_err(|_| ChannelError::Server)?;
        let to = usize::try_from((end + 1).min(last) - at).map_err(|_| ChannelError::Server)?;
        out.extend_from_slice(data.get(from..to).ok_or(ChannelError::Server)?);
    }
    if out.len() as u64 != end - start + 1 {
        return Err(ChannelError::Server);
    }
    Ok((out, rows_read))
}

fn digest_blob(conn: &Connection, blob: i64) -> Result<Digest, ChannelError> {
    let mut stmt = db(conn.prepare("SELECT data FROM chunks WHERE blob = ?1 ORDER BY start"))?;
    let rows = db(stmt.query_map(params![blob], |r| r.get::<_, Vec<u8>>(0)))?;
    let mut hasher = Hasher::default();
    for row in rows {
        hasher.update(&db(row)?);
    }
    Ok(hasher.finish())
}

fn object(conn: &Connection, name: &ObjectName) -> Result<Option<Object>, ChannelError> {
    let row = db(conn
        .query_row(
            "SELECT size, digest, seq, creator, blob FROM objects WHERE name = ?1",
            params![name.as_str()],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, i64>(4)?,
                ))
            },
        )
        .optional())?;
    row.map(|(size, digest, seq, creator, blob)| {
        Ok(Object {
            size: as_u64(size)?,
            digest: digest_of(digest)?,
            seq: as_u64(seq)?,
            creator: device_of(creator)?,
            blob,
        })
    })
    .transpose()
}

/// The outcome for a name that is already used: same digest is a retry, anything else is taken
/// (a deleted name stays taken).
fn existing(
    conn: &Connection,
    name: &ObjectName,
    digest: Digest,
) -> Result<Option<Result<Created, ChannelError>>, ChannelError> {
    if let Some(o) = object(conn, name)? {
        return Ok(Some(if o.digest == digest {
            Ok(Created {
                seq: o.seq,
                fresh: false,
            })
        } else {
            Err(ChannelError::AlreadyExists)
        }));
    }
    let used: Option<i64> = db(conn
        .query_row(
            "SELECT 1 FROM used WHERE name = ?1",
            params![name.as_str()],
            |r| r.get(0),
        )
        .optional())?;
    Ok(used.map(|_| Err(ChannelError::AlreadyExists)))
}

fn publish(
    tx: &Transaction<'_>,
    name: &ObjectName,
    size: u64,
    digest: Digest,
    creator: DeviceId,
    blob: i64,
) -> Result<Created, ChannelError> {
    let seq = next_seq(tx)?;
    db(tx.execute(
        "INSERT INTO objects(name, size, digest, seq, creator, blob) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![
            name.as_str(),
            as_i64(size)?,
            digest.as_bytes().as_slice(),
            seq,
            creator.as_bytes().as_slice(),
            blob
        ],
    ))?;
    db(tx.execute("INSERT INTO used(name) VALUES (?1)", params![name.as_str()]))?;
    db(tx.execute(
        "INSERT INTO feed(seq, op, name, size, digest, entry_seq, creator) VALUES (?1, 0, ?2, ?3, ?4, ?1, ?5)",
        params![
            seq,
            name.as_str(),
            as_i64(size)?,
            digest.as_bytes().as_slice(),
            creator.as_bytes().as_slice()
        ],
    ))?;
    Ok(Created {
        seq: as_u64(seq)?,
        fresh: true,
    })
}

fn session(conn: &Connection, id: SessionId, device: DeviceId) -> Result<Session, ChannelError> {
    let row = db(conn
        .query_row(
            "SELECT name, size, digest, owner, blob, received FROM sessions WHERE id = ?1",
            params![id.hex()],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, Vec<u8>>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                ))
            },
        )
        .optional())?
    .ok_or(ChannelError::NotFound)?;
    let (name, size, digest, owner, blob, received) = row;
    let owner = device_of(owner)?;
    if owner != device {
        return Err(ChannelError::Forbidden);
    }
    Ok(Session {
        name: ObjectName::parse(&name).map_err(|_| ChannelError::Server)?,
        size: as_u64(size)?,
        digest: digest_of(digest)?,
        owner,
        blob,
        received: as_u64(received)?,
    })
}

fn expire_sessions(tx: &Transaction<'_>, now_ms: i64) -> Result<(), ChannelError> {
    let ttl = i64::try_from(SESSION_TTL.as_millis()).map_err(|_| ChannelError::Server)?;
    let cutoff = now_ms.saturating_sub(ttl);
    db(tx.execute(
        "DELETE FROM chunks WHERE blob IN (SELECT blob FROM sessions WHERE touched < ?1)",
        params![cutoff],
    ))?;
    db(tx.execute("DELETE FROM sessions WHERE touched < ?1", params![cutoff])).map(drop)
}

/// One device's in-process view of a [`Store`], without the gate: tests only. Product code
/// reaches the depot through signed HTTP, also on loopback (H6 review, L5).
#[cfg(any(test, feature = "testing"))]
#[derive(Clone)]
pub struct LocalDepot {
    store: Arc<Store>,
    device: DeviceId,
    clock: Arc<dyn Clock>,
}

#[cfg(any(test, feature = "testing"))]
impl LocalDepot {
    pub fn new(store: Arc<Store>, device: DeviceId, clock: Arc<dyn Clock>) -> Self {
        Self {
            store,
            device,
            clock,
        }
    }
    fn now_ms(&self) -> Result<i64, ChannelError> {
        self.clock
            .wall()
            .map(|w| w.unix_ms())
            .map_err(|_| ChannelError::Server)
    }
}

#[cfg(any(test, feature = "testing"))]
impl Channel for LocalDepot {
    fn create(
        &self,
        name: &ObjectName,
        bytes: &[u8],
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send {
        let result = self.store.create(self.device, name, bytes);
        async move { result }
    }
    fn open_upload(
        &self,
        name: &ObjectName,
        size: u64,
        digest: Digest,
    ) -> impl Future<Output = Result<Opened, ChannelError>> + Send {
        let result = self
            .now_ms()
            .and_then(|now| self.store.open_upload(self.device, name, size, digest, now));
        async move { result }
    }
    fn put_chunk(
        &self,
        session: SessionId,
        offset: u64,
        chunk: &[u8],
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send {
        let result = self.now_ms().and_then(|now| {
            self.store
                .put_chunk(self.device, session, offset, chunk, now)
        });
        async move { result }
    }
    fn upload_offset(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send {
        let result = self.store.upload_offset(self.device, session);
        async move { result }
    }
    fn commit_upload(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send {
        let result = self.store.commit_upload(self.device, session);
        async move { result }
    }
    fn get(
        &self,
        name: &ObjectName,
        range: Option<ByteRange>,
    ) -> impl Future<Output = Result<Fetched, ChannelError>> + Send {
        let result = self.store.get(name, range);
        async move { result }
    }
    fn list(
        &self,
        prefix: &Prefix,
        after: Option<&ObjectName>,
    ) -> impl Future<Output = Result<Vec<Entry>, ChannelError>> + Send {
        let result = self.store.list(prefix, after);
        async move { result }
    }
    fn changes(
        &self,
        after: u64,
        limit: usize,
    ) -> impl Future<Output = Result<ChangePage, ChannelError>> + Send {
        let result = self.store.changes(after, limit);
        async move { result }
    }
    fn delete(
        &self,
        name: &ObjectName,
        digest: Digest,
    ) -> impl Future<Output = Result<(), ChannelError>> + Send {
        let result = self.store.delete(self.device, name, digest);
        async move { result }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A range far into a large blob reads the rows it overlaps, not every row before it.
    #[test]
    fn range_reads_touch_only_overlapping_rows() {
        let store = Store::in_memory(DeviceId::from_bytes([1; 32]), u64::MAX).unwrap();
        let mut conn = store.lock();
        let tx = conn.transaction().unwrap();
        let data = vec![5u8; ROW];
        for i in 0..40u64 {
            write_chunks(&tx, 9, i * ROW as u64, &data).unwrap();
        }
        tx.commit().unwrap();
        let far = 39 * ROW as u64 + 10;
        let (bytes, rows) = read_rows(&conn, 9, far, far + 99).unwrap();
        assert_eq!((bytes.len(), rows), (100, 1));
        let across = 20 * ROW as u64 - 5;
        let (bytes, rows) = read_rows(&conn, 9, across, across + 9).unwrap();
        assert_eq!((bytes.len(), rows), (10, 2));
        assert_eq!(
            read_rows(&conn, 9, 0, MAX_CHUNK).err(),
            Some(ChannelError::TooLarge)
        );
    }
}
