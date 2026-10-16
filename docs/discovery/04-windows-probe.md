# 04: Kết quả windows-probe và fs-oracle trên máy Windows của chủ dự án

Ngày chạy: 2026-10-16, gói `cpfs-windows-test.zip` (D41). Kết quả nằm trong `ket-qua-20261016-104704.zip`. File này không đưa vào git vì có tên người dùng Windows; bản tóm tắt ở đây không có đường dẫn.

Máy: Windows 11 Pro 10.0.26200. Thư mục `%TEMP%` nằm trên NTFS, không bật thuộc tính phân biệt hoa thường, có tên ngắn 8.3, `LongPathsEnabled = 1`. Tài khoản chạy thuộc nhóm Administrators (agent về sau không được cần quyền này).

## windows-probe (W1–W9)

| Mục | Kết quả | Hệ quả cho lớp `Disk` Windows |
|---|---|---|
| W1 Thùng rác: xóa rồi khôi phục | Qua | Recycle Bin dùng được với path thường |
| W2 Khôi phục vào chỗ đã có file | Qua: `RestoreCollision`, giữ file mới hơn | — |
| W3a/W3b Path 406 ký tự (std, `CreateFileW` khi manifest `longPathAware`) | Qua | Path dài dùng được khi đọc và ghi |
| **W3c** `trash::delete` trên path dài | **Báo `Ok`, nhưng file không có trong Recycle Bin** | **Mất dữ liệu nếu tin kết quả.** Không dùng crate `trash` cho thao tác xóa của sync (D51) |
| W4a/b/c File đang bị app khác mở | Đổi tên, `ReplaceFileW` và xóa vào thùng rác đều lỗi 32 (sharing violation) | Lỗi 32 là "file đang bận" (`Retryable`): thử lại vòng sau, không bao giờ ép |
| W4d `ReplaceFileW` sau khi file được nhả | Qua | — |
| W5 Tên chỉ khác hoa/thường | `create_new` báo đã có (80). Đổi tên `A.txt` → `a.txt` có tác dụng | NTFS không phân biệt hoa thường; khác tmpfs casefold, NTFS đổi tên chỉ khác hoa/thường được |
| W6 Ký tự cấm và tên đặc biệt | `?*<>\|"` và tab: lỗi 123. `a:b.txt` **tạo alternate data stream**. `dot.` và `space ` bị Win32 **lặng lẽ bỏ dấu chấm/khoảng trắng ở cuối**. `CON`, `NUL.txt`, `com1.log`, `LPT9.txt` ghi được trên Windows 11 | `path-model` đã từ chối `:`, dấu chấm hay khoảng trắng ở cuối, và tên thiết bị trên mọi đích (`path.trailing_dot_space`, `path.windows_device`). Lớp `Disk` Windows vẫn phải kiểm tra lại trước mỗi lần tạo |
| W7 Tên NFC và NFD | Hai file riêng | NTFS giữ được hai tên có cùng `NameKey`; khi quét phải xử lý như cặp tên chỉ khác hoa/thường trên Ubuntu (đổi tên conflict) |
| W8 OneDrive placeholder | Không có trong thư mục thử | Chưa kiểm được với thư mục OneDrive thật |
| W9 Controlled Folder Access | Tắt (giá trị rỗng) | — |

## fs-oracle

- **Families** (134 tên, file và thư mục, plain và verbatim `\\?\`):
  - 250 `same`, 230 `e1:renamed`, 32 `cautious`, 30 `rejected`, 3 `unknown`, **16 `violation`**. Kết quả của verbatim gần giống plain.
  - Cả 16 violation đều do **tên ngắn 8.3**. Bên cạnh `abcdefghij.txt`:
    - tạo `ABCDEF~1.TXT` hay `abcdef~1.txt` thì báo đã có;
    - mở, xóa hay đổi tên đè lên `abcdef~1.txt` thì **tác động vào `abcdefghij.txt`**.

    Hiện `path-model` chỉ cảnh báo `path.may_alias_short_name`.
  - `e1:renamed`: Windows đổi được tên chỉ khác hoa/thường (khác tmpfs casefold).
  - `unknown`: `x..`, `x `, `x. .`: tên có dấu chấm/khoảng trắng ở cuối, đã bị `path-model` từ chối.
- **Sweep** (64 048 tên: toàn bộ BMP và 560 ký tự ngoài BMP):
  - 973 `same`, 39 `rejected`, 2 `skipped`, 1 `stray`, 0 violation.
  - Chỉ ký tự điều khiển và các ký tự cấm bị từ chối.
  - `stray` là file `a` sinh ra khi tạo `a:.txt` (alternate data stream).

## Quyết định cho lớp `Disk` Windows (D51)

1. **Không dùng Recycle Bin qua crate `trash` cho thao tác của sync.** Xóa của sync trên Windows **đổi tên** file vào thùng rác của app (`<root>\.cpfs-trash\`, cùng volume, nên đổi tên là nguyên tử và kiểm được), rồi kiểm lại bằng handle rằng file đã nằm đúng chỗ. Đây là phương án dự phòng mà G3b đã định cho Windows. Recycle Bin có thể quay lại sau, nhưng chỉ khi kiểm được file đã thật sự nằm trong thùng.
2. **Tên có thể trùng tên ngắn 8.3** (mẫu `~<số>` mà `path-model` cảnh báo) được coi là tên Windows không giữ được:
   - không tạo trên Windows; bên nhận đặt tên conflict theo đường của tên không hợp lệ;
   - mọi thao tác ghi, đổi tên hay xóa theo tên trên Windows phải kiểm tên dài thật của handle (`GetFileInformationByHandleEx`, `FileNameInfo`) trùng với tên yêu cầu trước khi làm.
3. **Lỗi 32/33** (sharing hoặc lock violation) là `Retryable` với mã `fs.busy`. Sync chờ vòng sau, không mở lại kiểu ép buộc, không thử xóa.
4. Lớp này tự kiểm lại tên trước khi tạo, vì Win32 sửa tên âm thầm (dấu chấm/khoảng trắng ở cuối, `:` thành stream). Tên sau khi tạo phải đọc lại đúng như yêu cầu, không thì hoàn tác bằng handle và báo lỗi.
5. Agent không cần và không xin quyền Administrator.

## Chưa kiểm

- OneDrive placeholder thật (W8 không có file nào trong thư mục thử).
- Ổ không phải NTFS (exFAT/FAT32 trên USB).
- Thư mục bật phân biệt hoa thường (`fsutil file setCaseSensitiveInfo`).
