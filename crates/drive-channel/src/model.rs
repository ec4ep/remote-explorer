use cpfs_core_types::{Classify, ErrorClass};
use std::{collections::BTreeMap, fmt};

/// Largest body sent with `create_small`; control objects are P0 (ADR-004 §9), and Drive's
/// simple/multipart upload is meant for small files.
/// Source: https://developers.google.com/workspace/drive/api/guides/manage-uploads
pub const MAX_SMALL_OBJECT: usize = 4 * 1024 * 1024;
/// Resumable chunks other than the last must be multiples of 256 KiB (05 §1 fact 9).
pub const UPLOAD_GRANULARITY: u64 = 256 * 1024;
/// Drive allows 30 private properties per app on a file (ADR-004 G5).
pub const MAX_APP_PROPERTIES: usize = 30;
/// Key plus value of one property, UTF-8 bytes (ADR-004 G5).
pub const MAX_PROPERTY_BYTES: usize = 124;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum DriveError {
    Unauthorized,
    InvalidGrant,
    RateLimited,
    DailyLimit,
    StorageQuota,
    ItemCreationLimit,
    ChildrenLimit,
    NotFound,
    AlreadyExists,
    NoAccess,
    InvalidPageToken,
    RangeNotSatisfiable,
    UploadSessionExpired,
    BadRequest,
    Server,
    Network,
    Tls,
    ProxyDenied,
    Config,
    Malformed,
    Limit,
    /// Reading the local ciphertext file failed; the upload resumes later.
    LocalIo,
    /// A 403 that is not about one object (API disabled, scope, abuse page): stop and show it.
    Forbidden,
}

impl Classify for DriveError {
    /// ADR-004 §11; the runtime decides retries from this class only.
    fn class(&self) -> ErrorClass {
        match self {
            Self::Unauthorized
            | Self::RateLimited
            | Self::DailyLimit
            | Self::InvalidPageToken
            | Self::UploadSessionExpired
            | Self::Server
            | Self::Network
            | Self::ProxyDenied
            | Self::LocalIo => ErrorClass::Retryable,
            Self::InvalidGrant
            | Self::StorageQuota
            | Self::ItemCreationLimit
            | Self::Tls
            | Self::Config
            | Self::Forbidden => ErrorClass::NeedsUser,
            Self::NotFound
            | Self::AlreadyExists
            | Self::NoAccess
            | Self::RangeNotSatisfiable
            | Self::Limit => ErrorClass::Rejected,
            Self::ChildrenLimit | Self::BadRequest | Self::Malformed => ErrorClass::Invariant,
        }
    }
    fn code(&self) -> &'static str {
        match self {
            Self::Unauthorized => "drive.unauthorized",
            Self::InvalidGrant => "drive.invalid_grant",
            Self::RateLimited => "drive.rate_limited",
            Self::DailyLimit => "drive.daily_limit",
            Self::StorageQuota => "drive.storage_quota",
            Self::ItemCreationLimit => "drive.item_creation_limit",
            Self::ChildrenLimit => "drive.children_limit",
            Self::NotFound => "drive.not_found",
            Self::AlreadyExists => "drive.already_exists",
            Self::NoAccess => "drive.no_access",
            Self::InvalidPageToken => "drive.invalid_page_token",
            Self::RangeNotSatisfiable => "drive.range_not_satisfiable",
            Self::UploadSessionExpired => "drive.upload_session_expired",
            Self::BadRequest => "drive.bad_request",
            Self::Server => "drive.server",
            Self::Network => "drive.network",
            Self::Tls => "drive.tls",
            Self::ProxyDenied => "drive.proxy_denied",
            Self::Config => "drive.config",
            Self::Malformed => "drive.malformed",
            Self::Limit => "drive.limit",
            Self::LocalIo => "drive.local_io",
            Self::Forbidden => "drive.forbidden",
        }
    }
}

impl fmt::Display for DriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code())
    }
}

impl std::error::Error for DriveError {}

fn ascii_token(s: &str, max: usize, extra: &[u8]) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-' || extra.contains(&b))
}

/// Opaque Drive file ID. IDs are not secrets but are only ever produced by Drive.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct FileId(String);

impl FileId {
    pub fn parse(s: &str) -> Result<Self, DriveError> {
        if ascii_token(s, 128, &[]) {
            Ok(Self(s.to_owned()))
        } else {
            Err(DriveError::Malformed)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Logical object name (`b-<id>`, `tl-<n>`...). Real names are encrypted before they get
/// here, so only a small ASCII alphabet is accepted and nothing needs escaping in queries.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ObjectName(String);

impl ObjectName {
    pub fn parse(s: &str) -> Result<Self, DriveError> {
        if ascii_token(s, 128, b".") && !s.starts_with('.') {
            Ok(Self(s.to_owned()))
        } else {
            Err(DriveError::Malformed)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    /// Stand-in for a name the app did not write (renamed in the Drive UI). It cannot be
    /// parsed, so it never equals a logical name and routing treats the object as misplaced.
    pub fn foreign() -> Self {
        Self(".foreign".to_owned())
    }
    pub fn is_foreign(&self) -> bool {
        self.0 == ".foreign"
    }
}

/// Private app properties, used only as a fast filter (ADR-004 §4); never trusted.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AppProperties(BTreeMap<String, String>);

impl AppProperties {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn insert(&mut self, key: &str, value: &str) -> Result<(), DriveError> {
        if !ascii_token(key, MAX_PROPERTY_BYTES, b".")
            || key.len() + value.len() > MAX_PROPERTY_BYTES
            || (!self.0.contains_key(key) && self.0.len() >= MAX_APP_PROPERTIES)
        {
            return Err(DriveError::Limit);
        }
        self.0.insert(key.to_owned(), value.to_owned());
        Ok(())
    }
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0.get(key).map(String::as_str)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObjectKind {
    Folder,
    File,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObjectMeta {
    pub id: FileId,
    pub name: ObjectName,
    /// `None` is the root of My Drive.
    pub parent: Option<FileId>,
    pub kind: ObjectKind,
    pub size: u64,
    /// Drive's `md5Checksum`; absent for folders.
    pub md5: Option<[u8; 16]>,
    pub app_properties: AppProperties,
    pub trashed: bool,
}

/// What a new object will be; the ID comes from `generate_ids` and is stored before use.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NewObject {
    pub id: FileId,
    pub parent: Option<FileId>,
    pub name: ObjectName,
    pub app_properties: AppProperties,
}

/// Change or list page token. Drive page tokens do not expire (ADR-004 G3).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PageToken(String);

impl PageToken {
    pub fn parse(s: &str) -> Result<Self, DriveError> {
        if !s.is_empty() && s.len() <= 1024 && s.bytes().all(|b| b.is_ascii_graphic()) {
            Ok(Self(s.to_owned()))
        } else {
            Err(DriveError::Malformed)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub file_id: FileId,
    /// Deleted or no longer accessible; trashing is not removal (ADR-004 G3).
    pub removed: bool,
    pub object: Option<ObjectMeta>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ChangeCursor {
    /// More changes are pending; call again with this token.
    More(PageToken),
    /// Caught up; persist this token after the batch is committed (ADR-004 §7 step 6).
    UpToDate(PageToken),
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ChangePage {
    pub changes: Vec<Change>,
    pub cursor: ChangeCursor,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ListPage {
    pub objects: Vec<ObjectMeta>,
    pub next: Option<PageToken>,
}

/// Inclusive byte range, as in an HTTP `Range` header.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    start: u64,
    end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end_inclusive: u64) -> Result<Self, DriveError> {
        if start <= end_inclusive {
            Ok(Self {
                start,
                end: end_inclusive,
            })
        } else {
            Err(DriveError::Limit)
        }
    }
    pub fn start(self) -> u64 {
        self.start
    }
    pub fn end_inclusive(self) -> u64 {
        self.end
    }
}

/// A resumable upload session URI. It authorizes writes to one upload without an access
/// token, so it is persisted by the caller but never formatted.
#[derive(Clone, Eq, PartialEq)]
pub struct UploadSession(String);

impl UploadSession {
    pub fn from_persisted(s: &str) -> Result<Self, DriveError> {
        if !s.is_empty() && s.len() <= 4096 && s.bytes().all(|b| b.is_ascii_graphic()) {
            Ok(Self(s.to_owned()))
        } else {
            Err(DriveError::Malformed)
        }
    }
    /// Only for storing in the local index; never log it.
    pub fn expose_for_persistence(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for UploadSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("UploadSession(<redacted>)")
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum UploadProgress {
    /// Bytes `0..received` are stored; continue from `received`.
    Incomplete {
        received: u64,
    },
    Complete(ObjectMeta),
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn tokens_reject_empty_oversized_and_foreign_characters() {
        assert!(FileId::parse("1AbC_d-9").is_ok());
        for bad in ["", "a b", "a/b", "é", &"x".repeat(129)] {
            assert_eq!(FileId::parse(bad), Err(DriveError::Malformed), "{bad}");
        }
        assert!(ObjectName::parse("tl-12.bin").is_ok());
        assert!(ObjectName::foreign().is_foreign());
        assert_ne!(
            ObjectName::parse(".foreign").ok(),
            Some(ObjectName::foreign())
        );
        assert!(!ObjectName::parse("tl-12.bin").unwrap().is_foreign());
        for bad in ["", ".hidden", "a'b", "a\\b", "a\0", &"n".repeat(129)] {
            assert_eq!(ObjectName::parse(bad), Err(DriveError::Malformed), "{bad}");
        }
        assert!(PageToken::parse("12345").is_ok());
        assert_eq!(PageToken::parse("a b"), Err(DriveError::Malformed));
        assert_eq!(
            UploadSession::from_persisted(""),
            Err(DriveError::Malformed)
        );
    }

    #[test]
    fn app_properties_enforce_drive_limits() {
        let mut props = AppProperties::new();
        assert!(props.is_empty());
        props.insert("k", &"v".repeat(123)).unwrap();
        assert_eq!(props.insert("k", &"v".repeat(124)), Err(DriveError::Limit));
        assert_eq!(props.insert("bad key", "v"), Err(DriveError::Limit));
        for i in 1..MAX_APP_PROPERTIES {
            props.insert(&format!("k{i}"), "v").unwrap();
        }
        assert_eq!(props.len(), MAX_APP_PROPERTIES);
        assert_eq!(props.insert("one-more", "v"), Err(DriveError::Limit));
        props.insert("k1", "replaced").unwrap();
        assert_eq!(props.get("k1"), Some("replaced"));
        assert_eq!(props.iter().count(), MAX_APP_PROPERTIES);
    }

    #[test]
    fn upload_session_never_formats_its_uri() {
        let session =
            UploadSession::from_persisted("https://upload.example/?upload_id=SECRET").unwrap();
        assert!(!format!("{session:?}").contains("SECRET"));
        assert!(session.expose_for_persistence().contains("SECRET"));
    }

    #[test]
    fn byte_range_is_ordered() {
        let range = ByteRange::new(3, 3).unwrap();
        assert_eq!((range.start(), range.end_inclusive()), (3, 3));
        assert_eq!(ByteRange::new(4, 3), Err(DriveError::Limit));
    }

    #[test]
    fn error_codes_are_unique_prefixed_and_classified_per_adr_004() {
        use DriveError::*;
        let all = [
            Unauthorized,
            InvalidGrant,
            RateLimited,
            DailyLimit,
            StorageQuota,
            ItemCreationLimit,
            ChildrenLimit,
            NotFound,
            AlreadyExists,
            NoAccess,
            InvalidPageToken,
            RangeNotSatisfiable,
            UploadSessionExpired,
            BadRequest,
            Server,
            Network,
            Tls,
            ProxyDenied,
            Config,
            Malformed,
            Limit,
            LocalIo,
            Forbidden,
        ];
        let codes: HashSet<_> = all.iter().map(Classify::code).collect();
        assert_eq!(codes.len(), all.len());
        for e in all {
            let code = e.code();
            assert!(
                code.starts_with("drive.")
                    && code[6..]
                        .bytes()
                        .all(|b| b.is_ascii_lowercase() || b == b'_')
            );
            assert_eq!(e.to_string(), code);
        }
        assert_eq!(Tls.class(), ErrorClass::NeedsUser);
        assert_eq!(InvalidGrant.class(), ErrorClass::NeedsUser);
        assert_eq!(StorageQuota.class(), ErrorClass::NeedsUser);
        assert_eq!(ChildrenLimit.class(), ErrorClass::Invariant);
        assert_eq!(BadRequest.class(), ErrorClass::Invariant);
        assert_eq!(RateLimited.class(), ErrorClass::Retryable);
        assert_eq!(DailyLimit.class(), ErrorClass::Retryable);
        assert_eq!(ProxyDenied.class(), ErrorClass::Retryable);
        assert_eq!(NoAccess.class(), ErrorClass::Rejected);
        assert_eq!(LocalIo.class(), ErrorClass::Retryable);
        assert_eq!(Forbidden.class(), ErrorClass::NeedsUser);
    }
}
