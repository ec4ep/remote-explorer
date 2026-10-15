# ADR-008: Lưu index và state trên mỗi máy

## Status

**Proposed.** Chờ chủ dự án duyệt (G1.5).

## Date

2026-10-02

## Context

Mỗi máy phải nhớ những thứ sau (ADR-003):
- trạng thái chuẩn mà nó đã áp dụng tới đâu (`applied_seq`);
- từng entry: dấu phiên bản theo thuộc tính và tác giả của mỗi dấu;
- cách mỗi entry nằm trên đĩa của máy: path, định danh file, stat lúc sync, `synced_ver`;
- outbox: đề xuất, upload đang dở, session resumable;
- journal ý định cho các thao tác đĩa nhiều bước;
- tombstone, bản ghi thùng rác, page token của Drive.

Riêng máy làm hub còn phải giữ:
- log chuẩn;
- bộ đếm batch đã xử lý của từng máy;
- các segment đã đăng lên Drive.

**Các yêu cầu cứng:**
- **N1:** chết hay mất điện ở bất kỳ bước nào cũng không mất dữ liệu.
- **Không đọc lại thay đổi trước khi nó được áp dụng:** page token không được lưu trước khi các thay đổi nó bao trùm đã áp dụng xong (review của test-engineer).
- **Một agent cho mỗi index:** agent thứ hai phải bị từ chối.
- **Chạy trên Linux, Windows và Android.** Android dùng cùng core Rust qua UniFFI.
- **N6:** index có version, và nâng hay hạ phiên bản không làm mất dữ liệu.

## Decision

### 1. SQLite qua `rusqlite`, bản SQLite đóng gói kèm

- Dùng `rusqlite` 0.40.x với feature `bundled` (`libsqlite3-sys` 0.38.x). Cả hai phát hành ngày 2026-08-08, đã kiểm trên crates.io ngày 2026-10-02. Triển khai 2026-10-15: 0.40.2 với `default-features = false` (bỏ `cache`, vì nó kéo `foldhash` license Zlib ngoài allowlist).
- SQLite được build từ mã nguồn bằng compiler C của từng target. Toolchain cho NDK clang và mingw đã chạy được ở spike P1.2.
- **Một file DB** cho mỗi máy và mỗi user của hệ điều hành:

| Máy | Vị trí |
|---|---|
| Linux | `$XDG_DATA_HOME/cpfs/state.db` (mặc định `~/.local/share/cpfs/`), quyền `0600` |
| Windows | `%LOCALAPPDATA%\cpfs\state.db` |
| Android | `Context.getNoBackupFilesDir()/state.db`. Thư mục này nằm ngoài auto-backup của Android, nên index không bị đưa lên Google Backup |

- **Thiết lập kết nối:**
  - `journal_mode=WAL`;
  - `synchronous=FULL`: mỗi commit được fsync, vì journal ý định phải bền;
  - `foreign_keys=ON`;
  - `busy_timeout`.
- **Một writer duy nhất.** Agent giữ khóa độc quyền trên `state.lock` (khóa advisory của hệ điều hành) suốt đời process. Process thứ hai không lấy được khóa thì thoát, kèm lỗi rõ ràng.

### 2. Bảng logic

Schema chi tiết nằm ở SPEC-index.

| Nhóm | Nội dung |
|---|---|
| `items`, `members` | Cấu hình sync item: thành viên, hub, hồ sơ hệ file của root (ADR-006) |
| `entries` | **Lớp (a)** của ADR-003 §2, tức trạng thái chuẩn đã áp dụng: `parent`, `name`, `kind`, `content`, `status`, ba dấu phiên bản kèm tác giả |
| `local_files` | **Lớp (b)**, tức cách entry nằm trên đĩa: path, định danh, stat, thiết bị (`st_dev`) của thư mục, ba dấu đã đồng bộ (`synced_content`, `synced_name`, `synced_exist`), trạng thái (`synced`, `modified`, `in_flight`, `unrepresentable`, `detached`, `rejected`, `unknown_subtree`) |
| `outbox` | Đề xuất chưa có kết quả; **byte đã đóng băng** của batch, giữ tới khi có kết quả; đường dẫn tới **file tạm ciphertext** của blob; Drive file ID đã sinh sẵn; URI của session resumable (ADR-004 §3) |
| `hub_*` | Chỉ có ở máy làm hub: log chuẩn, `term`, `proposal_id → kết quả đầy đủ`, `last_by_device`, lịch sử theo thuộc tính, alias thư mục, số tham chiếu của blob, segment đã đăng |
| `tombstones` | Theo ADR-003 §9 |
| `trash_records` | Theo ADR-007 §4 |
| `intents` | Journal ý định (mục 3) |
| `drive_state` | ID thư mục của app, page token, ID các thư mục con |
| `kv` | Các giá trị lẻ, kèm `schema_version` |

### 3. Journal ý định và thứ tự commit

**Thao tác đĩa nhiều bước:**
1. **Ghi ý định trước** (commit): đổi tên hai bước, thay file kèm đưa bản cũ vào thùng rác, tạo bản conflict, khôi phục.
2. Làm từng bước trên đĩa, mỗi bước xong thì đánh dấu.
3. Đánh dấu xong.

Khi khởi động, agent hoàn tất hoặc hoàn tác mọi ý định còn dở **trước** lần quét đầu tiên. Nhờ vậy scanner không bao giờ thấy trạng thái nửa chừng, như file đang mang tên tạm `.cpfs-tmp-*` bị ignore, rồi hiểu nhầm thành lệnh xóa (SPEC.md §6.1, tầng failpoint).

**Polling Drive:** page token mới chỉ được lưu **trong cùng transaction**, hoặc **sau** transaction ghi kết quả xử lý các thay đổi mà token đó bao trùm. Chết giữa chừng thì lần sau đọc lại các thay đổi cũ. Việc đọc lại an toàn nhờ idempotency (I4, ADR-004).

**Hub:** sự kiện được commit vào log cục bộ, rồi mới đăng segment lên Drive. Khi khởi động, hub đăng lại các segment chưa được xác nhận, sau khi đã kiểm head trên Drive (ADR-004 §6). Thành viên chỉ hành động theo segment **đã đăng**, nên sự kiện chưa đăng mà bị mất cũng không gây hại: các đề xuất tương ứng vẫn còn trong inbox, và sẽ được phân xử lại.

**Khi khởi động,** không tin hoàn toàn vào DB cục bộ, vì nó có thể vừa được khôi phục từ một bản backup cũ:
- đối chiếu mọi con số mà máy phát hành (`seq`, `cfg-<n>`, epoch; riêng gốc tin cậy thì cả `tl-<n>` và `k`) với giá trị lớn nhất trên Drive. Drive có số lớn hơn thì không phát hành gì, không dọn gì, mà dựng lại (ADR-004 §6);
- `applied_seq` cục bộ lớn hơn head trên Drive là bất thường: dừng và báo;
- hub trả `proposal.stale` thì máy dựng lại hai lớp trạng thái từ Drive và từ một lần quét toàn bộ.

**Ghi xuống đĩa bền:** `fsync` file tạm, rồi đổi chỗ, rồi `fsync` thư mục (Windows: `FlushFileBuffers` và `MOVEFILE_WRITE_THROUGH`). Thứ tự này nằm trong mỗi ý định có ghi file (ADR-004 §9).

### 4. Version và migration

- **Version:** `PRAGMA user_version` là version của schema.
- **Migration chỉ đi tới:** mỗi migration chạy trong một transaction. Trước khi chạy, agent chép file DB thành `state.db.bak-<version cũ>`.
- **Gặp DB có version mới hơn mình hiểu** (sau khi người dùng hạ phiên bản app): agent **từ chối** mở và báo rõ, chứ không cố đọc.
- Để hạ phiên bản vẫn an toàn (N6), thay đổi schema theo kiểu **expand → migrate → contract**, như ở HANDOFF 7.1: bản N+1 chỉ thêm cột hay bảng, và bản N bỏ qua chúng.

### 5. Những gì không nằm trong DB

- **Cấu hình do người dùng sửa:** file `config.toml` riêng.
  - Gồm: proxy (D17, bắt buộc với hồ sơ Ubuntu), root, root cho phép browse, giới hạn băng thông và lịch, chu kỳ polling.
  - Được kiểm khi khởi động. Sai thì từ chối chạy.
- **Khóa và token:** nằm ở kho bí mật của nền tảng (ADR-005), không bao giờ nằm trong SQLite.
- **Nội dung file:** không bao giờ nằm trong DB.

### 6. Index bị mất

Index chỉ là cache có thể dựng lại:
- Trạng thái chuẩn dựng lại từ checkpoint và log trên Drive (ADR-004).
- Cách entry nằm trên đĩa dựng lại bằng cách quét toàn bộ và so hash.
- Tombstone ngăn file đã xóa sống lại (ADR-003 §9, §11, I7).

Vì vậy không cần backup riêng cho index.

## Alternatives Considered

### `redb` 4.3 (pure Rust, ACID)
- **Ưu:** không cần compiler C khi cross-compile; API đơn giản.
- **Nhược:**
  - Không có SQL hay công cụ ngoài để xem dữ liệu khi debug trên máy thật.
  - Migration schema phải tự viết.
  - Ít người dùng hơn SQLite rất nhiều.
- **Phương án thay thế số một** nếu việc build SQLite cho Android/Windows gặp vấn đề.

### `sled`
- **Bác bỏ:** nhiều năm vẫn ở trạng thái beta.

### File JSON tự quản, kèm fsync và đổi tên
- **Bác bỏ:** phải tự viết crash consistency, journal và transaction. Đây đúng là thứ không nên tự chế.

### RocksDB
- **Bác bỏ:** dependency C++ lớn, dư thừa với khối lượng dữ liệu của dự án.

## Consequences

**Tốt:**
- Crash safety đã được kiểm chứng qua nhiều năm sử dụng thực tế.
- Transaction gom được nhiều thay đổi thành một lần commit.
- Debug được bằng `sqlite3 state.db` ngay trên máy.

**Phải chấp nhận:**
- Cần compiler C cho mỗi target. Đã có ở spike.
- DB chứa tên file và path ở dạng rõ, vì nằm trên máy của chính chủ dự án. DB được bảo vệ bằng quyền file, và nằm ngoài backup tự động của Android. Trường hợp máy bị chiếm quyền thì nằm ngoài phạm vi (threat model).
- `synchronous=FULL` tốn thêm một lần fsync cho mỗi commit. Với khối lượng thay đổi của tài liệu thì không đáng kể. Riêng lần sync Music đầu tiên thì gom thành transaction theo lô.

## Cần chủ dự án quyết

| ID | Câu hỏi | Khuyến nghị |
|---|---|---|
| Q1 | Thêm dependency `rusqlite` (bundled) | **Đồng ý** (Ask first theo SPEC.md §7) |
| Q2 | Cấu hình nằm trong `config.toml`, tách khỏi DB | **Đồng ý** |

## Liên quan

N1, N6, I4, I7, I9 · ADR-003 (mô hình dữ liệu) · ADR-004 (page token, đăng segment) · ADR-005 (kho bí mật) · ADR-006 (hồ sơ root) · ADR-007 (bản ghi thùng rác).
