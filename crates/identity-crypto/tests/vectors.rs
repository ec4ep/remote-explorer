#![cfg(test)]
use hkdf::Hkdf;
use hpke::{Deserializable, Kem as KemTrait, OpModeR, Serializable};
use sha2::Sha256;
fn hex(text: &str) -> Vec<u8> {
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}
#[test]
fn rfc9180_base_x25519_hkdf_sha256_chacha20() {
    type Kem = hpke::kem::X25519HkdfSha256;
    let v: serde_json::Value =
        serde_json::from_str(include_str!("fixtures/hpke-rfc9180.json")).unwrap();
    let get = |field: &str| hex(v[field].as_str().unwrap());
    let sk = <Kem as KemTrait>::PrivateKey::from_bytes(&get("skRm")).unwrap();
    assert_eq!(Kem::sk_to_pk(&sk).to_bytes().as_slice(), get("pkRm"));
    let enc = <Kem as KemTrait>::EncappedKey::from_bytes(&get("enc")).unwrap();
    let e = &v["first"];
    let plain = hpke::single_shot_open::<hpke::aead::ChaCha20Poly1305, hpke::kdf::HkdfSha256, Kem>(
        &OpModeR::Base,
        &sk,
        &enc,
        &get("info"),
        &hex(e["ct"].as_str().unwrap()),
        &hex(e["aad"].as_str().unwrap()),
    )
    .unwrap();
    assert_eq!(plain, hex(e["pt"].as_str().unwrap()));
}
#[test]
fn rfc5869_case_one() {
    let mut out = [0; 42];
    Hkdf::<Sha256>::new(Some(&hex("000102030405060708090a0b0c")), &[0x0b; 22])
        .expand(&hex("f0f1f2f3f4f5f6f7f8f9"), &mut out)
        .unwrap();
    assert_eq!(
        out.as_slice(),
        hex("3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865")
    );
}
