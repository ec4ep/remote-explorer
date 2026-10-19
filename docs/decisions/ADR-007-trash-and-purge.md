# ADR-007: Thùng rác theo nền tảng và "xóa hẳn"

## Status

**Proposed.** Chờ chủ dự án duyệt (G1.5). Phần Windows còn chờ kết quả windows-probe W1–W3 (G1.2).

## Date

2026-10-02

## Context

**Từ DECISIONS:**
- **D4.** Xóa có lan truyền, nhưng mỗi máy đưa file vào thùng rác native. Có tùy chọn xóa hẳn.
- **D14.** Android dùng thùng rác do app tự quản lý, trong bộ nhớ chung. Thùng rác này không bị xóa khi gỡ app, và được khôi phục từ màn hình của app.
- **D15.** Thùng rác app giữ file 30 ngày, tính theo đồng hồ của chính điện thoại.

**Bất biến:** I2 (sync không hủy dữ liệu) và I5 (chỉ "xóa hẳn" có xác nhận mới xóa vĩnh viễn).

**Dữ kiện đo được ở spike P1.2** ([04](../discovery/04-platform-spikes.md)):

| Nền tảng | Kết quả |
|---|---|
| Ubuntu, crate `trash` 5.2.9 | Đúng spec freedesktop, kể cả trên mount khác (`$topdir/.Trash-$uid`, T1–T4, T7, T8). Restore khi đường dẫn gốc đã có file thì báo `RestoreCollision`, không ghi đè (T5) |
| Ubuntu | **Lỗi** với tên dài khoảng ≥ 246 byte, vì `.trashinfo` vượt 255 byte (T6). GLib xử lý ca này bằng cách rút ngắn tên trong thùng rác |
| Ubuntu | Đọc mã nguồn (UNVERIFIED): restore lỗi có thể để lại một **file rỗng** ở đường dẫn gốc |
| Windows | Đọc mã nguồn (UNVERIFIED, chờ W2/W3): `restore_all` có khe giữa `exists()` và `FOF_NO_UI`; `delete` dùng `FOF_WANTNUKEWARNING`, nên có thể xóa hẳn khi không đưa được vào Recycle Bin |
| Android (ColorOS 16) | Không có thùng rác hệ thống cho file không phải media. `createTrashRequest` từ chối file `.txt`. File bị đánh dấu `IS_TRASHED` không hiện ở đâu trong giao diện |

## Decision

### 1. Cơ chế theo nền tảng

| Máy | Cơ chế | Khi cơ chế native thất bại |
|---|---|---|
| **Ubuntu** | freedesktop Trash qua crate `trash`, bọc thêm một lớp | Tên quá dài: app tự cài phần nhỏ của spec freedesktop cho đúng file đó, tức phương án (a) ở 04 §1. File được lưu dưới một tên rút ngắn (`truncate_name` ≤ 200 byte, cộng hậu tố duy nhất), trong cùng thư mục thùng rác mà crate sẽ dùng. `.trashinfo` ghi `Path=` đầy đủ (percent-encoded) và `DeletionDate=`. Phải kiểm tương thích bằng `gio list trash://` (như T8). Lỗi khác: **giữ nguyên file**, báo cáo, dừng entry đó |
| **Windows** | Recycle Bin của đúng user, vì agent là process của user (B4). Dùng crate `trash` hay gọi thẳng `IFileOperation` với `FOFX_RECYCLEONDELETE`: chốt sau W1–W3 | Không đưa được vào Recycle Bin (path quá dài, file lớn hơn dung lượng Recycle Bin, ổ không có Recycle Bin): **không xóa**. Chuyển file vào thùng rác của app trên cùng ổ (`.cpfs-trash\` ở root của sync item, có thuộc tính hidden + system), rồi báo cáo. Phải chứng minh bằng probe rằng đường này không bao giờ dẫn tới xóa hẳn (W3c, SPEC.md §6.5) |
| **Android** | Thùng rác của app (D14) ở `<volume>/.cpfs-trash/`, kèm file `.nomedia` để ứng dụng thư viện ảnh không quét | Không ghi được: **giữ nguyên file**, báo cáo |

**Không có nền tảng nào lấy "xóa hẳn" làm đường dự phòng.**

### 2. Thùng rác của app trên Android (và dự phòng trên Windows)

> **Cập nhật 2026-10-19 (D58):** trên Android thùng rác app dùng bố cục freedesktop (`files/` + `info/*.trashinfo`) thay cho thư mục con + `item.json`, và `.trashinfo` là bản ghi (không có bản ghi riêng trong index). Khôi phục, xóa hẳn và hạn 30 ngày làm như D58 mô tả.

- **Cấu trúc.** Mỗi file bị xóa là một thư mục con `<trash-id>/`, chứa:
  - chính file đó, giữ tên gốc;
  - `item.json`: `item_id`, `entry_id`, phiên bản nội dung, path tương đối gốc, `deleted_at` (đồng hồ của chính máy, D15), lý do (`deleted` hoặc `replaced`).
- **Dữ liệu không tin cậy.** App khác có quyền bộ nhớ cũng ghi được vào thư mục này. Vì vậy `item.json` được kiểm như mọi input: path đi qua `RelPath::parse` và lớp chặn root trước khi restore (I6).
- **Dọn tự động.** Job WorkManager xóa thư mục con có `deleted_at` cũ hơn 30 ngày, theo đồng hồ của điện thoại. Mốc thời gian lấy từ index của app. `item.json` chỉ dùng khi index bị mất.
- **Gỡ rồi cài lại app.** Thư mục `.cpfs-trash/` vẫn còn. Khi khởi động, app nhận lại các mục trong đó.

### 3. Thứ gì vào thùng rác

1. File bị xóa ở máy khác, khi áp dụng lệnh xóa vào máy này (ADR-003 §8).
2. Bản cũ bị sync thay khi áp dụng một bản sửa nối tiếp, với lý do `replaced`. Điều này phụ thuộc S-OQ5 (ADR-003 §7).
   - Bản cũ vào thùng rác dưới **tên dễ đọc** `<stem> (bản cũ <yyyymmdd-hhmmss>)<ext>`, kèm thư mục gốc của file. **Không** để nó mang tên tạm `.cpfs-*`: tên đó bị sync bỏ qua, nên khôi phục xong cũng không lan đi được.
   - **Ubuntu:** app tự ghi mục thùng rác, với `Path=` trỏ về đúng thư mục gốc và mang tên dễ đọc ở trên. Đây cũng là đoạn code dùng cho tên dài ở mục 1.
   - **Windows:** đổi tên bản backup do `ReplaceFileW` sinh ra sang tên dễ đọc ngay trong thư mục đó, rồi đưa vào Recycle Bin. Bước này có journal, nên scanner không thấy file ở trạng thái nửa chừng.
   - **Android:** `item.json` ghi path gốc và tên dễ đọc.
   - Khôi phục một bản cũ sẽ cho ra một file mới mang tên dễ đọc đó, và file này được sync đi như mọi file khác.
3. File do **người dùng** tự xóa trên máy của mình thì đi vào nơi mà hệ điều hành hay ứng dụng của người dùng đưa nó tới. App chỉ thấy file đó biến mất, rồi gửi lệnh xóa đi.

### 4. Bản ghi thùng rác trong index

Với mỗi file mà app đưa vào thùng rác, index lưu: entry, phiên bản, lý do, thời điểm, và **tay cầm** để tìm lại file đó. Tay cầm có dạng:
- freedesktop: thư mục thùng rác + tên trong thùng rác;
- Windows: path gốc + thời điểm xóa + định danh mà API trả về;
- Android: `trash-id`.

"Xóa hẳn" (mục 6) dùng bản ghi này để chỉ đụng tới **đúng** file mà app đã đưa vào thùng rác.

### 5. Khôi phục

- **Desktop:** khôi phục qua giao diện của hệ điều hành (Nautilus, Recycle Bin).
  - File quay lại root, scanner thấy nó như một file mới, và gửi lệnh tạo (entry mới, nội dung còn nguyên).
  - MVP **không** gọi hàm restore của crate trên desktop, nên tránh được các lỗi restore ghi ở mục Context.
- **Android:** khôi phục từ màn hình thùng rác của app.
  - Di chuyển file về chỗ cũ theo kiểu không ghi đè (`create_new` / đổi tên không thay thế).
  - Chỗ cũ đã có file thì khôi phục với tên có hậu tố `(khôi phục)`.
  - Sau đó scanner gửi lệnh tạo.
- Khôi phục **không bao giờ** ghi đè một file đang có.

### 6. "Xóa hẳn": hai loại, đều phải xác nhận

| Loại | Phạm vi | Cách làm |
|---|---|---|
| **Xóa hẳn ở mọi máy** | Một file, đúng một phiên bản | UI hiện tên file và thời điểm của phiên bản, người dùng xác nhận. Máy gửi đề xuất `Purge(entry, version)` (ADR-003 §5.1). Khi được chấp nhận, mỗi máy: xóa không qua thùng rác nếu file trên đĩa đúng phiên bản đó; xóa bản ghi thùng rác **của chính app** cho phiên bản đó; và blob trên Drive bị xóa. Mục mà người dùng đã tự dọn khỏi thùng rác của hệ điều hành thì không phải làm gì |
| **Dọn thùng rác của máy này** | Các mục trong thùng rác app của **một** máy (Android, hoặc thùng rác dự phòng trên Windows) | Chỉ xóa ở máy đó, không lan đi. Đây là "dọn sớm hơn 30 ngày" mà D15 nhắc tới |

Cách xóa một mục trong thùng rác của hệ điều hành:
- **freedesktop:** xóa cặp `files/<tên>` và `info/<tên>.trashinfo`, nhưng chỉ sau khi kiểm `Path=` và tên khớp với bản ghi.
- **Windows:** gọi `trash::os_limited::purge_all` với đúng mục đã tìm được.

### 7. Hạn giữ

- Thùng rác của hệ điều hành trên desktop do người dùng hoặc chính sách của hệ điều hành quản lý (Storage Sense, cài đặt của GNOME). App không tự dọn.
- Thùng rác app trên Android: 30 ngày (D15).

## Alternatives Considered

### Thùng rác ẩn của MediaStore (`IS_TRASHED`) trên Android
- **Bác bỏ** theo D14: đây là hành vi không chính thức với file không phải media, và file bị trash không hiện ở đâu trong ColorOS.

### Dùng thùng rác của app cho cả ba nền tảng
- **Ưu:** một cơ chế, và kiểm soát hoàn toàn.
- **Nhược:** trái D4. Người dùng desktop tìm file đã xóa trong thùng rác quen thuộc, không phải trong một thư mục ẩn.
- **Bác bỏ.** Chỉ dùng làm dự phòng trên Windows.

### Gọi `gio trash` cho tên dài (phương án b ở 04 §1)
- **Ưu:** GLib đã xử lý đúng ca này.
- **Nhược:** phụ thuộc vào một tiến trình ngoài, và vào việc `gio` có mặt khi agent chạy dưới `systemd --user`.
- **Để dành** làm phương án dự phòng nếu tự cài phần nhỏ của spec gặp khó.

### Xóa hẳn khi không đưa được vào thùng rác
- **Bác bỏ:** vi phạm I2.

## Consequences

**Tốt:**
- Xóa luôn khôi phục được: ở thùng rác native, hoặc ở thùng rác của app khi native thất bại.
- Xóa hẳn chỉ đụng đúng phiên bản và đúng file mà app đã đưa vào thùng rác.

**Phải chấp nhận:**
- Thùng rác chiếm dung lượng. Rõ nhất là trên Android khi xóa thư mục lớn (D15), và trên mọi máy nếu S-OQ5 = có.
- Phải viết và kiểm thêm một phần nhỏ của spec freedesktop cho tên dài.
- Phần Windows chưa chốt được cơ chế cho tới khi có W1–W3.

**Test bắt buộc** (SPEC.md §6.5):
- `trash_failure_never_deletes_permanently`;
- `failed_restore_leaves_no_zero_byte_file`, cho trường hợp restore trên Android;
- `app_trash_survives_uninstall`;
- V6 và V7 trên bộ tên khó.

## Cần chủ dự án quyết

| ID | Câu hỏi | Khuyến nghị |
|---|---|---|
| Q1 | Windows không đưa được vào Recycle Bin thì làm gì? | Chuyển vào thùng rác của app (`.cpfs-trash\`) và báo cáo. **Không xóa** |
| Q2 | Khôi phục trên desktop | Qua giao diện của hệ điều hành. App không tự restore ở MVP |
| Q3 | Vị trí thùng rác app trên Android | `/storage/emulated/0/.cpfs-trash/`, có `.nomedia` |
| Q4 | Hai loại "xóa hẳn" (ở mọi máy / dọn thùng rác của máy này) | Đồng ý, cả hai đều có hộp thoại xác nhận |

## Liên quan

D4, D14, D15, R7 · SPEC.md I2, I5, I6, §6.5 · ADR-003 §7–9 · ADR-006 (tên dài) · ADR-008 (bản ghi thùng rác, journal).
