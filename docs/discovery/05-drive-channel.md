# 05 — Google Drive làm kênh trao đổi (D13)

- **Ngày:** 2026-10-02
- **Vì sao có file này:** Oracle từ chối đăng ký (R2 đã xảy ra). Chủ dự án chọn Google Drive cá nhân (còn trống 5 TB) thay cho relay, ghi ở DECISIONS **D13**.
- **Trạng thái:** đã chạy spike thật trên máy 26.04 qua proxy, với project Google Cloud `cross-platform-file-sharing` (chế độ Testing) và 2 client loại "TVs and Limited Input devices", scope `drive.file`. Kết quả ở mục 3. Đang chờ Q2 để đo upload và download.

## 1. Dữ kiện từ tài liệu chính thức của Google

Đọc ngày 2026-10-02. ⚠️ Các trích dẫn đi qua WebFetch, công cụ này có tóm tắt nội dung trang, nên câu chữ có thể lệch đôi chút so với bản gốc. Phải đối chiếu với trang gốc trước khi đưa vào ADR.

| # | Dữ kiện | Nguồn |
|---|---|---|
| 1 | Hạn mức tính theo quota unit: 325 000 unit/phút cho mỗi user trong mỗi project, 1 000 000 unit/phút cho mỗi project. `files.list` tốn 100 unit, download 200, `files.get` 5. Không ghi `changes.list` thuộc nhóm nào (UNVERIFIED). Vượt hạn mức thì nhận 403 "User rate limit exceeded" hoặc 429; cách xử lý là exponential backoff, tối đa 32–64 s. Mỗi project được tải ra tối đa **1 TB/ngày** trước khi bị tính phí. Trang cũng báo Google dự định thu phí khi vượt quota "later in 2026" | <https://developers.google.com/workspace/drive/api/guides/limits> |
| 2 | Giới hạn upload 750 GB/ngày được ghi cho người dùng **Workspace**. Với tài khoản cá nhân thì chưa xác minh được (UNVERIFIED). File tối đa 5 120 GB | như trên; <https://developers.google.com/workspace/drive/api/reference/rest/v3/files/create> |
| 3 | App để trạng thái **"Testing"** với user type External thì refresh token **hết hạn sau 7 ngày**. Token cũng mất hiệu lực khi user thu hồi quyền hoặc khi không được dùng trong 6 tháng. Mỗi client ID chỉ giữ tối đa **100 refresh token cho mỗi tài khoản**; vượt quá thì token cũ nhất bị hủy | <https://developers.google.com/identity/protocols/oauth2#expiration> |
| 4 | `drive.appdata` và `drive.file` đều là scope **non-sensitive**; riêng `drive` là scope restricted. App chỉ dùng scope non-sensitive thì **không bắt buộc phải qua xác minh** để chuyển sang "In production". Cảnh báo "unverified app" và giới hạn 100 user chỉ áp dụng cho scope sensitive hoặc restricted | <https://developers.google.com/workspace/drive/api/guides/api-specific-auth>, <https://support.google.com/cloud/answer/13463073>, <https://developers.google.com/identity/protocols/oauth2/production-readiness/overview> |
| 5 | `appDataFolder` bị ẩn khỏi người dùng và khỏi các app khác, nhưng vẫn **tính vào dung lượng**. File trong đó không đưa vào thùng rác và không chia sẻ được. `changes.list` hỗ trợ `spaces=appDataFolder`; không được bật `restrictToMyDrive`. Thư mục này **dùng chung theo client ID hay theo project thì chưa xác minh được (UNVERIFIED)**: device flow không xin được scope này (dữ kiện 6), nên cần client desktop với redirect loopback hoặc client Android mới đo được. Với `drive.file` thì **đã đo: dùng chung theo project** (mục 3) | <https://developers.google.com/workspace/drive/api/guides/appdata>, <https://developers.google.com/workspace/drive/api/reference/rest/v3/changes/list> |
| 6 | ~~Device flow hỗ trợ cả `drive.appdata` lẫn `drive.file`~~ (bản tóm tắt nghiên cứu báo **sai**). **Đo thực tế ngày 2026-10-02:** device flow chỉ nhận `drive.file`. Xin `drive.appdata` thì nhận `HTTP 400 invalid_scope: "Invalid device flow scope: https://www.googleapis.com/auth/drive.appdata"` | <https://developers.google.com/identity/protocols/oauth2/limited-input-device>; mục 3 |
| 7 | App desktop nên dùng redirect về loopback `127.0.0.1`; có hỗ trợ PKCE. Theo Google, client secret của app cài trên máy "is obviously not treated as a secret" | <https://developers.google.com/identity/protocols/oauth2/native-app>, <https://developers.google.com/identity/protocols/oauth2> |
| 8 | Đồng bộ thay đổi bằng `changes.getStartPageToken` rồi `changes.list`; page token không hết hạn. Push notification cần webhook HTTPS có cert hợp lệ, nên máy Ubuntu sau proxy **chỉ dùng được polling** | <https://developers.google.com/workspace/drive/api/guides/manage-changes>, <https://developers.google.com/workspace/drive/api/guides/push> |
| 9 | Resumable upload: chunk phải là bội số của 256 KiB, trừ chunk cuối. Khi upload bị ngắt, gửi `PUT` rỗng kèm `Content-Range: bytes */N`; server trả 308 kèm header `Range` để biết đã nhận tới đâu. Session URI sống **1 tuần**; nhận 404 nghĩa là phải upload lại từ đầu | <https://developers.google.com/workspace/drive/api/guides/manage-uploads> |
| 10 | Muốn đưa app External lên production thì trang Branding phải có link Home page, Privacy policy và Terms of service: "These links are required for all external production apps." Các link này phải nằm trên một domain đã khai báo trong Authorized domains. Logo vẫn không cần. Ngày 2026-10-02 console đã chặn nút Publish với thông báo "To publish your app, you must complete your configuration on the Branding page" | <https://support.google.com/cloud/answer/15549049> |

Đã đo từ máy 26.04 ngày 2026-10-02: `oauth2.googleapis.com`, `accounts.google.com`, `www.googleapis.com` (cả Drive API lẫn upload) và `console.cloud.google.com` đều đi qua proxy được, mỗi request mất 0.13–0.35 s.

**Hệ quả cho thiết kế (đầu vào cho ADR-002 và ADR-004):**
- App OAuth phải chuyển sang "In production"; nếu để Testing thì agent chạy nền sẽ chết sau 7 ngày. Muốn publish thì cần trang chủ và trang privacy policy trên một domain của mình (dữ kiện 10). Ví dụ GitHub Pages trên GitHub cá nhân (D11). **Cần chốt trước Phase 3.**
- Spike P1.1 tạm chạy ở chế độ Testing, với chính tài khoản của chủ dự án là test user. Token sống 7 ngày, đủ cho các phép đo.
- Chỉ dùng scope non-sensitive (`drive.appdata`, `drive.file`), không dùng `drive`. Nhờ đó app không bao giờ thấy được file sẵn có của chủ dự án, khớp quy tắc "không chạm dữ liệu thật".
- **`drive.file` là ứng viên mặc định.** Scope này dùng được với mọi kiểu client (device flow, desktop loopback, Android) và đã đo là dùng chung giữa các client của cùng project. Đổi lại, file nằm trong My Drive và chủ dự án nhìn thấy được. Vì vậy cần một thư mục riêng, tên mã hóa đầu-cuối, và app phải chịu được trường hợp có người xóa nhầm. `appDataFolder` thì ẩn, nhưng chưa đo được việc dùng chung. Chốt lựa chọn ở ADR-002.
- **Phải dùng lại kết nối** (HTTP keep-alive hoặc h2). Spike mở kết nối mới cho mỗi request qua proxy, nên mỗi request tốn khoảng 0.6 s, so với RTT khoảng 0.2 s.
- 3 máy hỏi thay đổi mỗi 30 s chỉ tốn khoảng 0.2% quota.
- Truyền file lớn (D8) đi theo chunk và resume được, nhưng phải xử lý trường hợp session URI hết hạn sau 1 tuần.

## 2. Spike `drive_spike.py`

Spike chỉ dùng thư viện chuẩn của Python, proxy truyền bằng `--proxy`, token lưu ở file chmod 0600 **trên máy 26.04**, không lưu trên host `test` dùng chung. Các lệnh:

| Lệnh | Đo gì |
|---|---|
| `auth` | Device flow: chủ dự án nhập mã tại `google.com/device` |
| `ping` | Thời gian làm mới access token và gọi `files.list` |
| `roundtrip --writer A --reader B` | Độ trễ để một thay đổi đi từ máy này sang máy kia qua `changes.list`. Khi A và B là **2 client ID khác nhau trong cùng project**, kết quả trả lời câu hỏi `appDataFolder`/`drive.file` có dùng chung theo project không |
| `throughput --approved-upload` | Upload kiểu resumable: dừng giữa chừng, hỏi trạng thái rồi resume. Sau đó download, so SHA-256 và xóa file. Chỉ chạy khi được đồng ý (Q2) |
| `cleanup` | Xóa mọi file có tiền tố `cpfs-spike-` |

Đã thử cục bộ với server Drive giả lập: phản hồi 308 được xử lý đúng, truy vấn trạng thái rồi resume ở byte 3 145 728 hoạt động, chunk cuối lẻ kích thước vẫn gửi được, SHA-256 khớp, chốt chặn từ chối upload khi thiếu `--approved-upload`.

## 3. Kết quả đo thật (máy 26.04, qua `proxy.hcm.fpt.vn:80`, 2026-10-02)

Log: `drive-spike-runs-ubuntu2604-20261002.txt`. Giờ trong log là giờ của máy 26.04, tức chậm khoảng 55 s.

| Ca | Kết quả |
|---|---|
| Device flow với `drive.appdata` | `400 invalid_scope` (dữ kiện 6) |
| Device flow với `drive.file`, 2 client | Chủ dự án nhập mã tại `google.com/device` trên điện thoại. Cả 2 client đều nhận được refresh token có scope `drive.file` |
| D1. Làm mới token và gọi `files.list` 10 lần | Làm mới token mất 170–240 ms. `files.list` mất 575/619/819 ms (min/trung vị/max), mỗi lần mở kết nối mới |
| D2. A ghi, A đọc (cùng client) | Tạo file 1 KB mất ~2 s. File hiện trong `changes.list` sau ~3 s kể từ lúc tạo xong |
| D3. A ghi, B đọc (2 client, cùng project) | B **thấy** file sau 5.0 s tính cả lúc tạo, và `files.get` của B trả **200**. **Dữ liệu `drive.file` dùng chung theo project** |
| D4. B ghi, A đọc | Như D3: 5.1 s, `files.get` trả 200 |
| D5. Dọn dẹp | Cả hai token đều báo 0 file sót lại. Một lỗi phụ: token `drive.file` gọi `spaces=appDataFolder` thì nhận `403 insufficientScope`; spike đã sửa để chỉ dọn ở vùng token có quyền |

**Hệ quả:** độ trễ từ máy này sang máy kia bằng thời gian tạo file (~2 s) cộng chu kỳ polling. Với polling mỗi 10–30 s, mục tiêu ≤1 phút cho desktop (A3) đạt dư.

## 4. Còn chờ

- [x] Chủ dự án đã tạo Cloud project, bật Drive API, để app ở Testing kèm test user, tạo 2 client TV.
- [ ] Q2: cho phép upload tối đa 300 MB dữ liệu ngẫu nhiên, rồi xóa ngay sau khi đo. Vì token chỉ có `drive.file` nên phép đo sẽ ghi vào My Drive chứ không phải `appDataFolder`.
- [x] Đã đo `auth`, `ping`, `roundtrip` với `drive.file` (mục 3).
- [ ] Đo `throughput`, chờ Q2.
- [ ] (Tùy chọn) `appDataFolder` có dùng chung theo project không: cần client desktop với redirect loopback.
- [ ] Client Android có thấy chung `appDataFolder` không: để dành cho P1.2.
- [ ] Trước Phase 3: chốt nơi đặt trang chủ và privacy policy để publish app OAuth (hỏi chủ dự án qua `interview-me`, rồi ghi DECISIONS).

### Session note — 2026-10-02 10:50 (UTC+7) — Phase 1
- Phạm vi và quyết định trong phiên:
  - P1.1, chuyển hướng theo **D13** (Google Drive cá nhân thay cho relay Oracle), vì Oracle từ chối đăng ký (R2).
  - **D12** (Singapore) không còn áp dụng.
  - CLAUDE.md đã sửa cho khớp D13.
- Task đã xong:
  - Probe và spike trên máy 26.04 (`03-relay-spike.md` mục 5).
  - Nghiên cứu Drive/OAuth (mục 1).
  - Spike Drive chạy thật: device flow, độ trễ, dùng chung `drive.file` giữa 2 client (mục 3).
- Task kế tiếp:
  1. Q2, rồi chạy `throughput`.
  2. Đóng P1.1 bằng tóm tắt cho cổng **G1.1**: mạng, proxy, Drive, các rủi ro mới.
  3. Sang P1.2 (spike nền tảng). Ở đó nhớ kiểm tra client Android có dùng chung dữ liệu `drive.file` không.
- File thay đổi và working tree: đã commit hết. Token và file client nằm ở `~/cpfs-spike/secrets/` trên máy 26.04 (quyền 600), không nằm trong repo hay trên host `test`.
- Verify đã chạy:
  - Các ca D1–D5 (mục 3).
  - Test resumable upload với server Drive giả lập.
  - `py_compile`.
- Câu hỏi, rủi ro và phê duyệt đang chờ:
  - Q2.
  - Nơi đặt trang chủ và privacy policy để publish app OAuth (trước Phase 3).
  - Token ở chế độ Testing hết hạn vào khoảng 2026-10-09.
  - R8–R11 chưa được xác nhận. R11 đã thấy trên máy thật.
  - Client secret và token của spike chỉ nằm trên máy 26.04.
