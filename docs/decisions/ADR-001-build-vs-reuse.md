# ADR-001: Tự build thay vì dùng Syncthing, rclone hay Unison

## Status

**Proposed.** Chờ chủ dự án duyệt (G1.5).

Quyết định gốc là D2, do chủ dự án chọn ngày 2026-10-01. ADR này ghi lại lý do, các phương án đã cân nhắc, và những gì học được từ prior art, để các phiên sau không phải bàn lại.

## Date

2026-10-02

## Context

**Yêu cầu của chủ dự án** (DECISIONS):
- Đồng bộ 3 máy (D1).
- Luật ưu tiên Ubuntu > Windows > Android, **chỉ** khi có xung đột thật, và giữ lại bản thua (D3).
- Xóa thì vào thùng rác native của từng nền tảng (D4).
- Xem cây thư mục của máy khác, tải lẻ, tạo sync item từ cây (D9).
- Máy Ubuntu chỉ đi ra qua proxy công ty, không lách (D6, D17).
- Kênh trao đổi là Google Drive cá nhân (D13). Mã hóa đầu-cuối (A1).

**Ràng buộc mạng đã đo** ([01](../discovery/01-proxy-findings.md)):
- Mọi kết nối phải đi qua `HTTP CONNECT`, và chỉ tới cổng 443/8080/8443.
- Không có UDP, không nhận được kết nối vào.
- Cổng 22000 và 22067 của Syncthing bị chặn. Cổng 7844 của Cloudflare Tunnel cũng bị chặn.

**D2** (2026-10-01): "Tự build app riêng (agent + relay + UI)… Được dùng thư viện, nhưng logic sync, ưu tiên và browse là của mình."

**Nghiên cứu prior art:** một subagent đọc tài liệu chính thức và mã nguồn của ba công cụ ngày 2026-10-02 (Syncthing v2.1, src `05b6704`; rclone bisync, docs cập nhật 2026-09-04; Unison manual v2.54.0). Ký hiệu [S] là nguồn từ issue tracker hay forum.

## Decision

**Tự build** một core Rust dùng chung cho agent desktop và app Android (D10). Logic sync, luật ưu tiên, thùng rác và browse là code của dự án. Dự án dùng thư viện đã được kiểm chứng cho các phần không phải lõi: HTTP, TLS, mã hóa, SQLite, thùng rác desktop, Unicode.

**Học từ prior art, không chép code.**

### Nên học

| # | Bài học | Prior art | Áp dụng ở |
|---|---|---|---|
| 1 | Phát hiện xung đột bằng cách so với trạng thái sync lần cuối, không so đồng hồ. Unison còn khuyên dùng **mô hình hub và nan hoa** khi có hơn hai máy | Unison: archive, "What is a Conflict?", "Using Unison to Synchronize More Than Two Machines"; rclone bisync: so với listing của lần chạy trước | `base` và hub (ADR-002, ADR-003 §1) |
| 2 | Nội dung giống nhau thì không phải xung đột | Syncthing ([syncing](https://docs.syncthing.net/users/syncing.html#conflicting-changes)); Unison (Reconciliation) | `create.duplicate`, nối khi tham gia (ADR-003 §5.2, §11) |
| 3 | Bản thua thành một file thường mang tên đánh dấu, phần đuôi để cuối | Syncthing `.sync-conflict-<date>-<time>-<id>.<ext>`; rclone `--suffix-keep-extension` | D3, ADR-003 §6 |
| 4 | Xóa thư mục chỉ là xóa những entry đã biết và chưa đổi. Gặp file lạ, file đã đổi, hay file bị ignore thì giữ thư mục lại | Syncthing ([folder_sendrecv.go](https://github.com/syncthing/syncthing/blob/05b6704ef5080b8013c690b83b831d0dbedca5a0/lib/model/folder_sendrecv.go#L2003-L2103): "scheduling scan") | ADR-003 §5.1, §8 |
| 5 | Marker có nội dung (không để rỗng) trong thư mục gốc. Marker mất thì dừng, không hiểu là "mọi thứ đã bị xóa". FAQ của Syncthing nói app dọn rác xóa marker rỗng "particularly often on Android" | Syncthing `.stfolder` ([FAQ](https://docs.syncthing.net/users/faq.html#i-am-seeing-the-error-message-folder-marker-missing-what-do-i-do)) | `.cpfs-root` chứa ID item, I9 |
| 6 | Chặn khi một lần chạy sẽ xóa quá nhiều file, khi root bỗng rỗng, hay khi **mọi** file bỗng đều "thay đổi" | rclone bisync `--max-delete` (mặc định 50%), "Cannot sync to an empty directory", kiểm tra all-files-changed ([bisync](https://rclone.org/bisync/#max-delete)); Unison `confirmbigdel` | S-OQ6, ADR-003 §10 |
| 7 | Kiểm lại file ngay trước bước phá hủy: file đổi cục bộ thì không xóa | Syncthing ("modified but not rescanned"); Unison (kiểm an toàn trước khi lan đi) | ADR-003 §7, §8 |
| 8 | Ghi file tạm rồi đổi tên, không ghi tại chỗ. rclone tự cảnh báo rằng `--inplace` có thể lan bản hỏng | Syncthing; rclone ([concurrent modifications](https://rclone.org/bisync/#concurrent-modifications)) | ADR-006 luật 6 |
| 9 | Hai tên trùng khi bỏ qua hoa/thường thì **không** sync và báo cáo. Không đoán bản nào thắng | Syncthing `caseSensitiveFS` ([docs](https://docs.syncthing.net/advanced/folder-caseSensitiveFS.html)); Unison `ignorecase` | ADR-006, ADR-003 §5.2 |
| 10 | Nhận diện đổi tên chỉ là tối ưu. Hành vi phải đúng ngay cả khi coi đó là xóa + tạo | Syncthing (đổi tên đi qua đường xóa + tạo); Unison `moves-experimental` | ADR-003 §10 |

### Nên tránh

| # | Điều cần tránh | Prior art | Cách dự án tránh |
|---|---|---|---|
| 1 | Chọn bản thắng theo mtime | Syncthing: "the newer mtime wins", hòa thì phân xử theo ID thiết bị | Luật ưu tiên máy (D3), không dùng đồng hồ (R11) |
| 2 | Tự xóa bản conflict cũ | Syncthing `maxConflicts` (mặc định 10) xóa bản cũ | Không bao giờ tự xóa bản conflict (I2) |
| 3 | Quên tombstone sau một thời gian | Syncthing v2 quên lệnh xóa sau 6 tháng ([v2.0.0](https://github.com/syncthing/syncthing/releases/tag/v2.0.0)). Suy luận: máy offline lâu hơn sẽ làm file đã xóa sống lại | Giữ tombstone vô thời hạn (ADR-003 §9) |
| 4 | Đặt lại bộ đếm sau khi mất index | [S] Syncthing #3876: xóa rồi thêm lại folder làm file cũ của máy khác đè lên file mới, mà không sinh xung đột | Không còn counter liền mạch. Khi khởi động, mọi máy đối chiếu các con số của mình với Drive (ADR-004 §6, §8) |
| 5 | Coi lỗi quyền truy cập là lệnh xóa | [S] Syncthing #4573 (đã sửa năm 2018) | I9 |
| 6 | Xóa một biến thể hoa/thường thì mất luôn cả hai | [S] Syncthing #2907 (thư mục trên Windows) | Không gian tên chuẩn không có hai tên trùng khóa (ADR-003 §5.2) |
| 7 | Đổi tên thư mục làm file bị ignore bên trong bị xóa ở máy kia | Unison ("Caveats and Shortcomings") | Đổi tên là sự kiện `move` trên entry thư mục. Máy nhận đổi tên cả thư mục, nên file bị ignore đi theo |
| 8 | Đổi tên thư mục = xóa hết rồi chép lại hết | rclone bisync (mặc định) | Đổi tên là metadata, không truyền lại (V8) |

## Alternatives Considered

### A. Syncthing (kèm Syncthing-Fork trên Android)
- **Ưu:** trưởng thành, có app Android, có version vector, có conflict copy, có marker thư mục.
- **Nhược đối với dự án này:**
  - **Mạng.** Không đi qua proxy một cách tự nhiên: cổng 22000 và relay mặc định 22067 đều bị chặn. Chỉ còn relay công khai trên cổng 443 (01 §3), tức là phụ thuộc hạ tầng của bên thứ ba.
  - **Xung đột.** Bản thắng được chọn theo mtime, không theo ưu tiên máy như D3.
  - **Thùng rác.** Không có thùng rác native (D4). Versioning tắt mặc định, và thùng rác của nó thay thế mục cũ cùng tên.
  - **Browse.** Không có browse máy khác hay tải lẻ (D9).
- **Bác bỏ** theo D2.

### B. rclone bisync, với Google Drive làm điểm giữa (kèm rclone crypt)
Đây là đối thủ gần nhất với kiến trúc hiện tại: Drive làm hub lưu trữ, và mỗi máy bisync với Drive.
- **Ưu:** đi qua proxy dễ (HTTPS tới Google). rclone crypt mã hóa cả tên file. Có `--max-delete` và `--check-access`.
- **Nhược:**
  - bisync làm việc theo từng cặp và chạy theo lịch. Không có trọng tài chung cho 3 máy.
  - Luật xung đột chọn theo `newer/older/larger/smaller/path1/path2`, không theo ưu tiên máy (D3).
  - Không có thùng rác native, chỉ có `--backup-dir`.
  - Không có app Android chạy nền đúng cách.
  - Không có browse.
  - Còn lỗi mở liên quan tới mất dữ liệu: [S] #9939, một lệnh xóa một phía bị âm thầm đảo ngược.
- **Bác bỏ** theo D2.

### C. Unison
- **Ưu:** mô hình xung đột rõ ràng; có `prefer`, `ignorecase`, `confirmbigdel`, `mountpoint`.
- **Nhược:**
  - Cần kết nối giữa hai máy (ssh hoặc socket). Máy Ubuntu không nhận kết nối vào được.
  - Không có Android.
  - Làm việc theo từng cặp.
- **Bác bỏ.**

### D. Ghép công cụ có sẵn (vd rclone mount cộng một script)
- **Bác bỏ:** không đáp ứng được D3, D4 và D9 mà không phải viết lại phần lõi.

## Consequences

**Tốt:**
- Thỏa đúng D3, D4, D9, D13 và D17.
- Kiểm soát hoàn toàn đường đi qua proxy.
- Tránh được các lỗi đã biết của prior art ngay từ thiết kế (bảng "Nên tránh").

**Phải chấp nhận:**
- Phải tự viết và tự kiểm phần dễ sai nhất: logic sync. Vì vậy SPEC.md đặt yêu cầu test rất nặng (I1–I9, sim-harness, failpoint).
- Phải tự bảo trì lâu dài.

**Theo D2:** áp dụng đủ vòng đời TDD → review → deploy.

## Cần chủ dự án quyết

Không có quyết định mới; D2 đã chốt. Các câu hỏi rút ra từ prior art (sửa vs xóa, ngưỡng xóa hàng loạt, thời gian giữ tombstone) nằm ở ADR-003.

## Liên quan

D1–D4, D6, D9, D10, D13, D17, A1 · [01](../discovery/01-proxy-findings.md) · ADR-002, ADR-003, ADR-006.
