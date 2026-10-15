//! The gate-less, in-process view of the store, for the contract suite and other tests.
use crate::store::Store;
use cpfs_channel::{
    ChangePage, Channel, ChannelError, Created, Fetched, Opened, SessionId,
    proto::{ByteRange, Digest, Entry, ObjectName, Prefix},
};
use cpfs_core_types::{Clock, DeviceId};
use std::{future::Future, sync::Arc};

/// One device's in-process view of a [`Store`], without the gate: tests only. Product code
/// reaches the depot through signed HTTP, also on loopback (H6 review, L5).
#[derive(Clone)]
pub struct LocalDepot {
    store: Arc<Store>,
    device: DeviceId,
    clock: Arc<dyn Clock>,
}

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
