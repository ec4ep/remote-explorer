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
| **D18** | Ngoài các kiểm tra HANDOFF P1.6 đã nêu, ép thêm gì? (Q1 của `CONSTRAINTS.md`) | **Chọn (a): ép ranh giới kiến trúc.** Mọi cạnh phụ thuộc giữa các crate phải nằm trong CAPABILITY-MAP §3, `cpfs-sim-harness` chỉ được là dev-dependency, không crate nào phụ thuộc vào `spikes/`. **Không chọn (b) mutation testing**, kể cả ở dạng chỉ đo. | Kiểm tra C9 chặn ở cuối task và ở CI, qua `wrappers` trong `deny.toml` và bước đọc `cargo metadata` của `tools/check.sh`. Thêm một cạnh phụ thuộc tức là đổi map: duyệt trước, rồi sửa `deny.toml` trong cùng commit. Không cài `cargo-mutants`. Bằng chứng một test fail được dựa vào bước test-fail-trước của TDD, các ca đối chứng dương (SPEC.md §6.1) và review. |
| **D19** | Kiểm tra fail giữa task thì chặn hay chỉ cảnh báo? (Q2 của `CONSTRAINTS.md`) | **Chọn (a): chặn mọi kiểm tra C1–C15.** Agent phải sửa cho qua trước khi được báo xong task hay commit. | Không có giai đoạn chỉ cảnh báo. Chạy các kiểm tra theo giai đoạn ở `CONSTRAINTS.md` §4; kiểm tra cần thiết chưa chạy được không được coi là qua. Không hạ bar hay dùng `--no-verify`; ngoại lệ phải được chủ dự án duyệt theo §6–§7. |
| **D20** | Ngân sách thời gian của `tools/check.sh task`? (Q3 của `CONSTRAINTS.md`) | **Tối đa 90 giây.** Chủ dự án trả lời "90". | Ngân sách áp dụng cho toàn bộ lệnh ở cuối task, gồm C15 khi có thay đổi file policy (`CONSTRAINTS.md` §4). Không bỏ kiểm tra hay nới bar để đạt ngân sách; cần đo thời gian chạy đầy đủ khi môi trường đủ công cụ. |
| **D21** | CI chạy ở đâu? (Q4 của `CONSTRAINTS.md`, Q5 phần CI của `SPEC.md`) | **Tạm chưa có CI tự động; chạy tay `tools/check.sh checkpoint` trên máy tiếp quản ở mỗi checkpoint.** Chủ dự án trả lời "tạm chạy tay". | Áp dụng cho các checkpoint của Phase 2 và 3, sau khi môi trường đủ công cụ; chạy toàn bộ kiểm tra của giai đoạn checkpoint theo `CONSTRAINTS.md` §4. D11 giữ nguyên: agent không tự thêm remote hay push. Nơi chạy CI tự động sẽ được quyết định sau. |
| **D22** | Ai chốt các chi tiết kỹ thuật và quy trình còn mở? | **Chủ dự án ủy quyền agent tự chọn phương án phù hợp.** Đây là dự án phục vụ cá nhân; ưu tiên ứng dụng hoạt động đúng và hiệu năng. Chủ dự án nói "hãy làm theo ý bạn sao cho phù hợp nhất". | Agent tự chốt, ghi lý do và kiểm chứng các lựa chọn kỹ thuật, lập kế hoạch và triển khai/test cục bộ; không tiếp tục phỏng vấn từng chi tiết hay chờ duyệt từng tài liệu. Tối ưu dựa trên số đo, giữ an toàn dữ liệu và các quyết định về hành vi đã chốt. Các quyền chưa được cấp vẫn cần xác nhận: cài công cụ theo prompt tiếp quản, commit/push, Google API thật, thao tác trên máy khác hoặc dữ liệu thật, deploy và thay đổi khó đảo ngược. Quyền tự quyết không có nghĩa các bản nháp đã được kiểm chứng. |
| **D23** | Các chi tiết P1.6 được tự chốt theo D22 | **Agent chọn:** giữ D18 (không mutation testing, kể cả chỉ đo); kiểm nguồn và chủ sở hữu crate bằng checklist khi thêm/nâng dependency; giữ C1–C15, C7 chặn mọi advisory và danh sách license hiện có. | Không thêm `cargo vet` hay một kiểm tra C mới ở giai đoạn này. Ghi nguồn crates.io/repository, bằng chứng về chủ sở hữu, thay đổi lockfile và kết quả `cargo deny` trong task liên quan; crate chưa xác minh không được đưa vào crypto hay thao tác file. D19–D21 giữ nguyên. Quy trình hiệu năng ở `PERF.md`; chỉ giữ tối ưu có số đo và không làm sai hành vi. |

| **D24** | Hợp đồng core-types và công cụ kiểm (agent tự chốt theo D22) | **Giữ 0 dependency thường; dùng proptest 1.11.0 và trybuild 1.0.122 làm dev-dependency đã đối chiếu nguồn/owners.** Wall clock trả `Result` nếu timestamp/offset không hợp lệ; offset tường minh nhỏ hơn 24 giờ, lịch 1970–9999, mili-giây cắt xuống tới giây. | Rustdoc stable 1.99.0 không kiểm annotation mã lỗi của `compile_fail` trong phép đối chứng đã chạy; trybuild phải so đúng `.stderr` và có ca hợp lệ. Fixtures lịch/ID dùng Python stdlib độc lập. Không thêm ordering/arithmetic/conversion cho PeerWallTime, không thay D3. Dependency evidence ở `docs/dependencies.md`; giữ các ngưỡng CONSTRAINTS. |

| **D25** | Đẩy nhanh để kịp deadline (yêu cầu mới của chủ dự án) | **Triển khai liên tục tất cả các Sprint, không dừng ở gate spec/tài liệu hay để hỏi từng quyết định.** Agent tự chọn phương án và ghi câu hỏi/quyết định vào `tasks/pending-owner.md`; gom trả lời một lần sau Sprint cuối. | Gate kỹ thuật được tự kiểm và xử lý trong khi làm. Tiến hành build/test và dựng công cụ cục bộ cần cho các Sprint; chọn phương án offline/dữ liệu giả cho bước chưa có credentials hoặc quyền thực thi bên ngoài. Các lệnh cấm cụ thể chưa được thu hồi: không commit/push, Google API thật, máy khác, dữ liệu thật hay deploy. Không báo task đã qua khi kiểm cần thiết còn fail; không hạ các ngưỡng chất lượng để lấy tiến độ. |
| **D26** | Chi tiết implementation theo D22/D25 | **Khóa path dùng ICU4X 2.3.0 đồng bộ ba bảng; wire v2 CPF2/CPB2/CPW2 dùng header binary bounded, root/scope/object/epoch binding.** Supersedes định dạng envelope JSON v1 chưa phát hành của PROTOCOL §3. | Golden Unicode/Python và compiler profile contracts; no client v1 đang chạy nên từ chối v1 thay vì parser đoán. Review bảo mật chốt issued_at cho trust head, revoked anchor term/seq/hash, spent-invitation ledger bền và full join hash. Mã gõ tay giữ I128+S128 thành 52 base32, không cắt entropy để đạt khoảng 34 ký tự. |
| **D27** | HTTP stack và hình dạng của `drive-channel` (agent tự chốt theo D22) | **`tokio` 1.53.1 + `hyper` 1.11.0 (client `conn`, chỉ HTTP/1.1 keep-alive) + `tokio-rustls`/`rustls` provider `ring` + `webpki-roots`. `drive-channel` tự mở `CONNECT` tới proxy trong `src/net/`, là chỗ duy nhất gọi `TcpStream::connect`; không dùng HTTP client tự đọc biến môi trường proxy. Trait `DriveChannel` async, có bản giả `FakeDrive` (feature `fake`) mô phỏng ID sinh sẵn, 409, `changes.list` gộp theo file, resumable 256 KiB/308/hết hạn 7 ngày, Range/416, lỗi tiêm và thao tác ngoài luồng của người dùng.** | Một điểm connect duy nhất làm F9/V13 kiểm được bằng cấu trúc code và test đếm connect; HTTP client có sẵn (reqwest/ureq) đọc `HTTPS_PROXY` theo mặc định, trái D17. Bỏ `aws-lc-rs` vì license OpenSSL ngoài allowlist. Chưa bật h2: keep-alive đủ cho tải đo được (05 §1), giảm bề mặt dependency. Hành vi giả chỉ khẳng định điều có trong docs Google hoặc đã đo; contract suite sẽ chạy lại trên client HTTP và Drive thật khi được phép. |
| **D28** | Agent có được commit không? (bổ sung D11) | **Được commit local, theo commit nguyên tử; vẫn không thêm remote và không push.** Chủ dự án trả lời "cho phép commit local" ngày 2026-10-15. | Mỗi commit qua `tools/check.sh task` (D19) và không chứa secret (C10). Mục "Git" trong `tasks/pending-owner.md` chỉ còn câu hỏi về push/remote. |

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
| 2026-10-05 | Thêm D18 (ép ranh giới kiến trúc, không dùng mutation testing), trả lời Q1 của `CONSTRAINTS.md`. |
| 2026-10-09 | Thêm D19 theo câu trả lời "a" cho Q2 của `CONSTRAINTS.md`: chặn mọi kiểm tra C1–C15, phải sửa cho qua trước khi báo xong task hay commit. |
| 2026-10-09 | Thêm D20 theo câu trả lời "90" cho Q3 của `CONSTRAINTS.md`: ngân sách `tools/check.sh task` tối đa 90 giây. |
| 2026-10-09 | Thêm D21 theo câu trả lời "tạm chạy tay" cho Q4 của `CONSTRAINTS.md` / Q5 phần CI của `SPEC.md`: chạy tay `tools/check.sh checkpoint` trên máy tiếp quản, chưa thiết lập CI tự động. |
| 2026-10-09 | Thêm D22: chủ dự án ủy quyền agent tự chốt chi tiết kỹ thuật/quy trình, ưu tiên hoạt động đúng và hiệu năng cho mục đích cá nhân. Thêm D23: các lựa chọn P1.6 do agent chốt theo quyền này. |
| 2026-10-09 | Thêm D24 theo quyền D22: công cụ property/compiler-contract của core-types, clock có lỗi tường minh và fixture độc lập. Không hạ quality bar. |
| 2026-10-09 | Thêm D25: triển khai liên tục tới Sprint cuối theo deadline; gom câu hỏi vào một file, không dừng ở gate tài liệu. |
| 2026-10-09 | Thêm D26 theo quyền D22: ICU4X cho khóa path, wire v2 nhị phân thay envelope JSON v1 chưa phát hành. |
| 2026-10-15 | Thêm D27 theo quyền D22: HTTP stack tokio + hyper + rustls(ring), một điểm connect duy nhất qua proxy tường minh, trait `DriveChannel` có bản giả. |
| 2026-10-15 | Thêm D28 theo câu trả lời "cho phép commit local": agent commit local, chưa push. |
