# ADR-002: Topology — Google Drive làm kênh trung chuyển, mỗi sync item có một hub

## Status

**Một phần bị thay bởi [ADR-009](ADR-009-home-depot-channel.md) (D42, 2026-10-15):** kênh vận chuyển giờ là depot trên máy Windows ở nhà qua Cloudflare Tunnel, không còn Google Drive. Phần còn áp dụng được nêu ở ADR-009 §7; mọi chỗ "Drive" dưới đây đọc là "depot", trừ các dữ kiện riêng của Drive API.

**Proposed.** Chờ chủ dự án duyệt (G1.5).

Prompt mẫu ở HANDOFF còn mô tả "relay Oracle + data plane máy↔máy + failover relay". D13 đã thay relay bằng Google Drive và ghi rõ "Topology chốt ở ADR-002", nên ADR này thiết kế cho Drive.

## Date

2026-10-02

## Context

**Từ DECISIONS:**
- **D13.** Kênh trao đổi là Google Drive cá nhân (còn trống 5 TB), theo kiểu store-and-forward cho cả dữ liệu lẫn thông điệp. Polling, không có server nào phải vận hành. Mọi thứ được mã hóa đầu-cuối (A1).
- **D5'.** Ubuntu là hub logic: giữ index chuẩn và phân xử. Dữ liệu đi thẳng giữa hai máy cần trao đổi, không vòng qua Ubuntu.
- **A4.** Khi Ubuntu offline, Windows ↔ Android tạm dừng và xếp hàng (MVP).
- **D9, D16.** Browse đọc snapshot. Tải lẻ thì xếp hàng. Root được browse do chính máy đó cấu hình.
- **D8.** Music ~10 GB phải có ở cả 3 máy.
- **D17.** Máy Ubuntu luôn ở sau proxy, dùng proxy cố định, không bao giờ thử kết nối thẳng.

**Dữ kiện đã đo** ([05](../discovery/05-drive-channel.md)):
- Dữ liệu tạo bằng scope `drive.file` dùng chung được giữa các OAuth client của cùng một project. Máy kia thấy thay đổi khoảng 3–5 s sau khi ghi.
- Device flow không xin được `drive.appdata`.
- Push notification cần webhook đi vào, nên máy sau proxy chỉ dùng được polling.
- Upload đo được 48–115 Mbit/s, download 70–223 Mbit/s qua proxy.
- App OAuth để ở chế độ Testing thì token hết hạn sau 7 ngày (R12).
- File tạo bằng `drive.file` hiện ra trong My Drive, nên người dùng có thể xóa nhầm (R13).

**Phụ thuộc vào V10:** "item chỉ có Windows ↔ Android thì không chạm tới Ubuntu" (S-OQ2).

## Decision

### 1. Kênh truyền

- Chỉ dùng Google Drive API v3 qua HTTPS. Ubuntu đi qua proxy khai báo trong config (D17). Windows và Android đi thẳng.
- Không có server nào khác: không relay, không VPS, không webhook.
- **Scope duy nhất là `drive.file`.**
  - Mọi object của app nằm dưới **một thư mục gốc**, tên `CPFS — không sửa thủ công`, kèm mô tả giải thích (giảm rủi ro R13).
  - **Chỉ gốc tin cậy (Ubuntu) tạo thư mục gốc.** Máy khác biết ID của nó qua lời mời ghép (ADR-005 §3). Nhờ vậy không thể có hai cây thư mục cùng lúc (ADR-004 §4).
  - App không bao giờ thấy file sẵn có của chủ dự án.
  - Không dùng `appDataFolder`, vì device flow không xin được scope này và việc dùng chung giữa các client chưa xác minh được. Có thể xem lại sau.

### 2. Vai trò của từng máy

| Vai trò | Ai giữ | Việc |
|---|---|---|
| **Thành viên** | Mọi máy trong một sync item | Quét đĩa; gửi đề xuất; áp dụng log; upload và tải blob |
| **Hub của một item** | **Thành viên có ưu tiên cao nhất**: Ubuntu khi Ubuntu có trong item; với item chỉ gồm Windows + Android thì là Windows. *Cần duyệt (Q1)*. Hub được chỉ định bằng event `config` trong log của item, kèm số nhiệm kỳ (`term`). Đổi hub chỉ xảy ra qua một sự kiện do **hub hiện tại** ghi (ADR-004 §6) | Đọc inbox, phân xử (ADR-003), ghi log, ghi checkpoint, dọn object cũ trên Drive |
| **Gốc tin cậy** | Ubuntu | Ký danh sách thiết bị tin cậy (ADR-005) |

Hệ quả của cách chọn hub ở Q1:
- **Mọi hub đều là thành viên của item mình phân xử.** Hub đọc được tên file, nên tự tính được tên bản conflict và tự phát hiện trùng tên.
- Ubuntu là hub của **mọi** item có Ubuntu tham gia, đúng tinh thần D5'.
- Item Windows ↔ Android **không chạm tới Ubuntu**, kể cả metadata, nên V10 thỏa một cách tự nhiên.
- Với item 3 máy, Ubuntu vắng thì Windows ↔ Android dừng, đúng A4.
- Item Windows ↔ Android vẫn chạy khi Ubuntu vắng. Điều này tốt hơn A4, nhưng là một thay đổi so với A4, nên phải được duyệt.

### 3. Data plane: blob đi máy → Drive → máy

- Máy có nội dung mới upload blob đã mã hóa lên Drive. Máy cần thì tải về. Không vòng qua Ubuntu (D5').
- **Drive luôn giữ blob của bản hiện tại của mọi file**, giống một bản sao đã mã hóa. *Cần duyệt (Q2)*.
  - Blob của bản cũ bị xóa khi mọi thành viên đã áp dụng sự kiện thay thế nó, và không còn bản conflict nào cần lấy từ nó.
  - Nhờ vậy:
    - bản conflict luôn có nguồn để lấy (ADR-003 §6);
    - máy mới tham gia, hay máy cài lại app, tải được về mà không cần máy nguồn đang bật. Điều này quan trọng với Android, vốn chỉ chạy từng lúc;
    - dựng lại được khi thư mục trên Drive bị hỏng (V19).
  - Cái giá: dung lượng Drive dùng gần bằng tổng dung lượng các sync item (Music ~10 GB cộng tài liệu), nhỏ so với 5 TB còn trống.

### 4. Control plane: inbox, log và checkpoint trên Drive

- Thành viên ghi **batch đề xuất** vào inbox của item. Mỗi object chỉ ghi một lần, có ký và mã hóa.
- Hub đọc inbox, phân xử, rồi ghi **segment log**. Thành viên đọc segment theo thứ tự.
- Hub ghi **checkpoint** định kỳ: toàn bộ trạng thái chuẩn cùng tombstone tại một `seq`. Có checkpoint thì máy mới tham gia, hay máy mất index, không phải đọc lại từ đầu, và log cũ dọn được.
- Bố cục thư mục, định dạng object, cách đặt tên và idempotency nằm ở ADR-004 và [PROTOCOL.md](../protocol/PROTOCOL.md).

### 5. Chu kỳ polling và độ trễ dự kiến

| Máy | Chu kỳ `changes.list` |
|---|---|
| Hub (Ubuntu, hoặc Windows với item W↔A) | 10 s |
| Thành viên desktop | 15 s |
| Android | Mỗi lượt WorkManager (≥ 15 phút); ngay khi mở app; mỗi 15 s khi app đang ở foreground |

**Ước tính trường hợp xấu cho desktop ↔ desktop**, từ lúc file được ghi xong tới lúc có mặt ở máy kia:

| Bước | Thời gian |
|---|---|
| Phát hiện thay đổi | ≤ 5 s |
| Upload blob và batch | ~2–4 s |
| Drive hiện thay đổi | ~3–5 s |
| Hub poll | ≤ 10 s |
| Ghi segment | ~2 s |
| Drive hiện thay đổi | ~3–5 s |
| Máy đích poll | ≤ 15 s |
| Tải về | vài giây |
| **Tổng** | **≈ 45–50 s** |

Kết quả nằm trong mục tiêu 60 s của A3, nhưng biên không nhiều. Bước đo đầu tiên của S0 là kiểm con số này. Hạn mức: với các chu kỳ trên, cả hệ thống gọi `changes.list` khoảng 10–15 lần mỗi phút, rất nhỏ so với 325 000 unit/phút (N2, chi phí `changes.list` chưa xác minh).

### 6. Browse (D9, D16)

- Mỗi máy định kỳ đẩy lên Drive **snapshot đã mã hóa** của các root mà **chính nó** cho phép browse. Snapshot có ghi thời điểm, để máy kia hiện "cập nhật lúc …".
- **Tải lẻ:**
  1. Máy A ghi một yêu cầu.
  2. Ở lượt chạy kế tiếp, máy B kiểm path (I6, chỉ trong root được phép), rồi upload blob.
  3. Máy A tải về, vào thư mục tải xuống của A. Thư mục này không phải root của sync item.
- **Tạo sync item từ cây của máy khác:**
  1. Máy A tạo một **lời mời**.
  2. Máy B hiện lời mời đó, và người dùng phải **xác nhận ngay trên máy B**. Lý do: D9 viết "chỉ cấu hình được ngay trên máy đó", mà một sync item sẽ cho phép ghi vào thư mục của B. *Cần duyệt (Q3)*.
  3. Item mới bắt đầu bằng lần sync đầu theo ADR-003 §11: thư mục của B là nguồn, thư mục mới trên A nhận về.

### 7. Mạng và đăng nhập

- **Endpoint:** `oauth2.googleapis.com`, `www.googleapis.com` (Drive API và upload), `accounts.google.com` (trang đồng ý OAuth trong trình duyệt). Tất cả đều qua CONNECT cổng 443 (01 §2, 05 §1).
- **OAuth trên desktop:** kiểu "installed app", redirect về loopback `127.0.0.1`, có PKCE (05 dữ kiện 7). Ubuntu có trình duyệt GNOME. Device flow, vốn xin được `drive.file`, là phương án dự phòng.
- **OAuth trên Android:** Google Identity Services, xác minh cụ thể ở SPEC-android-app.
- App phải chuyển sang **In production** trước Phase 3 (R12): cần có trang chủ và privacy policy.

### 8. Khi có sự cố

| Sự cố | Hành vi |
|---|---|
| Hub offline | Thành viên vẫn quét và ghi đề xuất vào inbox (xếp hàng sẵn trên Drive), nhưng không có gì mới được áp dụng (A4, V12) |
| Drive hay mạng lỗi | Retry kèm backoff (ADR-004) |
| Token hỏng | Item chuyển `NeedsUser` (V18) |
| Object trên Drive bị xóa từ ngoài (R13) | Không máy nào xóa file cục bộ vì chuyện đó (I9). Dựng lại theo V19 |
| Hub hỏng hẳn (mất đĩa) | Chuyển hub bằng tay theo runbook: gốc tin cậy ký một `config` "tiếp quản" cho hub mới, với `term` mới (ADR-004 §6). Hub mới dựng lại từ checkpoint và log trên Drive. Không có failover tự động, để tránh hai hub cùng ghi |
| Hub chạy với state cũ (khôi phục từ backup, mất index) | Trước mỗi lần đăng, hub kiểm head trên Drive. Thấy segment mới hơn thì dừng và dựng lại (`hub.stale_head`, ADR-004 §6) |

## Alternatives Considered

### A. Ubuntu làm hub cho mọi item, kể cả item không có Ubuntu ("hub mù")
Đây là cách đọc sát chữ của A4.
- Với item Windows ↔ Android, Ubuntu phân xử mà không giải mã được tên hay nội dung (để thỏa V10).
- **Nhược:**
  - Hub phải phát hiện trùng tên qua tag HMAC do thành viên gửi lên.
  - Hub không tự đặt tên bản conflict được, nên phải có thêm một vòng thành viên báo tag cho entry mới.
  - Item Windows ↔ Android dừng mỗi khi Ubuntu tắt, dù Ubuntu chẳng có dữ liệu gì của item đó.
- **Bác bỏ,** nếu chủ dự án đồng ý Q1.

### B. Drive chỉ trung chuyển tạm thời (xóa blob khi mọi máy đích đã nhận)
- **Ưu:** Drive gần như trống.
- **Nhược:**
  - Bản conflict, máy mới tham gia, cài lại app hay dựng lại sau R13 đều cần **máy nguồn đang bật** để upload lại.
  - Với Android chạy từng lúc thì cách này rất chậm và phức tạp.
- **Bác bỏ,** nếu chủ dự án đồng ý Q2.

### C. `appDataFolder` thay cho thư mục trong My Drive
- **Ưu:** ẩn khỏi người dùng, nên tránh được R13.
- **Nhược:** device flow không xin được scope này, và việc dùng chung giữa các client chưa xác minh được (05).
- **Để sau.** Đổi chỗ lưu là thay đổi bố cục, có migration.

### D. Push notification hay long polling
- **Bác bỏ:** push cần webhook HTTPS đi vào, không làm được sau proxy. Drive không có long polling.

### E. Kết nối trực tiếp qua LAN giữa Windows và Android
- **Để phase sau** (A5).

### F. Relay Oracle
- **Không còn áp dụng** (D13 thay D7).

## Consequences

**Tốt:**
- Không có server nào phải vận hành. Mọi kết nối từ Ubuntu là HTTPS đi ra qua proxy chính thức (F9).
- Máy nào bật cũng lấy được bản hiện tại từ Drive mà không cần máy nguồn.
- Mỗi item có đúng một nơi phân xử.

**Phải chấp nhận:**
- Độ trễ bị chặn dưới bởi chu kỳ polling. Desktop ước tính khoảng 45–50 s, phải đo ở S0.
- Hub là điểm hỏng duy nhất của item. Có runbook chuyển hub bằng tay.
- Thư mục của app hiện trong My Drive (R13). Giảm thiểu bằng tên, mô tả, và cơ chế V19.
- Dung lượng Drive dùng gần bằng tổng các sync item.

## Cần chủ dự án quyết

| ID | Câu hỏi | Khuyến nghị | Ảnh hưởng tới DECISIONS |
|---|---|---|---|
| **Q1** | Hub của một item là thành viên có ưu tiên cao nhất (item W↔A thì Windows làm hub) | **Đồng ý** | Làm rõ D5' và trả lời S-OQ2. Thay đổi A4 cho riêng item W↔A |
| Q2 | Drive giữ blob của bản hiện tại của mọi file | **Đồng ý** | Làm rõ D13 ("kênh trung chuyển") |
| Q3 | Tạo sync item từ cây của máy khác cần xác nhận trên máy đó | **Đồng ý** | Làm rõ D9 |
| Q4 | Chu kỳ polling: 10 s (hub), 15 s (desktop), Android như mục 5 | **Đồng ý**, sau đó chỉnh theo số đo ở S0 | — |

## Liên quan

D5', D8, D9, D13, D16, D17, A1–A4, R12, R13 · SPEC.md F7–F9, V10, V12, V19 · ADR-003, ADR-004, ADR-005 · [05-drive-channel](../discovery/05-drive-channel.md).
