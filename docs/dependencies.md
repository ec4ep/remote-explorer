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

## channel (trước là drive-channel) — 2026-10-15

D42 (2026-10-15) bỏ client Google Drive: `md-5`, `serde_json`, `zeroize` không còn là dependency của crate này (`zeroize` vẫn ở identity-crypto). Các dòng dưới giữ lại làm lịch sử.

Truy vấn `https://crates.io/api/v1/crates/<crate>` và `/owners` ngày 2026-10-15. Chọn bản đã phát hành ≥ 2 tuần.

| Crate / pin | Nguồn và owners | Vai trò |
|---|---|---|
| md-5 0.11.0, MIT OR Apache-2.0, MSRV 1.85 (2026-03-27) | [RustCrypto/hashes](https://github.com/RustCrypto/hashes); owners `newpavlov`, `github:rustcrypto:hashes` (cùng nhóm với sha2 đã dùng) | So `md5Checksum` của Drive với byte cục bộ (ADR-004 §3 bước 3). Không dùng cho bảo mật; toàn vẹn do chữ ký/AEAD lo |
| dev: tokio 1.53.1, MIT, MSRV 1.71 (2026-07-20) | [tokio-rs/tokio](https://github.com/tokio-rs/tokio); owners `carllerche`, `Darksonn`, `github:tokio-rs:core` | Runtime cho test async (`rt`, `macros`). Bản 1.53.3 mới 2 ngày nên chưa dùng. D2 sẽ đưa tokio thành dependency thường cùng hyper 1.11.0, tokio-rustls, rustls 0.23.45 (ring), webpki-roots theo D27 |

`cargo deny` qua (advisory, license, nguồn, wrappers). Không thêm license hay ngoại lệ.

### D2a — tunnel (2026-10-15)

| Crate / pin | Nguồn và owners | Vai trò |
|---|---|---|
| tokio 1.53.1 (thường: `rt`, `net`, `io-util`, `time`) | như trên | Socket, timeout |
| rustls 0.23.46, Apache-2.0 OR ISC OR MIT, phát hành 2026-10-14 | [rustls/rustls](https://github.com/rustls/rustls); owners `ctz`, `djc`, `github:rustls:publishers`; publisher `ctz` | TLS, provider `ring`, không `aws-lc-rs` (license OpenSSL ngoài allowlist). **Ngoại lệ quy tắc ≥ 2 tuần:** C7 chặn 0.23.45 vì RUSTSEC-2026-0346…0349 (Debug lộ secret phiên, ECH, Brotli 1 GiB trước xác thực, hạ cấp key exchange); 0.23.46 là bản vá |
| tokio-rustls 0.26.4, MIT OR Apache-2.0 (2025-09-26) | [rustls/tokio-rustls](https://github.com/rustls/tokio-rustls) | TLS trên tokio, feature `ring`, `tls12` |
| webpki-roots 1.0.9, CDLA-Permissive-2.0 (2026-07-18) | [rustls/webpki-roots](https://github.com/rustls/webpki-roots) | Bộ CA Mozilla; không dùng kho CA hệ thống |
| ring 0.17.14 (gián tiếp), Apache-2.0 AND ISC | [briansmith/ring](https://github.com/briansmith/ring); owner `briansmith` | Primitive của rustls; spike rust-proxy-ws đã dùng cùng bản |
| dev: rcgen 0.14.9, MIT OR Apache-2.0 (2026-08-10) | [rustls/rcgen](https://github.com/rustls/rcgen); owners `est31`, `github:rustls:rcgen-publish` | Sinh CA và cert test lúc chạy; không có khóa nào nằm trong repo |

### D2b — HTTP (2026-10-15)

| Crate / pin | Nguồn và owners | Vai trò |
|---|---|---|
| hyper 1.11.0, MIT (2026-07-20) | [hyperium/hyper](https://github.com/hyperium/hyper); owners `seanmonstar`, `github:hyperium:core` | Chỉ `client` + `http1`, dùng `client::conn::http1` trên tunnel của mình; không bật h2, không dùng client tự kết nối |
| hyper-util 0.1.21, MIT (2026-09-24) | cùng repo hyperium; owner `seanmonstar` | Chỉ `TokioIo` (feature `tokio`) |
| http-body-util 0.1.4, MIT (2026-07-13) | [hyperium/http-body](https://github.com/hyperium/http-body); owner `seanmonstar` | `Full`, `Limited` (giới hạn body phản hồi) |

### D3a — OAuth và lỗi Google (2026-10-15)

| Crate / pin | Nguồn và owners | Vai trò |
|---|---|---|
| serde_json 1.0.151, MIT OR Apache-2.0 (2026-07-20) | [serde-rs/json](https://github.com/serde-rs/json); owners `dtolnay`, `github:serde-rs:publish` (đã dùng làm dev ở identity-crypto) | Parse `Value` của phản hồi token/lỗi; không dùng derive. Body luôn bị giới hạn kích thước trước khi parse |
| zeroize 1.9.1 | như identity-crypto | Xóa refresh token, client secret và form body khỏi RAM khi bỏ |

## index — 2026-10-15

Không có dependency thường mới: chỉ `cpfs-core-types` và `cpfs-path-model` (chiều CAPABILITY-MAP §3). Dev: proptest 1.11.0, cùng bản và cấu hình đã duyệt ở core-types. SQLite (`rusqlite` bundled, ADR-008) được thêm ở lát lưu trữ sau D29.

**S1 lưu trữ (2026-10-15):** rusqlite 0.40.2 + libsqlite3-sys 0.38.2, MIT, phát hành 2026-08-08; owners `thomcc`, `gwenn`; [rusqlite/rusqlite](https://github.com/rusqlite/rusqlite). `default-features = false`, chỉ `bundled`: feature mặc định `cache` kéo `hashlink → hashbrown → foldhash` (license Zlib, ngoài allowlist; C8 đã chặn), mà code không dùng statement cache. Cây còn lại: bitflags, fallible-iterator, fallible-streaming-iterator, smallvec (MIT/Apache) và build-deps cc, pkg-config, vcpkg, shlex, find-msvc-tools. Dev: tempfile 3.27.0 (MIT OR Apache-2.0, owner `Stebalien`) cho thư mục tạm tự dọn. Build chéo Windows (`tools/cross-windows.sh check`) qua; Android NDK chưa kiểm trên máy này.

## sync-engine — 2026-10-15

Normal: `cpfs-core-types`, `cpfs-path-model`, `cpfs-index` (chiều CAPABILITY-MAP) và sha2 0.11.0 (bản đã duyệt ở identity-crypto) để tính `EntryId` tất định cho bản conflict. Dev: proptest 1.11.0. Crate thuần: không IO, không đồng hồ, không RNG.

## platform-adapters — 2026-10-15

Normal (chỉ Linux/Android): rustix 1.1.5 (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT; owner `sunfishcode`; [bytecodealliance/rustix](https://github.com/bytecodealliance/rustix); đã có trong lockfile qua tempfile) với `std`, `fs` cho các syscall `*at`, `renameat2`, `statx` không cần `unsafe`; getrandom 0.4.3 (đã duyệt) cho tên tạm 128 bit. Dev: tempfile 3.27.0.

Windows (D51, 2026-10-16): windows-sys 0.61.2, MIT OR Apache-2.0, MSRV 1.71, phát hành 2025-10-06:
- nguồn: [crates.io](https://crates.io/crates/windows-sys/0.61.2), [microsoft/windows-rs](https://github.com/microsoft/windows-rs); owner và publisher `kennykerr` (đo từ crates.io API 2026-10-16);
- đã có trong lockfile qua tokio, getrandom, tempfile, và spike `windows-probe` đã dùng cùng bản;
- chỉ là binding (`Wdk_Foundation`, `Wdk_Storage_FileSystem`, `Win32_Foundation`, `Win32_Security`, `Win32_Storage_FileSystem`, `Win32_System_IO`, `Win32_System_Kernel`), không có code chạy riêng;
- getrandom 0.4.3 cũng dùng trên Windows cho tên tạm.

## channel + depot (D42) — 2026-10-15

Không thêm crate mới ngoài các bản đã duyệt trong workspace; cùng pin.

| Crate / pin | Ở đâu | Vai trò |
|---|---|---|
| sha2 0.11.0 | channel (thường) | Digest object, chuỗi ký request |
| getrandom 0.4.3 | channel, depot | Nonce của request; ID phiên upload |
| dev: proptest 1.11.0 | channel | Property test kiểu giao thức |
| rusqlite 0.40.2 (`bundled`, không default features) | depot | Một file SQLite chứa object theo khối, phiên, feed, nonce |
| tokio 1.53.1 (`rt`, `net`, `io-util`, `time`, `sync`, `signal`, `macros`) | depot | Listener loopback, `spawn_blocking`, tắt bằng Ctrl-C |
| hyper 1.11.0 (`server`, `http1`), hyper-util 0.1.21 (`tokio`), http-body-util 0.1.4 | depot | Server HTTP/1.1, timeout đọc header, giới hạn body |
| dev: tempfile 3.27.0 | depot | Thư mục tạm cho test mở lại file |

`cargo deny` qua; chiều phụ thuộc mới (depot → identity-crypto, depot → channel) đã được chủ dự án duyệt (commit `fc73805`).

## core-ffi (D57) — 2026-10-19

Chủ dự án duyệt lớp JNI viết tay (crate `jni`, MIT/Apache) thay UniFFI (MPL) ngày 2026-10-19. Owner lấy từ crates.io `/owners` qua proxy cùng ngày. Các crate khác của `core-ffi` (tokio, hyper, hyper-util, http-body-util, serde_json) cùng pin với `agent-desktop`.

| Crate / pin | Kéo vào bởi | Owner | Vai trò |
|---|---|---|---|
| jni 0.22.4, MIT OR Apache-2.0, không default features | core-ffi | `jrobsonchase`, `stanislav-tkach`, `dmitry-timofeev`, `rib` | Kiểu JNI an toàn: `EnvUnowned::with_env` bắt panic, lỗi thành `RuntimeException` |
| jni-sys 0.4.1, jni-sys-macros 0.4.1 | jni | `sfackler`, `rib` | Định nghĩa C của JNI |
| jni-macros 0.22.4 | jni | `rib` | Macro của jni |
| simd_cesu8 1.2.0, simdutf8 0.1.5 | jni | `seancroach` (simd_cesu8) | Chuyển chuỗi Modified UTF-8 của JVM |
| combine 4.6.9 | jni | `Marwes` | Parser chữ ký kiểu JNI |
| log 0.4.34 | jni | rust-lang | Log nội bộ của jni (không có logger nào được cài) |
| build: walkdir 2.5.0, same-file 1.0.6 | build script của jni | `BurntSushi` | Chỉ chạy lúc build |
| dev: jni feature `invocation` → java-locator 0.1.9 (MIT/Apache-2.0), libloading 0.8.9 (ISC) | test của core-ffi | `astonbitecode`; `nagisa` | Test khởi động một JVM (tìm qua `JAVA_HOME` hoặc `java` trên PATH) và gọi các hàm JNI như Java gọi |

`cargo deny check` qua (chỉ còn cảnh báo `duplicate` có từ trước).
