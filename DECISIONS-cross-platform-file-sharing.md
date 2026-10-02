# DECISIONS — cross-platform-file-sharing

> Nhật ký các quyết định do **chủ dự án** đưa ra qua phỏng vấn `/interview-me` ngày **2026-10-01**.
> Agent **không được tự ý thay đổi** quyết định trong file này. Muốn đổi thì thêm một dòng mới
> ghi `Supersedes Dx`, có xác nhận của chủ dự án, và giữ nguyên dòng cũ để còn lịch sử.

## 1. Statement of Intent (đã xác nhận "Đúng")

| | |
|---|---|
| **Outcome** | Ứng dụng **tự build** (Rust core + app Android Kotlin) giữ cho tài liệu làm việc và thư mục cá nhân (kể cả `Music` ~10 GB) luôn đồng bộ giữa **Ubuntu 26.04** (máy công ty), **Windows 11 Pro** và **Android ColorOS 16**. Đồng bộ theo từng **sync item**, mỗi item gồm 2–3 máy. Từ một máy có thể **xem cây thư mục của máy khác, tải lẻ file và tạo sync item ngay từ cây đó**. |
| **User** | Chỉ chủ dự án, trên 3 thiết bị của mình. |
| **Why now** | *(suy luận, đã được xác nhận cùng bản tóm tắt)* Việc chuyển tài liệu giữa 3 máy đang làm thủ công. Proxy công ty khiến các tool có sẵn không chạy thẳng được. |
| **Success** | Sửa ở máy nào cũng lan sang các máy khác. Khi xung đột thật, máy ưu tiên cao hơn thắng theo thứ tự Ubuntu > Windows > Android, và bản thua được giữ lại thành file conflict. Xóa ở một máy thì file vào **thùng rác native** của từng nền tảng, kèm tùy chọn xóa hẳn. Chạy ổn trên Ubuntu 26.04 thật, **chỉ đi qua proxy công ty**, không mất dữ liệu. |
| **Constraint** | Ubuntu chỉ đi ra được qua proxy tới port 443/8080/8443: không nhận kết nối vào, không có UDP. **Ubuntu là hub logic** (máy luôn bật). Relay chạy trên **Oracle Always Free**, chi phí 0 đồng. |
| **Out of scope** | Ghi/xóa/đổi tên file từ xa. VPN, reverse tunnel hay **bất kỳ cách nào lách proxy công ty**. Nhiều người dùng hoặc chia sẻ cho người khác. Merge nội dung file. iOS/macOS. Phát hành lên Google Play. |

## 2. Quyết định đã chốt (do chủ dự án chọn)

| ID | Câu hỏi | Quyết định | Hệ quả bắt buộc cho thiết kế |
|---|---|---|---|
| **D1** | Luồng dữ liệu chính? | **Tài liệu làm việc**: file nhỏ-vừa, sửa thường xuyên, Ubuntu là nơi sửa chính. Thêm thư mục cá nhân (D8). | Tối ưu cho nhiều file nhỏ và thay đổi thường xuyên. Không cần realtime collaboration. |
| **D2** | Tự build hay ghép tool có sẵn? | **Tự build app riêng** (agent + relay + UI). | Áp dụng đủ vòng đời TDD → review → deploy. Được dùng thư viện, nhưng logic sync, ưu tiên và browse là của mình. |
| **D3** | Luật ưu tiên áp dụng khi nào? | **Chỉ khi xung đột thật**, tức ≥2 máy cùng sửa một file giữa 2 lần sync. Máy ưu tiên cao hơn thắng (**Ubuntu > Windows > Android**). **Bản thua được giữ lại** thành file conflict, ví dụ `baocao.conflict-windows-20261001-213045.docx`. | Sửa bình thường ở bất kỳ máy nào đều lan đi. Cần theo dõi được lịch sử phiên bản theo từng máy (version vector hoặc tương đương) để phân biệt "xung đột thật" với "thay đổi nối tiếp". Tên file conflict phải hợp lệ trên cả 3 hệ file (không có `:`). |
| **D4** | Xóa / đổi tên / di chuyển? | **Xóa có lan truyền**, nhưng mỗi máy **chuyển file vào thùng rác native của nền tảng đó** (Ubuntu: freedesktop Trash; Windows: Recycle Bin; Android: cơ chế thùng rác phù hợp nhất). Có **tùy chọn xóa hẳn**. | Đổi tên/di chuyển phải hoạt động đúng, không sinh bản trùng. Android không có thùng rác hệ thống cho file không phải media, nên phải nghiên cứu và chốt cơ chế ở Design (xem R7). |
| ~~D5~~ | Hub đặt ở đâu? | ~~Windows ở nhà làm hub~~. **Đã thay bằng D5'** sau khi chủ dự án hỏi "Ubuntu làm hub được không vì ít khi tắt máy". | — |
| **D5'** | Hub đặt ở đâu? (Supersedes D5) | **Ubuntu là hub logic (control plane)**: giữ index, trạng thái chuẩn và phân xử xung đột. Agent Ubuntu chỉ giữ **kết nối đi ra** (WebSocket qua proxy). Ubuntu **không** nhận kết nối vào. | Dữ liệu (data plane) đi thẳng giữa 2 máy cần trao đổi qua relay, **không vòng qua Ubuntu** (ví dụ Music Windows → Android). Agent chỉ phục vụ thao tác có giới hạn, có xác thực thiết bị. |
| **D6** | Quyền trên máy Ubuntu công ty? | **Có sudo, IT không cấm** cài agent sync. Dữ liệu sync được phép đưa sang thiết bị cá nhân. | Được phép cài agent chạy nền bằng systemd. Research khuyến nghị dùng `systemd --user` + linger, sẽ chốt ở ADR. Proxy phải **cấu hình tường minh**, vì system service không kế thừa env của shell. |
| ~~D7~~ | Relay chạy ở đâu? | ~~Oracle Cloud Always Free ngay từ đầu. Chủ dự án dự định dùng thẻ BIDV Visa Debit.~~ **Đã thay bằng D13** vì Oracle từ chối đăng ký (2026-10-02). | ~~Relay là binary Rust chạy trên VM ARM (aarch64). Relay phải chuyển sang chỗ khác được chỉ bằng cấu hình (Windows qua Cloudflare Tunnel, hoặc VPS) để dự phòng R1/R2.~~ |
| **D8** | `Music` ~10 GB có cần lên Ubuntu? | **Cần cả 3 máy.** Chấp nhận lần sync đầu chậm (~1 giờ+ qua proxy). | Mỗi sync item chọn **2 hoặc 3** máy. Cần truyền theo chunk, resume được, có giới hạn băng thông. Lần sync đầu dung lượng lớn không được làm nghẽn việc sync tài liệu. |
| **D9** | Xem cây thư mục từ xa làm được gì? | **Xem cây + metadata, tải lẻ 1 file, tạo sync item từ cây.** **Không** xóa/đổi tên/upload từ xa. | Phạm vi browse giới hạn trong các thư mục gốc mà từng máy tự cho phép, và **chỉ cấu hình được ngay trên máy đó**. |
| **D10** | Stack công nghệ? | **Rust core + Kotlin Android.** | Một core Rust dùng chung cho agent Ubuntu/Windows, relay và Android (nhúng qua JNI/UniFFI). UI Android viết bằng Kotlin. Lưu ý: `tokio-tungstenite` không tự đi qua HTTP proxy, phải tự viết bước CONNECT (R6). |
| **D11** | Remote repo đặt ở đâu? (Q5, phần repo) | **Không push lên git server của công ty.** Remote là **GitHub cá nhân**, chủ dự án tự cấu hình push sau. | Agent chỉ commit local, không tự thêm remote hay push. Trước lần push đầu phải chốt repo private hay public, vì `docs/discovery/` có hostname proxy, IP nội bộ và IP egress của công ty. Phần CI của Q5 vẫn mở. |
| **D12** | Home region của tenancy Oracle? (Q4) | **Singapore (`ap-singapore-1`).** Oracle không có region ở Việt Nam. | Oracle không cho đổi home region sau khi đăng ký. Instance Always Free phải tạo trong home region. Nếu hết capacity A1 thì thử lại vào giờ khác hoặc dùng shape nhỏ hơn, không đổi region. |
| **D13** | Kênh trao đổi giữa các máy? (Supersedes D7) | **Google Drive cá nhân của chủ dự án** (tài khoản Google cá nhân, còn trống 5 TB) làm kênh trung chuyển (store-and-forward) cho cả dữ liệu lẫn thông điệp giữa các máy, thay cho relay WSS. Chủ dự án xác nhận tài khoản là cá nhân và chọn hướng này sau khi Oracle từ chối đăng ký (R2 đã xảy ra). | Mọi thứ đẩy lên Drive phải **mã hóa đầu-cuối trước khi rời máy** (A1), kể cả tên file. Không còn server nào phải vận hành. Các máy chỉ gọi HTTPS tới Google API qua proxy chính thức, không lách proxy. Đồng bộ chạy bằng cách hỏi định kỳ (polling): browse (D9) đọc snapshot index mà máy kia đã đẩy lên, còn tải lẻ thì xếp hàng chờ máy kia gửi. Ubuntu vẫn là hub logic (D5'). Phần "relay qua IP Oracle + cert pin" của A6 không còn áp dụng. Topology chốt ở ADR-002. |
| **D14** | Thùng rác trên Android? (làm rõ D4, giải quyết R7) | **(B) Thùng rác do app tự quản lý:** một thư mục riêng trong bộ nhớ chung, app tự xóa hẳn sau N ngày (N = 30, xem D15), khôi phục từ màn hình trong app. **Không** dùng thùng rác ẩn của MediaStore (`IS_TRASHED`). | Spike P1.2 trên CPH2743 cho thấy: `createTrashRequest` từ chối file không phải media; `IS_TRASHED=1` chạy được nhưng đó là hành vi không chính thức, và file bị trash không hiện ở đâu trong ColorOS (My Files không có "Recently deleted"). Thư mục thùng rác phải nằm trong danh sách ignore của sync và không bị xóa khi gỡ app. Chi tiết chốt ở ADR-007. |
| **D15** | Thùng rác của app trên Android giữ bao lâu? (Q6) | **30 ngày**, sau đó app tự xóa hẳn. | Khi xóa thư mục lớn (ví dụ Music), dung lượng điện thoại vẫn bị chiếm trong suốt 30 ngày. Nút "xóa hẳn" có xác nhận (D4) cho phép dọn sớm hơn. Bộ đếm 30 ngày phải dựa trên đồng hồ của chính điện thoại, không dựa trên thời gian từ máy khác gửi sang (R11). |
| **D16** | Browse máy khác khi máy đó không chạy? (Q8, làm rõ D9) | **Browse đọc snapshot** cây thư mục gần nhất mà máy kia đã đẩy lên Drive, có hiển thị "cập nhật lúc …". **Tải lẻ thì xếp hàng** tới lượt sync kế tiếp của máy kia: desktop thường trong vòng 1 phút, Android khoảng 15 phút hoặc lâu hơn khi máy ở Doze. Áp dụng cho mọi máy, không riêng Android. | Đi theo D13 (Drive chỉ trung chuyển) và B1 (Android không có tiến trình thường trú). Snapshot được mã hóa đầu-cuối (A1), chỉ chứa các root mà chính máy đó cho phép (D9). UI phải hiện rõ tuổi của snapshot và trạng thái của từng yêu cầu tải lẻ đang chờ. Muốn nhanh thì mở app trên máy kia ("Sync ngay"). |
| **D17** | Máy Ubuntu có rời mạng công ty không? (Q3) | **Không.** Máy luôn ở mạng công ty, sau proxy. | Agent Ubuntu dùng **một cấu hình proxy cố định, khai báo tường minh** trong file config. Không cần tự nhận biết mạng hay tự chuyển giữa proxy và đi thẳng. Nếu không gọi được qua proxy thì báo lỗi rõ ràng, **không bao giờ thử kết nối thẳng** (V13). |

## 3. Mặc định do agent đề xuất, chủ dự án đã chấp nhận

| ID | Mặc định | Ghi chú |
|---|---|---|
| **A1** | **Mã hóa đầu-cuối** giữa các máy. Relay chỉ thấy dữ liệu đã mã hóa và metadata tối thiểu. | Relay nằm trên hạ tầng bên thứ ba (Oracle). Tên file tài liệu làm việc cũng là dữ liệu nhạy cảm. |
| **A2** | UI desktop là **Web UI local** (chỉ bind `127.0.0.1`) do agent phục vụ. UI Android là **Kotlin/Jetpack Compose**. | Có thể bọc thêm Tauri ở phase sau, nhưng ngoài phạm vi MVP. |
| **A3** | Mục tiêu độ trễ: desktop ↔ desktop khi cùng online **≤ 1 phút**; Android chạy nền **≤ 15 phút** (giới hạn pin của ColorOS); mở app thì sync ngay. | Watcher kết hợp quét định kỳ. |
| **A4** | Khi Ubuntu (hub logic) offline: Windows ↔ Android **tạm dừng và xếp hàng** thay đổi (ở MVP). | Cho Windows ↔ Android chạy P2P khi Ubuntu vắng là việc của phase sau. |
| **A5** | Sync **trực tiếp qua LAN** giữa Windows ↔ Android để dành **phase sau**. MVP đi hết qua relay. | |
| **A6** | App Android cài bằng **APK tự cài (sideload)**. Relay truy cập qua **IP Oracle + cert tự ký được pin**, domain là tùy chọn. | **Phải test** việc CONNECT tới IP:443 của relay qua proxy ngay ở Discovery. Trên máy test, CONNECT tới `1.1.1.1:443` đã chạy được. |

## 4. Dữ kiện đo được (ràng buộc, không phải lựa chọn)

Đo bằng `tools/proxy_probe.py` ngày 2026-10-01 trên máy test (Ubuntu 24.04, cùng mạng công ty). Số liệu thô nằm trong `docs/discovery/`.

- Mọi egress bắt buộc đi qua `http://proxy.hcm.fpt.vn:80`, tức **Squid 3.5.20 → Skyhigh Secure Web Gateway 12.2**. Proxy **không yêu cầu auth**.
- **Direct TCP và UDP ra ngoài đều bị chặn hoàn toàn.** DNS nội bộ phân giải được tên miền bên ngoài.
- **CONNECT chỉ được tới port 443, 8080, 8443.** Port 80/22/22000/22067/7844 bị trả `403 ERR_ACCESS_DENIED`.
- **Không có TLS interception**: 12 CA khác nhau trên 26 site. HTTP/2 (ALPN h2) đi qua được. **WebSocket đi qua được**: tunnel sống ≥120 giây idle, và với heartbeat 15 giây thì sống đủ 5 phút trên cả 2 server echo. Lần ngắt sau 30 giây là do server echo của Postman, không phải do proxy.
- Download qua proxy ~**25 Mbit/s**. Upload **chưa đo** (chỉ đo khi chủ dự án cho phép chạy `--upload-test`).
- Hệ quả: Cloudflare Tunnel **không chạy được từ Ubuntu** (cần port 7844). Syncthing chỉ đi được qua relay port 443. Tailscale chỉ đi được qua DERP 443, nhưng VPN nằm ngoài phạm vi.

## 5. Rủi ro đã chấp nhận và phương án dự phòng

| ID | Rủi ro | Phương án |
|---|---|---|
| R1 | Oracle **thu hồi VM idle** khi trong 7 ngày CPU, mạng và RAM đều dưới 20%. Relay phần lớn thời gian ở trạng thái idle. | Theo dõi trạng thái VM. Đổi relay sang Windows/VPS chỉ bằng cấu hình. Mẹo nâng lên PAYG là kinh nghiệm cộng đồng, **chưa xác minh**. **Không** tạo tải giả để lách chính sách. |
| R2 | Đăng ký Oracle bằng thẻ BIDV Visa Debit **có thể bị từ chối**. | Bật thanh toán online/quốc tế, khai đúng thông tin, tắt VPN. Nếu vẫn bị từ chối thì thử thẻ credit, tạm thời chạy relay trên Windows. |
| R3 | Ubuntu offline thì Windows ↔ Android tạm dừng (A4). | Chấp nhận ở MVP. |
| R4 | `Music` ≥10 GB đi qua proxy công ty: chậm, và hiện trong log proxy. | Chủ dự án đã chấp nhận (D8). Cần giới hạn băng thông và lập lịch được. |
| R5 | Skyhigh SWG có thể chặn **IP hoặc domain chưa được phân loại** của relay. | **Test đầu tiên ở Discovery**, trước khi viết code. |
| R6 | WebSocket trong Rust (`tokio-tungstenite`) không hỗ trợ HTTP proxy. | Tự viết lớp CONNECT tunnel và test với proxy thật. |
| R7 | Android không có thùng rác hệ thống cho file không phải media. | Ở Design phải xác minh `MediaStore` trash. Nếu không được thì dùng thùng rác do app quản lý, có hạn giữ file. |

## 6. Lịch sử thay đổi

| Ngày | Thay đổi |
|---|---|
| 2026-10-01 | Tạo file sau phỏng vấn. D5 được thay bằng D5'. D7 được chốt sau khi làm rõ dung lượng relay và yêu cầu thẻ của Oracle. |
| 2026-10-01 | Thêm D11 (remote repo) theo câu trả lời của chủ dự án ở phiên đầu Phase 1. |
| 2026-10-02 | Thêm D12 (home region Singapore) theo câu trả lời của chủ dự án cho Q4. |
| 2026-10-02 | Thêm D14 (thùng rác Android do app quản lý), giải quyết R7. Chủ dự án duyệt capability map (G1.3). |
| 2026-10-02 | Thêm D15 (thùng rác Android giữ 30 ngày), trả lời Q6. |
| 2026-10-02 | Thêm D16 (browse đọc snapshot, tải lẻ xếp hàng), trả lời Q8. |
| 2026-10-02 | Thêm D17 (máy Ubuntu không rời mạng công ty, proxy cố định), trả lời Q3. |
| 2026-10-02 | R2 đã xảy ra: Oracle từ chối đăng ký, kể cả khi thử qua mạng 4G. D7 được thay bằng D13 (Google Drive cá nhân). D12, R1 và R5 không còn áp dụng nhưng vẫn giữ lại để làm lịch sử. |
