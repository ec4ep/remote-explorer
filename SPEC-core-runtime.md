# SPEC-core-runtime (vòng điều phối, D44)

D22/D25: `core-runtime` nối `index` (trạng thái bền), `sync-engine` (phân xử, đối chiếu), `transfer` (niêm phong, vùng tên) và `channel` (depot). Theo CAPABILITY-MAP §3 nó được phụ thuộc mọi module lõi. Bản đầu (R1, R2) chưa chạm đĩa người dùng; phần đĩa (scanner, áp thay đổi qua lớp chặn path) là R3.

## R1. Hub (`Hub`)

- Mỗi vòng: với từng thành viên của item (kể cả chính hub), liệt kê `dev/<device>/i/<item>/b/` sau mark `in:<device>`, mở từng batch (`open_batch`), `arbitrate`, rồi commit **trong một transaction**: event, state, log (bảng `log`), mark `in:<device>` = tên batch vừa lấy. Sau đó đăng log theo segment.
- Batch không mở được (không phải envelope, sai tác giả, sai tên, quá `body_limit`): hub phát `BatchReject { BatchInvalid }` và đi tiếp; không kẹt. Batch dưới trust list mới hơn hay epoch chưa có khóa: dừng thiết bị đó tới vòng sau (không tiến mark). Lỗi mạng: dừng vòng, state trong RAM nạp lại từ store.
- Đăng: `log_after(published, SEGMENT_EVENTS = 256)` → `seal_segment` với `prev` (mark `seg_prev`) → `create`. Commit cursor `published`, mark `seg_prev`, `seg_name`.
- Mất phản hồi của lần đăng trước: trước khi niêm phong, hub liệt kê sau `seg_name`; segment đầu tiên ở đó phải thuộc term của hub và bắt đầu ở `published + 1`, có đúng `prev` và là phần đầu của log chưa đăng, thì được nhận (adopt); khác đi là `Fork`. Không bao giờ có hai segment chồng nhau do hub sinh ra.

## R2. Liên kết thành viên (`Link`)

- `pull(fleet, after, head, prev)`: đọc một trang segment sau `after`. Segment bắt đầu ≤ `head` hoặc `prev` không khớp → `Fork`; thiếu segment kế tiếp mà có segment sau → `Gap` (khi chưa đọc được gì). Không commit: người gọi áp event, xử lý kết quả đề xuất của mình, rồi commit tất cả cùng mark `seg_name`, `seg_prev` trong một transaction (một crash không làm mất kết quả của đề xuất đang bay).
- `push(store, fleet, applied_seq)`: đề xuất trong outbox có vị trí > cursor `sent`, tối đa `BATCH_PROPOSALS` = 256, giảm một nửa khi không vừa một envelope. Giữ chỗ `batch_pos` (commit) **trước** khi upload, nên crash sau upload không dùng lại vị trí (hub đọc theo thứ tự tên). Upload xong mới commit `sent`. Gửi lặp vô hại: hub trả `Verdict` cho đề xuất đã xử lý.
- `Fleet` là `Keyring` thật: gốc tin cậy pin, `TrustState` hiện hành, khóa theo scope/epoch, hub theo (item, term).

## R3. Đĩa

**R3b (đã có): trait `Disk`, bản Linux `LinuxDisk`.**
- `scan` đọc cả cây qua `guarded_fs::list` (GF7), định danh bằng `(dev, ino)` (`FileId`, lưu vào bảng `file_ids`). Tên `.cpfs*` và tên bị ignore (PM) bị bỏ qua không báo; symlink, file đặc biệt và tên không thiết bị nào giữ được thì đếm vào `skipped`.
- `create_dir`, `create_file` không bao giờ ghi đè (`Exists`); `rename` không bao giờ thay thế, và cập nhật đường dẫn của mọi thứ bên trong thư mục vừa dời.
- `replace(id, expect, data)` theo ADR-003 §7: stage → `commit_replace` (đúng inode đã quét) → kiểm hash bản bị dời. Khớp: bản cũ vào thùng rác dưới tên thật (GF8); không vào được thùng rác thì giữ cạnh bản mới dưới tên conflict. Không khớp: đổi ngược lại; bản của người dùng ở lại hoặc được giữ dưới tên conflict. Không bao giờ mất một phiên bản.
- `trash(id, expect)`: file phải còn đúng hash và cùng size/mtime với lúc quét.
- Giới hạn hiện tại: nội dung đọc/ghi qua bộ nhớ, tối đa `MAX_FILE` = 256 MiB (đọc theo luồng là việc sau). Tên dời tạm `~cpfs-aside-*` nhìn thấy được, vì lớp path từ chối mọi tên `.cpfs*`.

**R3c (đã có): máy thành viên `Member` trên `Disk`.** Mỗi vòng: quét (hash file đổi size/mtime) → gắn lại định danh → đọc segment, áp event, xử lý kết quả đề xuất của mình → `reconcile` từng entry (cha trước con; xóa con trước cha) → đề xuất item mới → commit một transaction (event, state, lớp b, `file_ids` của entry đã đổi, outbox, mark segment) → gửi outbox.
- **Cùng chỗ mà file-id mới là sửa** (ADR-003 §10 fix #10b, trình soạn thảo lưu qua file tạm rồi rename): chỗ lấy từ lớp (b) nên đúng cả sau restart.
- Nội dung rời máy là blob tải lên **trước** khi đề xuất mang nó vào outbox; blob tải về theo `ver_content.by`, chỉ nhận đúng nội dung đã ký, rồi `replace`/`create_file`.
- Thao tác đĩa trả lỗi thì bỏ qua bước đó (vòng sau thử lại hay `reconcile` tự xử lý); lỗi cần người dùng vào `findings`. Lỗi mạng dừng cả vòng.
- Đề xuất move vào tên mà một đề xuất khác cùng batch giải phóng (move đi hay xóa) được xếp sau nó: chuỗi đổi tên (b→c rồi a→b) tới đúng như người dùng làm. Vòng tròn (a↔b) giữ thứ tự: hub cho một bên tên conflict, không mất bản nào (giới hạn đã biết; xử lý trọn cần hub phân xử move theo nhóm).
- Áp lệnh xóa thư mục: nếu mọi thứ bên trong cũng bị xóa và còn đúng bản mong đợi thì cả thư mục vào thùng rác một lần (khôi phục nguyên khối, ADR-007 §3); có con bị sửa cục bộ thì xóa từng con đúng bản, con bị sửa ở lại và được đề xuất (sửa thắng xóa).
- Giới hạn: entry dời tạm (`~cpfs-aside-*`) chỉ nhớ trong RAM; crash giữa chừng để lại một item thấy được (không mất gì). Batch bị hub từ chối cả batch chỉ được báo (`findings`), đề xuất trong đó còn treo. Luật 10 phút của trình soạn thảo (ADR-003 §7) chưa làm.
- Windows chờ kết quả `windows-probe` (D30).

## Kiểm chứng

`tests/hub_link.rs` trên `MemoryDepot` với khóa, trust list và `Store` SQLite thật:
- đề xuất tới hub và log quay về; hub khởi động lại không lấy lại batch, không đăng lại; segment sau nối chuỗi;
- mất phản hồi khi gửi batch (gửi lặp → `Verdict`), lỗi trước và mất phản hồi sau khi đăng (đúng một segment);
- batch hỏng → `BatchReject` cả batch; tên lạ trong vùng của thiết bị bị bỏ qua;
- batch dưới trust list mới hơn chờ tới khi hub có list đó;
- `Gap`, `Fork` ở thành viên (prev sai, chồng lấn) và ở hub (segment lạ sau segment cuối).
- Ca đối chứng đột biến: bỏ kiểm `prev` ở `pull`, bỏ so sánh khi hub nhận segment cũ → test fail.

`tests/linux_disk.rs`: scan theo định danh, bỏ tên `.cpfs`/ignore; tạo không ghi đè; dời thư mục giữ con; thay chỉ khi đúng bản mong đợi, bản cũ vào thùng rác dưới tên thật; không có thùng rác thì giữ cạnh dưới tên conflict; file quá lớn, file biến mất.

`tests/end_to_end.rs`: hai máy trên thư mục tạm thật + hub + `MemoryDepot`: tạo (cả tên tiếng Việt), sửa kiểu trình soạn thảo (file mới rename đè), đổi tên thư mục, xóa (vào thùng rác của máy kia), xóa thư mục (vào thùng rác nguyên khối), sửa file trong thư mục bị xóa ở máy kia (bản sửa còn), chuỗi đổi tên, đổi chéo (giữ cả hai bản), cùng tạo một tên ở hai máy, sửa đồng thời với xóa (sửa thắng), sửa đồng thời (giữ cả hai bản, một bản tên conflict), khởi động lại cả hai máy (một vòng là yên, không làm lại gì). Test này đã bắt hai lỗi của `index` (vị trí outbox dùng lại, đổi chéo file-id).
