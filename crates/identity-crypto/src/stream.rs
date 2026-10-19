//! Streaming authenticated blobs; callers write only to quarantine until success.
use crate::{
    CryptoError, Domain, EpochKey, random,
    wire::{Reader, decode_domain, encode_domain},
};
use aead_stream::{DecryptorBE32, EncryptorBE32};
use chacha20poly1305::XChaCha20Poly1305;
use hkdf::Hkdf;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use zeroize::Zeroizing;
pub const CHUNK_SIZE: usize = 65536;
const HEADER: usize = 153;
/// Largest blob plaintext; keeps the STREAM counter far from its limit.
pub const MAX_PLAINTEXT: u64 = 16 * 1024 * 1024 * 1024 * 1024;
#[derive(Clone, Eq, PartialEq)]
pub struct BlobDigest {
    pub hash: [u8; 32],
    pub size: u64,
}
fn derived_key(
    key: &EpochKey,
    domain: &Domain,
    salt: &[u8; 32],
) -> Result<Zeroizing<[u8; 32]>, CryptoError> {
    let mut info = b"cpfs/v2/blob\0".to_vec();
    encode_domain(domain, &mut info);
    let mut out = Zeroizing::new([0; 32]);
    Hkdf::<Sha256>::new(Some(salt), key.for_domain(domain)?)
        .expand(&info, &mut *out)
        .map_err(|_| CryptoError::Key)?;
    Ok(out)
}
fn write_frame(output: &mut impl Write, bytes: &[u8], last: bool) -> Result<(), CryptoError> {
    output
        .write_all(&[u8::from(last)])
        .and_then(|()| output.write_all(&(bytes.len() as u32).to_be_bytes()))
        .and_then(|()| output.write_all(bytes))
        .map_err(|_| CryptoError::Io)
}
/// One frame of `size` plaintext bytes (and the tag) into `bytes`, reused from chunk to chunk.
fn read_frame_into(
    input: &mut impl Read,
    size: usize,
    last: bool,
    bytes: &mut Vec<u8>,
) -> Result<(), CryptoError> {
    let mut header = [0; 5];
    input
        .read_exact(&mut header)
        .map_err(|_| CryptoError::Malformed)?;
    let length =
        u32::from_be_bytes(header[1..].try_into().map_err(|_| CryptoError::Malformed)?) as usize;
    if header[0] != u8::from(last) || length != size + 16 {
        return Err(CryptoError::Malformed);
    }
    bytes.clear();
    bytes.resize(length, 0);
    input.read_exact(bytes).map_err(|_| CryptoError::Malformed)
}
fn eof(input: &mut impl Read) -> Result<(), CryptoError> {
    let mut extra = [0; 1];
    if input.read(&mut extra).map_err(|_| CryptoError::Io)? != 0 {
        Err(CryptoError::Malformed)
    } else {
        Ok(())
    }
}
pub fn encrypt_blob(
    input: &mut impl Read,
    output: &mut impl Write,
    key: &EpochKey,
    domain: &Domain,
    size: u64,
) -> Result<BlobDigest, CryptoError> {
    if size > MAX_PLAINTEXT {
        return Err(CryptoError::Limit);
    }
    let salt = random::<32>()?;
    let nonce = random::<19>()?;
    let mut header = vec![2];
    encode_domain(domain, &mut header);
    header.extend(*salt);
    header.extend(*nonce);
    header.extend((CHUNK_SIZE as u32).to_be_bytes());
    header.extend(size.to_be_bytes());
    let mut prefix = b"CPB2".to_vec();
    prefix.extend((HEADER as u32).to_be_bytes());
    prefix.extend(header);
    let derived = derived_key(key, domain, &salt)?;
    let mut cipher = EncryptorBE32::<XChaCha20Poly1305>::new((&*derived).into(), (&*nonce).into());
    output.write_all(&prefix).map_err(|_| CryptoError::Io)?;
    let mut hash = Sha256::new();
    let mut remaining = size;
    // One buffer for every chunk, encrypted in place (P4): no allocation or copy per chunk,
    // the same bytes out.
    let mut buffer = Zeroizing::new(Vec::with_capacity(CHUNK_SIZE + 16));
    while remaining > CHUNK_SIZE as u64 {
        buffer.clear();
        buffer.resize(CHUNK_SIZE, 0);
        input.read_exact(&mut buffer).map_err(|_| CryptoError::Io)?;
        hash.update(&buffer[..]);
        cipher
            .encrypt_next_in_place(&prefix, &mut *buffer)
            .map_err(|_| CryptoError::Authentication)?;
        write_frame(output, &buffer, false)?;
        remaining -= CHUNK_SIZE as u64;
    }
    buffer.clear();
    buffer.resize(remaining as usize, 0);
    input.read_exact(&mut buffer).map_err(|_| CryptoError::Io)?;
    hash.update(&buffer[..]);
    eof(input)?;
    cipher
        .encrypt_last_in_place(&prefix, &mut *buffer)
        .map_err(|_| CryptoError::Authentication)?;
    write_frame(output, &buffer, true)?;
    Ok(BlobDigest {
        hash: hash.finalize().into(),
        size,
    })
}
/// Bytes at the start of a blob that `claimed_blob_domain` reads.
pub const BLOB_CLAIM_LEN: usize = 8 + 1 + 89;

/// The domain a blob claims, unchecked: only for choosing the epoch key; `decrypt_blob` checks
/// it again against what the caller expects.
pub fn claimed_blob_domain(prefix: &[u8]) -> Result<Domain, CryptoError> {
    let mut r = Reader {
        bytes: prefix,
        offset: 0,
    };
    if r.take(4)? != b"CPB2" || r.array::<4>()? != (HEADER as u32).to_be_bytes() || r.byte()? != 2 {
        return Err(CryptoError::Malformed);
    }
    decode_domain(&mut r)
}

pub fn decrypt_blob(
    input: &mut impl Read,
    quarantine: &mut impl Write,
    key: &EpochKey,
    expected: &Domain,
    expected_size: u64,
    expected_hash: [u8; 32],
) -> Result<BlobDigest, CryptoError> {
    if expected_size > MAX_PLAINTEXT {
        return Err(CryptoError::Limit);
    }
    let mut framing = [0; 8];
    input
        .read_exact(&mut framing)
        .map_err(|_| CryptoError::Malformed)?;
    if &framing[..4] != b"CPB2" || framing[4..] != (HEADER as u32).to_be_bytes() {
        return Err(CryptoError::Malformed);
    }
    let mut header = [0; HEADER];
    input
        .read_exact(&mut header)
        .map_err(|_| CryptoError::Malformed)?;
    let mut r = Reader {
        bytes: &header,
        offset: 0,
    };
    if r.byte()? != 2 {
        return Err(CryptoError::Malformed);
    }
    let domain = decode_domain(&mut r)?;
    let salt = r.array()?;
    let nonce: [u8; 19] = r.array()?;
    let segment = u32::from_be_bytes(r.array()?) as usize;
    let size = r.u64()?;
    if &domain != expected || segment != CHUNK_SIZE || size != expected_size {
        return Err(CryptoError::Domain);
    }
    let mut prefix = framing.to_vec();
    prefix.extend(header);
    let derived = derived_key(key, &domain, &salt)?;
    let mut cipher = DecryptorBE32::<XChaCha20Poly1305>::new((&*derived).into(), (&nonce).into());
    let mut hash = Sha256::new();
    let mut remaining = size;
    // One buffer for every frame, decrypted in place once its tag checks (P4).
    let mut buffer = Zeroizing::new(Vec::with_capacity(CHUNK_SIZE + 16));
    while remaining > CHUNK_SIZE as u64 {
        read_frame_into(input, CHUNK_SIZE, false, &mut buffer)?;
        cipher
            .decrypt_next_in_place(&prefix, &mut *buffer)
            .map_err(|_| CryptoError::Authentication)?;
        hash.update(&buffer[..]);
        quarantine.write_all(&buffer).map_err(|_| CryptoError::Io)?;
        remaining -= CHUNK_SIZE as u64;
    }
    read_frame_into(input, remaining as usize, true, &mut buffer)?;
    cipher
        .decrypt_last_in_place(&prefix, &mut *buffer)
        .map_err(|_| CryptoError::Authentication)?;
    hash.update(&buffer[..]);
    quarantine.write_all(&buffer).map_err(|_| CryptoError::Io)?;
    eof(input)?;
    let actual = BlobDigest {
        hash: hash.finalize().into(),
        size,
    };
    if actual.hash != expected_hash {
        Err(CryptoError::Authentication)
    } else {
        Ok(actual)
    }
}
