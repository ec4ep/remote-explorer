# ADR-006: Chính sách tên file đa nền tảng

## Status

**Proposed.** Chờ chủ dự án duyệt (G1.5).

## Date

2026-10-02

## Context

Ba máy dùng ba hệ file có luật khác nhau. Bảng luật chi tiết và nguồn nằm ở [SPEC-path-model §1.3](../../SPEC-path-model.md). Spike P1.2 đã đo được các trường hợp mất dữ liệu thật:
- Bộ nhớ chung Android gộp `A.txt` với `a.txt`, và gộp hai cách viết NFC/NFD của `Báo.txt`: file ghi sau đè lên file ghi trước (04 e1, e2).
- Android báo đổi tên chỉ khác hoa/thường là thành công, nhưng tên trên đĩa không đổi (e1).
- Crate thùng rác lỗi `ENAMETOOLONG` với tên tiếng Việt 254 byte (04 T6).
- Mã nguồn AOSP cho thấy bộ nhớ chung Android từ chối ký tự kiểu FAT, kể cả với app có All files access.

SPEC-path-model đã định nghĩa *công cụ*: khóa so sánh, kiểm tra theo đích, tên conflict, ignore. ADR này chốt *chính sách*, tức là hệ thống làm gì với kết quả của các công cụ đó. Nó trả lời OQ-PM1, OQ-PM2 và OQ-PM7, và các mục "symlink, file tạm, độ dài path" mà HANDOFF giao cho ADR-006.

## Decision

1. **Khóa so sánh chuẩn.**
   - Dùng `NFC(gộp_bổ_sung(toCasefold(NFD(tên))))` cho cả 3 máy (PM3). Bảng gộp bổ sung ban đầu gồm hai luật: bỏ ký tự `Default_Ignorable_Code_Point`, và `ı` → `i` (OQ-PM7).
   - Khóa chỉ được làm **thô thêm**: thêm luật gộp khi oracle tìm ra cặp tên bị gộp. Muốn nới (bỏ một luật gộp) thì phải có oracle chứng minh trên cả 3 hệ file.
   - Khóa nằm trong định dạng index. Đổi khóa là migration (PM11).
2. **Không gian tên chuẩn không có hai tên trùng khóa** trong cùng một thư mục. Luật xử lý trùng tên nằm ở ADR-003 §5.2:
   - **tạo đồng thời** (máy gửi chưa thấy entry kia): xung đột thật theo D3; hai thư mục tạo đồng thời thì được gộp;
   - **trùng tên cục bộ** (chỉ có trên Ubuntu, khi người dùng cố ý tạo `A.txt` cạnh `a.txt`): entry đến sau nhận tên dạng conflict, và bị đổi tên ngay trên đĩa Ubuntu. UI báo việc đó.
   - Không có trường hợp "mỗi máy một tên".
3. **Tên không hợp lệ ở một máy** (OQ-PM1). Ví dụ `a:b.txt` tạo trên Ubuntu, không hợp lệ trên Windows và Android.
   - Trạng thái chuẩn **vẫn giữ** tên đó. Máy tạo ra tên không bị đổi gì.
   - Máy nào không biểu diễn được tên thì **không tạo** file đó, ghi trạng thái `unrepresentable` vào index, và báo trên UI của cả máy đó lẫn máy nguồn.
   - File từng có mặt dưới một tên hợp lệ, rồi bị đổi sang tên không hợp lệ: máy đó **giữ file ở tên cũ** và đánh dấu "tách khỏi sync", tức là không gửi đề xuất và không nhận sự kiện cho entry đó nữa. Máy báo cáo, và không xóa, không đổi tên gì. Người dùng sửa tên ở máy nguồn thì entry tự nối lại.
   - **Không escape** tên, ở bất kỳ dạng nào.
4. **Hồ sơ hệ file theo từng root** (PM5).
   - Khi tạo sync item, `platform-adapters` dò hành vi của root bằng vài file thử `.cpfs-probe-*` (tên thuộc vùng dành riêng). Các điểm cần dò:
     - có phân biệt hoa/thường không;
     - NFC và NFD có là một file không;
     - ký tự kiểu FAT có bị từ chối không;
     - độ dài tên tối đa.
   - Kết quả được lưu vào index. Root không khớp hồ sơ nào thì dùng `Strictest`.
   - Dò lại khi định danh của root đổi (ADR-003 §10).
5. **Symlink, junction, reparse point, file thiết bị, FIFO:** không đi theo, không sync, báo cáo một lần.
   - Mọi thao tác ghi, xóa, di chuyển đi qua lớp chặn path. Lớp này mở path theo kiểu không đi theo link: `O_NOFOLLOW` hoặc `openat` từng thành phần trên Linux/Android; `FILE_FLAG_OPEN_REPARSE_POINT` trên Windows.
   - Gặp link ở bất kỳ thành phần nào của path thì từ chối (I6).
6. **Hardlink** được sync như file thường.
   - Ghi luôn theo kiểu file tạm rồi đổi tên, **không bao giờ ghi đè tại chỗ**. Nhờ vậy một hardlink trỏ ra ngoài root không bị sửa theo.
7. **Đổi tên chỉ khác cách viết** (hoa/thường, NFC/NFD) được lan đi.
   - Trên hệ file không phân biệt, adapter đổi tên hai bước qua `.cpfs-tmp-<id>`, có journal (ADR-008). Đây là cách khắc phục ca e1.
   - Vì tên tạm bị ignore, máy chết giữa hai bước thì được khôi phục từ journal **trước** lần quét kế tiếp.
8. **File tạm và file hệ thống:** danh sách ignore cố định ở PM8, kèm vùng dành riêng `.cpfs*`. Path từ máy khác chứa tên bị ignore thì bị từ chối.
9. **Path dài.**
   - Agent Windows có manifest `longPathAware`, và dùng path dạng `\\?\` bên trong.
   - Path `\\?\` đi tắt qua bước chuẩn hóa của Win32: ví dụ nó tạo được tên kết thúc bằng dấu chấm, mà Explorer không mở được. Vì vậy **mọi** tên phải qua `validate(Windows)` trước khi chạm đĩa (PM12).
   - Path > 259 đơn vị UTF-16 vẫn được tạo, nhưng UI có cảnh báo.
10. **Tên không phải Unicode hợp lệ:** bỏ qua và báo cáo (PM1).
11. **Thuộc tính file.**
    - MVP **không** sync: quyền POSIX (kể cả bit thực thi), hidden, read-only, ACL, xattr, ADS.
    - mtime của máy nguồn được ghi vào file đích **chỉ để hiển thị**. Ghi xong thì đọc lại mtime thật và lưu vào index (B3), vì `setLastModified` có thể không giữ đúng. mtime không bao giờ được dùng để quyết định gì (R11).
12. **Bí danh 8.3 trên Windows.**
    - Tạo file mới bằng `CREATE_NEW`.
    - Trước khi thay một file đã có, kiểm file-id khớp với index. Khớp sai là bị từ chối, không ghi.
13. **Root cấm.** Không cho đặt root trong `Android/data` hay `Android/obb` (B3), và không cho root là thư mục gốc của ổ đĩa.

## Alternatives Considered

### Escape có thể đảo ngược (vd `:` → `%3A`)
- **Ưu:** file có mặt ở mọi máy.
- **Nhược:**
  - Cần một ký tự thoát không bao giờ xuất hiện tự nhiên, mà điều đó không đảm bảo được. Một file thật tên `a%3Ab.txt` sẽ đụng với `a:b.txt` đã được escape.
  - Người dùng đổi tên file đã escape thì phải đoán ngược lại.
- **Bác bỏ:** rủi ro hai tên khác nhau bị map về một là rủi ro mất dữ liệu.

### Mỗi máy giữ một tên riêng khi có trùng khóa
- **Ưu:** Ubuntu không bị đổi tên file.
- **Nhược:**
  - Trạng thái chuẩn mất tính duy nhất.
  - Mọi lần đổi tên hay xóa về sau đều phải ánh xạ qua lại.
  - I1 khó phát biểu.
- **Bác bỏ.**

### Sync symlink
- **Nhược:** trên Windows, tạo symlink cần quyền admin hoặc Developer Mode (B4). FUSE của Android không hỗ trợ đủ. Ngoài ra symlink là đường thoát root kinh điển (I6).
- **Bác bỏ** ở MVP.

### Sync thuộc tính (bit thực thi, hidden…)
- Không có trong DECISIONS, và ba hệ file không có cùng một mô hình thuộc tính.
- **Để sau.**

## Consequences

**Tốt:**
- Không có đường nào làm hai tên khác nhau trở thành một file.
- Mọi tên không đưa sang được đều được **báo cáo**, không bị bỏ âm thầm (V15).

**Phải chấp nhận:**
- File có tên không hợp lệ chỉ tồn tại ở những máy biểu diễn được nó. I1 có ngoại lệ đã được nêu tên.
- Trên Ubuntu, file có thể bị đổi tên tự động khi trùng khóa (luật 2). Ít gặp với tài liệu, nhưng người dùng sẽ thấy điều đó trên UI.
- Mất bit thực thi khi file đi qua Windows hay Android rồi quay về Ubuntu. MVP chấp nhận điều này.

**Việc của các module:**
- `path-model` cài các luật 1, 8 và 10.
- `platform-adapters` cài các luật 4, 5, 6, 7, 9, 12 và 13.
- `scanner` báo các trường hợp ở luật 5 và 10.
- UI hiển thị danh sách `unrepresentable` và "tách khỏi sync".

## Cần chủ dự án quyết

| ID | Câu hỏi | Khuyến nghị |
|---|---|---|
| Q1 (OQ-PM1) | Tên không hợp lệ ở một máy | **Bỏ qua ở máy đó, giữ nguyên ở máy khác, báo cáo.** Không escape |
| Q2 (OQ-PM2 → ADR-003 Q3) | Trùng khóa | Theo ADR-003 §5.2: tạo đồng thời thì theo D3 (thư mục thì gộp); trùng tên cục bộ trên Ubuntu thì entry đến sau nhận tên conflict |
| Q3 (OQ-PM7) | Hai luật gộp bổ sung mặc định | **Đồng ý** |
| Q4 | Không sync thuộc tính file trong MVP | **Đồng ý** |

## Liên quan

D3, D4, B3–B6, R10 · SPEC-path-model PM1–PM13 · ADR-003 §5.2 · ADR-007 (tên dài trong thùng rác) · ADR-008 (journal).
