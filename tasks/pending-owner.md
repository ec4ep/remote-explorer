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
- Khi được chạy contract suite trên Drive thật, phải kiểm các điểm emulator đang giả định (UNVERIFIED): upload resumable 0 byte hoàn tất bằng `Content-Range: bytes */0`; object ở gốc My Drive trả `parents` là ID gốc thật (client hiện map "không có parents" thành `None`); tạo lại với ID đã xóa trả 409.

## Cần trả lời sau Sprint cuối

| Mục | Câu hỏi / quyền chưa có | Công việc tiếp tục trong lúc chờ |
|---|---|---|
| Deadline | Ngày/giờ deadline và phần bắt buộc có trên ba thiết bị? | Triển khai đầy đủ MVP đã chốt, không đặt một deadline giả |
| Google Drive thật | Cung cấp cấu hình OAuth cho app và cho phép chạy kiểm Drive thật sau khi xem artifact? | Build client, fake/proxy/quota/resume tests; hướng dẫn cấu hình, không tạo Cloud project hay gọi API thật |
| Thiết bị | Cho phép chạy thẩm định Windows/Ubuntu công ty/CPH2743 và oracle tên? | Cross-build/check, giả lập và artifact cục bộ; không chạy lệnh máy khác |
| Dữ liệu / deploy | Cho phép pilot với một thư mục riêng và cài agent/service sau khi review? | Dữ liệu giả, rollback/runbook và package; không chạm dữ liệu thật hay cài service |
| Git | Khi nào được push, remote private/public? (Commit local đã được cho phép, D28) | Commit local nguyên tử; không thêm remote hay push |

Các kiểm thẩm định bên ngoài chưa chạy sẽ ghi rõ là chưa kiểm chứng, không đổi thành PASS để coi kế hoạch hoàn thành.
