#![cfg(test)]
use cpfs_core_types::{DeviceId, SyncItemId};
use cpfs_identity_crypto::{
    CHUNK_SIZE, Domain, EpochKey, Scope, decrypt_blob, digest, encrypt_blob,
};
use std::io::Cursor;
fn context() -> Domain {
    Domain {
        root: DeviceId::from_bytes([1; 32]),
        scope: Scope::Item(SyncItemId::from_bytes([2; 16])),
        object: [3; 16],
        epoch: 1,
        term: 0,
        trust_n: 1,
    }
}
#[test]
fn empty_exact_and_multiple_chunks_round_trip_and_authenticate_final() {
    let d = context();
    let key = EpochKey::generate(d.root, d.scope, 1).unwrap();
    for size in [
        0,
        1,
        CHUNK_SIZE - 1,
        CHUNK_SIZE,
        CHUNK_SIZE + 1,
        2 * CHUNK_SIZE,
    ] {
        let plain = vec![17; size];
        let mut packet = Vec::new();
        let result =
            encrypt_blob(&mut Cursor::new(&plain), &mut packet, &key, &d, size as u64).unwrap();
        assert_eq!(result.hash, digest(&plain));
        assert_eq!(result.size, size as u64);
        let mut output = Vec::new();
        decrypt_blob(
            &mut Cursor::new(&packet),
            &mut output,
            &key,
            &d,
            size as u64,
            result.hash,
        )
        .unwrap();
        assert_eq!(output, plain);
        let mut truncated = packet.clone();
        truncated.pop();
        assert!(
            decrypt_blob(
                &mut Cursor::new(truncated),
                &mut Vec::new(),
                &key,
                &d,
                size as u64,
                result.hash
            )
            .is_err()
        );
        let mut bad = packet.clone();
        let last = bad.len() - 1;
        bad[last] ^= 1;
        assert!(
            decrypt_blob(
                &mut Cursor::new(bad),
                &mut Vec::new(),
                &key,
                &d,
                size as u64,
                result.hash
            )
            .is_err()
        );
        let mut extra = packet;
        extra.push(0);
        assert!(
            decrypt_blob(
                &mut Cursor::new(extra),
                &mut Vec::new(),
                &key,
                &d,
                size as u64,
                result.hash
            )
            .is_err()
        );
    }
}
#[test]
fn source_changes_bad_manifest_domain_and_reordering_cannot_publish() {
    let d = context();
    let key = EpochKey::generate(d.root, d.scope, 1).unwrap();
    assert!(encrypt_blob(&mut Cursor::new(b"extra"), &mut Vec::new(), &key, &d, 4).is_err());
    assert!(encrypt_blob(&mut Cursor::new(b"short"), &mut Vec::new(), &key, &d, 6).is_err());
    let plain = vec![42; CHUNK_SIZE * 2];
    let mut packet = Vec::new();
    encrypt_blob(
        &mut Cursor::new(&plain),
        &mut packet,
        &key,
        &d,
        plain.len() as u64,
    )
    .unwrap();
    assert!(
        decrypt_blob(
            &mut Cursor::new(&packet),
            &mut Vec::new(),
            &key,
            &d,
            plain.len() as u64,
            [0; 32]
        )
        .is_err()
    );
    assert!(
        decrypt_blob(
            &mut Cursor::new(&packet),
            &mut Vec::new(),
            &key,
            &d,
            1,
            digest(&plain)
        )
        .is_err()
    );
    let mut wrong = d.clone();
    wrong.object = [4; 16];
    assert!(
        decrypt_blob(
            &mut Cursor::new(&packet),
            &mut Vec::new(),
            &key,
            &wrong,
            plain.len() as u64,
            digest(&plain)
        )
        .is_err()
    );
    let start = 161;
    let frame = 5 + CHUNK_SIZE + 16;
    let mut reordered = packet.clone();
    reordered[start..start + frame].copy_from_slice(&packet[start + frame..]);
    reordered[start + frame..].copy_from_slice(&packet[start..start + frame]);
    assert!(
        decrypt_blob(
            &mut Cursor::new(reordered),
            &mut Vec::new(),
            &key,
            &d,
            plain.len() as u64,
            digest(&plain)
        )
        .is_err()
    );
}

/// A duplicate key opens what the first sealed, and only within the same binding (D62).
#[test]
fn a_duplicate_key_is_the_same_key() {
    let d = Domain {
        root: DeviceId::from_bytes([1; 32]),
        scope: Scope::Fleet,
        object: [3; 16],
        epoch: 2,
        term: 0,
        trust_n: 0,
    };
    let key = EpochKey::from_bytes(d.root, d.scope, d.epoch, [9; 32]).unwrap();
    let copy = key.duplicate();
    drop(key);
    let plain = b"sealed beside the round".to_vec();
    let mut packet = Vec::new();
    let sealed = encrypt_blob(
        &mut Cursor::new(&plain),
        &mut packet,
        &copy,
        &d,
        plain.len() as u64,
    )
    .unwrap();
    let other = EpochKey::from_bytes(d.root, d.scope, d.epoch, [9; 32]).unwrap();
    let mut out = Vec::new();
    decrypt_blob(
        &mut Cursor::new(&packet),
        &mut out,
        &other,
        &d,
        sealed.size,
        sealed.hash,
    )
    .unwrap();
    assert_eq!(out, plain);
    let mut moved = d.clone();
    moved.epoch = 3;
    assert!(encrypt_blob(&mut Cursor::new(&plain), &mut Vec::new(), &copy, &moved, 1).is_err());
}
