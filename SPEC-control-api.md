# SPEC-control-api — API điều khiển cục bộ, Web UI và vỏ Windows

D53, D54, ADR-010. Agent phục vụ một API JSON và một Web UI **chỉ trên `127.0.0.1`**. Ubuntu mở bằng trình duyệt; Windows mở trong app vỏ (`apps/windows-shell`). Android sẽ gọi cùng các chức năng qua `core-ffi`.

## CA1. Phục vụ và truy cập

- **Cổng:** khóa cấu hình `ui_port`, mặc định `47390`.
  - Chỉ bind `127.0.0.1`. Cổng đã có tiến trình khác dùng thì agent báo lỗi rõ ràng, vẫn đồng bộ bình thường, không có giao diện.
- **Mã truy cập:** `state_dir/ui.token`, 32 byte ngẫu nhiên dạng hex.
  - Tạo một lần, file riêng tư như `device.key` (0600 trên Unix, DACL chỉ chủ sở hữu và SYSTEM trên Windows).
  - Mọi `/api/` cần header `Authorization: Bearer <mã>`; thiếu hay sai → `401`.
  - So mã bằng phép so có thời gian cố định.
- **Chống DNS rebinding:** header `Host` phải là `127.0.0.1:<cổng>` hoặc `localhost:<cổng>`; khác → `421`.
- **Chống request từ trang khác:**
  - Request ghi (`POST`, `DELETE`) có header `Origin` thì `Origin` phải đúng `http://127.0.0.1:<cổng>` hoặc `http://localhost:<cổng>`.
  - Không trả header CORS nào.
- **Trang tĩnh:** `/`, `/app.js`, `/style.css` không cần mã, vì không chứa dữ liệu gì.
  - Có `Content-Security-Policy: default-src 'self'` và `X-Frame-Options: DENY`.
  - Trang đọc mã từ phần `#token=…` của địa chỉ, giữ trong `sessionStorage`, rồi xóa khỏi thanh địa chỉ.
- **Chống chương trình khác chiếm cổng (D60):** mã chỉ được đưa cho server chứng minh được là nó giữ mã.
  - `GET /proof?c=<64 hex>` không cần mã, trả hex của `HMAC-SHA256(khóa = mã dạng ASCII, "cpfs-ui-proof/1\n" ‖ 32 byte của c)`; c sai dạng → `400`.
  - Agent khóa file `state_dir/ui.live` suốt lúc UI đang nghe.
  - App Android: UI nghe cổng do hệ thống chọn mỗi lần chạy, app chỉ lấy địa chỉ từ agent trong chính process (D58).
- **Cách mở giao diện:**
  - `cpfs-agent --config <file> ui` in địa chỉ `http://127.0.0.1:<cổng>/#token=<mã>`, chỉ khi `ui.live` đang bị agent khóa; nếu không thì báo UI đang tắt;
  - app vỏ Windows tự đọc mã, kiểm `/proof` với một thử thách ngẫu nhiên rồi mới mở (và trước khi gửi lệnh dừng).
- **Log:** mỗi request một dòng (phương thức, đường dẫn API không có tham số, status, thời gian). Không log mã truy cập, tên file hay path.

## CA2. Dữ liệu và lệnh (v1)

Mọi phản hồi là JSON. Lỗi trả `{"error": "<mã>"}`, mã theo các bảng lỗi đã có (`fs.*`, `channel.*`, `runtime.*`…).

| Lát | Endpoint | Ý nghĩa |
|---|---|---|
| S1 | `GET /api/v1/status` | Máy này: ID ngắn, loại, có phải máy gốc, phiên bản trust list, depot (host, lần kết nối tốt gần nhất, lỗi gần nhất), thư mục đồng bộ (ID, đường dẫn, đề xuất đang chờ, cảnh báo, lần đồng bộ cuối) |
| S1 | `GET /api/v1/devices` | Các thiết bị trong trust list: ID ngắn, loại, trạng thái, có phải máy này |
| S2 | `GET /api/v1/shares`, `POST /api/v1/shares`, `PATCH /api/v1/shares/{id}`, `DELETE /api/v1/shares/{id}` | Thư mục chia sẻ của máy này và quyền (ADR-010 §1); bỏ chia sẻ không xóa gì trên đĩa (marker ở lại cho lần chia sẻ sau) |
| S2 | `GET /api/v1/local/dirs?path=` | Liệt kê thư mục con trên chính máy này, để chọn thư mục (chỉ thư mục, không theo symlink) |
| S2 | `GET /api/v1/remote/{device}/summary` | Bản tóm tắt share mới nhất của máy kia và tuổi của nó |
| S2 | `POST /api/v1/remote/{device}/{share}/list` `{dir}` | Gửi `List`; trả ngay bản đã lưu (nếu có) và ID lệnh |
| S2–S3 | `GET /api/v1/ops/{id}` | Trạng thái của một lệnh: chờ / xong / lỗi + kết quả |
| S3 | `POST /api/v1/remote/{device}/{share}/ops` `{op, path, stamp, dir, name, to_dir, to_name}` | `download`, `mkdir`, `rename`, `delete` (ADR-010 §3); `stamp` là chuỗi mờ `dev:ino:size:mtime_ns` lấy từ danh sách, gửi lại nguyên vẹn |
| S3 | `POST /api/v1/remote/{device}/{share}/upload` `{dir, name, size}`, rồi `PUT /api/v1/ops/{id}/part?offset=` | Tải lên: nội dung đi từng phần tối đa 4 MiB, đúng thứ tự |
| S3 | `GET /api/v1/ops/{id}/file?part=`, `DELETE /api/v1/ops/{id}/file` | File đã tải về: đọc từng phần 4 MiB (header `x-cpfs-size`), rồi bỏ bản tạm |
| S3 | `GET /api/v1/audit` | Nhật ký những gì máy khác đã làm trên máy này (có tên, chỉ hiện trên chính máy này) |
| S4 | `GET /api/v1/items`, `POST /api/v1/items {label}`, `POST/DELETE /api/v1/items/{id}/attach {path}` | Thư mục đồng bộ của nhóm (ADR-010 §6): liệt kê (ai đồng bộ, thư mục trên máy này), tạo (máy khác: gửi lệnh tới máy gốc), gắn hay bỏ gắn thư mục trên máy này; gắn trên máy khác là lệnh `attach` qua `…/ops` |

- **Thứ tự kiểm:** host, origin (với request ghi) và mã truy cập được kiểm trước khi đọc body. Body tối đa 64 KiB, riêng `PUT …/part` tối đa 4 MiB + 1 KiB.
- **Không chặn vòng chạy:** mỗi câu trả lời được làm trong `spawn_blocking`, vì có thể chạm đĩa (liệt kê thư mục để chọn, ghi marker của share, đọc file đã tải về).
- **Cách server lấy trạng thái:** server không chờ vòng đồng bộ.
  - Vòng chạy của agent ghi một bản trạng thái sau mỗi vòng.
  - Lệnh từ giao diện đi qua một hàng đợi cho vòng chạy.
  - Không có khóa nào bị giữ lâu.

## CA3. Web UI

- **File:** HTML/CSS/JS thuần, không thư viện ngoài, không bước build. Các file nằm ở `crates/agent-desktop/ui/` và được nhúng vào binary.
- **Màn hình:**
  - Tổng quan: máy này, depot, thư mục đồng bộ, cảnh báo.
  - Thiết bị.
  - Thư mục chia sẻ (S2).
  - Duyệt máy khác kiểu Explorer: cây bên trái, danh sách bên phải, đường dẫn ở trên, "cập nhật lúc …" (S2).
  - Thao tác từ xa (S3): tải về, tải lên, thư mục mới, đổi tên, xóa vào thùng rác; bảng "Hoạt động" theo dõi từng lệnh.
  - Nhật ký (S3): những gì máy khác đã làm trên máy này.
- **Hiển thị:** tiếng Việt; tự làm mới trạng thái mỗi 5 giây; giao diện sáng/tối theo hệ thống.

## CA4. Vỏ Windows (`apps/windows-shell`)

- **Công nghệ:** C# WinForms, `net10.0-windows`, gói `Microsoft.Web.WebView2`. Build trên Ubuntu bằng `dotnet publish -r win-x64 --self-contained -p:EnableWindowsTargeting=true`.
- **Khi mở:**
  - đọc `agent.conf` nằm cạnh exe (đường dẫn `state_dir`, `ui_port`);
  - nếu agent chưa chạy thì chạy `cpfs-agent.exe --config agent.conf run` dưới dạng tiến trình ẩn và giữ nó;
  - chờ cổng mở, đọc `ui.token`, rồi mở `http://127.0.0.1:<cổng>/#token=…` trong WebView2.
- **Khay hệ thống:** biểu tượng có menu Mở / Thoát. Đóng cửa sổ chỉ ẩn xuống khay; "Thoát" mới dừng agent (bằng Ctrl-C mềm cho tiến trình con).
- **Giới hạn:** chỉ một bản chạy cùng lúc (mutex tên riêng). Không chạm file đồng bộ hay mạng ngoài `127.0.0.1`.
- **Chất lượng:**
  - build với `-warnaserror` và `Nullable=enable`;
  - gói NuGet ghim phiên bản bằng `packages.lock.json` và restore ở chế độ khóa;
  - `dotnet list package --vulnerable --include-transitive` phải không có gì.

## CA5. Kiểm

- **Rust** (`crates/agent-desktop/tests/ui_api.rs`), server thật trên cổng ngẫu nhiên:
  - không có mã, sai mã → `401`;
  - `Host` lạ → `421`;
  - `Origin` lạ khi ghi → `403`;
  - trang tĩnh có CSP;
  - `status` và `devices` đúng với agent thật chạy cùng depot trong process;
  - file mã truy cập riêng tư.
- **Web UI:** bộ test JS nhỏ, chạy bằng `node --test` (Node đã có trên máy), cho các hàm định dạng và dựng cây; không có thư viện ngoài.
- **Vỏ Windows:** build và kiểm lỗ hổng NuGet trên Ubuntu; chạy tay trên máy chủ dự án qua gói thử.

## Task

| Task | Acceptance (tối đa 3) | Files |
|---|---|---|
| S1a — Server + mã truy cập + status/devices | CA1, CA2 (S1) có test; không giữ khóa qua vòng đồng bộ | `crates/agent-desktop/src/ui/*.rs`, `tests/ui_api.rs` |
| S1b — Web UI tổng quan + thiết bị | CA3 (S1); CSP không vi phạm; test JS | `crates/agent-desktop/ui/*` |
| S1c — Vỏ Windows | CA4; gói thử chạy được trên máy chủ dự án | `apps/windows-shell/*`, `tools/build-windows-shell.sh` |
| S2 — Share, khóa fleet, `List`, duyệt | ADR-010 §1, §2, §4; review | `crates/browse/*`, `core-runtime`, UI |
| S3 — Lệnh từ xa | ADR-010 §3; review bảo mật trước khi bật "sửa" | `crates/browse/*`, UI |
| S4 — Nhiều thư mục đồng bộ | ADR-010 §6 | `core-runtime`, UI |
