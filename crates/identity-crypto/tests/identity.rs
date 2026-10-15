#![cfg(test)]
use cpfs_identity_crypto::{CryptoError, Identity, PublicIdentity, digest};

fn bytes<const N: usize>(hex: &str) -> [u8; N] {
    let mut out = [0; N];
    for (slot, pair) in out.iter_mut().zip(hex.as_bytes().as_chunks::<2>().0.iter()) {
        *slot = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
    }
    out
}
#[test]
fn rfc8032_empty_message_vector_and_tampering() {
    let seed = bytes::<32>("9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60");
    let identity = Identity::from_secrets(seed, [42; 32]);
    let public = identity.public();
    assert_eq!(
        public.signing_key(),
        &bytes::<32>("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
    );
    let signature = identity.sign(b"");
    assert_eq!(
        signature,
        bytes::<64>(
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b"
        )
    );
    assert!(public.verify(b"", &signature).is_ok());
    assert_eq!(
        public.verify(b"changed", &signature),
        Err(CryptoError::Signature)
    );
    assert_eq!(PublicIdentity::new([0; 32], [0; 32]), Err(CryptoError::Key));
    assert_ne!(
        Identity::from_secrets(seed, [43; 32]).public().device_id(),
        public.device_id()
    );
    assert_eq!(
        digest(b"abc"),
        bytes::<32>("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")
    );
}
#[test]
fn generated_identity_is_fallible_and_usable() {
    let identity = Identity::generate().unwrap();
    assert!(
        identity
            .public()
            .verify(b"test", &identity.sign(b"test"))
            .is_ok()
    );
}

#[test]
fn secrets_read_back_exactly_and_duplicates_are_the_same_identity() {
    let id = Identity::generate().unwrap();
    let secrets = id.export_secrets();
    let read = Identity::read_secrets(&mut &secrets[..]).unwrap();
    assert_eq!(read.public(), id.public());
    assert_eq!(id.duplicate().public(), id.public());
    assert_eq!(read.sign(b"m"), id.sign(b"m"));
    for bad in [&secrets[..63], &[0; 65][..], &[][..]] {
        assert!(Identity::read_secrets(&mut &bad[..]).is_err());
    }
}
