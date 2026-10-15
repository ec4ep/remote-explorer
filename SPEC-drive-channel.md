# SPEC-drive-channel

D22/D25: triển khai theo ADR-004, D13, D17 và D27, không chờ gate chủ dự án. Crate chỉ thấy byte đã mã hóa và tên logic mờ; không phụ thuộc `identity-crypto`, `path-model` hay `index` (CAPABILITY-MAP §3). Không gọi Google API thật trong kiểm tự động.

## DC1. Mô hình và trait

- Kiểu parse-don't-validate: `FileId` (ID Drive mờ, ASCII `[A-Za-z0-9_-]`, 1–128 byte), `ObjectName` (tên logic ASCII `[A-Za-z0-9._-]`, 1–128 byte, không bắt đầu bằng `.`), `AppProperties` (≤ 30 cặp; khóa ASCII; khóa + giá trị ≤ 124 byte UTF-8, G5), `PageToken`, `UploadSession` (URI session là quyền ghi tạm thời, nên `Debug` bị che).
- `ObjectMeta`: id, tên, cha (`None` là My Drive root), loại (thư mục/file), size, MD5, appProperties, `trashed`.
- `DriveChannel` là trait async, future phải `Send`. Thao tác: `generate_ids`, `create_folder`, `create_small` (≤ 4 MiB, P0), `get`, `list_children` (có trang), `download` (tùy chọn `ByteRange`), `start_page_token`, `changes`, `start_upload`, `upload_chunk`, `upload_status`, `delete`.
- `DriveError` có mã ổn định `drive.<tên>` và lớp theo ADR-004 §11 (bảng ở DC5). Không có lỗi nào được phân loại bằng cách đọc chuỗi.

## DC2. Bản giả `FakeDrive` (feature `fake`, dùng cho test và `sim-harness`)

Chỉ khẳng định hành vi có trong docs Google (ADR-004 G1–G11, 05 §1) hoặc đã đo:
- ID phải do `generate_ids` cấp và chưa dùng; tạo trùng ID → `AlreadyExists` (409), kể cả khi object đã bị xóa (ID đã cháy). Cha không tồn tại → `NotFound`.
- `changes`: mỗi file một mục mang trạng thái cuối, theo thứ tự thay đổi (G2); trash là thay đổi có `trashed = true`, không phải `removed` (G3); xóa → `removed`. Token cũ vẫn dùng được; token lạ → `InvalidPageToken`.
- Resumable: chunk là bội số 256 KiB trừ chunk cuối; hỏi trạng thái trả số byte đã nhận hoặc metadata khi đã xong; session hết hạn sau 7 ngày theo `Clock` → `UploadSessionExpired`.
- Download: Range đóng; `start ≥ size` → `RangeNotSatisfiable` (416).
- Tiêm lỗi theo từng thao tác: lỗi trước khi thực hiện, hoặc **mất phản hồi sau khi đã commit** (để kiểm idempotency). Đếm số lời gọi theo thao tác (quota N2).
- Thao tác ngoài luồng của người dùng (R13/V19): trash, xóa, đổi tên, di chuyển, ghi đè nội dung trên cùng ID (G10).
- Bản giả là kho dùng chung (`Clone` chia sẻ state); client bị hủy và tạo lại mô phỏng agent khởi động lại.

## DC3. Tạo object nhỏ idempotent (ADR-004 §3)

`publish_small` chạy **một lần thử** cho một object đã nằm trong outbox của caller (byte và ID đã lưu bền trước lần thử đầu):
1. `get(id)`: có, đúng cha/tên/size/MD5 và không trashed → `AlreadyPresent`. Có mà khác nội dung → `Tampered` (không ghi đè). Trashed → `IdBurned`.
2. `create_small` với cùng ID và cùng byte. 409 → `get` lại: khớp → `AlreadyPresent`; 404 → `IdBurned` (caller cấp ID mới, cùng tên logic, lưu bền rồi thử lại); khác → `Tampered`.
3. Lỗi khác trả nguyên cho caller retry theo backoff (DC5). Không bao giờ xóa hay ghi đè object đã có.

## DC4. Mạng (D17, D27)

- Cấu hình tường minh `NetConfig { proxy: Option<ProxyAddr>, profile }`. Hồ sơ Ubuntu bắt buộc có proxy, thiếu → lỗi cấu hình `NeedsUser`, không thử kết nối thẳng. Biến môi trường không được đọc.
- `src/net/` là nơi duy nhất gọi `TcpStream::connect`, và chỉ tới địa chỉ proxy (khi có proxy). Request `CONNECT host:443`; proxy trả khác 2xx → `ProxyDenied`. Sau đó TLS rustls với root CA `webpki-roots`, SNI là host Google; lỗi chứng chỉ → `Tls` (`NeedsUser`), không bao giờ bỏ qua.
- HTTP/1.1 keep-alive qua `hyper` client `conn`; kết nối được dùng lại và bị thay ở 270 s. Timeout request điều khiển 60 s; request mang dữ liệu `30 s + len / 256 KiB/s`, tối thiểu 60 s. Tốc độ sàn 256 KiB/s thay cho throughput đo được của ADR-004 §1, để một kết nối chậm nhưng vẫn chạy không bị cắt; kích thước chunk thì vẫn theo throughput đo được (DC6).
- **DC6 Upload resumable:** chunk bắt đầu 1 MiB, theo EWMA throughput nhắm ~4 s/chunk, bội số 256 KiB, tối đa 16 MiB. Mỗi lần gọi tiếp một session đang có thì hỏi trạng thái trước; lỗi giữa chừng thì hỏi trạng thái một lần rồi trả lỗi cho caller backoff, nên mỗi lần ngắt gửi lại tối đa 1 chunk khi session còn sống (V9). Session hết hạn → mở lại từ byte 0 từ cùng file ciphertext. Backoff: `2^n s + jitter < 1 s`, trần 64 s (Google limits guide).
- Log `info` chỉ có host, mã trạng thái, thời gian, kích thước; không có token, URI session hay nội dung.

## DC5. Client Google và lỗi

- OAuth: làm mới access token bằng refresh token; `invalid_grant` → `InvalidGrant` (`NeedsUser`, V18). Token nằm ngoài repo; kiểu chứa token không in ra được.
- Bảng lớp lỗi: 401 → `Unauthorized` (Retryable sau khi làm mới); 403 rate limit / 429 / 5xx → `RateLimited`/`Server` (Retryable, backoff lũy thừa có jitter, tối đa 64 s); `dailyLimitExceeded` → `DailyLimit` (Retryable); `storageQuotaExceeded`, `activeItemCreationLimitExceeded` → NeedsUser; `numChildrenInNonRootLimitExceeded` → Invariant; `appNotAuthorizedToFile`, `insufficientFilePermissions` → `NoAccess` (caller coi như mất object); 400/413 → `BadRequest` (Invariant); 404 → `NotFound`; 409 → `AlreadyExists`; 410 → `InvalidPageToken`; 416 → `RangeNotSatisfiable`; lỗi TLS → NeedsUser; proxy từ chối CONNECT → `ProxyDenied` (Retryable, runtime nâng thành NeedsUser sau 3 lần cách 5 phút).
- Parse response JSON có giới hạn kích thước; trường thiếu hay sai kiểu → `Malformed`, không panic.

## Kiểm

- Contract suite generic trên `DriveChannel`: chạy trên `FakeDrive`; sau D3 chạy trên client HTTP trỏ tới server Drive giả cục bộ; chạy trên Drive thật chỉ khi chủ dự án cho phép (pending-owner).
- Proxy: proxy CONNECT cục bộ trong test đếm kết nối và đích; server TLS cục bộ với CA test chỉ có trong test. Ca: mọi request đi qua CONNECT; proxy từ chối → `ProxyDenied`; thiếu proxy ở hồ sơ Ubuntu → lỗi cấu hình và 0 kết nối; CA lạ → `Tls`; kết nối được dùng lại. Squid/Docker và `strace` theo SPEC §6.4 chạy khi máy có Docker.

## Task

| Task | Acceptance (tối đa 3) | Files |
|---|---|---|
| D1a — Trait và bản giả | Kiểu parse từ chối input sai, không panic; contract suite qua trên `FakeDrive`; lỗi tiêm và mất phản hồi sau commit tái hiện được | Cargo.toml, src/lib.rs, src/model.rs, src/fake.rs, tests/contract.rs |
| D1b — Publish idempotent | Mất phản hồi sau commit → `AlreadyPresent`, không trùng; ID đã cháy → `IdBurned`; nội dung khác → `Tampered`, không ghi đè | src/publish.rs, src/lib.rs, tests/publish.rs |
| D2 — Mạng qua proxy | Chỉ connect tới proxy; env không vượt mặt config; lỗi CONNECT/TLS phân loại đúng; dùng lại kết nối | src/net/*.rs, tests/net.rs |
| D3a — OAuth và lỗi HTTP | Làm mới token, `invalid_grant`; bảng lỗi DC5 từ response mẫu | src/google/auth.rs, src/google/error.rs |
| D3b — Client Drive REST | Contract suite qua trên server Drive giả cục bộ qua proxy cục bộ | src/google/client.rs, tests/google_contract.rs |
| D3c — Resumable và backoff | Resume sau mất kết nối gửi lại ≤ 1 chunk khi session còn sống; 404 session → mở lại từ đầu; backoff có trần 64 s | src/google/upload.rs, src/backoff.rs |
