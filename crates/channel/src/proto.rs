//! Wire types shared by the channel client and the depot (SPEC-channel CH2, CH3). Parse, don't
//! validate: every value that crosses the wire is built through a checked constructor.
use crate::ChannelError;
use cpfs_core_types::DeviceId;
use sha2::{Digest as _, Sha256};
use std::{fmt, time::Duration};

/// Largest body of `create` (control objects, ADR-004 §9).
pub const MAX_SMALL_OBJECT: usize = 4 * 1024 * 1024;
/// Largest object sent through an upload session.
pub const MAX_OBJECT: u64 = 64 * 1024 * 1024 * 1024;
/// Largest `join_request` a non-member may write (ADR-009 §2).
pub const MAX_JOIN_REQUEST: usize = 64 * 1024;
/// Rows of one `list` or `changes` page.
pub const MAX_PAGE: usize = 1000;
const MAX_ROW: usize = 512;
/// Accepted distance between a request's timestamp and the depot's clock (ADR-009 §2).
pub const CLOCK_WINDOW: Duration = Duration::from_secs(600);
/// Protocol version in paths, `/v1/…`.
pub const VERSION_PREFIX: &str = "/v1";

pub const HEADER_AUTH: &str = "cpfs-auth";
pub const HEADER_SHA256: &str = "cpfs-sha256";
pub const HEADER_SEQ: &str = "cpfs-seq";
pub const HEADER_SESSION: &str = "cpfs-session";
pub const HEADER_OFFSET: &str = "cpfs-offset";
pub const HEADER_HEAD: &str = "cpfs-head";
pub const HEADER_JOIN_TOKEN: &str = "cpfs-join-token";
pub const HEADER_SIZE: &str = "cpfs-size";
pub const HEADER_ERROR: &str = "cpfs-error";
/// The depot's signature over its reply (H7).
pub const HEADER_REPLY: &str = "cpfs-reply";
/// Reply headers the depot's signature covers, in this order.
pub const REPLY_HEADERS: [&str; 7] = [
    HEADER_SEQ,
    HEADER_SESSION,
    HEADER_OFFSET,
    HEADER_HEAD,
    HEADER_SHA256,
    HEADER_SIZE,
    HEADER_ERROR,
];

const MAX_NAME: usize = 255;
const MAX_SEGMENTS: usize = 8;
const MAX_SEGMENT: usize = 64;

fn name_byte(b: u8) -> bool {
    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
}

/// An object name: opaque ASCII segments `[a-z0-9._-]+` joined by `/` (CH2). It never holds a file
/// name: the layout of ADR-004 §4 builds names from IDs and counters.
#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ObjectName(String);

impl ObjectName {
    pub fn parse(text: &str) -> Result<Self, ChannelError> {
        let segments: Vec<&str> = text.split('/').collect();
        let ok = !text.is_empty()
            && text.len() <= MAX_NAME
            && segments.len() <= MAX_SEGMENTS
            && segments.iter().all(|s| {
                !s.is_empty()
                    && s.len() <= MAX_SEGMENT
                    && !s.starts_with('.')
                    && s.bytes().all(name_byte)
            });
        if ok {
            Ok(Self(text.to_owned()))
        } else {
            Err(ChannelError::Malformed)
        }
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
    pub fn starts_with(&self, prefix: &Prefix) -> bool {
        self.0.starts_with(&prefix.0)
    }
}

impl fmt::Display for ObjectName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A `list` prefix: the start of an object name, possibly empty or ending in `/`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Prefix(String);

impl Prefix {
    pub fn parse(text: &str) -> Result<Self, ChannelError> {
        if text.is_empty() {
            return Ok(Self::default());
        }
        // A prefix is valid when some name starts with it: complete the last segment.
        let probe = if text.ends_with('/') {
            format!("{text}x")
        } else {
            text.to_owned()
        };
        ObjectName::parse(&probe).map(|_| Self(text.to_owned()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// SHA-256 of the stored bytes (ciphertext).
#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    pub fn of(bytes: &[u8]) -> Self {
        Self(Sha256::digest(bytes).into())
    }
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
    pub fn parse_hex(text: &str) -> Result<Self, ChannelError> {
        hex_array(text).map(Self)
    }
    pub fn hex(&self) -> String {
        hex(&self.0)
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Digest({})", &self.hex()[..8])
    }
}

/// Streaming SHA-256, for bodies that arrive in chunks.
#[derive(Clone, Default)]
pub struct Hasher(Sha256);

impl Hasher {
    pub fn update(&mut self, bytes: &[u8]) {
        self.0.update(bytes);
    }
    pub fn finish(self) -> Digest {
        Digest(self.0.finalize().into())
    }
}

pub fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push(char::from(DIGITS[usize::from(b >> 4)]));
        out.push(char::from(DIGITS[usize::from(b & 15)]));
    }
    out
}

/// Lower-case hex only, exactly `N` bytes.
pub fn hex_array<const N: usize>(text: &str) -> Result<[u8; N], ChannelError> {
    let digit = |c: u8| match c {
        b'0'..=b'9' => Ok(c - b'0'),
        b'a'..=b'f' => Ok(c - b'a' + 10),
        _ => Err(ChannelError::Malformed),
    };
    let bytes = text.as_bytes();
    if bytes.len() != N * 2 {
        return Err(ChannelError::Malformed);
    }
    let mut out = [0; N];
    for (i, pair) in bytes.as_chunks::<2>().0.iter().enumerate() {
        out[i] = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Ok(out)
}

/// The device side of request signing; implemented over the device identity by the runtime, so
/// this crate never holds key material (CAPABILITY-MAP: `channel` does not depend on
/// `identity-crypto`).
pub trait Signer: Send + Sync {
    fn device(&self) -> DeviceId;
    fn sign(&self, message: &[u8]) -> [u8; 64];
}

/// What a request signature covers (CH2): the depot host, method, request target exactly as
/// sent, body digest, the `Range` and `Cpfs-Sha256` headers (empty when absent), timestamp and
/// nonce, each on its own line. An on-path party can change none of them (H6 review, L2).
#[derive(Clone, Copy, Debug)]
pub struct Signed<'a> {
    pub host: &'a str,
    pub method: &'a str,
    pub target: &'a str,
    pub body: &'a Digest,
    pub range: &'a str,
    pub sha256: &'a str,
    pub ts_ms: i64,
    pub nonce: &'a [u8; 16],
}

impl Signed<'_> {
    pub fn bytes(&self) -> Vec<u8> {
        format!(
            "cpfs-depot-v1\n{}\n{}\n{}\n{}\nrange:{}\nsha256:{}\n{}\n{}",
            self.host,
            self.method,
            self.target,
            self.body.hex(),
            self.range,
            self.sha256,
            self.ts_ms,
            hex(self.nonce)
        )
        .into_bytes()
    }
}

/// What the depot's reply signature covers (SPEC-channel H7): the depot host, the nonce of the
/// request it answers (an old reply cannot answer a new request), the status, the values of
/// [`REPLY_HEADERS`] in order (empty when absent) and the body digest.
pub struct ReplySigned<'a> {
    pub host: &'a str,
    pub nonce: &'a [u8; 16],
    pub status: u16,
    pub headers: [&'a str; REPLY_HEADERS.len()],
    pub body: &'a Digest,
}

impl ReplySigned<'_> {
    pub fn bytes(&self) -> Vec<u8> {
        let mut text = format!(
            "cpfs-depot-reply-v1\n{}\n{}\n{}",
            self.host,
            hex(self.nonce),
            self.status
        );
        for (name, value) in REPLY_HEADERS.iter().zip(self.headers) {
            text.push_str(&format!("\n{name}:{value}"));
        }
        text.push_str(&format!("\n{}", self.body.hex()));
        text.into_bytes()
    }
}

/// The client side of reply signatures: the depot's pinned public key, checked by the runtime
/// over `identity-crypto`, so this crate holds no key code.
pub trait Verifier: Send + Sync {
    fn verify(&self, message: &[u8], signature: &[u8; 64]) -> bool;
}

/// The `Cpfs-Auth` header.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Auth {
    pub device: DeviceId,
    pub ts_ms: i64,
    pub nonce: [u8; 16],
    pub sig: [u8; 64],
}

impl Auth {
    pub fn header(&self) -> String {
        format!(
            "v1 device={}, ts={}, nonce={}, sig={}",
            self.device,
            self.ts_ms,
            hex(&self.nonce),
            hex(&self.sig)
        )
    }
    pub fn parse(text: &str) -> Result<Self, ChannelError> {
        let rest = text.strip_prefix("v1 ").ok_or(ChannelError::Malformed)?;
        let mut fields = rest.split(", ");
        let mut take = |key: &str| {
            fields
                .next()
                .and_then(|f| f.strip_prefix(key))
                .and_then(|f| f.strip_prefix('='))
                .ok_or(ChannelError::Malformed)
        };
        let device = DeviceId::parse(take("device")?).map_err(|_| ChannelError::Malformed)?;
        let ts = take("ts")?;
        let ts_ms = ts.parse::<i64>().map_err(|_| ChannelError::Malformed)?;
        if ts.starts_with('+') || ts.starts_with('-') || ts_ms <= 0 {
            return Err(ChannelError::Malformed);
        }
        let nonce = hex_array(take("nonce")?)?;
        let sig = hex_array(take("sig")?)?;
        if fields.next().is_some() {
            return Err(ChannelError::Malformed);
        }
        Ok(Self {
            device,
            ts_ms,
            nonce,
            sig,
        })
    }
}

/// An inclusive byte range, `Range: bytes=start-end`.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ByteRange {
    pub start: u64,
    pub end: u64,
}

impl ByteRange {
    pub fn new(start: u64, end: u64) -> Result<Self, ChannelError> {
        if start <= end {
            Ok(Self { start, end })
        } else {
            Err(ChannelError::Limit)
        }
    }
    pub fn header(&self) -> String {
        format!("bytes={}-{}", self.start, self.end)
    }
    pub fn parse(text: &str) -> Result<Self, ChannelError> {
        let (a, b) = text
            .strip_prefix("bytes=")
            .and_then(|r| r.split_once('-'))
            .ok_or(ChannelError::Malformed)?;
        Self::new(number(a)?, number(b)?)
    }
    /// Bytes covered; saturates at `u64::MAX` for `0-u64::MAX` (never wraps).
    pub fn len(&self) -> u64 {
        (self.end - self.start).saturating_add(1)
    }
    pub fn is_empty(&self) -> bool {
        false
    }
}

/// A decimal `u64` with no sign, no leading `+`, no spaces.
pub fn number(text: &str) -> Result<u64, ChannelError> {
    if text.is_empty() || text.len() > 20 || !text.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ChannelError::Malformed);
    }
    text.parse().map_err(|_| ChannelError::Malformed)
}

/// One object as `list` reports it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Entry {
    pub name: ObjectName,
    pub size: u64,
    pub digest: Digest,
    pub seq: u64,
    pub creator: DeviceId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ChangeOp {
    Created,
    Deleted,
}

/// One entry of the change feed: every create and delete is its own entry (ADR-009 §3).
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub seq: u64,
    pub op: ChangeOp,
    pub entry: Entry,
}

impl Entry {
    fn row(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.name,
            self.size,
            self.digest.hex(),
            self.seq,
            self.creator
        )
    }
    fn parse(columns: &[&str]) -> Result<Self, ChannelError> {
        let [name, size, digest, seq, creator] = columns else {
            return Err(ChannelError::Malformed);
        };
        Ok(Self {
            name: ObjectName::parse(name)?,
            size: number(size)?,
            digest: Digest::parse_hex(digest)?,
            seq: number(seq)?,
            creator: DeviceId::parse(creator).map_err(|_| ChannelError::Malformed)?,
        })
    }
}

impl Change {
    fn row(&self) -> String {
        let op = match self.op {
            ChangeOp::Created => '+',
            ChangeOp::Deleted => '-',
        };
        format!("{}\t{op}\t{}", self.seq, self.entry.row())
    }
    fn parse(columns: &[&str]) -> Result<Self, ChannelError> {
        let [seq, op, rest @ ..] = columns else {
            return Err(ChannelError::Malformed);
        };
        let op = match *op {
            "+" => ChangeOp::Created,
            "-" => ChangeOp::Deleted,
            _ => return Err(ChannelError::Malformed),
        };
        Ok(Self {
            seq: number(seq)?,
            op,
            entry: Entry::parse(rest)?,
        })
    }
}

fn encode<T>(rows: &[T], row: impl Fn(&T) -> String) -> Vec<u8> {
    let mut out = String::new();
    for r in rows {
        out.push_str(&row(r));
        out.push('\n');
    }
    out.into_bytes()
}

fn decode<T>(
    body: &[u8],
    parse: impl Fn(&[&str]) -> Result<T, ChannelError>,
) -> Result<Vec<T>, ChannelError> {
    let text = std::str::from_utf8(body).map_err(|_| ChannelError::Malformed)?;
    if text.is_empty() {
        return Ok(Vec::new());
    }
    let body = text.strip_suffix('\n').ok_or(ChannelError::Malformed)?;
    let lines: Vec<&str> = body.split('\n').collect();
    if lines.len() > MAX_PAGE {
        return Err(ChannelError::Malformed);
    }
    lines
        .iter()
        .map(|line| {
            if line.len() > MAX_ROW {
                return Err(ChannelError::Malformed);
            }
            parse(&line.split('\t').collect::<Vec<_>>())
        })
        .collect()
}

pub fn encode_entries(rows: &[Entry]) -> Vec<u8> {
    encode(rows, Entry::row)
}
pub fn decode_entries(body: &[u8]) -> Result<Vec<Entry>, ChannelError> {
    decode(body, Entry::parse)
}
pub fn encode_changes(rows: &[Change]) -> Vec<u8> {
    encode(rows, Change::row)
}
pub fn decode_changes(body: &[u8]) -> Result<Vec<Change>, ChannelError> {
    decode(body, Change::parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn device(n: u8) -> DeviceId {
        DeviceId::from_bytes([n; 32])
    }

    #[test]
    fn names_follow_ch2() {
        for good in ["a", "it/0f/seg-12", "blob/ab.cd_e-f", &"a".repeat(64)] {
            assert_eq!(ObjectName::parse(good).unwrap().as_str(), good);
        }
        let long = ["a"; 9].join("/");
        let too_long = format!(
            "{}/{}/{}/{}",
            "a".repeat(64),
            "b".repeat(64),
            "c".repeat(64),
            "d".repeat(64)
        );
        for bad in [
            "",
            "/a",
            "a/",
            "a//b",
            ".a",
            "a/..",
            "a/./b",
            "A",
            "a b",
            "a\tb",
            "ä",
            &"a".repeat(65),
            &long,
            &too_long,
            "a\\b",
            "a:b",
        ] {
            assert_eq!(
                ObjectName::parse(bad),
                Err(ChannelError::Malformed),
                "{bad:?}"
            );
        }
        assert_eq!(Prefix::parse("").unwrap().as_str(), "");
        assert!(Prefix::parse("it/").is_ok() && Prefix::parse("it/se").is_ok());
        assert!(Prefix::parse("../").is_err() && Prefix::parse("//").is_err());
        let name = ObjectName::parse("it/seg-1").unwrap();
        assert!(name.starts_with(&Prefix::parse("it/").unwrap()));
        assert!(!name.starts_with(&Prefix::parse("trust/").unwrap()));
    }

    #[test]
    fn auth_header_round_trips_and_rejects_variants() {
        let auth = Auth {
            device: device(7),
            ts_ms: 1_760_000_000_000,
            nonce: [0xab; 16],
            sig: [0x01; 64],
        };
        assert_eq!(Auth::parse(&auth.header()), Ok(auth.clone()));
        let header = auth.header();
        for bad in [
            header.replacen("v1 ", "v2 ", 1),
            header.replacen("ts=", "ts=+", 1),
            header.replacen("ts=1760000000000", "ts=-5", 1),
            header.replacen("nonce=ab", "nonce=AB", 1),
            format!("{header}, extra=1"),
            header.replacen(", ", ",", 1),
            header[..header.len() - 2].to_owned(),
        ] {
            assert_eq!(Auth::parse(&bad), Err(ChannelError::Malformed), "{bad}");
        }
    }

    #[test]
    fn the_signing_string_binds_every_field() {
        let (x, y) = (Digest::of(b"x"), Digest::of(b"y"));
        let base = Signed {
            host: "depot.example.org",
            method: "PUT",
            target: "/v1/o/a",
            body: &x,
            range: "",
            sha256: "ab",
            ts_ms: 5,
            nonce: &[1; 16],
        };
        let variants = [
            Signed {
                host: "depot.example.com",
                ..base
            },
            Signed {
                method: "GET",
                ..base
            },
            Signed {
                target: "/v1/o/b",
                ..base
            },
            Signed { body: &y, ..base },
            Signed {
                range: "bytes=0-1",
                ..base
            },
            Signed {
                sha256: "cd",
                ..base
            },
            Signed { ts_ms: 6, ..base },
            Signed {
                nonce: &[2; 16],
                ..base
            },
        ];
        assert!(variants.iter().all(|v| v.bytes() != base.bytes()));
        assert!(
            base.bytes()
                .starts_with(b"cpfs-depot-v1\ndepot.example.org\nPUT\n/v1/o/a\n")
        );
        // A header value cannot smuggle a line into another field.
        let moved = Signed {
            range: "\nsha256:ab",
            sha256: "",
            ..base
        };
        assert_ne!(moved.bytes(), base.bytes());
    }

    #[test]
    fn the_reply_signature_binds_request_status_headers_and_body() {
        let (x, y) = (Digest::of(b"x"), Digest::of(b"y"));
        let headers = ["1", "", "", "", "", "", ""];
        let base = ReplySigned {
            host: "depot.example.org",
            nonce: &[1; 16],
            status: 201,
            headers,
            body: &x,
        };
        let mut moved = headers;
        moved[1] = "1";
        moved[0] = "";
        let variants = [
            ReplySigned {
                host: "depot.example.com",
                ..base
            },
            ReplySigned {
                nonce: &[2; 16],
                ..base
            },
            ReplySigned {
                status: 200,
                ..base
            },
            ReplySigned {
                headers: moved,
                ..base
            },
            ReplySigned { body: &y, ..base },
        ];
        assert!(variants.iter().all(|v| v.bytes() != base.bytes()));
        assert!(
            base.bytes()
                .starts_with(b"cpfs-depot-reply-v1\ndepot.example.org\n")
        );
    }

    #[test]
    fn rows_round_trip_within_limits() {
        let entry = Entry {
            name: ObjectName::parse("it/blob-1").unwrap(),
            size: 42,
            digest: Digest::of(b"c"),
            seq: 9,
            creator: device(3),
        };
        let changes = vec![
            Change {
                seq: 9,
                op: ChangeOp::Created,
                entry: entry.clone(),
            },
            Change {
                seq: 10,
                op: ChangeOp::Deleted,
                entry: entry.clone(),
            },
        ];
        assert_eq!(decode_changes(&encode_changes(&changes)), Ok(changes));
        assert_eq!(
            decode_entries(&encode_entries(std::slice::from_ref(&entry))),
            Ok(vec![entry.clone()])
        );
        assert_eq!(decode_entries(b""), Ok(vec![]));
        let row = String::from_utf8(encode_entries(&[entry])).unwrap();
        for bad in [
            row.trim_end().to_owned(),
            row.replace("\t42\t", "\t+42\t"),
            row.replace("it/blob-1", "IT"),
            format!("{row}{row}").replace('\n', "\r\n"),
            row.repeat(MAX_PAGE + 1),
        ] {
            assert!(decode_entries(bad.as_bytes()).is_err(), "{bad:?}");
        }
        assert!(decode_changes(b"1\t*\tx\n").is_err());
    }

    #[test]
    fn ranges_numbers_and_hex_are_strict() {
        assert_eq!(
            ByteRange::parse("bytes=0-9"),
            Ok(ByteRange { start: 0, end: 9 })
        );
        assert_eq!(ByteRange::parse("bytes=5-5").unwrap().len(), 1);
        assert_eq!(ByteRange::new(0, u64::MAX).unwrap().len(), u64::MAX);
        for bad in [
            "bytes=9-0",
            "bytes=-5",
            "bytes=0-",
            "bytes=+1-2",
            "items=0-1",
            "bytes=0-1,3-4",
        ] {
            assert!(ByteRange::parse(bad).is_err(), "{bad}");
        }
        assert_eq!(ByteRange::new(0, 9).unwrap().header(), "bytes=0-9");
        assert!(number("18446744073709551616").is_err() && number("1 ").is_err());
        let d = Digest::of(b"abc");
        assert_eq!(Digest::parse_hex(&d.hex()), Ok(d));
        assert!(Digest::parse_hex(&d.hex().to_uppercase()).is_err());
        let mut h = Hasher::default();
        h.update(b"a");
        h.update(b"bc");
        assert_eq!(h.finish(), d);
        assert_eq!(format!("{d:?}"), "Digest(ba7816bf)");
    }
}
