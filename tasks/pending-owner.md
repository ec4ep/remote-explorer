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

## Đã trả lời (2026-10-15)

Toàn bộ danh sách câu hỏi đã có câu trả lời, ghi thành D30–D39 trong DECISIONS.

## Việc chủ dự án cần tự làm khi tới lúc

| Việc | Cho | Khi nào |
|---|---|---|
| ~~Tạo repo private trên GitHub cá nhân~~ (xong 2026-10-15: `ec4ep/remote-explorer`, push qua máy 26.04, D40) | D33 | Xong |
| Tạo OAuth client (desktop + Android) trong Cloud project, thêm GitHub Pages vào Branding và publish | D31, D32 | Trước S0 trên Drive thật |
| ~~Tạo khóa SSH cho máy làm việc vào 26.04~~ (xong 2026-10-15) | D34 | Xong |
| Chạy gói thử Windows bằng một tài khoản Windows riêng, gửi lại `ket-qua-<giờ>.zip`. Gói: `target/windows-bundle/cpfs-windows-test.zip` trên máy làm việc (build lại bằng `tools/build-windows-bundle.sh`; agent gửi SHA-256 của zip qua chat). Chủ dự án chọn cách chép sang máy Windows (USB, tự gửi cho mình…) | D30, D41 | **Gói đã sẵn sàng** |
| Chọn kênh trung chuyển (2026-10-15: gói Google 5 TB của D13 không còn; chủ dự án đang cân nhắc trả phí). Phương án đã trình bày: Backblaze B2 (~$6,95/TB/tháng, S3, trả theo dùng), Hetzner Storage Box (1 TB €3,2/tháng, WebDAV qua 443 cần thử qua proxy), Cloudflare R2 ($0,015/GB), Google One (không sửa code); miễn phí thì tài khoản Google mới 15 GB + chế độ trung chuyển (xóa sau khi mọi máy nhận). Chọn B2/R2/Hetzner thì cần đồng ý cho thử CONNECT tới endpoint mới (chỉ đọc) và ghi quyết định thay D13 | D13, D31, ADR-004 | Trước S0 trên kênh thật; phần đồng bộ không phụ thuộc kênh vẫn làm tiếp |
| Cắm điện thoại CPH2743, bật USB debugging | D34 | Khi tới lát Android |

Các kiểm thẩm định bên ngoài chưa chạy sẽ ghi rõ là chưa kiểm chứng, không đổi thành PASS để coi kế hoạch hoàn thành.
