//! Google Drive as an untrusted store-and-forward channel (D13, ADR-004).
//! Everything that crosses this boundary is already encrypted; names are opaque.
#![forbid(unsafe_code)]

#[cfg(any(test, feature = "fake"))]
mod fake;
mod google;
mod model;
mod net;
mod publish;
mod upload;

#[cfg(any(test, feature = "fake"))]
pub use fake::{FakeDrive, Fault, Op};
pub use google::{
    API_HOST, GoogleDrive, OAuthClient, RefreshToken, TOKEN_HOST, TokenSource, classify_error,
};
pub use model::{
    AppProperties, ByteRange, Change, ChangeCursor, ChangePage, DriveError, FileId, ListPage,
    MAX_APP_PROPERTIES, MAX_PROPERTY_BYTES, MAX_SMALL_OBJECT, NewObject, ObjectKind, ObjectMeta,
    ObjectName, PageToken, UPLOAD_GRANULARITY, UploadProgress, UploadSession,
};
pub use net::{
    Connector, Host, HttpClient, HttpRequest, HttpResponse, HttpTransport, MAX_CONNECTION_AGE,
    Method, NetConfig, NetProfile, ProxyAddr, TlsRoots, Tunnel,
};
pub use publish::{PublishOutcome, publish_small};
use std::future::Future;
pub use upload::{
    ChunkSizer, ChunkSource, MAX_BACKOFF, MAX_CHUNK, MIN_CHUNK, UploadState, UploadTarget,
    Uploader, backoff,
};

/// Operations the sync core needs from Drive. Implemented by the Google REST client and by
/// [`FakeDrive`]; both must pass the same contract suite (SPEC.md §6, SPEC-drive-channel).
pub trait DriveChannel: Send + Sync {
    /// Pre-generated IDs make creates idempotent (ADR-004 §3, G4).
    fn generate_ids(
        &self,
        count: u16,
    ) -> impl Future<Output = Result<Vec<FileId>, DriveError>> + Send;
    fn create_folder(
        &self,
        new: &NewObject,
    ) -> impl Future<Output = Result<ObjectMeta, DriveError>> + Send;
    /// One request; `bytes` is at most [`MAX_SMALL_OBJECT`].
    fn create_small(
        &self,
        new: &NewObject,
        bytes: &[u8],
    ) -> impl Future<Output = Result<ObjectMeta, DriveError>> + Send;
    fn get(&self, id: &FileId) -> impl Future<Output = Result<ObjectMeta, DriveError>> + Send;
    /// Non-trashed children; `parent = None` lists the root of My Drive.
    fn list_children(
        &self,
        parent: Option<&FileId>,
        page: Option<&PageToken>,
    ) -> impl Future<Output = Result<ListPage, DriveError>> + Send;
    fn download(
        &self,
        id: &FileId,
        range: Option<ByteRange>,
    ) -> impl Future<Output = Result<Vec<u8>, DriveError>> + Send;
    fn start_page_token(&self) -> impl Future<Output = Result<PageToken, DriveError>> + Send;
    fn changes(
        &self,
        token: &PageToken,
    ) -> impl Future<Output = Result<ChangePage, DriveError>> + Send;
    fn start_upload(
        &self,
        new: &NewObject,
        total: u64,
    ) -> impl Future<Output = Result<UploadSession, DriveError>> + Send;
    /// Sends `chunk` at `offset`; every chunk but the last is a multiple of
    /// [`UPLOAD_GRANULARITY`].
    fn upload_chunk(
        &self,
        session: &UploadSession,
        offset: u64,
        chunk: &[u8],
        total: u64,
    ) -> impl Future<Output = Result<UploadProgress, DriveError>> + Send;
    fn upload_status(
        &self,
        session: &UploadSession,
        total: u64,
    ) -> impl Future<Output = Result<UploadProgress, DriveError>> + Send;
    /// Permanent delete of an app object; only cleanup paths of ADR-004 §10 call it.
    fn delete(&self, id: &FileId) -> impl Future<Output = Result<(), DriveError>> + Send;
}
