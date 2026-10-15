//! In-memory Drive with the behaviours the protocol relies on (SPEC-drive-channel DC2).
//! Clones share one store, so dropping a client and making a new one models a restart.
use crate::{
    ByteRange, Change, ChangeCursor, ChangePage, DriveChannel, DriveError, FileId, ListPage,
    MAX_SMALL_OBJECT, NewObject, ObjectKind, ObjectMeta, ObjectName, PageToken, UPLOAD_GRANULARITY,
    UploadProgress, UploadSession,
};
use cpfs_core_types::{Clock, MonoTime};
use md5::{Digest, Md5};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    sync::{Arc, Mutex, MutexGuard},
    time::Duration,
};

/// Resumable session URIs live one week (05 §1 fact 9).
const SESSION_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);
/// `files.generateIds` returns at most 1000 IDs per call.
const MAX_GENERATED_IDS: u16 = 1000;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum Op {
    GenerateIds,
    CreateFolder,
    CreateSmall,
    Get,
    ListChildren,
    Download,
    StartPageToken,
    Changes,
    StartUpload,
    UploadChunk,
    UploadStatus,
    Delete,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Fault {
    /// The request fails before Drive does anything.
    Fail(DriveError),
    /// Drive commits the request, then the response is lost (ADR-004 §3, G4).
    LoseResponse(DriveError),
}

struct Object {
    meta: ObjectMeta,
    content: Vec<u8>,
    changed: u64,
}

struct Session {
    new: NewObject,
    total: u64,
    data: Vec<u8>,
    opened: MonoTime,
    done: Option<FileId>,
}

struct State {
    next_id: u64,
    issued: HashSet<FileId>,
    burned: HashSet<FileId>,
    objects: BTreeMap<FileId, Object>,
    removed: BTreeMap<FileId, u64>,
    seq: u64,
    sessions: HashMap<String, Session>,
    next_session: u64,
    faults: HashMap<Op, VecDeque<Fault>>,
    calls: HashMap<Op, u64>,
    page_size: usize,
}

#[derive(Clone)]
pub struct FakeDrive {
    state: Arc<Mutex<State>>,
    clock: Arc<dyn Clock>,
}

fn md5(bytes: &[u8]) -> [u8; 16] {
    Md5::digest(bytes).into()
}

impl State {
    fn touch(&mut self, id: &FileId) {
        self.seq += 1;
        let seq = self.seq;
        if let Some(object) = self.objects.get_mut(id) {
            object.changed = seq;
        }
    }

    fn check_new_id(&self, id: &FileId) -> Result<(), DriveError> {
        if self.burned.contains(id) {
            Err(DriveError::AlreadyExists)
        } else if self.issued.contains(id) {
            Ok(())
        } else {
            // Drive rejects IDs it did not generate for this user with 400.
            Err(DriveError::BadRequest)
        }
    }

    fn check_parent(&self, parent: Option<&FileId>) -> Result<(), DriveError> {
        match parent.map(|p| self.objects.get(p)) {
            None => Ok(()),
            Some(Some(o)) if o.meta.kind == ObjectKind::Folder => Ok(()),
            Some(Some(_)) => Err(DriveError::BadRequest),
            Some(None) => Err(DriveError::NotFound),
        }
    }

    fn insert(&mut self, new: &NewObject, kind: ObjectKind, content: Vec<u8>) -> ObjectMeta {
        self.issued.remove(&new.id);
        self.burned.insert(new.id.clone());
        let meta = ObjectMeta {
            id: new.id.clone(),
            name: new.name.clone(),
            parent: new.parent.clone(),
            kind,
            size: content.len() as u64,
            md5: (kind == ObjectKind::File).then(|| md5(&content)),
            app_properties: new.app_properties.clone(),
            trashed: false,
        };
        self.objects.insert(
            new.id.clone(),
            Object {
                meta: meta.clone(),
                content,
                changed: 0,
            },
        );
        self.touch(&new.id);
        meta
    }

    fn create(
        &mut self,
        new: &NewObject,
        kind: ObjectKind,
        content: &[u8],
    ) -> Result<ObjectMeta, DriveError> {
        self.check_new_id(&new.id)?;
        self.check_parent(new.parent.as_ref())?;
        Ok(self.insert(new, kind, content.to_vec()))
    }

    fn descendants(&self, id: &FileId) -> Vec<FileId> {
        let mut out = vec![id.clone()];
        let mut i = 0;
        while let Some(current) = out.get(i).cloned() {
            out.extend(
                self.objects
                    .values()
                    .filter(|o| o.meta.parent.as_ref() == Some(&current))
                    .map(|o| o.meta.id.clone()),
            );
            i += 1;
        }
        out
    }

    /// Deleting a folder deletes its descendants.
    /// Source: https://developers.google.com/workspace/drive/api/reference/rest/v3/files/delete
    fn delete(&mut self, id: &FileId) -> Result<(), DriveError> {
        if !self.objects.contains_key(id) {
            return Err(DriveError::NotFound);
        }
        for victim in self.descendants(id) {
            self.objects.remove(&victim);
            self.seq += 1;
            self.removed.insert(victim, self.seq);
        }
        Ok(())
    }

    fn set_trashed(&mut self, id: &FileId) -> Result<(), DriveError> {
        if !self.objects.contains_key(id) {
            return Err(DriveError::NotFound);
        }
        for victim in self.descendants(id) {
            if let Some(object) = self.objects.get_mut(&victim) {
                object.meta.trashed = true;
            }
            self.touch(&victim);
        }
        Ok(())
    }

    fn modify(&mut self, id: &FileId, change: impl FnOnce(&mut Object)) -> Result<(), DriveError> {
        let object = self.objects.get_mut(id).ok_or(DriveError::NotFound)?;
        change(object);
        self.touch(id);
        Ok(())
    }

    fn list_children(
        &self,
        parent: Option<&FileId>,
        page: Option<&PageToken>,
    ) -> Result<ListPage, DriveError> {
        let skip: usize = match page {
            None => 0,
            Some(t) => t.as_str().parse().map_err(|_| DriveError::BadRequest)?,
        };
        let children: Vec<_> = self
            .objects
            .values()
            .filter(|o| o.meta.parent.as_ref() == parent && !o.meta.trashed)
            .map(|o| o.meta.clone())
            .collect();
        let end = skip.saturating_add(self.page_size).min(children.len());
        let next = (end < children.len())
            .then(|| PageToken::parse(&end.to_string()))
            .transpose()?;
        Ok(ListPage {
            objects: children.get(skip..end).unwrap_or_default().to_vec(),
            next,
        })
    }

    fn download(&self, id: &FileId, range: Option<ByteRange>) -> Result<Vec<u8>, DriveError> {
        let object = self.objects.get(id).ok_or(DriveError::NotFound)?;
        if object.meta.kind == ObjectKind::Folder {
            return Err(DriveError::BadRequest);
        }
        let Some(range) = range else {
            return Ok(object.content.clone());
        };
        let len = object.content.len() as u64;
        if range.start() >= len {
            return Err(DriveError::RangeNotSatisfiable);
        }
        let start = usize::try_from(range.start()).map_err(|_| DriveError::Limit)?;
        let end =
            usize::try_from(range.end_inclusive().min(len - 1)).map_err(|_| DriveError::Limit)?;
        Ok(object.content.get(start..=end).unwrap_or_default().to_vec())
    }

    fn token(&self) -> Result<PageToken, DriveError> {
        PageToken::parse(&(self.seq + 1).to_string())
    }

    /// One entry per file with its latest state, in change order (ADR-004 G2, G3).
    fn changes(&self, token: &PageToken) -> Result<ChangePage, DriveError> {
        let from: u64 = token
            .as_str()
            .parse()
            .map_err(|_| DriveError::InvalidPageToken)?;
        if from == 0 || from > self.seq + 1 {
            return Err(DriveError::InvalidPageToken);
        }
        let mut entries: Vec<(u64, Change)> = self
            .objects
            .values()
            .filter(|o| o.changed >= from)
            .map(|o| {
                let change = Change {
                    file_id: o.meta.id.clone(),
                    removed: false,
                    object: Some(o.meta.clone()),
                };
                (o.changed, change)
            })
            .chain(
                self.removed
                    .iter()
                    .filter(|(_, seq)| **seq >= from)
                    .map(|(id, seq)| {
                        let change = Change {
                            file_id: id.clone(),
                            removed: true,
                            object: None,
                        };
                        (*seq, change)
                    }),
            )
            .collect();
        entries.sort_by_key(|(seq, _)| *seq);
        let cursor = match entries.get(self.page_size) {
            Some((seq, _)) => ChangeCursor::More(PageToken::parse(&seq.to_string())?),
            None => ChangeCursor::UpToDate(self.token()?),
        };
        entries.truncate(self.page_size);
        Ok(ChangePage {
            changes: entries.into_iter().map(|(_, c)| c).collect(),
            cursor,
        })
    }

    fn session(
        &mut self,
        session: &UploadSession,
        now: MonoTime,
    ) -> Result<&mut Session, DriveError> {
        let key = session.expose_for_persistence();
        let expired = self
            .sessions
            .get(key)
            .ok_or(DriveError::UploadSessionExpired)?
            .opened
            .checked_add(SESSION_LIFETIME)
            .is_none_or(|deadline| now.since(deadline).is_some());
        if expired {
            self.sessions.remove(key);
        }
        self.sessions
            .get_mut(key)
            .ok_or(DriveError::UploadSessionExpired)
    }

    fn progress(
        &self,
        done: Option<&FileId>,
        received: usize,
    ) -> Result<UploadProgress, DriveError> {
        match done {
            Some(id) => self
                .objects
                .get(id)
                .map(|o| UploadProgress::Complete(o.meta.clone()))
                .ok_or(DriveError::NotFound),
            None => Ok(UploadProgress::Incomplete {
                received: received as u64,
            }),
        }
    }

    fn upload_chunk(
        &mut self,
        session: &UploadSession,
        offset: u64,
        chunk: &[u8],
        total: u64,
        now: MonoTime,
    ) -> Result<UploadProgress, DriveError> {
        let s = self.session(session, now)?;
        if let Some(id) = s.done.clone() {
            return self.progress(Some(&id), 0);
        }
        let end = offset
            .checked_add(chunk.len() as u64)
            .ok_or(DriveError::BadRequest)?;
        let last = end == total;
        if total != s.total
            || offset != s.data.len() as u64
            || end > total
            || (!last && !(chunk.len() as u64).is_multiple_of(UPLOAD_GRANULARITY))
        {
            return Err(DriveError::BadRequest);
        }
        s.data.extend_from_slice(chunk);
        if !last {
            return Ok(UploadProgress::Incomplete { received: end });
        }
        let new = s.new.clone();
        let data = std::mem::take(&mut s.data);
        self.check_new_id(&new.id)?;
        self.check_parent(new.parent.as_ref())?;
        let meta = self.insert(&new, ObjectKind::File, data);
        if let Some(s) = self.sessions.get_mut(session.expose_for_persistence()) {
            s.done = Some(new.id.clone());
        }
        Ok(UploadProgress::Complete(meta))
    }

    fn upload_status(
        &mut self,
        session: &UploadSession,
        total: u64,
        now: MonoTime,
    ) -> Result<UploadProgress, DriveError> {
        let s = self.session(session, now)?;
        if total != s.total {
            return Err(DriveError::BadRequest);
        }
        let (done, received) = (s.done.clone(), s.data.len());
        self.progress(done.as_ref(), received)
    }
}

impl FakeDrive {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            state: Arc::new(Mutex::new(State {
                next_id: 0,
                issued: HashSet::new(),
                burned: HashSet::new(),
                objects: BTreeMap::new(),
                removed: BTreeMap::new(),
                seq: 0,
                sessions: HashMap::new(),
                next_session: 0,
                faults: HashMap::new(),
                calls: HashMap::new(),
                page_size: 100,
            })),
            clock,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn run<T>(
        &self,
        op: Op,
        f: impl FnOnce(&mut State) -> Result<T, DriveError>,
    ) -> Result<T, DriveError> {
        let mut state = self.lock();
        *state.calls.entry(op).or_default() += 1;
        match state.faults.get_mut(&op).and_then(VecDeque::pop_front) {
            Some(Fault::Fail(error)) => Err(error),
            Some(Fault::LoseResponse(error)) => f(&mut state).and(Err(error)).or(Err(error)),
            None => f(&mut state),
        }
    }

    /// Queue a fault for the next call of `op`; faults for one op fire in order.
    pub fn fail_next(&self, op: Op, fault: Fault) {
        self.lock().faults.entry(op).or_default().push_back(fault);
    }

    pub fn calls(&self, op: Op) -> u64 {
        self.lock().calls.get(&op).copied().unwrap_or(0)
    }

    /// Page size of `list_children` and `changes`, at least 1.
    pub fn set_page_size(&self, size: usize) {
        self.lock().page_size = size.max(1);
    }

    /// The owner trashes an object in the Drive UI (R13, V19).
    pub fn external_trash(&self, id: &FileId) -> Result<(), DriveError> {
        self.lock().set_trashed(id)
    }

    /// The owner deletes an object forever in the Drive UI.
    pub fn external_delete(&self, id: &FileId) -> Result<(), DriveError> {
        self.lock().delete(id)
    }

    pub fn external_rename(&self, id: &FileId, name: ObjectName) -> Result<(), DriveError> {
        self.lock().modify(id, |o| o.meta.name = name)
    }

    pub fn external_move(&self, id: &FileId, parent: Option<FileId>) -> Result<(), DriveError> {
        let mut state = self.lock();
        state.check_parent(parent.as_ref())?;
        state.modify(id, |o| o.meta.parent = parent)
    }

    /// "Upload new version" in the Drive UI keeps the ID and replaces content (ADR-004 G10).
    pub fn external_replace(&self, id: &FileId, content: &[u8]) -> Result<(), DriveError> {
        self.lock().modify(id, |o| {
            o.meta.size = content.len() as u64;
            o.meta.md5 = Some(md5(content));
            o.content = content.to_vec();
        })
    }
}

impl DriveChannel for FakeDrive {
    async fn generate_ids(&self, count: u16) -> Result<Vec<FileId>, DriveError> {
        self.run(Op::GenerateIds, |s| {
            if count == 0 || count > MAX_GENERATED_IDS {
                return Err(DriveError::Limit);
            }
            (0..count)
                .map(|_| {
                    s.next_id += 1;
                    let id = FileId::parse(&format!("fk{:026}", s.next_id))?;
                    s.issued.insert(id.clone());
                    Ok(id)
                })
                .collect()
        })
    }

    async fn create_folder(&self, new: &NewObject) -> Result<ObjectMeta, DriveError> {
        self.run(Op::CreateFolder, |s| s.create(new, ObjectKind::Folder, &[]))
    }

    async fn create_small(&self, new: &NewObject, bytes: &[u8]) -> Result<ObjectMeta, DriveError> {
        if bytes.len() > MAX_SMALL_OBJECT {
            return Err(DriveError::Limit);
        }
        self.run(Op::CreateSmall, |s| s.create(new, ObjectKind::File, bytes))
    }

    async fn get(&self, id: &FileId) -> Result<ObjectMeta, DriveError> {
        self.run(Op::Get, |s| {
            s.objects
                .get(id)
                .map(|o| o.meta.clone())
                .ok_or(DriveError::NotFound)
        })
    }

    async fn list_children(
        &self,
        parent: Option<&FileId>,
        page: Option<&PageToken>,
    ) -> Result<ListPage, DriveError> {
        self.run(Op::ListChildren, |s| s.list_children(parent, page))
    }

    async fn download(&self, id: &FileId, range: Option<ByteRange>) -> Result<Vec<u8>, DriveError> {
        self.run(Op::Download, |s| s.download(id, range))
    }

    async fn start_page_token(&self) -> Result<PageToken, DriveError> {
        self.run(Op::StartPageToken, |s| s.token())
    }

    async fn changes(&self, token: &PageToken) -> Result<ChangePage, DriveError> {
        self.run(Op::Changes, |s| s.changes(token))
    }

    async fn start_upload(&self, new: &NewObject, total: u64) -> Result<UploadSession, DriveError> {
        let now = self.clock.mono();
        self.run(Op::StartUpload, |s| {
            s.check_new_id(&new.id)?;
            s.check_parent(new.parent.as_ref())?;
            s.next_session += 1;
            let key = format!("https://fake.invalid/upload?upload_id=s{}", s.next_session);
            s.sessions.insert(
                key.clone(),
                Session {
                    new: new.clone(),
                    total,
                    data: Vec::new(),
                    opened: now,
                    done: None,
                },
            );
            UploadSession::from_persisted(&key)
        })
    }

    async fn upload_chunk(
        &self,
        session: &UploadSession,
        offset: u64,
        chunk: &[u8],
        total: u64,
    ) -> Result<UploadProgress, DriveError> {
        let now = self.clock.mono();
        self.run(Op::UploadChunk, |s| {
            s.upload_chunk(session, offset, chunk, total, now)
        })
    }

    async fn upload_status(
        &self,
        session: &UploadSession,
        total: u64,
    ) -> Result<UploadProgress, DriveError> {
        let now = self.clock.mono();
        self.run(Op::UploadStatus, |s| s.upload_status(session, total, now))
    }

    async fn delete(&self, id: &FileId) -> Result<(), DriveError> {
        self.run(Op::Delete, |s| s.delete(id))
    }
}
