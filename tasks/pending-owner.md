# Quyết định và câu hỏi gom cuối các Sprint

Theo yêu cầu D25, file này giữ các mục cần chủ dự án trả lời một lần sau Sprint cuối. Không dùng file này để dừng việc triển khai cục bộ. Không lưu token, khóa hay thông tin đăng nhập ở đây.

## Quyết định đang áp dụng

- Tiếp tục các Sprint trong `tasks/sprints.md`; kiểm thử bằng dữ liệu giả và Drive giả trước. Client Drive thật được implement nhưng không thực hiện request tới Google API trong phiên.
- Giữ core dùng Rust, Android Kotlin/Compose/UniFFI, Ubuntu làm hub. Ưu tiên bản đồng bộ end-to-end có kiểm recovery rồi đo hiệu năng.
- Gate spec/ADR/kế hoạch là tự kiểm theo D22–D25. Dựng công cụ phát triển cục bộ khi cần để build, giữ phiên bản và nguồn chính thức trong ledger.
- K1 review đã phát hiện và sửa C8: bật kiểm license dev-dependencies, thêm GPL/MIT controls. Bỏ numeric accessor của peer time; kiểm compiler riêng cho lối chuyển peer→local. Bổ sung property domain lịch, kiểm fractional overflow và byte input redaction.
- D26: ICU4X 2.3.0 dùng ba bảng đồng bộ; wire v2 header binary bounded với root/scope/object/epoch binding; mã ghép I128+S128 dài52 ký tự. Chưa có client v1, nên từ chối v1 thay vì đoán định dạng.
- Security review C1–C3 đã có standalone hostile probes. Khi nối các module: issuer lấy từ current hub config đã xác thực; manifest giữ original Blob Domain (term/trust_n của lần mã hóa); transfer chỉ publish khi STREAM+SHA/size+guarded FS kiểm thành công. Root admission ledger bền và revoked anchor term/seq/hash vẫn là việc implementation tiếp, không tự coi đã hoàn tất.
- D27 (2026-10-15): drive-channel dùng tokio 1.53.1 + hyper 1.11.0 (HTTP/1.1) + rustls(ring) + webpki-roots, tự mở CONNECT tới proxy trong `src/net/` (điểm connect duy nhất). Trait `DriveChannel` có `FakeDrive` và contract suite; suite sẽ chạy lại trên Drive thật khi có quyền.
- Review C4 (2026-10-15): đã sửa restore theo floor, signer trust list có kiểm, admission lấy inviter từ trust state. Còn phải làm trước khi phát hành client: revoked anchor term/seq/hash trong CPT2 (M2) và ledger spent-invitation bền ở index.
- ADR-004 §10 sửa: giữ mọi `trust_list` trên Drive (nhỏ) để máy offline lâu nối lại chuỗi; trước đây giữ 2 bản sẽ làm máy lỡ ≥ 2 lần đổi bị kẹt.
- (Lịch sử) Ba điểm UNVERIFIED của emulator Google Drive không còn áp dụng: D42 bỏ Drive.

## Đã trả lời (2026-10-15)

Toàn bộ danh sách câu hỏi đã có câu trả lời, ghi thành D30–D39 trong DECISIONS.

## Cần chủ dự án duyệt (gom 2026-10-15)

> **2026-10-16: chủ dự án duyệt cả bảng (D48).** Floor-guard `8e8c74b`; `deny.toml` + S-OQ7 `7705409`; binary `cpfs-agent` `94a3cf6`; mô phỏng runtime thật `1ca3384`. H8 vẫn chờ depot thật chạy trên Windows; agent báo trước khi gửi dữ liệu giả.

| Mục | Đề xuất của agent | Vì sao cần duyệt |
|---|---|---|
| Che chuỗi bí mật trong báo cáo của floor-guard | `tools/floor-guard.mjs` dòng 107 chỉ che chuỗi ≥ 20 ký tự có **cả chữ lẫn số**. Token chỉ gồm chữ không bị che: ca đối chứng G30 (token giả ngẫu nhiên) fail khoảng 0,2% số lần chạy, đã gặp một lần ở `check.sh task` 2026-10-15 (chạy lại thì qua). Đề xuất: che mọi chuỗi ≥ 20 ký tự có chữ và (có số **hoặc** dài ≥ 32), và cho G30 thêm một token chỉ gồm chữ. Đây là siết bar | Mọi sửa đổi file guard đều bị chính guard chặn (`guard-changed`), phải chủ dự án review và commit riêng |
| S-OQ7: cho `sim-harness` chạy `core-runtime`/`transfer` thật | Thêm `cpfs-sim-harness` vào `wrappers` của `cpfs-transfer`, `cpfs-core-runtime` (và `cpfs-scanner` khi có) trong `deny.toml`, chỉ ở `[dev-dependencies]`. Khi đó mô phỏng ngẫu nhiên (I3/I7/I8) chạy trên vòng hub/thành viên thật với `MemoryDepot` có tiêm lỗi | Nới `wrappers` là nới policy |
| `deny.toml`: dòng `wrappers = []` của `cpfs-agent-desktop`, `cpfs-core-ffi` | **Đã xác nhận 2026-10-15** (worktree tạm, không commit): tạo crate `cpfs-agent-desktop` thì `cargo deny check bans` báo `crate 'cpfs-agent-desktop' is explicitly banned` ở chính dòng đó. Đề xuất xóa hai dòng lúc tạo crate (binary/cdylib vốn không ai phụ thuộc vào được). Đây là việc duy nhất còn chặn binary agent: mọi thứ khác (cấu hình, khởi động, kết nạp, thu hồi) đã có trong `core-runtime::Agent`, binary chỉ còn đọc file cấu hình và gọi `round()` | Sửa `deny.toml` |
| H8: chạy depot thật qua Internet với dữ liệu giả | Chạy `cpfs-depot` trên máy Windows sau tunnel, máy công ty gửi vài object giả (byte ngẫu nhiên đã mã hóa, không phải file thật) để đo độ trễ/thông lượng thật | CLAUDE.md: upload ra Internet để test cần đồng ý từng lần |

## Cần chủ dự án duyệt (2026-10-16)

> **2026-10-16: chủ dự án duyệt bảng lint riêng của `platform-adapters` (D52).** Commit riêng; code Windows commit sau đó.

| Mục | Đề xuất của agent | Vì sao cần duyệt |
|---|---|---|
| Bảng lint riêng của `platform-adapters` (W1, D51) | Thay `[lints] workspace = true` bằng một bảng y hệt bảng workspace, chỉ khác `unsafe_code = "deny"` thay cho `"forbid"`, đúng như CONSTRAINTS §2 đã viết cho crate này. Mỗi lời gọi Win32/NT có `#[allow(unsafe_code, reason = …)]` và chú thích `// SAFETY:`. Code lớp path Windows nằm trong working tree, chưa commit; phần dời code Linux đã commit `91b6697` | Floor guard báo `rule-removed` cho dòng `workspace = true`, nên phải được duyệt và commit riêng |

## ~~Cần chủ dự án quyết trước khi làm app Android (2026-10-16)~~ — đã duyệt 2026-10-19 ("đồng ý"): cài bộ công cụ Android (kể cả chấp nhận giấy phép SDK) và JNI viết tay. Đã làm theo D57; bộ công cụ ở `tools/.platforms` (không dùng `~/Android/Sdk`).

| Mục | Đề xuất của agent | Vì sao cần duyệt |
|---|---|---|
| Cài Android SDK, NDK r28c, Gradle và `cargo-ndk` trên máy làm việc này (Fedora) | Tải command-line tools của Google qua proxy công ty (vài GB), chấp nhận giấy phép Android SDK (`sdkmanager --licenses`), cài vào `~/Android/Sdk`. Không đụng gì của máy 26.04 | Chấp nhận giấy phép thay chủ dự án; tải lượng lớn qua mạng công ty. Hoặc chủ dự án chọn làm lát Android trên máy 26.04 như CONSTRAINTS §4 ghi |
| Cách nối Kotlin với lõi Rust (`core-ffi`) | **JNI viết tay** bằng crate `jni` (MIT/Apache, nằm trong allowlist), API hẹp: khởi động agent, một vòng, trạng thái, gọi cùng các hàm `Remote` mà Web UI dùng. Không cần nới bar | UniFFI dùng MPL-2.0, ngoài allowlist license (`deny.toml`); thêm license là nới policy. Agent chọn JNI trừ khi chủ dự án muốn UniFFI |

## Việc chủ dự án cần tự làm khi tới lúc

| Việc | Cho | Khi nào |
|---|---|---|
| ~~Tạo repo private trên GitHub cá nhân~~ (xong 2026-10-15: `ec4ep/remote-explorer`, push qua máy 26.04, D40) | D33 | Xong |
| ~~Tạo OAuth client Google, GitHub Pages~~ (không còn cần theo D42) | ~~D31, D32~~ | Bỏ |
| ~~Tạo khóa SSH cho máy làm việc vào 26.04~~ (xong 2026-10-15) | D34 | Xong |
| Chạy gói thử Windows bằng một tài khoản Windows riêng, gửi lại `ket-qua-<giờ>.zip`. Gói: `target/windows-bundle/cpfs-windows-test.zip` trên máy làm việc (build lại bằng `tools/build-windows-bundle.sh`; agent gửi SHA-256 của zip qua chat). Chủ dự án chọn cách chép sang máy Windows (USB, tự gửi cho mình…) | D30, D41 | **Gói đã sẵn sàng** |
| ~~Chọn kênh trung chuyển~~ → **D42 (2026-10-15): depot trên máy Windows ở nhà + Cloudflare Tunnel** | D42 | Xong |
| ~~Thử sớm đường đi (chỉ đọc) qua quick tunnel~~ (xong 2026-10-15: GET qua proxy công ty tới `trycloudflare.com` thành công với `--protocol http2`, ADR-009) | D42 | Xong |
| Tạo tài khoản Cloudflare (miễn phí) và, nếu muốn địa chỉ cố định, một tên miền (khoảng 10 USD/năm, mua ở Cloudflare Registrar hay nơi khác rồi trỏ về Cloudflare) | D42 | Trước khi chạy depot thật (H6) |
| Cài `target/android-app/cpfs.apk` lên CPH2743 theo `tools/android-app/HUONG-DAN.txt`, kết nạp bằng máy Ubuntu, thử với thư mục `/storage/emulated/0/CPFS` và file giả; báo lại (hoặc cắm điện thoại, bật USB debugging để agent đọc logcat) | D34, D57 | **APK đã sẵn sàng** |
| (Tùy chọn) Trên desktop, UI dùng cổng cố định 47390: chương trình khác chiếm cổng trước có thể lấy token. Đề xuất: app Windows và lệnh `cpfs-agent ui` chỉ mở trang sau khi agent xác nhận chính nó giữ cổng (như đã làm trên Android, D58) | Review D58, H1 | Khi chủ dự án muốn |
| Sao lưu khóa ký APK `tools/.platforms/android-release.*` của máy làm việc (mất khóa thì không cập nhật được app) | D57 | Khi tiện |

Các kiểm thẩm định bên ngoài chưa chạy sẽ ghi rõ là chưa kiểm chứng, không đổi thành PASS để coi kế hoạch hoàn thành.
