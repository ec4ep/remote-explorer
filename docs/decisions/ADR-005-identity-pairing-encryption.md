# ADR-005: Danh tính thiết bị, ghép thiết bị và mã hóa đầu-cuối

## Status

**Proposed, bản 2.** Chờ chủ dự án duyệt (G1.5).

Bản 1 đã được persona `security-auditor` review cùng threat model: 0 Critical, 2 High, 5 Medium, 4 Low, 3 Info. Bảng đối chiếu nằm ở cuối file.

Prompt mẫu ở HANDOFF có mục "pin cert" cho relay Oracle. D13 đã bỏ relay: TLS tới Google dùng root CA chuẩn (ADR-004 §1).

## Date

2026-10-02

## Context

**Yêu cầu:**
- **A1, D13:** mã hóa đầu-cuối, kể cả tên file, trước khi dữ liệu rời máy. Drive chỉ thấy dữ liệu đã mã hóa và metadata tối thiểu.
- **HANDOFF:** chỉ dùng thư viện và giao thức đã kiểm định. **Không tự chế crypto.**

**Trust boundary:** B1 (Drive) và B2 (thiết bị khác) trong [threat-model](../security/threat-model.md).

Có một dữ kiện chi phối mức nghiêm trọng của mọi thứ. Cả 3 máy đăng nhập **cùng một tài khoản Google**, và dữ liệu `drive.file` dùng chung theo project. Vì vậy refresh token của **bất kỳ** máy nào cũng đọc, ghi và xóa được **mọi** object của app. Một máy bị chiếm thì kẻ tấn công nắm toàn quyền với Drive. Nói cách khác, B1 và B2 nhập làm một về toàn vẹn và tính sẵn sàng (security-auditor).

**Nghiên cứu ngày 2026-10-02.** Một subagent đọc crates.io, docs.rs, rustsec.org, trang của từng dự án, và tài liệu chính thức của Android, Microsoft và freedesktop.

| Crate | Phiên bản | Kiểm định | Ghi chú |
|---|---|---|---|
| `chacha20poly1305` | 0.11.0 (2026-06-28) | NCC Group 2019 (mã của bản cũ hơn), không có lỗ hổng | Pure Rust, có `XChaCha20Poly1305` |
| `aead-stream` | 0.6.0 (2026-06-28) | Chưa ai kiểm định | Crate chính thức của RustCrypto: repo `RustCrypto/AEADs`, chủ sở hữu `github:rustcrypto:aeads`, đã kiểm ngày 2026-10-02. Đây là module `stream` được tách khỏi `aead` từ bản 0.6. Cấu trúc STREAM `StreamBE32` |
| `ed25519-dalek`, `x25519-dalek` | 3.0.0 (2026-07-06) | Quarkslab 2019 (bản cũ); có chứng minh hình thức Verus cho `curve25519-dalek` 4.1.3 | Pure Rust. Dùng `verify_strict` |
| `hpke` | 0.14.1 (2026-09-06) | "nobody has performed a paid audit"; Cloudflare tự review v0.8 | RFC 9180, chế độ Base |
| `hkdf`, `hmac`, `sha2`, `getrandom` | 0.13, 0.13, 0.11, 0.4.3 | — | Pure Rust; `getrandom` lấy số ngẫu nhiên từ hệ điều hành |
| `age` (rage) | 0.12.1 | Chưa có; tác giả ghi "beta" | Người nhận nằm trong header của từng file |
| `ring`, `aws-lc-rs`, libsodium | — | libsodium được kiểm định năm 2017 | C/asm. Không có XChaCha (ring, aws-lc), không có HPKE |
| `spake2` | 0.4.0 | "never received an independent third party audit" | — |

## Decision

### 1. Primitive và thư viện

Ghim phiên bản chính xác trong `Cargo.lock`. Theo D22–D23, agent tự chọn thêm/nâng dependency sau khi kiểm nguồn và chủ sở hữu crate, xem lại diff của lockfile và chạy `cargo deny`; ghi bằng chứng trong task liên quan (CONSTRAINTS §3.3). Không cài `cargo vet` ở giai đoạn này.

| Việc | Primitive | Crate |
|---|---|---|
| Object nhỏ | XChaCha20-Poly1305, nonce ngẫu nhiên 24 byte. Associated data là toàn bộ header của envelope | `chacha20poly1305` 0.11 |
| Blob | STREAM `StreamBE32<XChaCha20Poly1305>`, đoạn 64 KiB, có cờ đoạn cuối như age | `aead-stream` 0.6 |
| Khóa riêng của mỗi blob | `HKDF-SHA256(khóa item, salt ngẫu nhiên 32 byte, "cpfs/v1/blob" ‖ item ‖ blob ‖ epoch)` | `hkdf` |
| Bọc khóa cho một máy | HPKE (RFC 9180) chế độ Base: `DHKEM(X25519, HKDF-SHA256)`, `HKDF-SHA256`, `ChaCha20Poly1305`. `info` gồm `"cpfs/v1/keywrap"`, mục đích, ID item hay fleet, epoch, `DeviceId` của người nhận. Object bọc khóa còn được người tạo **ký** | `hpke` 0.14 |
| Chữ ký | Ed25519, kiểm bằng `verify_strict` | `ed25519-dalek` 3 |
| Hash, MAC, KDF | SHA-256, HMAC-SHA256, HKDF-SHA256 | `sha2`, `hmac`, `hkdf` |
| Số ngẫu nhiên | Lấy từ hệ điều hành | `getrandom` 0.4 |

**Bù cho phần chưa được kiểm định:**
- test vector chính thức: RFC 9180, RFC 8032, draft XChaCha của CFRG, Wycheproof;
- fuzz phần đóng gói của dự án. Bộ parse header **trước** khi kiểm chữ ký là một fuzz target riêng (AC-08);
- `cargo deny` để chặn advisory.

**Ghi chú:** XChaCha20-Poly1305 không "key-committing". Trong thiết kế này điều đó không khai thác được, vì mọi khóa AEAD đều là khóa ngẫu nhiên 256 bit, và không bí mật entropy thấp nào được đưa vào AEAD. Phải xem lại nếu điều đó thay đổi.

### 2. Danh tính và danh sách tin cậy

- **Hai khóa.** Mỗi máy sinh hai cặp khóa: Ed25519 để ký, X25519 để nhận khóa được bọc.
- **`DeviceId`** = `SHA-256("cpfs/v1/device" ‖ ed25519_pk ‖ x25519_pk)`, 32 byte.
- **Gốc tin cậy là Ubuntu.** Ubuntu tạo thư mục gốc của app trên Drive, và ký `trust_list`. `trust_list` là object bất biến, có số `n` và chuỗi `prev`.
- **Không lùi phiên bản.** Máy không bao giờ nhận một `trust_list` có `n` nhỏ hơn bản đang có.
- **Chống bị giấu bản mới** (sửa HIGH-1):
  1. **Heartbeat.** Gốc tin cậy đăng một object `tl_head{n, k}` đã ký **mỗi 6 giờ**. Trong đó `n` là phiên bản mới nhất của `trust_list`, còn `k` tăng dần. Mỗi máy nhớ `k` lớn nhất đã thấy.
  2. **Quá hạn thì dừng.** Một máy không thấy `k` mới trong **72 giờ** theo đồng hồ của chính nó, thì mọi item của nó chuyển `NeedsUser`, với lời nhắn "không nhận được danh sách tin cậy mới; có thể có thiết bị đã bị thu hồi mà tin đó bị chặn". *Cần duyệt (Q5).*
  3. **Hub đóng dấu phiên bản.** Hub ghi `trust_list_n` mà nó dùng vào mỗi segment, và ghi `min_trust_list` vào `item_config`. Thành viên chưa có `trust_list` mới tới mức đó thì chưa áp dụng segment.
  4. **Máy đã bị thu hồi mà vẫn ghi lên Drive** thì mọi máy thấy được, và có cảnh báo (AC-42).

### 3. Ghép thiết bị bằng bí mật `S` dùng một lần, xác thực cả hai chiều

Cách làm giống liên kết thiết bị bằng QR, nhưng không cần fingerprint. Đây là sửa HIGH-2: fingerprint 64 bit có thể bị tìm khóa trùng với khoảng 2^64 phép tính.

1. **Tạo lời mời trên máy `T`** (một máy đang `active`).
   - `T` sinh `S` (128 bit) và `I`.
   - Từ `S`, `T` suy ra hai khóa: `k_inv = HKDF(S, "cpfs/v1/invite")` và `k_join = HKDF(S, "cpfs/v1/join")`.
   - `T` ghi object `invitation` gồm: `I`, `DeviceId` **đầy đủ** của `T` và của gốc tin cậy, ID thư mục gốc trên Drive, hạn dùng. Object được `T` ký, **và** kèm `HMAC(k_inv, toàn bộ byte của invitation)`. Object không chứa `S`, cũng không chứa hash của `S`.
2. **`T` hiện mã:**
   - **QR:** `I`, `S`, cùng `DeviceId` đầy đủ của `T` và của gốc tin cậy.
   - **Mã gõ tay** (cho Windows): chỉ `I` và `S`, khoảng **34 ký tự** base32.
3. **Nhận lời mời trên máy `N`.** Người dùng đăng nhập Google trên `N`, rồi quét hay gõ mã.
   - `N` kiểm **HMAC bằng `k_inv`**. Kẻ không biết `S` không làm giả được lời mời, nên gốc tin cậy và thư mục gốc nêu trong lời mời là thật.
   - Từ đó `N` kiểm chữ ký của `T`, kiểm `trust_list` do gốc tin cậy ký, và kiểm `T` đang `active`.
   - Có QR thì `N` còn so `DeviceId` đầy đủ.
4. **`N` ghi `join_request`** do chính `N` ký: hai khóa công khai, loại máy, tên, cùng `HMAC(k_join, I ‖ ed25519_pk ‖ x25519_pk)`.
5. **`T` xác nhận.** `T` kiểm MAC, rồi ghi `vouch{invitation, device}` (do `T` ký).
6. **Gốc tin cậy kết nạp.** Gốc tin cậy **bắt buộc** kiểm `vouch.device == SHA-256("cpfs/v1/device" ‖ ed25519_pk ‖ x25519_pk)` của đúng `join_request` được nhắc tới, và kiểm `T` đang `active` (sửa MEDIUM-1). Sau đó gốc tin cậy thêm `N` vào `trust_list` mới, và bọc khóa fleet cho `N`.
7. **`S` chỉ dùng một lần.** `S` bị hủy ngay sau lần ghép đầu tiên thành công, hoặc khi hết hạn. Hạn tối đa là 24 giờ theo đồng hồ của `T`; vài phút lệch đồng hồ không đáng kể. Lời mời, `join_request` và `vouch` đã dùng xong thì bị dọn (ADR-004 §10).

**Vì sao đủ an toàn:**
- `S` dài 128 bit, nên đoán offline từ hai MAC là không khả thi.
- Kẻ nắm Drive không làm giả được lời mời (sửa HIGH-2), cũng không làm giả được `join_request`.
- Không cần PAKE, nên không phụ thuộc crate PAKE chưa được kiểm định.

### 4. Khóa item, khóa fleet, epoch

| Khóa | Dùng để mã hóa | Bọc cho | Ai bọc |
|---|---|---|---|
| **Fleet** (256 bit) | `trust_list`, `tl_head`, snapshot, yêu cầu tải lẻ, `vouch` | Mọi máy `active` | Gốc tin cậy |
| **Item** (256 bit) | Mọi object của item, kể cả blob | Chỉ thành viên của item (V10, AC-15) | Hub của item |

Mọi object bọc khóa được giữ lại, chừng nào trên Drive còn object dùng epoch đó (ADR-004 §10).

### 5. Thu hồi thiết bị

Chủ dự án bấm "Thu hồi" trên Ubuntu. Khi đó:
1. Có `trust_list` mới, với thiết bị đó `revoked`. Gốc tin cậy đăng ngay một `tl_head` mới.
2. Đổi khóa fleet, và đổi khóa của mọi item mà thiết bị đó tham gia. Hub của từng item nâng `min_trust_list`.
3. **Không mã hóa lại blob cũ** trong MVP. *Cần duyệt (Q2).* Máy bị mất vốn đã có bản rõ của các item đó trên đĩa. Thứ cần bảo vệ là các thay đổi về sau. **Phần còn lộ:** máy đó vẫn đọc được blob cũ ở epoch cũ, kể cả những phiên bản nó chưa từng tải về (LOW-3).
4. **Giao diện thu hồi bắt buộc làm theo checklist,** gồm bước vào tài khoản Google để thu hồi quyền của app cho thiết bị đó, kèm link. Đây là cách duy nhất cắt quyền truy cập Drive. Trước khi làm bước đó, kẻ cầm token vẫn **xóa hay giấu được mọi object trên Drive**: đó là DoS cho mọi item, cho tới khi V19 dựng lại.

**Gốc tin cậy bị mất:** ghép lại cả hệ thống theo runbook. Dữ liệu thật nằm trên các máy, nên MVP **không có khóa khôi phục**. *Cần duyệt (Q3).*

### 6. Giữ khóa và token trên từng nền tảng

| Nền tảng | Khóa thiết bị và refresh token | Ghi chú |
|---|---|---|
| **Ubuntu** | **`systemd-creds --user`** (systemd 259 trên 26.04), gắn với **TPM2** nếu máy có, không thì với host key. Agent đọc qua `LoadCredentialEncrypted=`. Đăng nhập Google lại thì ghi lại credential. Không có `systemd-creds` thì dự phòng bằng file `0600` trong thư mục `0700` (sửa MEDIUM-2) | Có tác dụng chống sao chép đĩa offline. **Không** chống root hay admin của công ty: những người đó vốn đọc được cả các file đang sync. Đây là rủi ro đã nêu ở threat model §1 (D6). *Cần duyệt (Q6)* |
| **Windows** | File mã hóa bằng DPAPI phạm vi user (`CRYPTPROTECT_UI_FORBIDDEN`, entropy riêng của app), trong `%LOCALAPPDATA%\cpfs\keys\` | Admin reset mật khẩu thì mất khóa: ghép lại thiết bị |
| **Android** | File mã hóa bằng khóa AES-256-GCM **không xuất được** của Android Keystore, trong `getNoBackupFilesDir()`. Không bật `setUserAuthenticationRequired`, `setUnlockedDeviceRequired` hay StrongBox | WorkManager chạy nền không hiện được hộp thoại xác thực |

Khóa và token **không bao giờ** nằm trong repo, SQLite, log hay object trên Drive (AC-28).

**OAuth loopback:** cổng do hệ điều hành cấp (bind cổng 0). Bind thất bại thì dừng, không thử cổng cố định. Có PKCE và `state` (LOW-2).

### 7. Metadata Drive vẫn thấy, và metadata không được tin

**Drive thấy:**
- kích thước, số lượng và thời điểm của object;
- máy nào ghi, qua thư mục `in-<device>/` và field `author` trong header bản rõ (sửa INFO-2);
- cấu trúc item và thiết bị;
- epoch và term.

**Drive không thấy:** tên file, path, nội dung, hash nội dung, quyết định phân xử.

**Metadata không được ký**, gồm `appProperties` và presence, chỉ là gợi ý (sửa MEDIUM-5). Nó **không bao giờ** được dùng cho:
- định tuyến mà không kiểm lại;
- chọn bộ parse (dùng `magic` và `kind` bên trong envelope đã ký);
- thương lượng phiên bản (dùng `proto_max` trong batch đã ký);
- dọn object;
- phân quyền.

Có test riêng cho điều này (AC-41).

## Alternatives Considered

| Phương án | Kết luận |
|---|---|
| **age** cho blob và để bọc khóa | Dự phòng cho phần blob. Người nhận nằm trong từng file, nên thêm một máy là phải viết lại mọi blob. Crate còn beta |
| **libsodium** | Bác bỏ: phụ thuộc C, phải tải binary dựng sẵn cho mingw |
| **`ring`, `aws-lc-rs`** | Bác bỏ: không có XChaCha, không có HPKE |
| **PAKE** (`spake2`, `opaque-ke`) cho mã ngắn | Bác bỏ: `spake2` chưa được kiểm định; `opaque-ke` là PAKE bất đối xứng. Với `k_inv`, mã gõ tay đã rút còn khoảng 34 ký tự |
| **Fingerprint** để xác thực máy mời (bản 1) | Bác bỏ sau HIGH-2. QR vẫn chứa `DeviceId` đầy đủ, như một lớp kiểm thêm |
| **Noise hay TLS trực tiếp giữa các máy** | Bác bỏ: không có kênh trực tiếp (D13) |

## Consequences

**Tốt:**
- Drive không đọc được, không giả được, không phát lại được bản cũ của danh sách tin cậy hay của log.
- Một lần thu hồi bị giấu không thể kéo dài mãi: tối đa 72 giờ là có cảnh báo, và item dừng lại.
- Ghép thiết bị chống được kẻ nắm Drive.

**Phải chấp nhận:**
- Hai crate chưa được kiểm định (`aead-stream`, `hpke`).
- Máy bị thu hồi vẫn đọc được blob cũ.
- Token của bất kỳ máy nào cũng cho phép DoS toàn bộ Drive, cho tới khi chủ dự án thu hồi quyền trong tài khoản Google.
- Ubuntu vắng quá 72 giờ thì mọi item dừng lại, kể cả item Windows ↔ Android. Đó là cái giá của cơ chế heartbeat.
- Admin của công ty đọc được khóa trên Ubuntu.

## Đối chiếu với security-auditor

| Phát hiện | Phân loại | Sửa ở |
|---|---|---|
| HIGH-1: thu hồi bị vô hiệu khi `trust_list` mới bị giấu | Actionable | §2 (heartbeat, `min_trust_list`), §5 |
| HIGH-2: fingerprint 64 bit cho phép mạo danh máy mời | Actionable (cách sửa khác với đề xuất của auditor) | §3: dùng `k_inv` từ `S`, không cần fingerprint |
| MEDIUM-1: gốc tin cậy phải kiểm `vouch` khớp với khóa | Actionable | §3 bước 6 |
| MEDIUM-2: khóa trên Ubuntu được bảo vệ yếu nhất | Actionable, cộng một rủi ro đã nêu | §6 |
| MEDIUM-3: `aead-stream` "không chính thống" | **Nhiễu.** Đã kiểm trên crates.io: crate thuộc RustCrypto. Giữ phần kiểm nguồn gốc dependency | §1 |
| MEDIUM-4: token của Web UI lọt qua URL; chống CSRF chưa chặt | Actionable | threat model B5 |
| MEDIUM-5: metadata không được ký | Actionable | §7, AC-41 |
| LOW-1: hạn lời mời dựa vào đồng hồ lệch | Actionable | §3 bước 7 |
| LOW-2: cổng loopback bị chiếm trước | Actionable | §6 |
| LOW-3: máy bị thu hồi đọc được blob cũ chưa từng tải | Trade-off, đã nêu | §5 |
| LOW-4: parse header trước khi kiểm chữ ký | Actionable | §1 (fuzz) |
| INFO-1: AEAD không key-committing | Ghi nhận | §1 |
| INFO-2: `cpfs_a` không khớp với PROTOCOL | Actionable | §7 |
| INFO-3: QR chứa `DeviceId` đầy đủ | Actionable | §3 |

## Cần chủ dự án quyết

| ID | Câu hỏi | Khuyến nghị |
|---|---|---|
| Q1 | Ghép bằng QR, hoặc mã gõ tay khoảng 34 ký tự (bí mật 128 bit), không dùng PAKE | **Đồng ý** |
| Q2 | Thu hồi chỉ đổi khóa cho dữ liệu về sau, không mã hóa lại blob cũ | **Đồng ý** |
| Q3 | Không có khóa khôi phục trong MVP | **Đồng ý** |
| Q4 | Thêm các dependency ở mục 1 | **Đồng ý** (Ask first) |
| Q5 | Không thấy heartbeat của danh sách tin cậy trong 72 giờ thì mọi item dừng | **Đồng ý.** Cái giá: Ubuntu tắt hơn 3 ngày thì item Windows ↔ Android cũng dừng |
| Q6 | Chấp nhận rằng admin của công ty đọc được khóa và token trên máy Ubuntu | **Chấp nhận.** D6 đã cho phép, và admin vốn đọc được chính các file đang sync |

## Liên quan

A1, D6, D13 · threat model B1, B2, B5, B6 · ADR-002, ADR-004, ADR-008 · SPEC-core-types CT2, CT8 · [PROTOCOL.md](../protocol/PROTOCOL.md) §3, §5.5.
