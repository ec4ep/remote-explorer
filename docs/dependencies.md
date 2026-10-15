# Dependency review

Theo D23, chỉ thêm crate sau khi xác minh nguồn và người duy trì. Lockfile được giữ để tái lập build; `cargo deny --all-features check -A unused-wrapper` kiểm advisory, yank, license và nguồn. Không có ngoại lệ policy mới.

## core-types — 2026-10-09

Không có dependency thường. Hai dependency dưới đây chỉ dùng cho test:

| Crate / pin | Nguồn chính thức và owners đo từ crates.io API | Vai trò |
|---|---|---|
| proptest 1.11.0, MIT OR Apache-2.0, MSRV 1.85 | [crates.io](https://crates.io/crates/proptest/1.11.0), [repository](https://github.com/proptest-rs/proptest); owners `Centril`, `AltSysrq`, `github:proptest-rs:publish` | Property test ID/time/redaction. `default-features=false`, chỉ bật `std`; không dùng fork/timeout. [API đúng bản](https://docs.rs/proptest/1.11.0/proptest/) |
| trybuild 1.0.122, MIT OR Apache-2.0, MSRV 1.88 | [crates.io](https://crates.io/crates/trybuild/1.0.122), [repository](https://github.com/dtolnay/trybuild); owner `dtolnay` | So đúng diagnostic của các phép toán kiểu bị cấm, cùng ca hợp lệ. Docs đọc từ `src/lib.rs` trong chính crate 1.0.122 tải qua Cargo |

Evidence owners: `GET https://crates.io/api/v1/crates/<crate>/owners`, metadata từ `/api/v1/crates/<crate>`, qua proxy cấu hình sẵn. Đây là đối chiếu nguồn/maintainers tại thời điểm chọn; không thay thế audit mã crypto.

K1 checkpoint qua cả hai dependency và compiler diagnostic controls. License bao gồm dev-dependency (`include-dev=true`); C15 dev-only GPL bị chặn và MIT qua.

## path-model — 2026-10-09

- `icu_normalizer`, `icu_casemap`, `icu_properties` = 2.3.0; Unicode-3.0, MSRV 1.88, repository [unicode-org/icu4x](https://github.com/unicode-org/icu4x). Metadata/owners qua crates.io API: normalizer Manishearth + github:unicode-org:icu4x-release; casemap sffc + cùng release team; properties Manishearth/sffc + cùng team. Docs/API đọc từ source đúng bản tải qua Cargo. Baked data ghi ICU release-78.1rc và CLDR48.2.1; key version và full Unicode fingerprint được cố định.
- Dev-only `sha2` = 0.11.0, MIT OR Apache-2.0, MSRV1.85; [RustCrypto/hashes](https://github.com/RustCrypto/hashes); owners tarcieri/newpavlov/github:rustcrypto:hashes. SHA-256 fingerprint tất cả Unicode scalar values. Không có normal crypto dependency trong path-model.
- Ba crate Unicode thay hai trong bản nháp: properties dùng bảng Default_Ignorable_Code_Point chính thức, cùng release với normalization/casefold, tránh tự viết bảng Unicode. Không thay đổi thuật toán/giới hạn hay allowlist license.

## identity-crypto — 2026-10-09

Pins, repository và owner thực đo nằm ở `docs/dependency-provenance.json` (crates.io metadata/owners qua proxy). Normal: chacha20poly1305 0.11.0, aead-stream0.6.0+alloc, ed25519-dalek3.0.0, x25519-dalek3.0.0+static_secrets, hpke0.14.1+alloc/x25519/chacha, hkdf/hmac0.13.0, sha2 0.11.0, getrandom0.4.3, zeroize1.9.1+derive, rand_chacha0.10.0. Owners tương ứng RustCrypto/dalek/rust-random teams và rozbb (hpke), không dependency git. Exact-version API đọc từ source tải Cargo; hpke `_with_rng` dùng ChaCha20Rng seed fallible OS để không panic khi RNG lỗi.

Known vectors RFC8032/RFC9180/RFC5869; HPKE official fixture từ repo CFRG. Dev serde_json1.0.151 MIT/AP2, owners dtolnay/github:serde-rs:publish; chỉ parse fixture. Native C1–C2 task qua và cargo-deny qua license/advisory/source; C3 streaming unit qua, full task/review sẽ ghi checkpoint. Chưa có hoạt động với key/token thật.
