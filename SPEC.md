# SPEC — cross-platform-file-sharing (tổng quan hệ thống)

> **Trạng thái: BẢN NHÁP, chờ chủ dự án duyệt (G1.4).** Lập ngày 2026-10-02 ở bước P1.4. Persona `test-engineer` đã review phần Testing Strategy, và các góp ý đã được gộp vào.
>
> **Nguồn:** [DECISIONS](DECISIONS-cross-platform-file-sharing.md) (D1–D23, A1–A6, R1–R7) là nguồn sự thật. Ngoài ra còn [CAPABILITY-MAP.md](CAPABILITY-MAP.md) (đã duyệt ở G1.3), các báo cáo discovery [01](docs/discovery/01-proxy-findings.md)–[05](docs/discovery/05-drive-channel.md), và HANDOFF mục 2.6, 3.2, 5.2, Phụ lục A. File này mâu thuẫn với DECISIONS thì DECISIONS đúng.
>
> **Phạm vi:** những gì áp dụng cho cả hệ thống. Yêu cầu riêng của từng module nằm trong `SPEC-<module-id>.md` (mục 1.6).
>
> **Ký hiệu *(đề xuất)*:** ngưỡng hoặc luật do agent đặt ra để tiêu chí đo được, chưa có trong DECISIONS. Chủ dự án duyệt cùng với spec.

## 0. Điều chỉnh so với HANDOFF

HANDOFF được viết trước D13 và D17. Spec này đi theo DECISIONS:
- Không còn relay Oracle (D13 thay D7). Kênh trao đổi là Google Drive cá nhân. Module `relay` đã bỏ khỏi capability map.
- Phụ lục A:
  - V13 và V14 được viết lại cho Drive.
  - V17 (chuyển relay sang Windows) không còn áp dụng.
  - Thêm V18, V19 và V20 *(đề xuất)*. Chi tiết ở mục 8.
- Phần "IP Oracle + cert tự ký được pin" của A6 không còn áp dụng. Phần "APK tự cài" vẫn giữ.
- Máy Ubuntu luôn ở sau proxy công ty và dùng một cấu hình proxy cố định (D17).
- Bất biến I6–I9 (mục 6.2) là phần thêm. Nguồn của từng bất biến ghi ngay bên cạnh nó.

## 1. Objective

### 1.1 Bài toán

Hiện chủ dự án chuyển tài liệu giữa ba máy bằng tay, và proxy công ty khiến các công cụ có sẵn không chạy thẳng được. Dự án tự build một ứng dụng (Rust core + app Android Kotlin) để giữ cho tài liệu làm việc và các thư mục cá nhân, kể cả `Music` khoảng 10 GB, luôn đồng bộ giữa ba máy. Từ một máy có thể xem cây thư mục của máy khác, tải lẻ file và tạo sync item ngay từ cây đó.

**Thành công nghĩa là:**
- Sửa ở máy nào cũng lan sang các máy khác.
- Xung đột thật được giải theo thứ tự ưu tiên, và bản thua được giữ lại.
- File bị xóa sẽ vào thùng rác của từng nền tảng.
- Hệ thống chạy ổn trên máy Ubuntu 26.04 thật, chỉ đi qua proxy công ty, và **không mất dữ liệu**.

### 1.2 Người dùng và thiết bị

Chỉ có một người dùng là chủ dự án, trên ba thiết bị:

| Thiết bị | Vai trò | Mạng | Ràng buộc chính |
|---|---|---|---|
| Ubuntu 26.04, máy công ty (`isc-B550M-AORUS-ELITE`) | **Hub logic** (D5'), nơi sửa tài liệu chính (D1), luôn bật | Chỉ đi ra qua `proxy.hcm.fpt.vn:80`. CONNECT chỉ tới được 443/8080/8443. Không có UDP, không nhận kết nối vào (01, D17) | Đồng hồ lệch khoảng −55 s, NTP tắt (R11). Agent chạy dưới `systemd --user` + linger (D6, B5) |
| Windows 11 Pro, ở nhà | Thành viên | Mạng nhà, đi thẳng | Agent là process của user, khởi động lúc logon (B4). Luật tên file và khóa file riêng của Windows |
| Android CPH2743, ColorOS 16 | Thành viên | Wi-Fi hoặc 4G, đi thẳng | Không có tiến trình thường trú (B1). Bộ nhớ chung không phân biệt hoa/thường và không phân biệt NFC/NFD (04 §2.1). Thùng rác do app quản lý (D14) |

### 1.3 Yêu cầu chức năng

| ID | Yêu cầu | Nguồn |
|---|---|---|
| F1 | Đồng bộ theo **sync item**. Mỗi item gồm 2 hoặc 3 máy, mỗi máy góp một thư mục gốc (root). Item được tạo và cấu hình ngay trên máy tham gia | D8, D9 |
| F2 | Tạo, sửa, xóa, đổi tên, di chuyển ở bất kỳ máy nào đều lan sang các máy khác trong item. Đổi tên hay di chuyển không sinh bản trùng | D1, D4 |
| F3 | Xung đột thật (≥2 máy cùng sửa một file giữa 2 lần sync) được giải theo ưu tiên **Ubuntu > Windows > Android**. Mỗi bản thua thành file `ten.conflict-<máy>-<yyyymmdd-hhmmss>.ext`. Sửa nối tiếp không phải xung đột | D3 |
| F4 | Xóa có lan truyền. Mỗi máy đưa file vào thùng rác của nền tảng đó: freedesktop Trash trên Ubuntu, Recycle Bin trên Windows, thùng rác của app (giữ 30 ngày) trên Android. Có "xóa hẳn" kèm xác nhận | D4, D14, D15 |
| F5 | Browse: xem cây và metadata của máy khác từ snapshot gần nhất, có hiện "cập nhật lúc …". Tải lẻ một file theo hàng đợi. Tạo sync item từ cây. **Không** có ghi, xóa hay đổi tên từ xa. Root được browse do chính máy đó cấu hình | D9, D16 |
| F6 | Dữ liệu lớn (Music ~10 GB, cả 3 máy) truyền theo chunk, resume được, có giới hạn băng thông và hàng đợi ưu tiên để tài liệu không bị nghẽn | D8 |
| F7 | Kênh trao đổi là Google Drive cá nhân, theo kiểu store-and-forward và hỏi định kỳ (polling). Mọi thứ đưa lên Drive đều được mã hóa đầu-cuối trước khi rời máy, kể cả tên file | D13, A1 |
| F8 | Ubuntu là hub logic: giữ index chuẩn và phân xử. Khi Ubuntu offline, Windows ↔ Android tạm dừng và xếp hàng thay đổi | D5', A4 |
| F9 | Máy Ubuntu chỉ gọi ra qua proxy được khai báo tường minh trong file config, và **không bao giờ** thử kết nối thẳng | D6, D17 |
| F10 | UI: trên desktop là Web UI local chỉ bind `127.0.0.1`; trên Android là chính Web UI đó trong `WebView` của app (D57). UI có trạng thái sync, conflict, thùng rác, browse, pairing và đăng nhập Google | A2 |
| F11 | Android chạy bằng job định kỳ của `JobScheduler` (D57), FGS `dataSync` khi app mở ("Sync ngay"), **không** có service thường trú. App luôn hiện "lần sync cuối" | A3, B1 |

### 1.4 Ngoài phạm vi

- **Theo DECISIONS:** ghi, xóa hay đổi tên từ xa; VPN, reverse tunnel hay bất kỳ cách lách proxy nào; nhiều người dùng hoặc chia sẻ cho người khác; merge nội dung file; iOS/macOS; phát hành lên Google Play.
- **Để phase sau:** Windows ↔ Android chạy P2P khi vắng Ubuntu (A4); sync trực tiếp qua LAN (A5); bọc Tauri cho UI desktop (A2).
- **Chưa có trong DECISIONS nên MVP không làm:**
  - danh sách ignore do người dùng tự cấu hình;
  - sync symlink (bỏ qua kèm báo cáo, theo B6);
  - lịch sử phiên bản ngoài bản conflict và thùng rác.

### 1.5 Kiến trúc ở mức yêu cầu

```
 Ubuntu 26.04 (công ty, luôn bật)          Google Drive cá nhân                Windows 11 (nhà)
 ┌────────────────────────┐   HTTPS qua    ┌─────────────────────────┐  HTTPS  ┌──────────────────┐
 │ agent-desktop          │──CONNECT 443──▶│ thư mục riêng của app   │◀────────│ agent-desktop    │
 │ + HUB LOGIC (phân xử)  │  proxy cố định │ chỉ chứa object đã mã   │         │ + Web UI local   │
 │ + Web UI 127.0.0.1     │  (D17)         │ hóa đầu-cuối (A1): blob │  HTTPS  └──────────────────┘
 └────────────────────────┘                │ dữ liệu, thông điệp,    │◀────────┌──────────────────┐
                                           │ snapshot cho browse     │         │ android-app      │
                                           └─────────────────────────┘         │ (JobScheduler,   │
                                                                               │  FGS, WebView)   │
                                                                               └──────────────────┘
```

- Mọi máy chỉ gọi ra và hỏi định kỳ (`changes.list`). Không máy nào nhận kết nối vào.
- Dữ liệu đi theo đường máy → Drive → máy, không vòng qua Ubuntu (D5').
- Drive không được tin cậy: nó chỉ thấy object đã mã hóa và metadata tối thiểu.
- Topology chi tiết chốt ở ADR-002. Module và phụ thuộc giữa chúng: [CAPABILITY-MAP.md](CAPABILITY-MAP.md).

### 1.6 Spec của từng module

Viết theo thứ tự build trong CAPABILITY-MAP §4. Mỗi spec được duyệt riêng (G1.4).

| Thứ tự build | Module | Spec | Trạng thái |
|---|---|---|---|
| 1 | `core-types` | [SPEC-core-types.md](SPEC-core-types.md) | Bản nháp, chờ G1.4 |
| 1 | `path-model` | [SPEC-path-model.md](SPEC-path-model.md) | Bản nháp, chờ G1.4 |
| 2 | `channel` + `depot` | [SPEC-channel.md](SPEC-channel.md) | D42 (thay Drive của D13): H0 dọn xong, H1–H6 tiếp |
| 3 | `identity-crypto` | — | Chưa viết |
| 4 | `index`, `platform-adapters` | — | Chưa viết. `platform-adapters` chờ kết quả Windows probe (G1.2) |
| 5 | `sync-engine`, `sim-harness` | — | Chưa viết. `sim-harness` chờ S-OQ7 |
| 6 | `scanner`, `transfer` | `SPEC-transfer.md` (T1–T4) | `transfer`: đã có (D43); `scanner`: chưa viết |
| 7 | `core-runtime` → `agent-desktop` | `SPEC-core-runtime.md` (R1–R3) | R1 hub, R2 liên kết thành viên: đã có (D44); R3 đĩa, `agent-desktop`: chưa viết |
| 8 | `core-ffi` → `android-app` | — | Đã viết (D57): JNI + vỏ `WebView`. Chưa chạy trên CPH2743; lượt đo chạy nền A/B (G1.2) còn mở |
| 9 | `browse` | — | Chưa viết |

## 2. Tech Stack

| Thành phần | Lựa chọn | Nguồn |
|---|---|---|
| Lõi và agent desktop | Rust, edition 2024. Ghim toolchain **1.99.0** trong `rust-toolchain.toml` (bản đang có trên máy 26.04) | D10; 04 §2 |
| Async, TLS | `tokio`, `rustls`. Spike đã dùng tokio 1.53.1 và rustls 0.23.45 | 03 §4 |
| HTTP tới depot (D42) | HTTP client có hỗ trợ proxy và dùng lại kết nối (keep-alive). Đã chọn ở D27, SPEC-channel | 01, ADR-009 |
| Thùng rác desktop | Crate `trash` 5.2.9, có lớp bọc riêng để xử lý giới hạn tên dài và file rỗng sót lại khi restore lỗi | 04 §1, ADR-007 |
| Mã hóa đầu-cuối | Thư viện đã được kiểm định, chọn ở ADR-005 | A1 |
| Lưu index | Chọn ở ADR-008 | — |
| Android | Kotlin (Kotlin có sẵn của AGP), `WebView` của nền tảng, không AndroidX. AGP 9.4.1, Gradle 9.6.0, JDK 21 (Temurin, ghim trong `tools/.platforms`), minSdk 34, targetSdk 36, chỉ build arm64-v8a, NDK r28c, `JobScheduler` | A2; 04 §2; D57 |
| Rust ↔ Kotlin | JNI viết tay, crate `jni` 0.22.4; build bằng `cargo-ndk` 4.1.2 (`tools/build-android.sh`) | 04 §2; D57 |
| Test | `cargo test`, `proptest`, Docker + Squid; JUnit và AndroidX Test cho Android. Có thể thêm LazyFS *(đề xuất, mục 6.1)*. Không dùng `cargo-mutants` (D18) | mục 6 |

Các phiên bản ở đây là điểm xuất phát lấy từ spike. Thêm hay nâng dependency là việc *Ask first* (mục 7). Khi dùng một crate thì đọc docs đúng phiên bản trong `Cargo.lock` (skill `source-driven-development`).

## 3. Commands

Mỗi lệnh có hiệu lực từ khi task tạo ra nó hoàn thành; workspace Cargo có từ S0. Ngưỡng chất lượng (coverage, audit dependency, quét secret) chốt ở `CONSTRAINTS.md` (P1.6).

```bash
# Rust: chạy ở root repo, trên Linux (host test hoặc máy 26.04)
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace                                 # small + medium, không cần mạng hay Docker
cargo test -p cpfs-<module-id>                         # một module
PROPTEST_CASES=10000 cargo test --workspace --release  # chạy property test sâu (cuối task, checkpoint)

# Kiểm biên dịch cho nền tảng khác (không cần thiết bị)
tools/cross-windows.sh check                           # cargo check --target x86_64-pc-windows-gnu trong container mingw
cargo ndk -t arm64-v8a check --workspace               # trên máy 26.04 (có NDK)

# Integration qua Squid giống proxy công ty (host có Docker)
tests/proxy/run.sh                                     # dựng Squid + fake Drive, chạy test trong mạng internal, rồi dọn

# Windows: agent build file test, chủ dự án chạy trên Windows 11
tools/cross-windows.sh test-bins                       # cargo test --no-run cho x86_64-pc-windows-gnu, gom .exe vào target/windows-tests/

# Android: chạy trên máy 26.04 (có Android SDK, NDK và /dev/kvm)
(cd android && ./gradlew testDebugUnitTest lint)
(cd android && ./gradlew connectedDebugAndroidTest)    # emulator API 36, hoặc CPH2743 qua adb

# Discovery (đã có)
python3 tools/proxy_probe.py --long --json docs/discovery/proxy-probe-<host>-<date>.json
```

Quy ước cho property test:
- **Không** đặt cứng số case trong code. Dùng cấu hình mặc định của `proptest` (256 case) cho lần chạy thường, và biến `PROPTEST_CASES` cho lần chạy sâu.
- Ca fail đã được thu gọn phải lưu lại vào thư mục `proptest-regressions/` và commit, không chỉ lưu seed.

## 4. Project Structure

```
cross-platform-file-sharing/
├── Cargo.toml              workspace: members = ["crates/*"], exclude = ["spikes"], resolver = "3"
├── rust-toolchain.toml     ghim toolchain, components (rustfmt, clippy) và targets
├── deny.toml               cargo-deny: advisories, license, nguồn, chiều phụ thuộc (CONSTRAINTS.md §3.3)
├── CONSTRAINTS.md          thanh chất lượng: Floor, số đo, lệnh kiểm, thời điểm chạy
├── crates/
│   ├── clippy.toml         API bị cấm và các khóa allow-*-in-tests (CONSTRAINTS.md §3.1). Đặt trong crates/ để không áp lên spikes/
│   ├── core-types/         package cpfs-core-types
│   ├── path-model/         cpfs-path-model
│   ├── identity-crypto/    cpfs-identity-crypto
│   ├── channel/            cpfs-channel (client tới depot, lớp net qua proxy)
│   ├── depot/              cpfs-depot (server kho object trên máy Windows ở nhà)
│   ├── index/              cpfs-index
│   ├── platform-adapters/  cpfs-platform-adapters
│   ├── scanner/            cpfs-scanner
│   ├── sync-engine/        cpfs-sync-engine
│   ├── transfer/           cpfs-transfer
│   ├── browse/             cpfs-browse
│   ├── core-runtime/       cpfs-core-runtime
│   ├── agent-desktop/      cpfs-agent-desktop (binary `cpfs-agent`)
│   ├── core-ffi/           cpfs-core-ffi (cdylib cho Android)
│   └── sim-harness/        cpfs-sim-harness (publish = false, chỉ là dev-dependency)
├── android/                Gradle project của module android-app
├── tests/proxy/            Squid giống proxy công ty, fake Drive, run.sh
├── tools/                  proxy_probe.py, cross-windows.sh; check.sh, floor-guard.mjs, selftest-constraints.sh (CONSTRAINTS.md)
├── docs/                   discovery/, decisions/ (ADR), protocol/, security/, validation/, runbooks/
├── spikes/                 code bỏ đi của Phase 1, nằm NGOÀI workspace
└── tasks/                  plan.md, todo.md
```

**Quy tắc:**
- Mỗi module id trong CAPABILITY-MAP là một crate ở `crates/<module-id>/`, package tên `cpfs-<module-id>`. Riêng `android-app` là Gradle project ở `android/`.
- Phụ thuộc giữa các crate phải đúng chiều trong CAPABILITY-MAP §3. Thêm một cạnh phụ thuộc mới tức là đổi map, nên phải *Ask first*. Kiểm tra tự động là C9 của `CONSTRAINTS.md` (`wrappers` trong `deny.toml`, cùng một bước đọc `cargo metadata`).
- `spikes/` nằm ngoài workspace. Không crate nào được phụ thuộc vào code spike.
- **Vị trí test:**
  - Unit test đặt cạnh code (`#[cfg(test)] mod tests`).
  - Integration test ở `crates/<id>/tests/`.
  - Fixture ở `crates/<id>/tests/fixtures/` và chỉ chứa dữ liệu giả.
- `sim-harness` chỉ được xuất hiện trong `[dev-dependencies]`.
- File config, token và khóa nằm ngoài repo, trong thư mục config của từng nền tảng. `.gitignore` đã chặn `*.pem`, `*.key`, `*.keystore` và `.env*`.

## 5. Code Style

**Rust:**
- `rustfmt` mặc định. Clippy không được có cảnh báo (`-D warnings`).
- **Lint chung** khai báo ở `[workspace.lints]`:
  - `unsafe_code = "forbid"`;
  - `clippy::unwrap_used = "deny"` và `clippy::expect_used = "deny"`, kèm `clippy.toml` cho phép trong test.
  - Muốn dùng `expect` cho một bất biến cục bộ thì phải ghi `#[allow(clippy::expect_used, reason = "…")]` ngay tại chỗ đó.
  - Chỉ `platform-adapters` (gọi Win32) và `core-ffi` (JNI, D57) được dùng `unsafe`. Hai crate này tự khai báo bảng lint riêng, và mỗi khối `unsafe` phải có comment `// SAFETY:`.
- **Parse, don't validate:**
  - Dữ liệu từ đĩa, từ Drive hay từ máy khác phải đi qua hàm parse trả về newtype (`RelPath`, `DeviceId`…). Code bên trong chỉ nhận newtype, không nhận `String` hay `&[u8]` thô.
  - Một path chỉ được nối vào root của hệ điều hành sau khi đã qua kiểm tra theo đích, dưới dạng kiểu `ValidPath` (SPEC-path-model PM12).
- **Không panic trên dữ liệu không tin cậy.** Mỗi crate có enum lỗi riêng, cài `std::error::Error` và trait phân loại lỗi của `core-types`. Mã lỗi ổn định, dạng `<module>.<tên>`.
- **Log** bằng `tracing`, với field có cấu trúc. Tên file, đường dẫn và nội dung chỉ được đưa vào log qua `Redacted` (CLAUDE.md). `Debug` của các kiểu chứa tên cũng phải che (SPEC-path-model PM13).
- **Thời gian:**
  - Thời gian nhận từ máy khác dùng kiểu `PeerWallTime`, không so sánh thứ tự được (R11).
  - Không bao giờ chọn bản thắng theo mtime hay theo đồng hồ.
  - Phát hiện thay đổi dùng phép so **khác** (`!=`) trên size, mtime, ctime/change time và file-id, không bao giờ dùng `>` trên mtime.
- **Crate thuần** (`core-types`, `path-model`, `sync-engine`) không làm IO, không đọc đồng hồ hệ thống, không sinh số ngẫu nhiên. Mọi thứ đó được truyền vào từ bên ngoài.
- **Ngôn ngữ:** định danh, comment và commit message bằng tiếng Anh; spec và tài liệu trong `docs/` bằng tiếng Việt.
- Comment giải thích *vì sao*. Hành vi nền tảng không hiển nhiên phải kèm URL tới docs chính thức.

Ví dụ đúng phong cách (luật thật của `path-model`):

```rust
/// Windows treats `CON`, `nul.txt` and `COM¹` as devices in every directory,
/// with any extension and with trailing spaces before the extension.
/// Source: https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file
fn is_windows_reserved(name: &Name) -> bool {
    let base = name.as_str().split('.').next().unwrap_or_default();
    let base = base.trim_end_matches(' ');
    WINDOWS_RESERVED.iter().any(|r| r.eq_ignore_ascii_case(base))
}

pub fn validate(target: TargetFs, path: &RelPath, root_len: usize) -> Verdict {
    let mut verdict = Verdict::new(target);
    for name in path.names() {
        if target == TargetFs::Windows && is_windows_reserved(name) {
            verdict.reject(Problem::WindowsReservedName);
        }
        // … other rules, one function each, each with its source
    }
    verdict
}

// In the caller: the item is reported, the path never reaches the log.
tracing::info!(item = %item_id, path = %Redacted(&path), code = "path.windows_reserved_name",
    "not created on windows");

#[test]
fn reserved_device_names_are_rejected_in_any_case_and_with_any_extension() {
    for raw in ["CON", "nul.txt", "NUL.tar.gz", "COM¹", "lpt3.log", "AUX .txt"] {
        let path = RelPath::parse(raw).expect("fixture is a valid relative path");
        assert!(validate(TargetFs::Windows, &path, 3).is_rejected(), "{raw}");
    }
}
```

**Kotlin:** theo Kotlin coding conventions chính thức, Android lint không có lỗi. Màn hình của app (thiết lập, xin quyền, `WebView`) có trạng thái lỗi rõ ràng; trạng thái loading/empty/error/success của nội dung nằm ở Web UI (D53, D57).

## 6. Testing Strategy

### 6.1 Các tầng test

Tỷ lệ mục tiêu khoảng **80 / 15 / 5** (small / medium / large), theo HANDOFF 5.1.

| Tầng | Đặc điểm | Công cụ | Áp dụng cho | Chạy khi |
|---|---|---|---|---|
| Unit | Small: không IO, mỗi test < 100 ms | `cargo test` | Hàm thuần: `core-types`, `path-model`, luật của `sync-engine` (bảng kịch bản bao trọn ma trận D3/D4: ai sửa, ai xóa, ai đổi tên, theo thứ tự nào) | Mỗi lần sửa |
| Property-based | Small | `proptest` | `path-model` (chuẩn hóa, tên conflict); `sync-engine` (I1–I9 trên 3 thiết bị mô phỏng); `index` (round-trip); giải mã thông điệp (không panic với input bất kỳ) | Mỗi lần sửa với 256 case. Chạy sâu ở cuối task và checkpoint |
| Mô phỏng tất định | Small/medium | `sim-harness` (mục 6.3) | `sync-engine` + `index`, với bản giả của `channel` và `platform-adapters`, đúng phạm vi CAPABILITY-MAP hiện cho phép. Mở rộng sang `scanner`, `transfer`, `core-runtime`: S-OQ7 đã duyệt 2026-10-16 (D48); `sim-harness::runtime` chạy `Member`, `Hub`, `Link` thật trên `SimDisk` (FakeFs, Windows không phân biệt hoa thường) qua `MemoryDepot` có tiêm lỗi và crash (`tests/runtime_random.rs`) | Mỗi lần sửa `sync-engine` hoặc `index` |
| Failpoint và mất điện | Medium: FS thật, process bị abort | Failpoint có tên đặt giữa **mọi syscall** của các thao tác ghi, xóa, đổi tên trong `platform-adapters` và ở lần commit index. LazyFS *(đề xuất)* để mô phỏng mất điện: dữ liệu và mục thư mục chưa `fsync` bị mất | Crash ở giữa một thao tác nhiều bước. Ví dụ: đổi tên bản thua sang tên conflict rồi mới ghi bản thắng; đưa bản cũ vào thùng rác rồi mới đặt bản mới; đổi tên chỉ khác hoa/thường qua tên tạm `.cpfs*` (tên bị ignore). Sau khi chạy lại: I2 đúng, và **không sinh lệnh xóa nào** | Cuối task có chạm ghi đĩa hoặc index |
| Integration | Medium: FS thật trong thư mục tạm, Docker | `tempfile`, Squid, depot cục bộ qua HTTPS | `platform-adapters` trên FS thật; `channel` qua Squid; 2–3 agent chạy cùng một máy với fake Drive | Cuối task |
| Nền tảng | Medium/large | Windows 11 thật (file test do agent build), Android emulator + CPH2743 | Thùng rác, thoát root, tên file, khóa file, chạy nền (mục 6.5) | Checkpoint có chạm tới nền tảng đó |
| E2E thật | Large | Drive thật + proxy thật + 3 máy thật | V1–V20 (mục 8) | Walking skeleton S0, và thẩm định ở Phase 4 |

**Nguyên tắc chung:**
- Test trước: test phải fail khi chưa có thay đổi. Abuse case (path traversal, input độc từ Drive) là test đầu tiên của module chạm vào nó.
- Thứ tự ưu tiên khi dùng test double: thật > fake > stub > mock. Chỉ mock ở biên (Drive, đồng hồ, FS), không mock giữa các hàm nội bộ.
- Test kiểm **trạng thái**, không kiểm chuỗi lời gọi.
- **Test phải chứng minh được là nó fail được.**
  - Mỗi test phải được thấy fail trước khi code được viết (TDD). Không dùng mutation testing (D18).
  - Mọi bộ đếm "phải bằng 0" (kết nối thẳng, marker rò rỉ, lệnh xóa) phải có một ca đối chứng dương, chứng minh bộ đếm đếm được khi có vi phạm thật.

### 6.2 Bất biến dữ liệu

I1–I5 lấy từ HANDOFF 5.2. I6–I9 là phần thêm, có nguồn ghi bên cạnh.

**Chấm bằng sự thật của bộ mô phỏng, không bằng dữ liệu của engine.** `sim-harness` biết:
- nội dung thật trên đĩa của từng máy;
- máy nào đã thấy phiên bản nào lúc người dùng sửa;
- mọi thao tác hủy dữ liệu ở biên FS.

Version vector hay index của engine không bao giờ được dùng để chấm chính engine.

| ID | Bất biến | Kiểm ở đâu |
|---|---|---|
| **I1** Hội tụ | Khi các máy của một sync item đều online và không còn thay đổi mới, thì trong tối đa 3 lượt sync của mỗi máy *(đề xuất)* các máy phải có cùng cây, và không còn thông điệp hay object nào đang chờ. So theo **đúng cách viết** của tên (ở nơi đích biểu diễn được) và hash nội dung. So theo khóa thì sẽ che mất một lần đổi tên chỉ khác hoa/thường bị thất bại (04 e1). Ngoại lệ duy nhất là mục không tạo được trên một nền tảng, và mục đó phải được báo cáo (SPEC-path-model) | sim-harness, ở cuối mỗi kịch bản; V1–V15 |
| **I2** Sync không hủy dữ liệu | Mọi nội dung mà sync thay thế hoặc xóa trên một máy đều còn trên chính máy đó: ở file hiện tại, ở bản conflict hoặc trong thùng rác. Chỉ ba thứ được hủy dữ liệu: người dùng ("xóa hẳn" có xác nhận, hoặc tự dọn thùng rác của hệ điều hành), và hạn 30 ngày của thùng rác app trên Android (D15). Cách phát biểu này áp dụng nguyên văn quy tắc trong HANDOFF 2.6. **Đang chờ chủ dự án xác nhận ở S-OQ5** | sim-harness, kiểm ở **mọi bước**; failpoint; kill -9 trên máy thật ở Phase 4 |
| **I3** Ưu tiên | Xung đột thật được xác định theo sự thật của sim: hai máy cùng sửa, và lúc sửa không máy nào đã thấy phiên bản của máy kia. Khi đó, bản của máy có ưu tiên cao nhất trong số các máy cùng sửa là bản hiện tại ở mọi máy. Mỗi bản thua thành đúng một bản conflict, giống hệt nhau ở mọi máy | Unit (bảng D3/D4), sim-harness, V3–V5 |
| **I4** Idempotent | (a) Một object trên depot bị giao lại hay giao trùng không làm đổi trạng thái.<br>(b) Thứ tự đến của **các** đề xuất khác nhau không đổi **bản thắng**, và không đổi việc file còn hay đã bị xóa (D3, ADR-003 §5.1). Mọi nội dung của bên thua đều còn, ở bản conflict hoặc trong thùng rác. Thứ tự đến chỉ có thể đổi ba chi tiết:<br>• timestamp và nhãn trong tên bản conflict;<br>• số bản conflict, khi một chuỗi sửa nối tiếp của bên thua bị cắt ngang (ADR-003 §6);<br>• entry nào bị đổi tên khi trùng tên cục bộ;<br>• khi một lần tạo đồng thời được gộp/nối vào một entry đã thua tên, entry nào giữ tên đã yêu cầu (tập entry, loại và nội dung thì không đổi; E4c sẽ tính ưu tiên của cả nhóm gộp);<br>• cách viết hoa/thường của entry còn lại khi gộp hai thư mục hay nối hai file trùng nội dung tạo đồng thời (giữ cách viết của lần đến trước, để tránh đổi tên chỉ khác hoa/thường trên máy khác, 04 e1; D22, 2026-10-15).<br>*(Phần (b) đang chờ duyệt cùng ADR-003 Q8.)*<br>Kiểm theo kiểu **vi sai**:<br>• với (a), trạng thái cuối khi có giao trùng phải bằng trạng thái cuối khi mỗi object chỉ được giao một lần;<br>• với (b), nội dung hiện tại (hay trạng thái đã xóa) phải giống nhau với mọi thứ tự đến, và mọi nội dung từng được ghi nhận phải có mặt ở file hiện tại, bản conflict hoặc thùng rác | sim-harness; unit của `channel` |
| **I5** Xóa hẳn | Chỉ thao tác "xóa hẳn" có xác nhận mới xóa vĩnh viễn. Xóa hẳn chỉ hủy **đúng phiên bản** đã được xác nhận: không hủy một bản sửa đồng thời mới hơn, và không hủy blob mà một file khác có cùng nội dung cũng đang dùng | Unit, sim-harness, V7 |
| **I6** Giới hạn path (CLAUDE.md) | Mọi thao tác ghi, xóa, di chuyển chỉ chạm path nằm trong root của sync item, kiểm sau `realpath` và sâu ≥1 cấp dưới root. Path từ Drive hay từ máy khác mà trỏ ra ngoài root thì bị từ chối và ghi log, không có đường dự phòng. Path đọc từ siêu dữ liệu thùng rác (`.trashinfo` `Path=`, file `$I` của Recycle Bin, siêu dữ liệu thùng rác của app trên Android) cũng là dữ liệu không tin cậy | sim-harness chỉ kiểm được phần logic, vì FS giả không có symlink. Phần thật kiểm ở `platform-adapters` (mục 6.5); V11 |
| **I7** Không hồi sinh (HANDOFF 3.2, D4) | File đã xóa (có tombstone) không xuất hiện lại, trừ khi luật xung đột ở ADR-003 chọn một bản sửa đồng thời hoặc một bản sửa sau lần xóa. Áp dụng cả khi một máy quay lại sau thời gian offline dài hơn thời gian giữ tombstone, khi mất index, hay khi cài lại app | sim-harness, kiểm ở **mọi bước**: một file hồi sinh rồi lại biến mất thì nhìn ở cuối kịch bản sẽ không thấy |
| **I8** Sửa nối tiếp không sinh xung đột (D3) | Bản sửa trên một máy đã thấy phiên bản mới nhất thì thành bản hiện tại ở mọi máy, và không sinh bản conflict nào. Thiếu I8 thì một engine giải **mọi** khác biệt bằng luật ưu tiên vẫn qua được I1–I7 | Unit, sim-harness, V2 |
| **I9** Mất root không thành lệnh xóa (D4, "không mất dữ liệu") | Khi root không đọc được hoặc chỉ đọc được một phần, hoặc khi Drive trả lỗi xác thực hay thư mục của app trống bất thường, thì **0 lệnh xóa** được sinh ra, và sync item chuyển sang `NeedsUser`. Các trường hợp "chỉ đọc được một phần":<br>• mất quyền All files access trên Android: app vẫn thấy file do chính nó tạo, nhưng không thấy file của app khác;<br>• ổ bị unmount;<br>• Controlled Folder Access chặn đọc | sim-harness, kiểm ở mọi bước; nền tảng (mục 6.5); V19, V20 |

### 6.3 Mô phỏng 3 thiết bị (`sim-harness`)

Đây là nơi chứng minh các bất biến trước khi chạm vào máy thật. Mọi thứ đều tất định: cùng một seed thì ra cùng một trace.

**Phạm vi.**
- Theo CAPABILITY-MAP, `sim-harness` chạy `sync-engine` và `index`, với bản giả của `channel` và `platform-adapters`. Crash ở mức này chỉ xảy ra **giữa** các thao tác. Crash ở giữa các bước của một thao tác FS thật thuộc tầng failpoint (mục 6.1).
- Đề xuất mở rộng (S-OQ7): cho sim chạy cả `scanner`, `transfer` và `core-runtime` thật, trên một FS giả ở mức syscall.

**FS giả cho từng nền tảng.**
- Ubuntu phân biệt hoa/thường và không chuẩn hóa Unicode.
- Windows không phân biệt hoa/thường, không chuẩn hóa Unicode, và có tên cấm.
- Android không phân biệt hoa/thường và không phân biệt NFC/NFD, cấm ký tự kiểu FAT.

Các mô hình này phải **độc lập với `path-model` cả về code lẫn dữ liệu**. Bảng trùng tên được sinh từ kết quả đo của oracle trên hệ file thật (SPEC-path-model §5.3). Nếu FS giả gọi lại hàm của `path-model`, thì một lỗi trong khóa so sánh sẽ có mặt ở cả hai phía, và test vẫn xanh.

mtime trong FS giả lấy từ đồng hồ giả của từng máy. Kịch bản phải có các lần sửa giữ nguyên size, với mtime bằng hoặc sớm hơn trước.

**Drive giả** (trong bộ nhớ):
- có độ trễ hiển thị;
- có thể giao trùng mục trong `changes.list`;
- có thể **gộp** nhiều thay đổi, chỉ còn thấy trạng thái cuối;
- trả 403/429/5xx;
- response của lệnh tạo object bị mất, nên lần retry sinh object trùng;
- page token đã lưu trước khi thay đổi được áp dụng xong (crash ngay sau đó);
- object cũ nhưng hợp lệ bị phát lại (rollback);
- response 308 không có header `Range`;
- session resumable hết hạn sau một tuần;
- kết nối bị cắt ở khoảng 10 phút (05 §0), và kết nối trong pool bị treo nửa chừng;
- object bị người dùng xóa hay sửa từ ngoài (R13).

**Thông điệp từ máy khác:**
- field "bắt buộc hiểu" mà một máy chạy bản cũ không biết;
- một hub thứ hai giả mạo;
- hai `DeviceId` cùng loại, ví dụ Android cài lại app trước khi thiết bị cũ bị thu hồi. Khi đó `outranks` trả `false` cả hai chiều.

**Đồng hồ giả cho từng máy:** mỗi máy lệch một khoảng riêng (Ubuntu −55 s như đã đo), có lúc nhảy lùi. Đồng hồ đơn điệu thì không bao giờ lùi.

**Lịch chạy:**
- desktop chạy liên tục;
- Android chỉ chạy trong các cửa sổ cách nhau ≥ 15 phút, có lúc bị Doze hoãn lâu hơn, có lúc bị cắt ngang giữa lúc truyền;
- job nền và foreground service cùng muốn chạy agent (D57: một lần chạy mỗi lúc, service xin job dừng rồi chạy);
- một agent thứ hai mở cùng index thì phải bị khóa từ chối;
- Ubuntu có những khoảng offline (A4).

**Lỗi được tiêm vào:**
- process chết giữa hai thao tác rồi chạy lại từ state đã lưu;
- hết chỗ đĩa;
- file bị khóa (Windows);
- người dùng sửa file đúng lúc sync đang hash, upload hoặc ghi đè file đó;
- mất index; cài lại app;
- offline lâu hơn thời gian giữ tombstone;
- hạ về phiên bản trước của app (rollback).

**Bộ sinh kịch bản.** Sinh chuỗi thao tác ngẫu nhiên trên máy ngẫu nhiên, vào thời điểm ngẫu nhiên. Bộ sinh phải **thiên về va chạm**, vì tên ngẫu nhiên hiếm khi trùng nhau:
- biến thể (hoa/thường, NFC/NFD, ký tự bị bỏ qua) của tên đang có;
- dùng lại tên vừa bị xóa;
- file của người dùng đặt tên giống bản conflict.

Các thao tác: tạo, sửa, xóa, đổi tên, đổi tên chỉ khác hoa/thường, di chuyển, di chuyển thư mục, vòng di chuyển (`a` → `b/a`), đổi file thành thư mục và ngược lại, hoán đổi hai file qua tên tạm, và các kiểu lưu file của trình soạn thảo:
- Word ghi `~WRL*.tmp` rồi đổi tên;
- LibreOffice tạo `.~lock.*#` rồi ghi file tạm;
- vim tạo file thử `4913`.

Thêm "xóa hẳn" một file có cùng nội dung với một file khác.

Khi fail: in seed, và lưu ca đã thu gọn vào corpus hồi quy. Chạy lại được bằng `CPFS_SIM_SEED=<seed>`.

**Cách kiểm:**
- I2, I5, I6, I7 và I9 kiểm ở **mọi bước**.
- I1, I3, I4 và I8 kiểm khi kịch bản kết thúc.

### 6.4 Integration qua proxy giống proxy công ty

Thư mục `tests/proxy/` chứa một môi trường Docker Compose:
- mạng `corp` có `internal: true`, nghĩa là không có đường ra ngoài;
- container `squid` nối cả hai mạng;
- container `fake-drive` phục vụ HTTPS bằng CA test và chỉ nằm ở mạng ngoài;
- container `runner` chạy file test và chỉ nằm trong `corp`.

Squid được cấu hình giống proxy đã đo ở [01](docs/discovery/01-proxy-findings.md): không xác thực, không giải mã TLS, CONNECT chỉ tới 443/8080/8443.

```
# tests/proxy/squid.conf (trích)
acl SSL_ports port 443 8080 8443
acl CONNECT method CONNECT
http_access deny CONNECT !SSL_ports
http_access allow all
http_port 3128
```

**Các ca ở mức hệ thống** (chi tiết nằm ở SPEC-channel):
1. Có proxy trong config: mọi request đi qua CONNECT.
2. CONNECT tới một cổng không được phép: lỗi 403 được báo lên đúng mã lỗi, không retry dồn dập.
3. Proxy chết hoặc restart giữa lúc upload: backoff, rồi resume.
4. Hồ sơ Ubuntu mà config không có proxy: agent từ chối khởi động và báo lỗi rõ ràng (D17).
5. **0 lần thử kết nối thẳng.**
   - Đếm mọi `connect()` của process test ở **mức syscall**: `strace -f -e trace=connect` trong `runner` (cần `SYS_PTRACE`), hoặc seccomp/eBPF. Mọi đích phải là địa chỉ của Squid, cho cả IPv4, IPv6 và UDP.
   - Có một ca đối chứng dương cố tình kết nối thẳng, và ca đó phải bị bắt.
   - Không đếm gói bằng `tcpdump`: trong mạng `internal`, `connect()` có thể fail ngay trong máy mà không gửi gói nào, nên số đếm sẽ luôn là 0 *(nhận định của test-engineer, chưa đo)*.
6. Biến môi trường `HTTPS_PROXY`, `https_proxy` hay `NO_PROXY` không vượt mặt được proxy trong config.

Squid trong container là bản mới, khác bản 3.5.20 của công ty, nhưng ngữ nghĩa của các ACL trên là như nhau. Proxy thật của công ty được kiểm ở tầng E2E (mục 6.6).

### 6.5 Nền tảng

**Ubuntu 26.04 thật:** unit `systemd --user` + linger, proxy tường minh, freedesktop Trash (kể cả trên mount khác), script cài đặt chạy với rust-coreutils và sudo-rs.

**Windows 11:**
- Agent không truy cập được máy Windows. Agent cross-build file test `.exe`; chủ dự án chạy bằng user thường, trong thư mục test ở `%TEMP%`, và gửi lại file báo cáo. Tạm chưa có runner Windows trên CI; nơi chạy CI tự động sẽ được quyết định sau (D21).
- Controlled Folder Access và OneDrive **không** kiểm được trong `%TEMP%`. Hai thứ này cần một thư mục test nằm trong thư mục được bảo vệ, hoặc trong thư mục OneDrive. Chỗ đó do chủ dự án chọn (*Ask first*).

**Android:**
- Unit test trên JVM.
- Instrumented test trên emulator API 36 (máy 26.04 có `/dev/kvm`; host `test` thì không) và trên CPH2743 qua adb.
- File test Rust cross-build bằng `cargo-ndk`, chạy bằng `adb shell` trên bộ nhớ chung, **và** chạy trong process của app có All files access. UID của `adb shell` có thể được MediaProvider đối xử khác với app.
- Checklist kiểm tay cho ColorOS: chạy nền, cài đặt pin, màn hình xác nhận mỗi lần cài APK qua adb (04 §2.1).
- Mỗi lần máy nhận bản vá bảo mật mới thì chạy lại ca (e3) (ghi file tạm rồi rename).
- **Emulator không thay được máy thật.** Hành vi casefold/NFC và cách ColorOS xử lý app chạy nền phải đo trên CPH2743.

**Bộ test nền tảng bắt buộc** (chi tiết ở SPEC-platform-adapters):

| Test | Ở đâu | Kiểm điều gì |
|---|---|---|
| `trash_failure_never_deletes_permanently` | Ubuntu, Windows | Đưa vào thùng rác thất bại thì file vẫn còn nguyên, không bao giờ bị xóa hẳn. Các ca: tên 254 byte (04 T6); path dài và crate `trash` dùng cờ `FOF_WANTNUKEWARNING` (W3c); file lớn hơn dung lượng Recycle Bin; ổ không có Recycle Bin |
| `failed_restore_leaves_no_zero_byte_file` | Ubuntu, Windows | Restore lỗi (vd `EXDEV`, 04 §1) không để lại file rỗng, vì file rỗng sẽ lan đi như một lần sửa |
| `restore_never_overwrites_a_file_that_appeared_meanwhile` | Ubuntu, Windows | Khe hở giữa `exists()` và `IFileOperation` + `FOF_NO_UI` (04 §3) |
| `received_or_restored_path_never_escapes_root` | Ubuntu, Windows | Thư mục cha là symlink; thư mục bị đổi thành symlink sau khi kiểm (TOCTOU); junction; hardlink trỏ ra ngoài root (không bao giờ ghi đè tại chỗ, luôn ghi file tạm rồi rename); bí danh 8.3; tiền tố `\\?\`; `C:x`; `..\x` nằm gọn trong một `Name`; path restore đọc từ siêu dữ liệu thùng rác |
| `user_write_between_final_check_and_replace_becomes_conflict` | Ubuntu (`rename`), Windows (`ReplaceFileW`) | Người dùng ghi file vào đúng khe giữa lần kiểm cuối và lúc thay file: kết quả phải là một bản conflict, không phải mất bản của người dùng. Dùng barrier hook trong adapter |
| `unavailable_or_partial_root_emits_zero_deletions` | Ubuntu (umount một root tmpfs giữa hai lượt quét), CPH2743 (thu hồi All files access giữa hai lượt quét) | I9 |
| `root_semantics_are_probed_not_assumed` | Ubuntu (root trên vfat hay exFAT), Windows (thư mục NTFS bật phân biệt hoa/thường) | Mỗi root được dò hành vi lúc tạo sync item, không suy ra từ hệ điều hành (SPEC-path-model PM5) |
| `app_trash_survives_uninstall` | Emulator | Thùng rác của app (D14) còn nguyên sau khi gỡ app, và app nhận lại được sau khi cài lại |
| V6 trên bộ tên khó | Cả 3 máy | Xóa rồi khôi phục với bộ fixture tên khó |

### 6.6 E2E thật

- Walking skeleton S0 và thẩm định Phase 4 (V1–V20) chạy trên Drive thật, proxy thật và 3 máy thật, chỉ với dữ liệu giả trong thư mục test.
- Test tự động chỉ được gọi Google API thật khi chủ dự án đã cho phép (S-OQ1, theo quy tắc trong CLAUDE.md). Mỗi lần chạy dùng một thư mục riêng trên Drive, có giới hạn dung lượng và tự dọn khi xong.
- `channel` có một **bộ test hợp đồng** (contract suite), chạy được trên cả depot trong bộ nhớ lẫn depot thật. Nhờ vậy bản giả không trôi xa khỏi hành vi thật.

### 6.7 Dữ liệu test

- Chỉ dùng dữ liệu giả, sinh trong thư mục tạm (`tempfile`), không bao giờ nằm dưới thư mục thật của người dùng. Trong test, lớp chặn path của `platform-adapters` chỉ được cấu hình với root là thư mục tạm.
- **Bộ fixture tên file khó** do `path-model` sở hữu, các module khác dùng lại. Gồm:
  - tiếng Việt dạng NFC, NFD và dạng tổ hợp lẫn lộn;
  - cặp tên chỉ khác hoa/thường;
  - ký tự bị bỏ qua (default-ignorable);
  - tên cấm và tên dành riêng trên Windows;
  - ký tự bị cấm trên Android;
  - tên dài 254 byte (ca T6);
  - emoji và ký tự ngoài BMP.
- **Marker để bắt rò rỉ:**
  - Tên và nội dung file test chứa chuỗi `cpfs-leak-<ngẫu nhiên>`.
  - Test quét object trên Drive và log để tìm marker, cả **dạng đã mã hóa** của nó (percent-encoding, base64, hex, JSON escape).
  - Test ép chạy qua các nhánh lỗi, vì thông báo lỗi là nơi path dễ lọt vào log nhất (V14).

### 6.8 Chạy ở đâu

| Bộ test | Máy | Khi nào |
|---|---|---|
| fmt, clippy, unit, property, sim | host `test` hoặc máy 26.04 | Mỗi lần sửa, trước commit |
| Failpoint, LazyFS | host `test` hoặc máy 26.04 | Cuối task có chạm ghi đĩa hoặc index |
| Integration qua Squid | host `test` (có Docker) | Cuối task có chạm mạng |
| Build và test Android, emulator, máy thật | máy 26.04 (có SDK, NDK, `/dev/kvm`) | Task có chạm Android |
| Windows | Windows 11 của chủ dự án (file `.exe` do agent build) | Checkpoint có chạm Windows |
| Kiểm tra ở checkpoint | Chạy tay `tools/check.sh checkpoint` trên máy tiếp quản; chưa có CI tự động (D21) | Mỗi checkpoint của Phase 2 và 3, khi môi trường đủ công cụ |

## 7. Boundaries

**Always**
- Đọc CLAUDE.md, DECISIONS, `SPEC-<module>` và các ADR liên quan trước khi code một module.
- Viết test fail trước. Chạy `cargo fmt`, `clippy` và `test` trước mỗi commit.
- Coi mọi dữ liệu từ Drive, từ máy khác và từ siêu dữ liệu thùng rác là không tin cậy: parse thành newtype, có giới hạn kích thước, không panic.
- Cho mọi thao tác ghi, xóa, di chuyển đi qua lớp chặn path của `platform-adapters`: `realpath`, root nằm trong allowlist, sâu ≥1 cấp, có bằng chứng sở hữu.
- Dùng proxy khai báo tường minh trong config, và log ra nguồn proxy đã dùng.
- Chỉ test bằng dữ liệu giả trong thư mục tạm.
- Che tên file, đường dẫn và nội dung trong log từ mức info trở lên.
- Commit nguyên tử, chỉ commit local (D11).
- Trích URL docs chính thức cho mọi hành vi nền tảng không hiển nhiên. Không có nguồn thì ghi UNVERIFIED.

**Ask first**
- Theo D22, agent tự chốt việc thêm/nâng dependency, thay đổi ranh giới module và định dạng dữ liệu sau khi cập nhật spec/ADR, kiểm nguồn thư viện và kiểm chứng tác động. Nới bar để một thay đổi qua kiểm tra vẫn cần chủ dự án duyệt.
- Mọi lời gọi tới Google API thật từ test, và mọi lần upload lên Drive, kể cả dữ liệu giả (CLAUDE.md).
- Chạy bất cứ thứ gì trên máy thật: cài hay chạy service trên máy 26.04, cài APK hay chạy test trên điện thoại, đưa file chạy cho Windows, dùng sudo trên máy công ty để đếm kết nối.
- Thay đổi Google Cloud project hay cấu hình OAuth.
- Xóa object trên Drive nằm ngoài thư mục của chính lần chạy test đó.
- Hạ bất kỳ ngưỡng nào trong CONSTRAINTS.
- Quyền chưa được cấp hoặc thay đổi mục đích/phạm vi sử dụng: hỏi qua `interview-me`, rồi ghi vào DECISIONS.

**Never**
- Lách proxy công ty (VPN, tunnel, DNS tunnel, ngụy trang traffic), hay để máy Ubuntu thử kết nối thẳng (D17).
- Chạm vào dữ liệu thật trước Phase 5.
- Commit secret: khóa thiết bị, OAuth client secret, refresh token, keystore.
- Log tên file, đường dẫn hay nội dung ở mức info trở lên.
- Xóa vĩnh viễn hoặc ghi đè dữ liệu người dùng mà không qua thùng rác hay bản conflict, trừ "xóa hẳn" có xác nhận.
- Biến việc không đọc được root, hay việc Drive trả lỗi, thành lệnh xóa (I9).
- Chọn bản thắng theo mtime hay đồng hồ giữa các máy.
- Push lên remote hay tự thêm remote (D11).
- Xin scope `drive` (toàn quyền). Chỉ dùng `drive.file` hoặc `drive.appdata` (05 §1).
- Ghi, xóa, đổi tên từ xa qua browse (D9).
- Xóa hoặc làm yếu một test đang fail để có màu xanh.

## 8. Success Criteria

### 8.1 Kịch bản chức năng

Rút từ Phụ lục A của HANDOFF, chỉnh theo D13 và D17. Tất cả chạy với **dữ liệu giả**.

**Cách đo thời gian:**
- Không có một đồng hồ chung cho cả 3 máy, vì agent không vào được máy Windows. Vì vậy dùng **header `Date` của Google API** làm đồng hồ tham chiếu.
- Lúc bắt đầu đo, mỗi máy ghi lại độ lệch giữa đồng hồ của nó và header đó. Mọi mốc thời gian sau đó được hiệu chỉnh theo độ lệch này. Sai số khoảng 1 s, đủ cho mục tiêu 60 s.
- Độ trễ tính từ lúc file được ghi xong ở máy nguồn tới lúc file có mặt với hash đúng ở máy đích.

**Cách tạo xung đột** (V3–V5): tạm dừng sync item trên các máy liên quan, sửa file trên từng máy, rồi bật lại.

| ID | Kịch bản | Tiêu chí đạt | Nguồn |
|---|---|---|---|
| V1 | Tạo file mới trên Windows | Có trên Ubuntu trong ≤ 60 s khi cả hai máy online, tính trên ≥ 20 lần đo, lần nào cũng phải đạt *(đề xuất)*. Có trên Android trong ≤ 15 phút khi app chạy nền, hoặc ≤ 60 s khi app đang mở hay vừa bấm "Sync ngay" *(đề xuất, S-OQ3)* | D1, A3 |
| V2 | Chỉ Windows sửa file, Ubuntu không đụng tới | Bản Windows là bản hiện tại ở mọi máy. 0 bản conflict (I8) | D3 |
| V3 | Ubuntu và Windows cùng sửa giữa 2 lần sync | Ở mọi máy, nội dung là bản Ubuntu. Có đúng một file `*.conflict-windows-<ts>.*` mang nội dung bản Windows, giống nhau ở mọi máy | D3 |
| V4 | Windows và Android cùng sửa | Bản Windows thắng. Có đúng một bản `conflict-android` | D3 |
| V5 | Cả 3 máy cùng sửa | Bản Ubuntu thắng. Có đúng 2 bản conflict: `conflict-windows` và `conflict-android` | D3 |
| V6 | Xóa file trên Android | Ở mỗi máy, file nằm trong thùng rác của máy đó (freedesktop Trash, Recycle Bin, thùng rác của app). Khôi phục được, hash khớp bản trước khi xóa. Chạy cả với bộ tên khó | D4, D14 |
| V7 | "Xóa hẳn" | Có xác nhận: file không còn ở đâu, kể cả thùng rác của app và blob trên Drive, trong khi các file khác có cùng nội dung vẫn còn nguyên. Không có xác nhận: không xóa gì | D4, I5 |
| V8 | Đổi tên hoặc di chuyển trên Windows, kể cả đổi tên chỉ khác hoa/thường | Các máy khác đổi theo, đúng cách viết mới. 0 bản trùng. **0 lần upload lại blob nội dung** *(đề xuất)* | D4, D8 |
| V9 | Sync item `Music` 10 GB, 3 máy | Lần sync đầu hoàn tất. Mất mạng giữa chừng thì resume, mỗi lần ngắt phải upload lại ≤ 1 chunk. Trong lúc đó, một file tài liệu sửa trên Ubuntu vẫn sang Windows trong ≤ 60 s, tính trên ≥ 10 lần đo *(đề xuất)*. Giới hạn băng thông cấu hình được và được tôn trọng (N3) | D8 |
| V10 | Sync item chỉ có 2 máy (Windows ↔ Android) | Đĩa và log của Ubuntu không chứa nội dung hay tên file nào của item đó. Ubuntu vẫn làm hub logic theo D5' và A4 (xem S-OQ2) | D8, D5', A4 |
| V11 | Browse từ Android sang Ubuntu | Chỉ thấy root mà Ubuntu cho phép. Snapshot có hiện "cập nhật lúc …". Tải lẻ được một file (xếp hàng, D16). Tạo được sync item từ cây. Cả UI lẫn protocol đều không có thao tác ghi, xóa hay đổi tên từ xa. Path traversal (`../`, path tuyệt đối, symlink trỏ ra ngoài root) bị từ chối | D9, D16 |
| V12 | Tắt Ubuntu | Windows ↔ Android tạm dừng và xếp hàng thay đổi. Trong lúc Ubuntu vắng, **không** thay đổi nào được áp dụng giữa Windows và Android. Ubuntu online lại thì hàng đợi được xử lý hết trong 1 chu kỳ sync của mỗi máy (desktop ≤ 60 s, Android ≤ 15 phút) | A4 |
| V13 *(viết lại theo D13, D17)* | Mạng công ty | Agent Ubuntu chỉ đi qua CONNECT của proxy khai báo trong config, tới endpoint Google trên cổng 443. **0** lần thử kết nối thẳng: trên máy thật, đếm bằng `strace -f -e trace=connect`, hoặc bằng bộ đếm nftables theo cgroup (cần sudo trên máy công ty: *Ask first*). Chạy liên tục ≥ 24 h không cần can thiệp. Tự hồi phục khi proxy lỗi tạm thời và khi Drive trả 403/429/5xx | D6, D13, D17 |
| V14 *(viết lại theo D13, A1)* | Kiểm tra Drive và log | Không object nào trên Drive (cả tên, `appProperties` lẫn nội dung) chứa tên file, đường dẫn hay nội dung ở dạng rõ. Log mức info của cả 3 máy cũng vậy. Kết quả quét: 0 marker, kể cả dạng đã mã hóa của marker, và khi các nhánh lỗi bị ép chạy | A1, D13, CLAUDE.md |
| V15 | Tên file đa nền tảng | Với bộ fixture tên khó, chạy tạo, sửa, đổi tên, xóa: 0 mất dữ liệu. Nghĩa là mỗi file có mặt ở mọi máy biểu diễn được tên đó, còn ở máy không biểu diễn được thì được báo cáo, không bị bỏ âm thầm (ADR-006) | B6, ADR-006 |
| V16 | Android chạy nền, màn hình tắt, đã chỉnh ColorOS | Thay đổi sang máy khác trong ≤ 15 phút. Cách tính (p50 hay p90 trong 24 h) chốt sau lượt đo A/B | A3, R9 |
| ~~V17~~ | ~~Chuyển relay sang Windows~~ | **Không còn áp dụng**, vì D13 thay D7. Giữ ID để không phải đánh số lại | — |
| V18 *(đề xuất)* | Token OAuth hết hạn hoặc bị thu hồi | Agent dừng các sync item liên quan và hiện rõ trên UI rằng cần đăng nhập lại. Đăng nhập lại xong thì chạy tiếp: 0 mất dữ liệu, 0 bản trùng | R12 (chờ xác nhận) |
| V19 *(đề xuất)* | Thư mục của app trên Drive bị xóa hay sửa từ ngoài app | Không máy nào xóa hay ghi đè file local vì chuyện đó (I9). Agent báo lỗi trong ≤ 1 chu kỳ sync và dựng lại dữ liệu trên Drive từ các máy | R13 (chờ xác nhận) |
| V20 *(đề xuất)* | Mất root: thu hồi All files access trên Android; unmount root trên Ubuntu | 0 file bị xóa ở các máy khác. Sync item chuyển sang `NeedsUser` và hiện rõ lý do. Cấp lại quyền hoặc mount lại thì sync tự chạy tiếp, không có bản trùng | I9 |

### 8.2 Yêu cầu phi chức năng

| ID | Yêu cầu | Đo bằng | Nguồn |
|---|---|---|---|
| N1 | Process bị kill hoặc máy mất điện ở bất kỳ bước nào cũng không làm mất dữ liệu. Sau khi chạy lại, I2 và I9 vẫn đúng, và sync tự tiếp tục | Tầng failpoint và LazyFS (mục 6.1); kill -9 trên máy thật ở Phase 4 | HANDOFF 2.6 |
| N2 | Polling Drive tốn ≤ 1% quota/user/phút của project *(đề xuất; ước tính cho 3 máy hỏi mỗi 30 s là ~0.2%; chi phí quota của `changes.list` chưa xác minh, 05 §1)*. Khi nhận 403 rate limit hoặc 429 thì backoff lũy thừa, tối đa 64 s | Đếm request trong integration test | 05 §1 (dữ kiện 1) |
| N3 | Giới hạn băng thông cấu hình được cho từng máy. Đo trên cửa sổ trượt 60 s, bỏ 10 s đầu: tốc độ không vượt giới hạn quá 10% *(đề xuất)* | Integration với fake Drive | D8 |
| N4 | Log từ mức info trở lên không chứa tên file, đường dẫn hay nội dung | Test quét marker (mục 6.7, V14) | CLAUDE.md |
| N5 | Build được cho `x86_64-unknown-linux-gnu`, `x86_64-pc-windows-gnu` và `aarch64-linux-android` | Các lệnh ở mục 3 | D10 |
| N6 | Thông điệp, định dạng index và bố cục trên depot đều có version. Hai máy chạy bản N và N+1 vẫn sync được với nhau: chỉ thêm field, không sửa field. Hạ từ N+1 về N không làm mất dữ liệu | Test tương thích ngược ở `channel`, `depot` và `index`; kịch bản rollback trong sim | HANDOFF 2.6, 7.1 |
| N7 | Tài nguyên (CPU và RAM của agent, pin Android sau 24 h) được đo ở Phase 4; ngưỡng chốt sau khi có số đo | Phase 4 | HANDOFF 6.1 |

### 8.3 Definition of Done

Mỗi task phải đạt acceptance criteria của task **và** Definition of Done của dự án (HANDOFF 2.6): verify ở runtime, fmt/clippy sạch, không regression, có log/metric cho luồng mới, đã soát bảo mật cho mọi input từ Drive hay thiết bị khác và cho mọi thao tác path, chủ dự án đã duyệt.

## 9. Open Questions

Mỗi câu kèm phỏng đoán của agent. Chủ dự án trả lời qua `interview-me`, mỗi lần một câu, rồi kết quả được ghi vào DECISIONS.

| ID | Câu hỏi | Ảnh hưởng | Phỏng đoán của agent | Chốt ở |
|---|---|---|---|---|
| **S-OQ5** | Khi sync ghi một bản mới hơn lên file của máy nhận (sửa nối tiếp, V2), bản cũ trên máy nhận có phải vào thùng rác không? HANDOFF 2.6 viết "không có đường code nào … ghi đè dữ liệu người dùng mà không qua thùng rác hoặc bản conflict"; I2 đang theo đúng câu đó | I2, V2; `sync-engine`, `platform-adapters` | **Có**, theo HANDOFF 2.6. Đây là lưới an toàn khi engine phân loại nhầm xung đột thành sửa nối tiếp. Cái giá: mỗi lần một file được sửa ở máy khác, Recycle Bin, freedesktop Trash và thùng rác của app trên Android có thêm một bản cũ | G1.4 |
| S-OQ1 | Test tự động có được gọi Drive thật với dữ liệu giả không? | Mục 6.6, S0, bộ test hợp đồng | Cho phép thường trực: ≤ 50 MB mỗi lần chạy, mỗi lần một thư mục riêng, tự xóa khi xong | Trước S0 |
| S-OQ7 | Có mở rộng `sim-harness` để chạy cả `scanner`, `transfer` và `core-runtime` thật trên FS giả mức syscall không? Việc này đổi CAPABILITY-MAP đã duyệt (thêm cạnh phụ thuộc cho một crate chỉ dùng trong test) | Mục 6.3; độ phủ của các luồng crash và race nguy hiểm nhất | **Có — chủ dự án duyệt 2026-10-16 (D48).** Đây là cách duy nhất kiểm tất định được cả vòng sync. Cái giá: ba module đó phải được viết trên trait FS, Drive và đồng hồ có thể thay được, mà phần này vốn đã nằm trong code style | Trước SPEC-sim-harness |
| S-OQ6 | Có cần một lớp bảo vệ thứ hai cho I9: khi một lượt quét thấy mất nhiều file cùng lúc thì tạm dừng item và hỏi người dùng? | `scanner`, `sync-engine`, UI | **Có**, khi mất ≥ 50 file hoặc ≥ 20% số file của item trong một lượt *(ngưỡng đề xuất)* | ADR-003 |
| Q5 (phần CI) | CI chạy ở đâu? | Mục 6.8: Windows và Squid có chạy tự động được không | **Đã trả lời (D21):** tạm chưa có CI tự động; chạy tay `tools/check.sh checkpoint` trên máy tiếp quản ở mỗi checkpoint của Phase 2 và 3 | P1.6, đã trả lời |
| S-OQ2 | V10 "không chạm tới Ubuntu" nghĩa là gì, khi Ubuntu vẫn là hub logic (D5', A4)? | `identity-crypto`, `sync-engine`, ADR-002 | Ubuntu không lưu và không giải mã được nội dung hay tên file của item mà nó không tham gia. Ubuntu chỉ phân xử bằng ID mờ và thông tin phiên bản | ADR-002, ADR-005 |
| S-OQ3 | "Mở app thì sync ngay" (A3) phải nhanh tới đâu? | V1 | ≤ 60 s với file nhỏ, bằng mục tiêu của desktop | G1.4 |
| S-OQ4 | Lần sync đầu của một item, khi các máy đã có sẵn dữ liệu ở cùng path (vd Music có trên Windows và một phần trên Android) | `sync-engine`; có rủi ro mất dữ liệu | Cùng hash thì coi là một file. Khác hash thì xử lý như xung đột thật theo D3, giữ cả hai bản | ADR-003 |
| R8–R14 | Xác nhận các rủi ro đề xuất (HANDOFF mục 9, 05 §0) để chép sang DECISIONS | V16, V18, V19, A6 | — | Chủ dự án |
| R12 (kèm theo) | Đặt trang chủ và privacy policy ở đâu để publish app OAuth? Token ở chế độ Testing hết hạn khoảng 2026-10-09 | V18; agent chạy nền chết sau 7 ngày nếu không publish | GitHub Pages trên GitHub cá nhân (05 §1) | Trước Phase 3 |
| G1.2 | Kết quả còn thiếu của P1.2: Windows probe W1–W9, lượt đo chạy nền A/B trên điện thoại, (e3) khi máy lên bản vá 2026-09 | SPEC-platform-adapters, SPEC-android-app, V16 | — | G1.2 |
