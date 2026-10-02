# 04 — Spike nền tảng (Phase 1, P1.2)

- **Bắt đầu:** 2026-10-02
- **Trạng thái:**
  - Ubuntu: **xong** (mục 1).
  - Android và Windows: chờ chủ dự án duyệt cách truy cập thiết bị (mục 2, 3).
  - R8: đang nghiên cứu (mục 4).
- **Code bỏ đi:** [`spikes/platform-trash/`](../../spikes/platform-trash/).

## 1. Ubuntu 26.04 — freedesktop Trash bằng crate `trash` 5.2.9

Chạy trên máy 26.04 thật (`binh1`), **chỉ dùng dữ liệu giả**. Home trash được cô lập bằng `XDG_DATA_HOME=~/cpfs-spike/trash-xdg`, vì crate đọc biến này (`src/freedesktop.rs`). Lệnh restore và purge chỉ đụng tới những mục có đường dẫn gốc nằm trong thư mục thử. Thùng rác thật của chủ dự án có 0 mục trước và 0 mục sau khi chạy. Hai thư mục `/tmp/.Trash-1005` và `/dev/shm/.Trash-1005` do phép thử tạo ra đã được xóa. Log: `trash-spike-ubuntu2604-20261002.txt`.

| Ca | Kết quả |
|---|---|
| T1. File trên cùng mount với home → home trash, rồi restore | PASS. `.trashinfo` có `Path=` (đường dẫn tuyệt đối) và `DeletionDate=` (giờ địa phương, không có múi giờ) |
| T2. File trên mount khác (`/tmp` và `/dev/shm` là tmpfs) → `$topdir/.Trash-$uid`, rồi restore | PASS. Thư mục `.Trash-1005` được tạo khi cần. Thứ tự crate thử là `$topdir/.Trash/$uid` (có kiểm tra sticky bit), rồi `.Trash-$uid`, cuối cùng mới rơi về home trash bằng copy+delete |
| T3. Thư mục có thư mục con | PASS |
| T4. Hai file cùng tên từ hai thư mục khác nhau | PASS. Tên trong thùng rác là `same.txt` và `same.txt.2`; mỗi file được restore về đúng chỗ |
| T5. Restore khi đường dẫn gốc đã có file mới | PASS. Crate trả `RestoreCollision`, **không ghi đè** (đúng D4) |
| T6. Tên NFD tiếng Việt có dấu cách | PASS. Tên được giữ nguyên từng byte |
| T6. Tên dài 254 byte (`đ`×125 + `.txt`) | **FAIL.** Lỗi `ENAMETOOLONG` khi tạo `<tên>.trashinfo`, vì tên đó dài 264 byte, vượt NAME_MAX 255 |
| T6b. Cùng tên dài đó, dùng `gio trash` (GLib 2.88) | OK. GLib **rút ngắn tên trong thùng rác** (khoảng 237 byte) và giữ đường dẫn gốc đầy đủ trong `Path=` dạng percent-encoded |
| T7. Symlink | PASS. Chỉ link bị đưa vào thùng rác, file đích vẫn còn; restore ra đúng một symlink |
| T8. File do `gio trash` đưa vào → crate liệt kê được và restore được | PASS. Hai bên tương thích về định dạng |

**Phát hiện khi đọc mã nguồn (chưa kiểm chứng bằng test, UNVERIFIED):** `restore_all` tạo trước một file rỗng ở đường dẫn gốc (`create_new`) để phát hiện trùng tên, rồi mới `rename` file từ thùng rác về. Nếu `rename` thất bại thì **file rỗng đó bị bỏ lại**. Ví dụ: mục đã rơi về home trash bằng copy+delete từ một mount khác, nên restore gặp `EXDEV`. Engine sync có thể hiểu nhầm file rỗng này thành một thay đổi thật.

**Hệ quả cho ADR-007 (thùng rác):**
- Cơ chế thùng rác chuẩn của Ubuntu dùng được cho D4, cả khi file nằm trên mount khác. Restore an toàn khi trùng tên.
- Crate 5.2.9 **không đưa được tên dài hơn khoảng 245 byte vào thùng rác**. Với tiếng Việt (2–3 byte mỗi ký tự), giới hạn này tương ứng khoảng 80–120 ký tự. Có ba phương án:
  - (a) Bọc crate và tự rút ngắn tên trong thùng rác giống GLib. Spec cho phép, vì tên gốc nằm trong `Path=`.
  - (b) Gọi `gio trash` khi gặp tên dài.
  - (c) Báo lỗi và không xóa.
  Không được xóa hẳn file khi không đưa được vào thùng rác.
- Khi restore phải kiểm tra lại có file rỗng bị bỏ lại không, hoặc tự viết phần restore.
- `DeletionDate` là giờ địa phương không kèm múi giờ. Nếu dùng để tự xóa thùng rác do app quản lý, phải tính đến chuyện này.

Nguồn: <https://specifications.freedesktop.org/trash-spec/latest/>, <https://docs.rs/trash/5.2.9/trash/os_limited/index.html> (đã đối chiếu với mã nguồn 5.2.9).

## 2. Android (ColorOS 16): chưa chạy

Cần chủ dự án duyệt cách truy cập: dựng toolchain trên máy 26.04, và cho agent dùng adb với điện thoại thật. Kế hoạch ở phần chat của phiên ngày 2026-10-02.

## 3. Windows 11: chưa chạy

Agent không truy cập được máy Windows. Phương án là chủ dự án tự chạy một file test `.exe` rồi gửi báo cáo về.

## 4. R8 — developer verification cho app sideload

Đang nghiên cứu.
