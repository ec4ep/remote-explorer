# SPEC-platform-adapters

D22/D25: triển khai theo CLAUDE.md (lớp thao tác path có giới hạn), SPEC §5 (I6), ADR-003 §7–§10, ADR-006, ADR-007, ADR-008 §3. Đây là crate duy nhất được gọi API xóa, đổi tên, ghi đè (CONSTRAINTS §3.1). Lát đầu: Linux và Android qua các syscall `*at` của `rustix` (không `unsafe`). Windows (D51): cùng API, cài bằng `windows-sys` (mục GW); `unsafe` chỉ ở các lời gọi Win32/NT, mỗi chỗ một `allow` có lý do và chú thích `SAFETY`.

## Lớp chặn path (`guarded_fs`)

- **GF1 Root.** `GuardedRoot::open(path, allowlist, item)`: `realpath` của path phải bằng `realpath` của một mục trong allowlist; root mở bằng `O_DIRECTORY|O_NOFOLLOW`; marker `.cpfs-root` là file thường (không symlink) chứa đúng `SyncItemId` của item: đó là bằng chứng sở hữu. Thiếu marker, marker khác item, root là symlink hay không phải thư mục → từ chối. `init` chỉ tạo marker khi chưa có (`O_EXCL`), là hành động người dùng xác nhận ở tầng trên.
- **GF2 Kiểm lại trước mỗi thao tác ghi.** Path canonical của root vẫn trỏ tới đúng (dev, inode) đã mở, và marker còn khớp; không thì `RootChanged`/`MarkerMissing`, không làm gì (I9).
- **GF3 Chỉ `ValidPath<P>` chạm đĩa** (PM12), luôn ≥ 1 thành phần nên root không bao giờ bị sửa. Đi từng thành phần từ fd của root bằng `openat(O_DIRECTORY|O_NOFOLLOW)`: symlink ở bất kỳ đâu → `Symlink`; khác `st_dev` **hoặc khác mount ID** (`statx STATX_MNT_ID`, bắt cả bind mount cùng thiết bị) → `MountBoundary`; thư mục giữa đường có marker của item khác → `NestedRoot`. Không bao giờ nối chuỗi path rồi mở lại. File được mở với `O_NONBLOCK` và kiểm loại sau khi mở, nên FIFO/thiết bị không làm treo agent.
- **GF4 Ghi hai bước.** `stage` ghi nội dung vào `.cpfs-tmp-<128 bit>` cùng thư mục (`O_CREAT|O_EXCL`, 0600), `fsync`, và trả `Staged` có tên tạm + (dev, inode): caller ghi journal (ADR-008 §3) **trước** khi có gì bị dời. Rồi:
  - `commit_new`: quyền theo umask (đọc `/proc/self/status`, không đổi umask), `renameat2(RENAME_NOREPLACE)`; đích đã có → trả lại `Staged`. `write_new` = `stage` + `commit_new` + dọn.
  - `commit_replace(staged, expect)`: đích phải còn là file thường có đúng inode `expect` (cái caller đã quét), staged được gán quyền của bản cũ, rồi `renameat2(RENAME_EXCHANGE)`; sau đổi chỗ kiểm thứ bị dời đúng là `expect`, không thì đổi lại. Trả `Displaced` giữ bản cũ dưới chính tên tạm đã ghi journal.
  - `keep_as` (`NOREPLACE`), `rollback`, `reattach(path, temp)` cho khôi phục sau crash, `rename` (`NOREPLACE`, không dời vào chính nó, không dời root của item khác), `create_dir`.
- **GF5 Lỗi** có mã `fs.<tên>`: `NotAllowed`, `RootMissing`, `MarkerMissing`, `MarkerMismatch`, `RootChanged`, `NestedRoot`, `Symlink`, `MountBoundary`, `Denied` (`NeedsUser`); `NotADirectory`, `Exists`, `NotFound`, `NotAFile`, `IntoItself` (`Rejected`); `Raced`, `Io` (`Retryable`); `Unsupported` (`Invariant`). fsync thư mục lỗi **sau** khi thay đổi đã xảy ra không bị báo thành thất bại: kết quả mang `durable = false`.
- **GF6 Chỉ xóa inode do chính mình tạo.** Lớp này chỉ `unlink` một tên tạm khi nó vẫn là đúng inode đã staged, hoặc một `.trashinfo` khi nó vẫn là đúng inode (và birth time, nếu file system cho biết) mà chính lớp này tạo; mọi thứ khác bị dời (bản cũ, bản lưu mới hơn của người dùng, thứ do tiến trình khác tráo vào) được trả về dưới dạng `Displaced`, và **mọi lỗi đều trả lại handle** (`Held`, `Failure::NotDone`). `rollback` không đổi chỗ nếu lá đã không còn là bản staged của mình (người dùng vừa lưu): bản mới nhất ở lại, bản cũ được trả về để giữ (ADR-003 §7 bước 5).
- **GF7 Liệt kê (cho scanner).** `list(None | Some(dir))` trả tên và `Meta` của từng mục, sắp theo tên, bỏ `.` `..`; không theo symlink (symlink, FIFO hiện ra đúng loại của nó). Thư mục được tới bằng cùng phép đi như GF3, nên mount khác và root lồng bị từ chối. Tên không phải UTF-8 chỉ được đếm (`not_utf8`), không bao giờ được sync. Mục biến mất giữa lúc đọc và lúc `stat` được bỏ qua.
- **GF8 Bản cũ của một lần thay vào thùng rác dưới tên thật.** `trash_displaced(bin, displaced, path, lúc)` đưa đúng inode đang được giữ dưới tên tạm (phải vẫn là file, vẫn ở thư mục của `path`, `path` phải có cùng tên lá) vào thùng rác với tên và `Path=` của `path` (ADR-007 §3), không bao giờ dưới tên `.cpfs-tmp-*`. Mọi lỗi trả lại handle (`Held`) để giữ lại. Dùng chung bước dời vào thùng rác với `trash`.
- **GF9 File nháp làm việc.** `scratch()` tạo một file riêng (`O_EXCL`, 0600, tên tạm `.cpfs-tmp-*` mà scanner không coi là nội dung) ở thư mục gốc của root, trả handle đọc/ghi/seek; dùng cho ciphertext và bản rõ trên đường tới/từ depot (file lớn không đi qua RAM). `drop_scratch` chỉ xóa khi tên vẫn là đúng inode đó; khác đi thì trả lại handle (GF6).
- **GF7 Thùng rác freedesktop** (ADR-007 §1, spec 1.0). `open_trash(home_trash)`: home trash nếu cùng mount ID với root; không thì `$topdir/.Trash/$uid` (chỉ khi `.Trash` là thư mục thật, sticky, do root sở hữu — kiểm trên fd đã mở) hoặc `$topdir/.Trash-$uid`; cách 1 hỏng thì lùi về cách 2. `$topdir` tìm bằng `statx` theo path (chỉ cần quyền đi qua). Thư mục thùng rác 0700 (lỏng thì siết lại), không symlink, đúng owner, cùng mount với root; không thì từ chối (không bao giờ copy rồi xóa qua thiết bị khác). Thùng rác được kiểm lại danh tính trước mỗi lần dùng (`TrashChanged`).
  - `trash(bin, path, expect, deleted_at)`: entry phải còn là inode `expect`; thư mục chỉ được đưa vào thùng rác khi **cả cây con** không có mount khác hay marker của item khác (đổ thùng rác sau đó không bao giờ xóa một file system mà sync không sở hữu). Tạo `info/<tên>.trashinfo` bằng `O_EXCL` trước (Path= escape RFC 2396, tuyệt đối ở home trash, tương đối với `$topdir` ở nơi khác; `DeletionDate` giờ địa phương), rồi `RENAME_NOREPLACE` vào `files/`; trùng tên → `.2`, `.3`…; tên dài → `truncate_name` ≤ 200 byte; rút gọn ra `.`/`..`, hay file system báo `ENAMETOOLONG` → tên sinh `cpfs-trash-<hex>`. Trước khi dời: lỗi bất kỳ → entry ở nguyên chỗ, `.trashinfo` của chính mình được gỡ. **Sau khi dời: không trả lỗi nữa** (stat hỏng → `matched = false`, fsync hỏng → `durable = false`).
  - `Trashed` có trường private; `Trashed::from_record(name, stamps)` kiểm tên là một thành phần (không `/`, `.`, `..`) trước khi dùng (I6). `untrash` dời về không ghi đè, chỉ gỡ `.trashinfo` khi nó vẫn là của mình, và sau khi dời không trả lỗi.
- **Đánh đổi còn lại** (review 2026-10-15): (a) thư mục cha bị dời ra ngoài root giữa lúc đi path và lúc ghi thì file mới có thể nằm ở thư mục đã bị dời (vốn của người dùng) — cố hữu với cách đi theo fd, không phá dữ liệu; (b) khe giữa kiểm inode và `unlinkat` một tên tạm 128 bit ngẫu nhiên; (c) `replace` giữ quyền nhưng không giữ owner/ACL/xattr; (d) marker chỉ chống nhầm lẫn, không chống tiến trình cùng user cố ý giả; (e) cây con được kiểm mount/marker trước khi dời, một mount mới xuất hiện đúng trong khe đó thì không bị bắt; (f) không có birth time (một số file system) thì danh tính chỉ là (dev, inode).

## Windows (GW, D51)

`guarded_fs` có cùng kiểu và hàm trên Windows (`guarded_fs/windows/`), nên lớp `Disk` của `core-runtime` là một code chung (`GuardedDisk<P>`). Khác biệt:

- **GW1 Root.** `canonicalize` hai phía allowlist như GF1. Root chỉ được nằm trên NTFS (`GetVolumeInformationByHandleW`), vì file id chỉ ổn định và duy nhất trên NTFS; FAT/exFAT/ReFS → `Unsupported`. Mỗi lần liệt kê hay tra cứu dùng một file object mới, không dùng chung con trỏ liệt kê. Root mở bằng `FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT`; root là reparse point thì bị từ chối. Danh tính là (volume serial, file index). Marker giống GF1.
- **GW2 Kiểm lại** như GF2: mở lại path canonical, so danh tính, kiểm marker.
- **GW3 Đi path** bằng `NtCreateFile` tương đối với handle thư mục cha (`OBJ_CASE_INSENSITIVE`, `FILE_OPEN_REPARSE_POINT`), từng thành phần một, không ghép chuỗi path. Từ chối:
  - reparse point có bit name-surrogate (symlink, junction, mount point) → `Symlink`;
  - reparse point khác (placeholder cloud, dedup) → không phải nội dung (`Kind::Other`);
  - volume serial khác → `MountBoundary`;
  - marker của item khác → `NestedRoot`.

  Với tên có `~` (có thể là tên ngắn 8.3): `NtQueryDirectoryFile` trên một file object mới của thư mục cha, lọc đúng tên đó, trả tên dài và file id. Thứ mở được phải đúng là mục có tên dài trùng tên yêu cầu và cùng file id; khác thì coi như không có. Tên mà handle được mở bằng không dùng được, vì nó giữ nguyên alias (review bảo mật, M1). Tạo mới một tên trùng alias gặp "đã có", nên không bao giờ ghi vào file tên dài.
- **GW4 Ghi.** `stage` tạo `.cpfs-tmp-*` bằng `FILE_CREATE` và flush; mọi đổi tên dùng `FileRenameInformation` trên chính handle đã kiểm, `ReplaceIfExists = false`.
  - Windows không có `RENAME_EXCHANGE`, nên `commit_replace` làm hai bước: dời bản cũ (đúng danh tính `expect`) sang một tên tạm mới, rồi đưa bản mới vào. Bước hai thất bại thì đưa bản cũ về; không về được thì trả `Held` giữ bản cũ.
  - `rollback`: dời bản của mình ra, đưa bản cũ về, rồi xóa bản của mình; lá không còn là bản của mình thì trả `Kept` như GF6.
- **GW5 Xóa** chỉ file do chính lớp này tạo, bằng `FileDispositionInfo` trên handle đã kiểm danh tính và tên thật. File đang bị chương trình khác mở không chia sẻ → `Busy` (`fs.busy`, `Retryable`): không bao giờ ép.
- **GW6 Thùng rác của app:** `<root>\.cpfs-trash\<thời điểm>-<ngẫu nhiên>\<tên gốc>`, đổi tên cùng volume qua handle đã kiểm. Thư mục chỉ vào thùng rác khi cả cây con không có link hay root khác, và mọi tên trong đó giải mã được (tên UTF-16 lỗi → từ chối, review M2). Thư mục được kiểm phải đúng là thư mục sẽ bị dời (so danh tính). Không dùng Recycle Bin (W3c). Chưa có `untrash`, cũng chưa dọn thùng rác theo hạn.
- **Đánh đổi:**
  - (a) giữa hai bước của `commit_replace`, tên lá trống trong chốc lát;
  - (b) bản cũ nằm dưới một tên tạm chưa được journal ghi (journal ý định G3b chưa có): crash đúng giữa hai bước thì lần quét sau thấy file biến mất và đề xuất xóa, nên các máy khác đưa file vào thùng rác. Không mất gì: bản cũ còn dưới tên tạm và được báo là leftover. Sửa bằng journal ý định;
  - (c) `replace` không giữ ACL hay thuộc tính của bản cũ;
  - (d) `durable` luôn là `true`: dữ liệu file được flush, còn metadata NTFS do journal của file system lo.
- **Kiểm:** `tests/guarded_fs_windows.rs` chạy trên máy Windows của chủ dự án, qua gói `cpfs-windows-tests.zip` (`tools/build-windows-tests.sh`). Các ca:
  - allowlist và marker;
  - junction không bao giờ bị đi qua;
  - alias 8.3;
  - ghi, thay, rollback, giữ bản cũ;
  - file bị khóa → `Busy`;
  - đổi tên không đè, không đổi vào chính nó, đổi chỉ khác hoa/thường;
  - thư mục có junction không vào thùng rác;
  - file nháp;
  - path dài hơn 400 ký tự.

## Kiểm

Thư mục tạm qua `tempfile`; symlink ở thư mục giữa và ở lá; root bị dời/thay giữa chừng; marker thiếu/sai/là symlink/là FIFO; người dùng lưu đè trong lúc kiểm bản cũ; thư mục hay file khác bị tráo vào trước commit; tên tạm bị tráo trước khi dọn; root lồng; dời vào chính nó; quyền file; bind mount trong `unshare -rm` (máy không có user namespace thì báo SKIP, không tính là qua). Đối chứng: tắt từng kiểm làm test fail.

## Task

| Task | Acceptance (tối đa 3) | Files |
|---|---|---|
| G1 — Root và đi path | GF1–GF3; symlink/root đổi/marker bị chặn; 0 thao tác ngoài root | Cargo.toml, src/lib.rs, src/guarded_fs/mod.rs, tests/guarded_fs.rs |
| G2 — Ghi an toàn | GF4 `write_new`/`replace`/`rename` không mất bản nào; fsync | src/guarded_fs/write.rs, tests/guarded_fs.rs |
| G3 — Thùng rác freedesktop + app | ADR-007 §1–§2 không bao giờ xóa hẳn khi lỗi; tên dài | src/trash/*.rs |
