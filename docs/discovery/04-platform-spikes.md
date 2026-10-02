# 04 — Spike nền tảng (Phase 1, P1.2)

- **Bắt đầu:** 2026-10-02
- **Trạng thái:**
  - Ubuntu: **xong** (mục 1).
  - Android: đã có toolchain và APK, chờ điện thoại cắm vào máy 26.04 (mục 2).
  - Windows: chờ chủ dự án chạy `windows-probe.exe` (mục 3).
  - R8: nghiên cứu xong (mục 4).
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

## 2. Android (ColorOS 16): đã build xong, chờ điện thoại

Chủ dự án đã duyệt ngày 2026-10-02 (trả lời "ok cả 3"):
- dựng toolchain trên máy 26.04;
- dùng điện thoại thật qua adb;
- đo khi rút cáp.

**Toolchain** (`~/cpfs-spike/install-android-toolchain.sh`): cài ở mức user, không sudo; mọi file tải về đều kiểm tra SHA-256 công bố; tổng khoảng 4 GB.

| Thành phần | Phiên bản | Ghi chú |
|---|---|---|
| AGP | 9.4.0 (09/2026) | Bảng tương thích: Gradle ≥ 9.6.0, Build Tools 36.0.0, NDK mặc định 28.2.13676358, JDK ≥ 17. Nguồn: <https://developer.android.com/build/releases/gradle-plugin>. Kotlin tích hợp sẵn, không cần plugin `kotlin-android`: <https://developer.android.com/build/migrate-to-built-in-kotlin> |
| Gradle | 9.6.0 | Proxy khai báo tường minh trong `gradle.properties` của project. Heap 1.5 GB, không để daemon chạy nền |
| SDK | cmdline-tools 15859902, platform 36, build-tools 36.0.0, platform-tools 37.0.1, NDK r28c | Đã chấp nhận Android SDK License |
| JDK | OpenJDK 25 có sẵn trên máy | |
| Rust | 1.99.0 + `aarch64-linux-android`, `cargo-ndk` 4.1.2 | |
| UniFFI / JNA / WorkManager | 0.32.2 / 5.19.1 / 2.12.0 | UniFFI yêu cầu JNA ≥ 5.12.0: <https://mozilla.github.io/uniffi-rs/latest/kotlin/gradle.html> |

**App thử** [`spikes/android-probe`](../../spikes/android-probe/):
- Package `vn.cpfsspike.probe`, minSdk 34, target 36, chỉ build cho arm64-v8a.
- Package name riêng cho spike, để không dùng mất tên của app thật (R8).
- Build: `build.sh` → `app-debug.apk` 8.6 MB, chạy được ngay lần đầu.

| Nút / thành phần | Đo hạng mục |
|---|---|
| Lõi Rust gọi qua UniFFI: `core_info()`, `sha256_file()` | Gọi Rust qua JNA trên máy thật; Rust đọc được file trong bộ nhớ chung |
| WorkManager periodic 15 phút: `tick` (không ràng buộc) và `sync` (cần mạng) | (a)(b): thời điểm app được chạy khi màn hình tắt hoặc máy ở Doze, trước và sau khi chỉnh cài đặt ColorOS |
| UIDT "Sync now" | Mẫu cho nút "Sync ngay" |
| FGS `shortService` 30 s | Mẫu FGS ngắn, không phải service thường trú (B1) |
| Storage tests trong `/storage/emulated/0/CpfsSpike/` | (c) All files access; (e) casefold `A.txt`/`a.txt`, NFC/NFD, ghi file tạm rồi rename (`renameTo` và `ATOMIC_MOVE`), `setLastModified` rồi đọc lại; (f) đánh dấu `IS_TRASHED` không qua hộp thoại; (d) FileObserver, kể cả thay đổi từ adb |
| "Trash through the system dialog" | (f) `MediaStore.createTrashRequest` với file không phải media |

Mỗi sự kiện được ghi một dòng JSON vào `files/probe.log`, kèm Doze, standby bucket, trạng thái giới hạn chạy nền, tối ưu pin, mạng, pin và trạng thái sạc. Lấy log bằng `adb shell run-as vn.cpfsspike.probe cat files/probe.log`.

## 3. Windows 11: chưa chạy

Agent không truy cập được máy Windows, nên chủ dự án sẽ tự chạy [`spikes/windows-probe`](../../spikes/windows-probe/src/main.rs).
- **Build:** cross-compile cho `x86_64-pc-windows-gnu` trong container `rust:1-slim-bookworm` có mingw. Manifest `longPathAware` được nhúng bằng `embed-manifest`.
- **File:** `windows-probe.exe`, sha256 `674e9bb85317c70cf11c5ab9b9746914228ae4e3bcdae26df55b61ff50b716f2`. Có một bản chép ở `~/cpfs-spike/` trên máy 26.04.
- **Phạm vi:** chạy bằng user thường, chỉ ghi vào `%TEMP%\cpfs-spike`. Các bước còn lại chỉ đọc. Báo cáo lưu ở `%TEMP%\cpfs-spike-report.txt`.

| Ca | Câu hỏi cần trả lời |
|---|---|
| W1 | Đưa vào Recycle Bin, liệt kê, khôi phục bằng crate `trash` có giữ nguyên nội dung không |
| W2 | Khôi phục vào một chỗ đã có file: báo `RestoreCollision` hay ghi đè |
| W3a/b/c | Đường dẫn dài hơn 300 ký tự: `std` (tự thêm `\\?\`); `CreateFileW` với đường dẫn thường (có manifest, phụ thuộc `LongPathsEnabled`); và **crate `trash` có xóa hẳn file thay vì đưa vào Recycle Bin không**. Mã nguồn crate bỏ tiền tố `\\?\` và dùng cờ `FOF_WANTNUKEWARNING` |
| W4 | File đang bị khóa giống Word (mở không chia sẻ): rename, `ReplaceFileW` và `trash::delete` báo lỗi gì; sau khi mở khóa thì `ReplaceFileW` có chạy được không |
| W5 | Hai tên chỉ khác hoa/thường; đổi tên chỉ đổi hoa/thường |
| W6 | Ký tự cấm, tên dành riêng (`CON`, `NUL.txt`, `com1.log`), tên có dấu chấm hoặc dấu cách ở cuối. Đặc biệt: `a:b.txt` có âm thầm tạo ra alternate data stream không |
| W7 | Tên dạng NFC và NFD có thành hai file riêng không |
| W8 | Placeholder OneDrive: chỉ đếm thuộc tính, không mở file và không in tên file |
| W9 | Controlled Folder Access đang bật hay tắt |

**Phát hiện khi đọc mã nguồn `trash` 5.2.9 trên Windows (UNVERIFIED, W2/W3 sẽ kiểm chứng):**
- `restore_all` kiểm tra `exists()` trước, rồi gọi `IFileOperation` với `FOF_NO_UI`, mà cờ này có nghĩa "Yes to All". Nếu có file mới xuất hiện đúng vào khoảng giữa hai bước thì file đó có thể bị ghi đè.
- `delete` dùng `FOF_WANTNUKEWARNING`. Khi không đưa được vào Recycle Bin, Windows có thể hỏi có xóa hẳn không, hoặc xóa hẳn luôn.

## 4. R8 — developer verification cho app sideload

Agent nghiên cứu lấy nguyên văn các trang chính thức bằng curl qua proxy ngày 2026-10-02.

| Dữ kiện | Nguồn |
|---|---|
| Từ **2026-09-30**, mới áp dụng ở Brazil, Indonesia, Singapore và Thái Lan, và chỉ kiểm tra app cài từ 7 store tham gia, trong đó có "OPlus (OPPO App Market)". "we will expand these protections globally for all apps on certified Android devices in **2027**." Chưa có ngày riêng cho Việt Nam (UNVERIFIED) | <https://developer.android.com/developer-verification/guides>, <https://android-developers.googleblog.com/2026/03/android-developer-verification-rolling-out-to-all-developers.html> |
| Ở giai đoạn hiện tại, cài APK trực tiếp (sideload) chưa bị kiểm tra: "if users sideload your app directly, these new verification requirements won't apply to your app yet" | <https://developer.android.com/developer-verification/guides/faq> |
| **`adb install` luôn được miễn**: "you are free to install apps without verification with ADB"; "The waiting period does not apply to ADB installs" | như trên |
| Khi đã áp dụng thì vẫn có "advanced flow": Developer options → "Allow apps from unverified developers", chờ 24 giờ, rồi giữ bật trong 7 ngày hoặc vĩnh viễn. Bản cập nhật của app chưa đăng ký chỉ cài được khi advanced flow đang bật hoặc qua adb | <https://support.google.com/android/answer/17588095>, FAQ |
| Tài khoản **limited distribution** miễn phí: tối đa 20 thiết bị, không cần giấy tờ tùy thân, chỉ cho cá nhân. Phải dùng package name **chưa từng xuất hiện** trên Android, và khai SHA-256 của chứng chỉ khóa ký app. "If you lose your signing key you won't be able to register your packages." | <https://support.google.com/android-developer-console/answer/17131204>, <https://support.google.com/android-developer-console/answer/16640821> |
| App đã cài trước khi áp dụng có còn chạy được không: UNVERIFIED | — |

**Hệ quả, chưa phải quyết định, chờ chủ dự án xác nhận R8:**
- Hiện nay sideload APK lên điện thoại OPPO vẫn chạy bình thường.
- Trước đợt áp dụng toàn cầu năm 2027 cần: (1) chọn sớm một package name riêng, chưa từng dùng; (2) giữ khóa ký app thật an toàn, ngoài repo, có bản sao lưu; (3) chọn một trong ba cách: đăng ký tài khoản limited distribution miễn phí, cài và cập nhật qua `adb`, hoặc bật advanced flow.
- Spike P1.2 cài bằng `adb`, nên không bị ảnh hưởng.
