# 02 — Ghi chú nghiên cứu (Discovery)

- **Thu thập:** 2026-10-01, do 2 research subagent thực hiện bằng WebSearch/WebFetch.
- **Nhãn tin cậy:** **[V]** đã đọc nguồn chính thức/primary · **[S]** nguồn thứ cấp (blog, forum, issue) · **[U]** chưa xác minh hoặc là suy luận.
- **Cách dùng:** đây là **điểm xuất phát**, chưa phải sự thật cuối cùng. Trước khi code dựa vào một mục nào đó, phải xác minh lại bằng skill `source-driven-development` với đúng version đang dùng. Mục [U] phải được kiểm chứng bằng spike ở Phase 1.

---

## Phần B — Ràng buộc nền tảng

### B1. Android 16: chạy nền
- **Các loại FGS:**
  - `dataSync` cần `FOREGROUND_SERVICE_DATA_SYNC`. App target 15+ không được khởi động nó từ `BOOT_COMPLETED`.
  - `connectedDevice` dành cho "external devices that require … network connection".
  - `specialUse` cần ghi lý do. [V] https://developer.android.com/develop/background-work/services/fgs/service-types
- **Timeout:**
  - `dataSync` (và `mediaProcessing`) chỉ được tổng **6 giờ/24 giờ**. Bộ đếm reset khi người dùng đưa app ra foreground.
  - Hết hạn thì `onTimeout()` được gọi, app có vài giây để `stopSelf()`, không thì crash.
  - Các loại khác (kể cả `connectedDevice`) không bị giới hạn này. Android 16 không đổi gì ở đây. [V] https://developer.android.com/develop/background-work/services/fgs/timeout
- **Khởi động FGS từ nền** bị chặn, trừ các trường hợp miễn: người dùng **tắt tối ưu pin** cho app, FCM high-priority, exact alarm do người dùng yêu cầu. [V] https://developer.android.com/develop/background-work/services/fgs/restrictions-bg-start
- **UIDT job** (Android 14+):
  - Cần `RUN_USER_INITIATED_JOBS`, và chỉ được lên lịch khi app đang hiển thị.
  - Không bị tính quota hay standby bucket. Phải đặt network constraint.
  - Không được periodic. Không dùng cho tính năng tự động. WorkManager không hỗ trợ.
  - [V] https://developer.android.com/develop/background-work/background-tasks/uidt
- **Quota job thường theo standby bucket:**
  - Active: 20 phút/60 phút (mới ở Android 16).
  - Working set: 10 phút/4 giờ. Frequent: 10 phút/12 giờ.
  - Rare: 10 phút/24 giờ và bị tắt network. Restricted: 1 lần/ngày.
  - WorkManager periodic tối thiểu 15 phút. [V] https://developer.android.com/topic/performance/power/power-details
- **Thay đổi về job ở Android 16:** quota áp cả trong bucket Active, và áp cho job chạy cùng lúc với FGS. [V] https://developer.android.com/about/versions/16/behavior-changes-all
- **Doze** cắt network và hoãn job tới cửa sổ bảo trì. **Cached-app freezer** đóng băng process 10 giây sau khi vào trạng thái cached (Android 14+). [V] https://developer.android.com/training/monitoring-device-state/doze-standby · https://source.android.com/docs/core/perf/cached-apps-freezer
- **Quyền truy cập mạng LAN:** opt-in trên Android 16. Bắt buộc `ACCESS_LOCAL_NETWORK` khi target 37. Liên quan đến A5 LAN direct. [V] https://developer.android.com/privacy-and-security/local-network-permission
- **Mẫu đáng tin cậy nhất** [U, tổng hợp]:
  - WorkManager periodic, mỗi lần chạy <10 phút và resume được.
  - UIDT cho nút "Sync ngay" và cho file lớn.
  - FGS `connectedDevice` ngắn hạn chỉ trong phiên truyền chủ động.
  - Hướng dẫn người dùng đặt pin ở chế độ **"Unrestricted"**.
  - **Không bao giờ giả định có service thường trú.**

### B2. ColorOS 16
- Dựa trên Android 16. Ra mắt Trung Quốc 2025-10-15 [S], bản global ra cùng Find X9 ngày 2025-10-28 [V ngày phát hành]. Đến 2026-08 đã lên 16.1 [S].
  - https://www.oppo.com/en/newsroom/press/oppo-find-x9-series-coloros-16-global-launch-camera-battery-performance/
- Trang OPPO trên dontkillmyapp đã cũ (ColorOS 6). Hướng dẫn ở đó: khóa app trong Recents, bật trong Startup manager, tắt tối ưu pin. [V] https://dontkillmyapp.com/oppo · https://dontkillmyapp.com/oneplus
- Đường dẫn trên ColorOS 15: Settings › Apps › App management › app › Battery usage › **Allow background activity**, và tắt chế độ tiết kiệm pin. [S] Mục "Auto launch" chưa xác nhận [U]. **Chưa có tài liệu OPPO chính thức cho ColorOS 16**, nên phải đo bằng spike.

### B3. Android: lưu trữ
- **All files access** (`MANAGE_EXTERNAL_STORAGE`) cho đọc/ghi toàn bộ shared storage, **trừ** `Android/data` và `Android/obb`. Bản sideload chỉ cần người dùng bật toggle. Chính sách Play không xếp "sync" vào các use case được phép, nhưng không liên quan vì dự án sideload (A6). [V] https://developer.android.com/training/data-storage/manage-all-files · https://support.google.com/googleplay/android-developer/answer/10467955
- ⚠️ **Developer verification cho app sideload** trên thiết bị certified:
  - Brazil, Indonesia, Singapore, Thái Lan: từ 2026-09-30. **Toàn cầu: từ 2027.**
  - Có loại tài khoản giới hạn 20 thiết bị cho hobbyist.
  - → Rủi ro cho A6, xem HANDOFF mục 9. [V] https://developer.android.com/developer-verification
- **SAF** không chọn được root, `Download`, `Android/data`. Quyền bị mất khi thư mục bị di chuyển. Duyệt nhiều file có thể chậm. [V] https://developer.android.com/training/data-storage/shared/documents-files
- **FUSE** làm random I/O chậm tới 2 lần. [V] https://source.android.com/docs/core/storage/scoped
- **FileObserver** (inotify) chạy được trên `/sdcard` qua FUSE ở Android 16. Đã test trên Pixel/Galaxy, **chưa test trên ColorOS**. Không đệ quy, nên cần 1 watch cho mỗi thư mục. [V] https://snee.la/pdf/pubs/file-notification-attacks.pdf · https://man7.org/linux/man-pages/man7/inotify.7.html
- **Không phân biệt hoa/thường:** thiết bị lên đời với Android 11+ dùng casefolding cho shared storage. `A.txt` và `a.txt` sẽ đụng nhau, và nhiều khả năng cả cặp NFC/NFD cũng vậy [U]. [V] https://source.android.com/docs/core/storage/sdcardfs-deprecate · https://docs.kernel.org/admin-guide/ext4.html
- ⚠️ **Bản vá 2026-09:** có báo cáo rằng một fix trong MediaProvider thu hồi quyền SAF khi file bị unlink hoặc rename, làm hỏng pattern ghi file tạm rồi rename. [S] https://github.com/syncthing/syncthing/issues/10887 → phải test pattern ghi nguyên tử trên máy đã cập nhật.
- **mtime:** `setLastModified()` có thể thất bại. Cách làm: ghi xong thì đọc lại giá trị mtime thực tế và lưu vào index. `MediaStore.getGeneration()` là con trỏ thay đổi bền hơn. [V]/[S]
- **Thùng rác MediaStore:** file bị trash được đổi tên thành `.trashed-<expiry>-name`, giữ 30 ngày. File đang ghi dở mang tên `.pending-<expiry>-name`, giữ 7 ngày. [V] https://android.googlesource.com/platform/packages/providers/MediaProvider/+/refs/heads/main/src/com/android/providers/media/util/FileUtils.java → (1) **phải ignore** `.trashed-*`/`.pending-*`; (2) đây là ứng viên cho R7, cần spike xem dùng được cho file không phải media khi có All-files access hay không.

### B4. Windows 11
- **Tên và đường dẫn:**
  - Case-insensitive mặc định.
  - Cấm các ký tự `< > : " / \ | ? *` và ký tự điều khiển 1–31.
  - Tên dành riêng `CON PRN AUX NUL COM1–9 LPT1–9`, kể cả khi có đuôi (`NUL.txt`).
  - Không được kết thúc bằng dấu cách hoặc dấu chấm.
  - MAX_PATH 260. Đường dẫn dài cần **cả** `LongPathsEnabled=1` **lẫn** manifest `longPathAware`.
  - NTFS không chuẩn hóa Unicode. [V] https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file · https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation
- **Thời gian file:** độ phân giải 100 ns. FAT lưu giờ địa phương với độ phân giải 2 s. [V]
- **File bị khóa:** Word tạo file `~$…`. `ReplaceFile` có thể fail với `ERROR_UNABLE_TO_REMOVE_REPLACED`, nên phải retry với backoff. [V]
- **Controlled Folder Access** (mặc định tắt): khi bật thì chặn ghi vào Documents/Music…, allowlist theo đường dẫn exe chính xác. [V] https://learn.microsoft.com/en-us/defender-endpoint/controlled-folders
- **Cloud placeholder** (OneDrive Files On-Demand, `RECALL_ON_DATA_ACCESS`): chỉ cần đọc là file bị tải về, nên mặc định bỏ qua. **ADS**: bỏ qua. **Symlink**: cần quyền admin hoặc Developer Mode. [V]
- **Service** chạy ở session 0, không tương tác được với người dùng. Microsoft khuyến nghị dùng helper chạy theo user. → **Nên chạy agent như process của user lúc logon**: nhờ vậy truy cập được Recycle Bin của đúng user và gửi được thông báo. [V] https://learn.microsoft.com/en-us/windows/win32/services/interactive-services
- **ReadDirectoryChangesW** hỗ trợ cả subtree. Khi tràn buffer thì trả về 0 byte hoặc `ERROR_NOTIFY_ENUM_DIR`, lúc đó **phải quét lại**. [V]

### B5. Ubuntu 26.04 LTS
- "Resolute Raccoon", phát hành **2026-04-23**, hỗ trợ 5 năm. Đường nâng cấp 24.04 → 26.04.1 mở ngày 2026-09-29. [V] https://discourse.ubuntu.com/t/ubuntu-26-04-resolute-raccoon-lts-released/80833
- **Mặc định mới** [V] https://documentation.ubuntu.com/release-notes/26.04/summary-for-lts-users/:
  - Kernel 7.0, **systemd 259** (bỏ cgroup v1), **Python 3.14**.
  - **sudo-rs** là `sudo`.
  - **rust-coreutils** là coreutils mặc định, bản GNU có tiền tố `gnu`. → Script cài đặt phải được test trên đúng máy.
  - GNOME 50, Wayland-only.
  - **chrony với NTS**. Sau proxy công ty NTS có thể bị chặn, gây lệch đồng hồ [U]. Đây là thêm một lý do để không dùng mtime giữa các máy để quyết định.
- **inotify:** giới hạn theo user (`max_user_watches` ≈ 1% RAM), không đệ quy, có thể tràn với `IN_Q_OVERFLOW` và lúc đó phải quét lại. fanotify không cần quyền root, nhưng không watch được cả mount. [V] https://man7.org/linux/man-pages/man7/inotify.7.html
- **Proxy và systemd:**
  - Process do system manager khởi chạy **không** kế thừa env. Chỉ nhận `Environment=`/`EnvironmentFile=`/`DefaultEnvironment=`.
  - **User manager có đọc `/etc/environment`**, nên unit `systemd --user` kế thừa được proxy.
  - Kiểm tra bằng `systemd-run [--user] -P env`. [V] https://manpages.ubuntu.com/manpages/resolute/en/man5/systemd.exec.5.html · https://manpages.ubuntu.com/manpages/resolute/en/man5/environment.d.5.html
  - → **Nên chạy agent dưới dạng `systemd --user`** (kèm `loginctl enable-linger` để chạy cả khi chưa đăng nhập). Cách này truy cập đúng `~/.local/share/Trash`. Vẫn nên khai báo proxy tường minh trong config.
- **Snap:** interface `home` không cho truy cập file ẩn. Nếu cần sync thư mục ẩn thì tránh phân phối bằng snap strict. [V]

### B6. Bảng cạm bẫy đa nền tảng → cách xử lý
| Cạm bẫy | Cặp nền tảng | Xử lý |
|---|---|---|
| Tên chỉ khác hoa/thường, rename chỉ đổi hoa/thường | Linux → Win/Android | Phát hiện đụng độ bằng khóa casefold. Rename qua một tên tạm. Đụng độ thì coi là xung đột, **không ghi đè** |
| NFC và NFD (bàn phím tiếng Việt có thể sinh cả hai dạng [U]) | tất cả | So sánh bằng khóa NFC, giữ nguyên byte gốc, đánh dấu các cặp trùng sau chuẩn hóa |
| Tên cấm hoặc dành riêng trên Windows | Linux/Android → Win | Validate trước khi gửi. Bỏ qua kèm báo cáo, hoặc escape có thể đảo ngược |
| Path >260 ký tự, tên >255 byte (ext4) | Win ↔ Linux/Android | Dùng `longPathAware` + `\\?\`, kiểm tra độ dài byte trên máy đích |
| Symlink | → Win/Android | Không follow. Bỏ qua kèm báo cáo |
| File rác (`desktop.ini`, `Thumbs.db`, `.DS_Store`, `.pending-*`, `.trashed-*`, `~$*`), file dở (`.crdownload`, `.part`, `.tmp`) | tất cả | Danh sách ignore mặc định. Chỉ hash khi size và mtime đã ổn định |
| Lệch đồng hồ, FAT lưu giờ địa phương, độ chính xác mtime khác nhau | tất cả | **Không bao giờ chọn bản thắng theo mtime.** Phát hiện thay đổi so với trạng thái đã sync (size, mtime, file-id, hash). So mtime có dung sai |
| File lớn | nhất là Android | Hash theo chunk, lưu offset để resume |
| Watcher tràn buffer | tất cả | Watcher chỉ là gợi ý. Luôn có quét định kỳ, và quét lại ngay khi nhận tín hiệu overflow |

### B7. Hệ quả cho thiết kế, do research agent đề xuất và chưa phải quyết định
1. Mỗi máy có index riêng, với tombstone hoặc version vector. Chỉ file **chưa từng thấy** mới được coi là "thiếu".
2. Phát hiện xung đột theo hash nội dung so với trạng thái đã sync. Ưu tiên D3 chỉ áp khi cả hai bên đã thay đổi.
3. Dùng một khóa path chuẩn chung (NFC + casefold). Không bao giờ tạo file sẽ đụng độ trên Windows hoặc Android.
4. Watcher chỉ là gợi ý: luôn kèm quét định kỳ.
5. Android: WorkManager + UIDT + FGS ngắn hạn. Transfer resume được. Hiển thị "lần sync cuối".
6. **Browse Android khi máy đang Doze/bị đóng băng**: phục vụ từ **snapshot index** mới nhất, kèm thời điểm cập nhật. Chỉ browse trực tiếp khi app đang ở foreground hoặc có FGS. → Cần chủ dự án duyệt (HANDOFF Q8).
7. Ubuntu: `systemd --user` + proxy tường minh. Windows: process của user lúc logon, manifest `longPathAware`, retry khi bị sharing violation.
8. Dùng hash và số thứ tự (sequence) thay cho so mtime giữa các máy. Ghi lại độ lệch đồng hồ khi handshake.

---

## Phần A — Sync engine, proxy và relay

_(Đang chờ báo cáo của research agent thứ hai. Phần này sẽ được bổ sung vào bên dưới.)_
