# ADR-009: Kênh trung chuyển là "depot" trên máy Windows ở nhà, mở ra Internet qua Cloudflare Tunnel

## Status

**Accepted** (D42, chủ dự án chọn 2026-10-15). Thay phần vận chuyển của ADR-002 §1 và ADR-004 §1, cùng các dữ kiện riêng của Google Drive (G1–Gn) trong ADR-004. Các phần còn lại của ADR-002/ADR-004 vẫn áp dụng, với "Drive" đọc là "depot" (mục 7).

## Date

2026-10-15

## Context

- Gói Google 5 TB của D13 không còn; tài khoản Google đã hết chỗ. Chủ dự án không muốn trả phí lúc này.
- Không có dịch vụ đáng tin nào cho miễn phí hàng trăm GB. Oracle Always Free (khoảng 150 GB dùng được) đã từ chối đăng ký (R2, 2026-10-02).
- Máy Windows ở nhà có ổ đĩa lớn và là một đầu của cặp ưu tiên Ubuntu ↔ Windows (D36).
- Máy Ubuntu ở công ty chỉ đi ra được bằng `CONNECT` tới cổng 443/8080/8443 qua proxy chính thức, không nhận kết nối vào (01-proxy-findings). Nhà mạng gia đình thường dùng CGNAT, nên mở cổng vào máy ở nhà không chắc làm được, và cũng không nên.

## Decision

### 1. Topology

```
Ubuntu (công ty) ─HTTPS─► proxy công ty ─CONNECT :443─► Cloudflare ─► cloudflared (Windows) ─► depot 127.0.0.1
Android (4G/Wi-Fi) ─HTTPS──────────────────────────────► Cloudflare ─► cloudflared (Windows) ─► depot 127.0.0.1
Windows agent ─HTTP────────────────────────────────────────────────────────────────────────► depot 127.0.0.1
```

- **`depot`** là một binary Rust của dự án, chạy trên máy Windows dưới user thường, chỉ nghe `127.0.0.1`. Nó là kho object, **không** phân xử: Ubuntu vẫn là hub logic (D5').
- **`cloudflared`** (named tunnel, tên miền của chủ dự án) chạy cùng máy, tự mở kết nối **đi ra** tới Cloudflare. Router ở nhà không mở cổng nào.
- Phía công ty chỉ có các request HTTPS bình thường qua proxy chính thức tới **một tên miền** (`depot.<tên miền>`, cổng 443). Không có tunnel, VPN hay ngụy trang nào chạy trên máy công ty (CLAUDE.md). `cloudflared` chạy ở nhà, không phải để lách proxy công ty.
- Agent Windows nói chuyện với depot qua `127.0.0.1`, không ra Internet.

### 2. Bảo mật

- **Cloudflare kết thúc TLS**, nên Cloudflare thấy được request HTTP. Vì vậy mọi nội dung, tên object và metadata có nghĩa đều đã mã hóa đầu-cuối trước khi rời máy (A1, ADR-005). Depot và Cloudflare chỉ thấy ciphertext, kích thước và thời điểm.
- **Mọi request phải được ký** bằng khóa Ed25519 của thiết bị (identity-crypto). Chữ ký phủ: method, path, query, SHA-256 của body, timestamp, nonce, tên miền. Depot kiểm khóa theo danh sách thành viên trong `trust_list` mới nhất, đã ký bởi gốc tin cậy, với khóa gốc được ghim lúc cài depot. Cửa sổ thời gian ±10 phút (đồng hồ Ubuntu lệch khoảng −55 s), nonce đã dùng bị từ chối. Request không hợp lệ nhận `401` không kèm chi tiết.
- **Thu hồi có hiệu lực ngay ở depot:** thiết bị bị gỡ khỏi `trust_list` không còn đọc hay ghi được gì. Đây là điểm mạnh hơn Drive, nơi refresh token của bất kỳ máy nào cũng có toàn quyền (ADR-005 §1).
- **Ghép thiết bị mới:** máy chưa là thành viên chỉ được ghi đúng một object vào vùng `join/`, kèm một token suy ra một chiều từ khóa lời mời (`HKDF(k_inv, "cpfs/depot-join")`). Depot chỉ biết SHA-256 của token, lấy từ lời mời mà một thành viên đã đăng. Token bị lộ chỉ cho phép ghi thêm một `join_request` mà máy mời vẫn kiểm HMAC như cũ (ADR-005).
- **Chống làm đầy đĩa:** giới hạn kích thước object, phiên upload và tổng dung lượng; từ chối ghi khi ổ còn dưới ngưỡng trống cấu hình; giới hạn tần suất theo thiết bị.
- Depot chỉ ghi vào **một file SQLite** trong thư mục dữ liệu do chủ dự án chọn; không xóa, không đổi tên file nào trên đĩa.

### 3. Nguyên thủy của depot

Depot làm được những việc Drive không làm được (ADR-004 G1, G2), nên giao thức đơn giản hơn:

| Thao tác | Ngữ nghĩa |
|---|---|
| `create` | Tạo object nhỏ **chỉ khi tên chưa có** (`If-None-Match: *`). Trùng thì `409` kèm digest của bản đang có. Thay cho `generateIds` + kiểm trùng của Drive |
| `upload` | Phiên resumable: mở phiên, gửi từng phần theo offset (≤ 16 MiB, dưới giới hạn 100 MB/request của Cloudflare), hỏi offset, `commit` với SHA-256 mong đợi; commit là nguyên tử và cũng chỉ-tạo-mới |
| `get` | Đọc cả object hoặc một `Range` |
| `list` | Liệt kê theo tiền tố, có phân trang |
| `changes` | Feed thay đổi với con trỏ do depot cấp, tăng đơn điệu; **mỗi** lần tạo hay xóa là một mục, không gộp |
| `delete` | Xóa khi digest khớp; chỉ người đã tạo object hoặc hub của item |

Mọi thao tác ghi idempotent khi gửi lại (cùng tên, cùng digest → trả kết quả cũ).

### 4. Lưu trữ trên Windows

- Mọi object, phiên upload, metadata và feed thay đổi nằm trong **một file SQLite** của depot (WAL, `synchronous=FULL`, một writer, như ADR-008); object chia thành khối ≤ 4 MiB. Depot không xóa hay đổi tên file nào, nên không cần lớp path của Windows; commit là một transaction (SPEC-channel CH4).

### 5. Sẵn sàng

- Máy Windows tắt thì các máy khác không gửi hay nhận được; chúng xếp hàng và thử lại theo backoff (ADR-004 §8). Chấp nhận theo D36.
- Về sau có thể thêm một kho phụ (S3, vd Backblaze B2) sau cùng trait kênh, khi chủ dự án muốn đồng bộ cả lúc Windows tắt.

### 6. Code

- Crate `drive-channel` đổi tên thành **`channel`**: trait kênh tổng quát, bản giả trong bộ nhớ, client HTTP tới depot. Lớp `net` (CONNECT qua proxy tường minh + rustls, HTTP/1.1 keep-alive; D27) giữ nguyên, vẫn là nơi duy nhất mở kết nối.
- Crate mới **`depot`**: server chạy trên Windows (build được trên Linux để test).
- Bỏ: client Google Drive (OAuth, REST), bản giả Drive, `publish_small` và phiên resumable kiểu Drive, các spike relay Oracle và Drive.

### 7. Phần ADR-002/ADR-004 vẫn áp dụng

Object bất biến và mỗi object một người ghi (ADR-004 §3), bố cục theo item (§4), envelope và chuỗi hash (§5), hub và nhiệm kỳ (§6), polling (§7, nay dùng `changes` của depot), idempotency (§8), ưu tiên truyền theo item (§9), dọn object (§10), phân loại lỗi (§11, theo mã HTTP của depot), version (§12). Chu kỳ polling của ADR-002 §5 giữ nguyên.

## Đã đo (2026-10-15)

- **Máy nhà:** mạng gia đình chặn QUIC (UDP 7844), nên `cloudflared` phải chạy với `--protocol http2`. Khi đó tunnel đăng ký được (`location=sin14 protocol=http2`). Máy Windows có Cloudflare WARP; không ảnh hưởng tunnel HTTP/2.
- **Máy công ty → máy nhà**, quick tunnel `*.trycloudflare.com` chạy `--hello-world`:
  - `curl` qua proxy chính thức `proxy.hcm.fpt.vn:80`: 5/5 lần HTTP 200; TLS 0,10–0,16 s; lần đầu 1,8 s, các lần sau 0,26–0,50 s.
  - Client Rust của dự án (`channel::net`, hồ sơ `CompanyProxy`, CONNECT + rustls/webpki): `200` cho 2 request trên 1 kết nối keep-alive.
- Khi tunnel không nối, Cloudflare trả `530`, lỗi 1033 (`Unavailable` ở client). Khi quick tunnel đã đóng, proxy trả `503` ngay ở CONNECT, vì tên miền không còn.

## Alternatives Considered

- **Google Drive (D13):** hết chỗ, trả phí để có thêm.
- **Backblaze B2 / Cloudflare R2 / Hetzner Storage Box:** trả phí theo dung lượng; vẫn là phương án kho phụ về sau (mục 5).
- **Oracle Always Free:** đã bị từ chối đăng ký; dung lượng khoảng 150 GB.
- **Mở cổng 443 trên router nhà:** vướng CGNAT, lộ máy nhà trực tiếp ra Internet.
- **Kho miễn phí 10–20 GB (MEGA, pCloud, Filen…):** quá nhỏ trừ khi chỉ trung chuyển, API không chắc chắn.

## Consequences

**Tốt:** miễn phí; dung lượng bằng ổ của máy Windows; nguyên thủy mạnh hơn (tạo-nếu-chưa-có, feed không gộp, xóa có kiểm); thu hồi thiết bị có hiệu lực ngay; không còn OAuth, app verification hay GitHub Pages (D31, D32 không cần nữa).

**Phải chấp nhận:**
- Máy Windows phải bật để các máy khác sync.
- Phải tự vận hành depot và `cloudflared` trên máy nhà.
- Proxy công ty có thể chặn tên miền mới: phải thử trước, chỉ đọc.
- Tên miền ổn định cần mua (khoảng 10 USD/năm); quick tunnel (`trycloudflare.com`) chỉ dùng để thử.
- Phải kiểm điều khoản của Cloudflare với lưu lượng file lớn.

## Liên quan

D5', D13 (bị thay), D36, D42 · ADR-002, ADR-004, ADR-005, ADR-008 · 01-proxy-findings
