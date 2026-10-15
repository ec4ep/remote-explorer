# SPEC-platform-adapters

D22/D25: triển khai theo CLAUDE.md (lớp thao tác path có giới hạn), SPEC §5 (I6), ADR-003 §7–§10, ADR-006, ADR-007, ADR-008 §3. Đây là crate duy nhất được gọi API xóa, đổi tên, ghi đè (CONSTRAINTS §3.1). Lát đầu: Linux và Android qua các syscall `*at` của `rustix` (không `unsafe`); Windows là lát riêng sau probe W1–W3.

## Lớp chặn path (`guarded_fs`)

- **GF1 Root.** `GuardedRoot::open(path, allowlist, item)`: `realpath` của path phải bằng `realpath` của một mục trong allowlist; root mở bằng `O_DIRECTORY|O_NOFOLLOW`; marker `.cpfs-root` là file thường (không symlink) chứa đúng `SyncItemId` của item: đó là bằng chứng sở hữu. Thiếu marker, marker khác item, root là symlink hay không phải thư mục → từ chối. `init` chỉ tạo marker khi chưa có (`O_EXCL`), là hành động người dùng xác nhận ở tầng trên.
- **GF2 Kiểm lại trước mỗi thao tác ghi.** Path canonical của root vẫn trỏ tới đúng (dev, inode) đã mở, và marker còn khớp; không thì `RootChanged`/`MarkerMissing`, không làm gì (I9).
- **GF3 Chỉ `ValidPath<P>` chạm đĩa** (PM12), luôn ≥ 1 thành phần nên root không bao giờ bị sửa. Đi từng thành phần từ fd của root bằng `openat(O_DIRECTORY|O_NOFOLLOW)`: symlink ở bất kỳ đâu → `Symlink`; khác `st_dev` **hoặc khác mount ID** (`statx STATX_MNT_ID`, bắt cả bind mount cùng thiết bị) → `MountBoundary`; thư mục giữa đường có marker của item khác → `NestedRoot`. Không bao giờ nối chuỗi path rồi mở lại. File được mở với `O_NONBLOCK` và kiểm loại sau khi mở, nên FIFO/thiết bị không làm treo agent.
- **GF4 Ghi hai bước.** `stage` ghi nội dung vào `.cpfs-tmp-<128 bit>` cùng thư mục (`O_CREAT|O_EXCL`, 0600), `fsync`, và trả `Staged` có tên tạm + (dev, inode): caller ghi journal (ADR-008 §3) **trước** khi có gì bị dời. Rồi:
  - `commit_new`: quyền theo umask (đọc `/proc/self/status`, không đổi umask), `renameat2(RENAME_NOREPLACE)`; đích đã có → trả lại `Staged`. `write_new` = `stage` + `commit_new` + dọn.
  - `commit_replace(staged, expect)`: đích phải còn là file thường có đúng inode `expect` (cái caller đã quét), staged được gán quyền của bản cũ, rồi `renameat2(RENAME_EXCHANGE)`; sau đổi chỗ kiểm thứ bị dời đúng là `expect`, không thì đổi lại. Trả `Displaced` giữ bản cũ dưới chính tên tạm đã ghi journal.
  - `keep_as` (`NOREPLACE`), `rollback`, `reattach(path, temp)` cho khôi phục sau crash, `rename` (`NOREPLACE`, không dời vào chính nó, không dời root của item khác), `create_dir`.
- **GF5 Lỗi** có mã `fs.<tên>`: `NotAllowed`, `RootMissing`, `MarkerMissing`, `MarkerMismatch`, `RootChanged`, `NestedRoot`, `Symlink`, `MountBoundary`, `Denied` (`NeedsUser`); `NotADirectory`, `Exists`, `NotFound`, `NotAFile`, `IntoItself` (`Rejected`); `Raced`, `Io` (`Retryable`); `Unsupported` (`Invariant`). fsync thư mục lỗi **sau** khi thay đổi đã xảy ra không bị báo thành thất bại: kết quả mang `durable = false`.
- **GF6 Chỉ xóa inode do chính mình tạo.** Lớp này chỉ `unlink` một tên tạm khi nó vẫn là đúng inode đã staged; mọi thứ khác bị dời (bản cũ, bản lưu mới hơn của người dùng, thứ do tiến trình khác tráo vào) được trả về dưới dạng `Displaced`, và **mọi lỗi đều trả lại handle** (`Held`, `Failure::NotDone`). `rollback` không đổi chỗ nếu lá đã không còn là bản staged của mình (người dùng vừa lưu): bản mới nhất ở lại, bản cũ được trả về để giữ (ADR-003 §7 bước 5).
- **Đánh đổi còn lại** (review 2026-10-15): (a) thư mục cha bị dời ra ngoài root giữa lúc đi path và lúc ghi thì file mới có thể nằm ở thư mục đã bị dời (vốn của người dùng) — cố hữu với cách đi theo fd, không phá dữ liệu; (b) khe giữa kiểm inode và `unlinkat` một tên tạm 128 bit ngẫu nhiên; (c) `replace` giữ quyền nhưng không giữ owner/ACL/xattr; (d) marker chỉ chống nhầm lẫn, không chống tiến trình cùng user cố ý giả.

## Kiểm

Thư mục tạm qua `tempfile`; symlink ở thư mục giữa và ở lá; root bị dời/thay giữa chừng; marker thiếu/sai/là symlink/là FIFO; người dùng lưu đè trong lúc kiểm bản cũ; thư mục hay file khác bị tráo vào trước commit; tên tạm bị tráo trước khi dọn; root lồng; dời vào chính nó; quyền file; bind mount trong `unshare -rm` (máy không có user namespace thì báo SKIP, không tính là qua). Đối chứng: tắt từng kiểm làm test fail.

## Task

| Task | Acceptance (tối đa 3) | Files |
|---|---|---|
| G1 — Root và đi path | GF1–GF3; symlink/root đổi/marker bị chặn; 0 thao tác ngoài root | Cargo.toml, src/lib.rs, src/guarded_fs/mod.rs, tests/guarded_fs.rs |
| G2 — Ghi an toàn | GF4 `write_new`/`replace`/`rename` không mất bản nào; fsync | src/guarded_fs/write.rs, tests/guarded_fs.rs |
| G3 — Thùng rác freedesktop + app | ADR-007 §1–§2 không bao giờ xóa hẳn khi lỗi; tên dài | src/trash/*.rs |
