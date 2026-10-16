# SPEC-channel (kênh tới depot, D42, ADR-009)

D22/D25: triển khai theo ADR-009, ADR-004 (phần còn áp dụng, ADR-009 §7), D17, D27. `channel` chỉ thấy byte đã mã hóa và tên object mờ; không phụ thuộc `path-model` hay `index` (CAPABILITY-MAP §3). `depot` là server chạy trên máy Windows ở nhà. Kiểm tự động không ra Internet: server, proxy và TLS đều chạy trong process của test.

Lịch sử: crate trước là `drive-channel` (client Google Drive, D13). D42 bỏ phần Google; lớp `net` và `pace` giữ nguyên (CH1).

## CH1. Mạng và nhịp truyền (đã có)

- Cấu hình tường minh `NetConfig { proxy: Option<ProxyAddr>, profile }`. Hồ sơ Ubuntu bắt buộc có proxy; thiếu → lỗi cấu hình, không thử kết nối thẳng. Biến môi trường không được đọc.
- `src/net/` là nơi duy nhất gọi `TcpStream::connect`, chỉ tới proxy (khi có). `CONNECT host:443`; proxy trả khác 2xx → `ProxyDenied`. TLS rustls với root `webpki-roots`, SNI là host depot; lỗi chứng chỉ → `Tls` (`NeedsUser`), không bao giờ bỏ qua.
- HTTP/1.1 keep-alive qua `hyper` client `conn`; thay kết nối ở 270 s. Timeout request điều khiển 60 s; request mang dữ liệu `30 s + len / 256 KiB/s`, tối thiểu 60 s.
- `pace`: chunk 1–16 MiB theo EWMA throughput, bội số 256 KiB (dưới giới hạn 100 MB/request của Cloudflare); backoff `2^n s + jitter`, trần 64 s.
- Agent Windows nói chuyện với depot qua `127.0.0.1` (HTTP thường, không proxy): `Connector::loopback(port)` chỉ nối `127.0.0.1` và bị từ chối ở hồ sơ công ty (Ubuntu luôn đi qua proxy).
- `ChannelError` có mã ổn định `channel.<tên>` và lớp: `RateLimited`, `Unavailable` (502/503/504/530: máy nhà hay tunnel không sẵn), `Server`, `Network`, `ProxyDenied`, `LocalIo` → Retryable; `Unauthorized`, `Forbidden`, `StorageFull`, `Tls`, `Config` → NeedsUser; `NotFound`, `AlreadyExists`, `RangeNotSatisfiable`, `TooLarge`, `Limit` → Rejected; `BadRequest`, `Malformed` → Invariant.

## CH2. Kiểu giao thức (`channel::proto`, dùng chung với depot)

- `ObjectName`: ASCII `[a-z0-9._-]` theo từng đoạn ngăn bằng `/`, 1–8 đoạn, mỗi đoạn 1–64 byte, tổng ≤ 255 byte; không đoạn rỗng, `.`, `..` hay bắt đầu bằng `.`. Tên do bố cục ADR-004 §4 sinh, đã mờ (ID, số thứ tự), không chứa tên file.
- `Digest` = SHA-256 của byte đúng như lưu (ciphertext).
- **Chữ ký request:** header `Cpfs-Auth: v1 device=<DeviceId>, ts=<ms Unix>, nonce=<32 hex>, sig=<128 hex Ed25519>` (hex chữ thường, không cần thêm dependency mã hóa). Chuỗi ký (`proto::Signed`) gồm host, method, target, SHA-256 body, giá trị header `Range` và `Cpfs-Sha256` (rỗng nếu không có), timestamp, nonce, mỗi thứ một dòng. Client ký qua trait `Signer` (runtime cài trên danh tính thiết bị), nên `channel` không giữ khóa và không phụ thuộc `identity-crypto`. Chuỗi ký: `cpfs-depot-v1\n<host>\n<METHOD>\n<path và query đúng như gửi>\n<hex SHA-256 body>\nrange:<…>\nsha256:<…>\n<ts>\n<nonce>`. Body rỗng dùng SHA-256 của chuỗi rỗng.
- Danh sách và feed trả **TSV có giới hạn** (mỗi dòng ≤ 512 byte, ≤ 1000 dòng một trang), không cần dependency JSON; parse lỗi → `Malformed`.

## CH3. Giao thức HTTP của depot

Mọi đường dẫn dưới `/v1`. Trừ `/v1/health` và `/v1/join/…`, request thiếu chữ ký, ký sai, ngoài cửa sổ thời gian, phát lại nonce, hay của thiết bị không có trong `trust_list` hiện hành → `401` (không nói lý do); thao tác không phải của thiết bị đó → `403`. Lỗi trả kèm header `cpfs-error: <mã>`; client chỉ tin mã khi khớp với HTTP status. `trust/tl-<n>` chỉ gốc tin cậy ghi được, phải là list kế tiếp hợp lệ (`409` nếu nhảy số, `400` nếu không kiểm được), và áp dụng ngay sau khi lưu. Upload session không bao giờ ghi vào `trust/` hay `join/`.

| Request | Kết quả |
|---|---|
| `PUT /v1/o/{name}` + `Cpfs-Sha256`, body ≤ 4 MiB | `201 Cpfs-Seq`; tên đã có cùng digest → `200` (idempotent); khác digest → `409` kèm `Cpfs-Sha256` của bản đang có |
| `POST /v1/u?name=&size=&sha256=` | Mở phiên upload: `201 Cpfs-Session`; tên đã có cùng digest → `200` không mở phiên; thiết bị đã có phiên mở cho đúng tên, size và digest đó → trả lại phiên ấy (D50: gửi lại sau restart không để phiên mồ côi giữ hạn mức và chỗ trong 16 phiên suốt 7 ngày); cùng tên mà size hay digest khác → phiên cũ bị bỏ cùng byte; đã đủ 16 phiên → phiên lâu nhất không dùng của thiết bị đó bị bỏ thay vì từ chối |
| `PUT /v1/u/{id}?offset=N` + body (≤ 16 MiB) | `200 Cpfs-Offset`: offset sau khi nhận; sai offset thì không lưu gì và trả offset hiện tại để tiếp tục |
| `GET /v1/u/{id}` | `200 Cpfs-Offset`; phiên hết hạn (7 ngày không dùng) hay lạ → `404` |
| `POST /v1/u/{id}/commit` | Đủ byte, đúng digest → đăng nguyên tử như `PUT /o` |
| `GET /v1/o/{name}` (+ `Range: bytes=a-b`) | `200`/`206`, `Cpfs-Sha256`, `Cpfs-Size`; ngoài phạm vi → `416`; mỗi lần đọc ≤ 16 MiB (object lớn hơn phải đọc theo Range, không thì `413`). Client kiểm độ dài, và digest khi đọc cả object |
| `GET /v1/list?prefix=&after=` | TSV `name size sha256 seq creator`, theo tên |
| `GET /v1/changes?after=S&limit=L` | TSV `seq op(+/-) name size sha256 creator`; header `Cpfs-Head` = seq mới nhất. Mỗi lần tạo/xóa là một mục, không gộp |
| `DELETE /v1/o/{name}` + `Cpfs-Sha256` | `204`; digest khác → `409`; không phải người tạo hay gốc tin cậy → `403`; `trust/…` không bao giờ xóa được |
| `POST /v1/join/{invite}` + `Cpfs-Join-Token` (64 hex) | Ghi đúng một `join/{invite}/request` ≤ 64 KiB khi SHA-256 của token khớp vé `join/{invite}/ticket` (32 byte digest + 8 byte hạn, ms) còn hạn mà một thành viên đã đăng; request thuộc về người mời; lần thứ hai → `409`; mọi từ chối khác đều là `401` |
| `GET /v1/health` | `200`, không lộ gì ngoài phiên bản giao thức |

## CH4. Depot

- Nghe **chỉ** `127.0.0.1:<port>`; `cloudflared` nối vào. Cấu hình: thư mục gốc, cổng, khóa gốc tin cậy được ghim, giới hạn.
- **Thành viên:** đọc `trust/tl-<n>` mới nhất, kiểm chuỗi bằng `identity-crypto` (`TrustState::restore` với khóa ghim); chỉ thành viên trong danh sách hiện hành mới đọc/ghi. Thu hồi có hiệu lực ngay khi có danh sách mới.
- **Chống phát lại:** `|ts − giờ depot| ≤ 10 phút`; nonce đã thấy trong cửa sổ bị từ chối (bảng nonce có hạn).
- **Giới hạn:** object nhỏ 4 MiB, object lớn ≤ 64 GiB, ≤ 16 phiên mở mỗi thiết bị, ≤ 50 request/s mỗi thiết bị (burst 100); từ chối ghi (`507`) khi tổng dung lượng vượt `max_bytes`.
- **Lưu trữ (chốt 2026-10-15, D22):** mọi thứ trong **một file SQLite** `depot.db` ở thư mục dữ liệu của depot (WAL, `synchronous=FULL`, `auto_vacuum=INCREMENTAL`, một writer; như ADR-008): object được chia thành khối ≤ 4 MiB trong bảng `chunks`, phiên upload giữ khối của nó cho tới khi commit, commit là một transaction đổi chủ khối. Lý do: depot không phải xóa hay đổi tên file nào, nên không cần lớp path của Windows (chưa có); commit nguyên tử; sao lưu là chép một file. Giới hạn tổng dung lượng bằng cấu hình `max_bytes` (thay cho kiểm dung lượng ổ còn trống, cần API riêng từng nền tảng).
- Log `info`: phương thức, mã trạng thái, kích thước, thời gian, 8 ký tự đầu của DeviceId; không có tên object đầy đủ, token hay nội dung.

## CH5. Sau review bảo mật H6 (2026-10-15)

`security-auditor`: 0 Critical, 2 High, 6 Medium, khoảng 11 Low; đã sửa tất cả trừ M6 (ghi dưới), mỗi bản sửa có test và ca đối chứng.
- **Kiểm header trước khi đọc body:** chữ ký đủ dạng, trong cửa sổ thời gian, của thiết bị đang là thành viên; không đạt → `401` ngay, depot không đọc hay băm byte nào. `Content-Length` vượt giới hạn route → `413` trước khi đọc. Hạn đọc body `30 s + size / 256 KiB/s`; tối đa 64 kết nối, 64 MiB body trong bộ nhớ cùng lúc; băm ngoài luồng async.
- **Vùng tên theo người ghi:** `dev/<DeviceId>/…` chỉ thiết bị đó; `hub/…` và `trust/…` chỉ gốc tin cậy; `join/<invite>/ticket` mọi thành viên; mọi tên khác `403`. Bố cục ADR-004 §4 phải đặt object vào các vùng này.
- **Vé join:** hạn ≤ 7 ngày, ≤ 8 vé mỗi thành viên, chỉ có hiệu lực khi người tạo vé còn là thành viên; hạn mức riêng cho mỗi vé (5 lần) và chung cho mọi lần join.
- **Quota tính cả metadata:** mỗi object 1 KiB, mỗi tombstone 256 B, mỗi mục feed và mỗi dòng khối 128 B. Chunk không phải chunk cuối phải ≥ 256 KiB.
- **Đọc theo Range** chỉ quét các dòng khối giao với khoảng đọc; độ dài khoảng không tràn số; bản release bật `overflow-checks`.
- **Commit** dùng hash chạy theo từng phiên, không đọc lại object dưới khóa (sau khi khởi động lại mới phải băm lại một lần).
- **Khác:** chữ ký đúng mới trừ hạn mức rồi mới ghi nonce; hạn mức chung toàn depot; nonce quên theo mốc giờ lớn nhất từng thấy (đồng hồ lùi không mở lại cửa sổ); gửi lại y hệt (trust list, join) → `200`; request quá giờ → `408` (client coi là lỗi mạng, thử lại); phiên của thiết bị bị thu hồi bị xóa cùng byte; bảo trì mỗi 10 phút; `trust/` không xóa được kể cả trong store; `LocalDepot` chỉ còn cho test; `#` trong giá trị cấu hình được giữ; mỗi request một dòng log (route, status, cỡ, thời gian, 8 ký tự DeviceId, không có tên object).
- **M6 → H7 (xong):** depot có khóa Ed25519 riêng (`depot.key` trong thư mục dữ liệu, tạo một lần bằng `create_new`, quyền 0600 trên Unix, in khóa công khai khi khởi động). Mọi phản hồi cho request có `Cpfs-Auth` mang header `cpfs-reply`: chữ ký trên host, **nonce của request**, status, các header `cpfs-seq/session/offset/head/sha256/size/error` theo thứ tự, digest body (`proto::ReplySigned`). Client ghim khóa depot qua trait `Verifier` và không tin phản hồi không ký hay ký sai (`Malformed`); riêng 502/503/504/530 không chữ ký là lỗi biên Cloudflare (`Unavailable`). Bên kết thúc TLS không giả được, cũng không phát lại được phản hồi cũ.

## Kiểm

- Contract suite generic trên trait kênh: chạy trên depot trong bộ nhớ, trên depot thật qua HTTP loopback, và trên depot qua proxy CONNECT + TLS cục bộ (CA test sinh lúc chạy).
- Bảo mật: chữ ký sai/thiếu/hết hạn/phát lại → 401; thiết bị bị thu hồi → 403; path traversal trong tên → từ chối trước khi chạm đĩa; dung lượng sàn → 507; mất phản hồi sau commit → gửi lại nhận `200` idempotent.
- Đường thật (quick tunnel → depot, qua proxy công ty): chỉ đọc, khi chủ dự án đã dựng tunnel.

## Task

| Task | Acceptance (tối đa 3) | Files |
|---|---|---|
| H0 — Dọn Drive/Oracle (xong) | Còn `net` + `pace` + `ChannelError`; 20 test qua; chính sách và selftest theo tên mới | crates/channel/** |
| H1 — Kiểu giao thức (xong) | `ObjectName` từ chối mọi tên ngoài CH2 (property, không panic); chuỗi ký tất định; TSV khứ hồi | src/proto.rs, tests/proto.rs |
| H2 — Trait + depot trong bộ nhớ (xong) | Contract suite CH3 qua trên bản trong bộ nhớ, kể cả mất phản hồi sau commit | src/lib.rs, src/memory.rs, tests/contract.rs |
| H3 — Lưu trữ depot (xong) | Khối trong SQLite; crash giữa commit không để object dở; feed bền | crates/depot/src/store.rs |
| H4 — Server depot + xác thực (xong) | Mọi ca bảo mật ở "Kiểm"; chỉ nghe loopback | crates/depot/src/{server,auth}.rs |
| H5 — Client HTTP (xong) | Contract suite qua trên depot thật, qua loopback và qua proxy + TLS cục bộ | src/client.rs, tests/client.rs |
| H6 — Review và thử thật | `security-auditor` không còn Critical/High (xong: 2 High + 6 Medium + Low đã sửa, trừ M6); quick tunnel đọc được từ máy công ty | — |
| H7 — Phản hồi có chữ ký (xong) | Depot ký phản hồi bằng khóa riêng được ghim trên thiết bị (phủ nonce của request, status, header `cpfs-*`, digest body); client từ chối phản hồi không ký hay ký sai | depot: src/server.rs; channel: src/client.rs |
