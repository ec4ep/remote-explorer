//! What the sync core needs from the depot (SPEC-channel CH3). Implemented by the HTTP client and
//! by the in-memory depot; both pass the same contract suite.
use crate::{
    ChannelError,
    proto::{ByteRange, Change, Digest, Entry, ObjectName, Prefix, hex, hex_array},
};
use std::{fmt, future::Future};

/// A published object: its feed position, and whether this call created it (`false`: the same
/// name with the same digest was already there, so a retry changed nothing).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Created {
    pub seq: u64,
    pub fresh: bool,
}

/// An upload session; a bearer of nothing on its own (every request is signed), but kept out of
/// logs all the same.
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct SessionId([u8; 16]);

impl SessionId {
    pub const fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(bytes)
    }
    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }
    pub fn parse(text: &str) -> Result<Self, ChannelError> {
        hex_array(text).map(Self)
    }
    pub fn hex(&self) -> String {
        hex(&self.0)
    }
}

impl fmt::Debug for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SessionId(…)")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Opened {
    Session(SessionId),
    /// The same name with the same digest is already published: nothing to send.
    Present(Created),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Fetched {
    /// The requested range, or the whole object.
    pub bytes: Vec<u8>,
    /// Digest and size of the whole object.
    pub digest: Digest,
    pub size: u64,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangePage {
    pub changes: Vec<Change>,
    /// The newest `seq` of the feed when the page was read.
    pub head: u64,
}

pub trait Channel: Send + Sync {
    /// Publishes a small object (≤ `MAX_SMALL_OBJECT`) only if the name was never used.
    fn create(
        &self,
        name: &ObjectName,
        bytes: &[u8],
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send;
    fn open_upload(
        &self,
        name: &ObjectName,
        size: u64,
        digest: Digest,
    ) -> impl Future<Output = Result<Opened, ChannelError>> + Send;
    /// Appends `chunk` at `offset`; returns the depot's offset afterwards. A wrong `offset` stores
    /// nothing and returns the depot's current offset, so the caller resumes from there.
    fn put_chunk(
        &self,
        session: SessionId,
        offset: u64,
        chunk: &[u8],
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send;
    fn upload_offset(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<u64, ChannelError>> + Send;
    fn commit_upload(
        &self,
        session: SessionId,
    ) -> impl Future<Output = Result<Created, ChannelError>> + Send;
    fn get(
        &self,
        name: &ObjectName,
        range: Option<ByteRange>,
    ) -> impl Future<Output = Result<Fetched, ChannelError>> + Send;
    /// Objects whose name starts with `prefix`, by name, after `after`; at most `MAX_PAGE`.
    fn list(
        &self,
        prefix: &Prefix,
        after: Option<&ObjectName>,
    ) -> impl Future<Output = Result<Vec<Entry>, ChannelError>> + Send;
    /// Feed entries with `seq > after`, oldest first, at most `limit` (≤ `MAX_PAGE`).
    fn changes(
        &self,
        after: u64,
        limit: usize,
    ) -> impl Future<Output = Result<ChangePage, ChannelError>> + Send;
    /// Deletes when `digest` matches; only the creator or the trust root may (ADR-009 §3).
    fn delete(
        &self,
        name: &ObjectName,
        digest: Digest,
    ) -> impl Future<Output = Result<(), ChannelError>> + Send;
}
