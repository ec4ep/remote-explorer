# ADR-010: Thư mục chia sẻ, xem cây và thao tác từ xa, giao diện cục bộ

## Status

**Accepted** (D53, D54, chủ dự án chọn 2026-10-16; chi tiết do agent chốt theo D22). Thay D9 (chỉ đọc) bằng D54 (cho phép thao tác từ xa có kiểm soát). Bổ sung ADR-002 (topology không đổi: mọi thứ vẫn đi qua depot) và ADR-005 (dùng khóa fleet và chữ ký thiết bị có sẵn).

## Date

2026-10-16

## Context

- Chủ dự án muốn:
  - **Trên mỗi máy, một giao diện** để chọn thư mục đồng bộ, xem cây thư mục của các máy khác (kiểu Explorer) và thao tác trên đó: tải về, tải lên, tạo thư mục, đổi tên, xóa.
  - **Cùng một giao diện** trên Windows và Ubuntu cho dễ quan sát (D53).
- Các máy không kết nối thẳng với nhau. Máy công ty chỉ đi ra qua proxy (CLAUDE.md), còn Android thường ngủ. Mọi trao đổi đi qua depot (ADR-009), là store-and-forward, không có kênh thời gian thực.
- Một thư mục home có thể có hàng trăm nghìn mục, nên chụp toàn bộ cây rồi gửi đi không đi xa được.
- Đã có sẵn:
  - phong bì ký và mã hóa theo khóa epoch (`seal_object` / `verify_object`, các loại `Snapshot`, `DownloadRequest`, `DownloadResponse`);
  - phạm vi khóa `Scope::Fleet`, chỉ máy gốc được bọc;
  - lớp path có giới hạn trên cả Linux và Windows (GF, GW);
  - feed thay đổi của depot.

## Decision

### 1. Thư mục chia sẻ (share)

- **Mỗi máy tự khai báo**, ngay trên máy đó qua giao diện, thư mục nào cho máy khác thấy, và cấp quyền cho từng thư mục.
  - **Thấy** (luôn bật khi chia sẻ): liệt kê, xem thông tin, tải về.
  - **Sửa:** tạo thư mục, tải lên (không ghi đè), đổi tên hoặc di chuyển trong cùng share, xóa vào thùng rác.
  - **Gắn:** cho máy khác tạo thư mục đồng bộ tại đây (pha sau, mục 6).
  - Mặc định chỉ bật "thấy"; "sửa" và "gắn" phải bật tay.
- **Root của share** mang marker `.cpfs-root` như root đồng bộ (GF1). Marker được ghi lúc người dùng bấm "chia sẻ thư mục này" và là bằng chứng sở hữu. Mọi thao tác trên share đi qua `GuardedRoot` với allowlist là danh sách share của chính máy đó.
  - Một thư mục đã là root đồng bộ được chia sẻ lại dưới cùng ID (share ID = item ID).
  - Một root khác nằm bên trong share hiện ra như một mục, nhưng không đi vào được qua share này (`NestedRoot`).
- Danh sách share lưu trong state của agent (file `shares`, quyền riêng tư như khóa thiết bị), **không** đồng bộ sang máy khác. Máy khác chỉ thấy những gì mục 2 công bố.

### 2. Xem cây: liệt kê theo yêu cầu, có lưu đệm

- Mỗi máy định kỳ (và khi có thay đổi) công bố một **bản tóm tắt** `dev/<máy>/browse/summary`: các share (ID, nhãn, quyền, loại hệ thống tên), thời điểm, và trạng thái online gần nhất.
- Xem một thư mục là một **lệnh từ xa `List`** (mục 3).
  - Máy đích trả về danh sách một cấp: tên, loại, kích thước, mtime, danh tính, tối đa 20 000 mục, quá thì cắt và báo.
  - Máy hỏi lưu kết quả cục bộ. Giao diện hiện ngay bản đã lưu kèm "cập nhật lúc …", đồng thời hỏi lại bản mới (D16).
- **Máy đích phải đang chạy** thì mới trả lời. Desktop kiểm hộp lệnh mỗi 5 giây khi có giao diện đang mở trên máy nào đó, còn không thì theo nhịp đồng bộ; Android theo WorkManager (D16). Giao diện hiện rõ trạng thái "đang chờ máy X".

### 3. Lệnh từ xa

- **Dạng:** `RemoteOp { id (16 byte ngẫu nhiên), từ, tới, share, phát hành lúc, hết hạn (≤ 24 h), loại + tham số }`, niêm phong bằng `seal_object` kiểu `RemoteOp`, theo khóa **fleet** epoch hiện hành. Domain gắn với root, fleet, `object = id`, epoch và trust_n; chữ ký là của máy gửi. Kết quả `RemoteOpResult { id, mã kết quả, dữ liệu }` cũng vậy, ký bởi máy đích.
- **Vị trí trên depot:**
  - lệnh: `dev/<từ>/ops/<tới>/<id>`;
  - kết quả: `dev/<tới>/opres/<từ>/<id>`;
  - mỗi máy chỉ ghi được vùng `dev/` của mình (gate hiện có).
  - Máy đích phát hiện lệnh mới qua feed thay đổi, một request mỗi lần kiểm.
- **Các loại lệnh** (mọi `path` là đường dẫn tương đối trong share, được máy đích kiểm bằng `path-model` theo hệ tên của nó):

| Loại | Quyền | Máy đích làm gì |
|---|---|---|
| `List { dir }` | thấy | Liệt kê một cấp |
| `Download { path, expect? }` | thấy | Đọc file (kiểm `expect` nếu có), tải lên depot thành blob mã hóa theo khóa fleet, trả tên blob + hash + size |
| `Upload { dir, name, blob, sha256, size }` | sửa | Tải blob của máy gửi, kiểm hash, tạo file mới (không ghi đè: trùng tên → `exists`) |
| `Mkdir { dir, name }` | sửa | Tạo thư mục (trùng → `exists`) |
| `Rename { path, expect, to_dir, to_name }` | sửa | Đổi tên hoặc di chuyển trong cùng share, không ghi đè, chỉ khi mục vẫn đúng `expect` |
| `Delete { path, expect }` | sửa | Đưa vào thùng rác của máy đích (freedesktop / `.cpfs-trash`), chỉ khi mục vẫn đúng `expect` |
| `Attach { item, path }` | gắn | Pha sau (mục 6) |

  - `expect` là (danh tính, size, mtime) mà máy gửi thấy trong lần `List` gần nhất. Mục đã đổi thì máy đích trả `changed`, không làm gì. Nhờ vậy không lệnh nào tác động lên một phiên bản người gửi chưa thấy.
- **Máy đích chỉ thực hiện khi đủ các điều kiện:**
  - chữ ký đúng;
  - người gửi là thành viên **active** trong trust list hiện hành;
  - lệnh chưa hết hạn, `id` chưa từng làm (lưu bền);
  - share tồn tại trên chính máy đó và có quyền tương ứng;
  - path hợp lệ.

  Thiếu một điều kiện thì trả mã lỗi, không làm gì.
- **Xóa từ xa không bao giờ xóa hẳn.** Không có lệnh làm rỗng thùng rác từ xa. Mọi lệnh đọc nội dung hay sửa (trừ lệnh liệt kê) được ghi vào nhật ký cục bộ của máy đích, giữ 200 lệnh gần nhất, không có tên file ở mức `info`. Lịch sử có tên chỉ hiện trong giao diện của chính máy đó (D55).
- Thao tác từ xa trong một thư mục đồng bộ của máy đích là thay đổi cục bộ bình thường, nên đồng bộ đi tiếp như mọi thay đổi khác.
- **Dọn depot** (D55):
  - máy gửi xóa lệnh của mình khi đã có kết quả, hoặc khi đã hết hạn;
  - máy đích xóa kết quả của mình khi lệnh không thể chạy lại nữa (hết hạn + 10 phút);
  - nội dung tải lên do máy gửi xóa khi có kết quả; nội dung tải về do máy đích xóa khi lệnh không thể chạy lại nữa;
  - một object chỉ rời danh sách "cần xóa" khi đã xóa được, nên lỗi mạng tạm thời không làm rò object.
- **Ghi nhớ lệnh đã làm** (D55): theo cặp (máy gửi, ID), tối đa 4 096 lệnh mỗi máy và 16 384 lệnh tất cả, hạn ghi nhớ không vượt một ngày tính từ lúc nhận. Lệnh sai địa chỉ hay sai thời hạn không bao giờ chạy và không được ghi nhớ; lệnh đã hết hạn quá 10 phút thì không trả lời.
- **Giới hạn** (D55): mỗi lần chuyển file tối đa 256 MiB; lệnh liệt kê và lệnh sửa sống 10 phút, lệnh tải về và tải lên sống 6 giờ. Nội dung đi qua depot từng phần, mỗi vòng tối đa 10 giây, để vòng đồng bộ không bị chặn.

### 4. Khóa fleet

- Máy gốc tạo khóa fleet epoch 1 khi chưa có, bọc cho mọi thành viên active ở `hub/fleet/kw/<epoch>/<máy>` (cách làm như khóa item, D45).
- Thu hồi một máy thì chuyển sang epoch kế tiếp, chỉ bọc cho máy còn lại (D46).
- Mọi thành viên đọc được lệnh và kết quả, vì các máy trong fleet tin nhau ngang nhau. Depot thì không đọc được gì.

### 5. Giao diện cục bộ (D53)

- **Agent phục vụ một Web UI và một API JSON**, chỉ trên `127.0.0.1:<cổng>`. Chi tiết ở `SPEC-control-api.md`.
- **Truy cập:**
  - có mã truy cập ngẫu nhiên lưu trong state (file riêng tư như `device.key`);
  - header `Host` phải là địa chỉ loopback của chính cổng đó (chống DNS rebinding);
  - không bật CORS.
- **Windows:** app vỏ (`apps/windows-shell`, WinForms + WebView2) chạy `cpfs-agent.exe`, đọc mã truy cập và mở Web UI trong cửa sổ của nó.
- **Ubuntu:** `cpfs-agent ui` in ra địa chỉ có mã để mở trong trình duyệt.
- **Android (D57):** app Kotlin mở cùng Web UI trong `WebView`; agent chạy trong `core-ffi` (JNI), có foreground service khi app mở và job nền định kỳ.

### 6. Nhiều thư mục đồng bộ (D56)

- **Danh sách item** do máy gốc giữ và đi kèm bản tóm tắt đã ký của chính máy gốc (`items`); danh sách của máy khác không bao giờ được tin. Item trong file cấu hình luôn có trong danh sách, mang tên thư mục của nó. Bản tóm tắt của mỗi máy còn nêu các item máy đó đang đồng bộ (`attached`), để giao diện cho biết ai đồng bộ gì.
- **Tạo item:** trên máy gốc thì tạo thẳng; từ máy khác là lệnh `CreateItem { label }` gửi máy gốc, ID do máy gửi đề xuất (trường `share` của lệnh). Máy gốc tạo khóa epoch 1 khi lần đầu thấy item trong danh sách, bọc cho chính nó trước rồi cho mọi thành viên active.
- **Gắn thư mục:**
  - trên chính máy đó: người dùng chọn tại chỗ;
  - trên máy khác: lệnh `Attach { item, path }` vào một share có quyền "gắn".
  - Thư mục không được nằm trong hay chứa thư mục đồng bộ khác hay thư mục state, không trùng root của share; marker của item được ghi, sau khi bản ghi đã lưu. Bỏ gắn không xóa gì, marker ở lại.
- **Agent** chạy thêm một `Member` (index riêng ở `state_dir/<item>/member`) cho mỗi item được gắn; máy gốc chạy hub cho mọi item (`state_dir/<item>/hub`). Lỗi ở thư mục của một item chỉ là cảnh báo của item đó. Thu hồi máy thì xoay khóa của mọi item.

## Alternatives Considered

- **Chụp cả cây gửi định kỳ (cách cũ của D16):** đơn giản nhưng không chịu nổi cây lớn và tốn băng thông tải về vốn đã chậm (H8: 0,1–0,2 MiB/s). Chỉ giữ lại phần bản tóm tắt nhỏ.
- **Kết nối thẳng giữa các máy để duyệt nhanh:** không có đường vào máy công ty, và không được lách proxy.
- **Lệnh từ xa không cần `expect`:** người gửi có thể xóa nhầm một bản mới hơn mà họ chưa thấy. Bị loại.
- **Mã hóa lệnh riêng cho máy đích (HPKE):** kín hơn giữa các thành viên, nhưng các máy trong fleet vốn tin nhau ngang nhau và đều đọc được nội dung đồng bộ. Khóa fleet đơn giản hơn và đã có quy tắc thu hồi.

## Consequences

- Một thiết bị bị chiếm quyền có thể đọc mọi share và dời vào thùng rác hay đổi tên trong các share có quyền "sửa". Đây là cái giá của D54. Giảm thiểu bằng:
  - quyền mặc định tắt;
  - không xóa hẳn;
  - `expect`;
  - nhật ký;
  - thu hồi có hiệu lực ngay ở depot và ở máy đích.
- Duyệt thư mục trên máy đang ngủ hoặc tắt chỉ thấy bản đã lưu.
- Thêm hai loại object (`RemoteOp`, `RemoteOpResult`) vào PROTOCOL.md và một vùng tên mới trên depot.
- Review bảo mật bắt buộc trước khi bật lệnh "sửa": đã làm (persona security-auditor, 2026-10-16); các phát hiện và cách sửa ở D56.

## Liên quan

D16, D42, D45, D46, D53, D54 · ADR-002, ADR-005, ADR-007, ADR-009 · SPEC-control-api.md · SPEC-platform-adapters (GF, GW)
