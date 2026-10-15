# Threat model — cross-platform-file-sharing

> **Trạng thái: bản nháp (P1.5)**, chờ duyệt cùng các ADR (G1.5).
> Theo skill `security-and-hardening`: lập threat model trước, rồi chạy STRIDE trên từng trust boundary. Mỗi abuse case là test đầu tiên của module chạm vào nó.
> Nguồn thiết kế: [ADR-002](../decisions/ADR-002-topology-drive-and-hub.md)–[ADR-008](../decisions/ADR-008-local-state-storage.md), [PROTOCOL.md](../protocol/PROTOCOL.md).

## 1. Phạm vi và giả định

**Giả định:**
- Một người dùng duy nhất là chủ dự án, với 3 thiết bị: Ubuntu 26.04 (máy công ty), Windows 11, Android CPH2743.
- Hệ điều hành và tài khoản người dùng trên mỗi máy được tin cậy, chừng nào máy chưa bị chiếm quyền.
- Google Drive và hạ tầng Google được tin cậy **chỉ về tính sẵn sàng** (cố gắng hết mức). Drive **không** được tin về tính bí mật hay toàn vẹn (A1).
- **Cả 3 máy dùng chung một tài khoản Google.** Token của **bất kỳ** máy nào cũng đọc, ghi và xóa được mọi object của app. Vì vậy một máy bị chiếm thì kẻ tấn công nắm toàn quyền với Drive: B1 và B2 nhập làm một về toàn vẹn và tính sẵn sàng.
- **Máy Ubuntu là máy công ty.** Admin của công ty (root, EDR) đọc được mọi thứ trên máy đó, kể cả khóa, token và chính các file đang sync. Đây là rủi ro đã chấp nhận theo D6. `systemd-creds` cộng TPM chỉ chống được việc sao chép đĩa offline (ADR-005 §6).

**Ngoài phạm vi:**
- Máy đã bị chiếm quyền root hay admin: kẻ tấn công đọc được mọi thứ trên máy đó.
- Phá được chính các thuật toán mật mã.
- Tấn công vật lý lên thiết bị đang mở khóa.

Biện pháp cho một thiết bị bị mất hay bị chiếm: thu hồi thiết bị (ADR-005).

## 2. Tài sản

| ID | Tài sản | Thứ cần giữ |
|---|---|---|
| AS1 | Nội dung file (tài liệu, Music) | Bí mật, toàn vẹn, sẵn sàng |
| AS2 | Tên file, đường dẫn, cấu trúc thư mục | Bí mật (A1 coi tên file là dữ liệu nhạy cảm) |
| AS3 | Khóa thiết bị, khóa item, khóa fleet | Bí mật |
| AS4 | Refresh token OAuth | Bí mật |
| AS5 | Index cục bộ (có tên file ở dạng rõ), config | Bí mật, toàn vẹn |
| AS6 | **Toàn vẹn của log chuẩn.** Log quyết định file nào bị xóa ở mọi máy | Toàn vẹn |
| AS7 | Tính sẵn sàng và việc **không mất dữ liệu** (I2, I9) | Sẵn sàng |
| AS8 | Quan hệ với mạng công ty: không lách proxy, không gây sự cố | Tuân thủ |

## 3. Trust boundary

| ID | Ranh giới | Bên kia ranh giới là ai |
|---|---|---|
| B1 | Máy ↔ Google Drive | Google, hoặc bất kỳ ai chiếm được tài khoản Google: đọc, ghi, xóa, giữ lại hay phát lại object |
| B2 | Máy ↔ máy khác, qua object trên Drive | Một thiết bị tin cậy, nhưng có thể có lỗi, đã bị thu hồi, hay đã bị chiếm |
| B3 | Đường mạng: proxy công ty (Squid → Skyhigh), mạng nhà, 4G | Người vận hành proxy hay mạng |
| B4 | Hệ file cục bộ → agent | Tên file, symlink, file do app khác ghi (bộ nhớ chung Android), siêu dữ liệu thùng rác (`.trashinfo`, `$I…`, `item.json`) |
| B5 | UI cục bộ: Web UI ở `127.0.0.1` ↔ trình duyệt; UI Android ↔ intent | Website bất kỳ đang mở trong trình duyệt (CSRF, DNS rebinding); process khác trên máy; app khác trên Android |
| B6 | Luồng OAuth (redirect về loopback) | Process khác trên máy, chen vào để nghe cổng hay lấy mã |
| B7 | Chuỗi cung ứng: crate, Gradle, toolchain, khóa ký APK, máy build | Tác giả crate, máy build dùng chung (host `test` có nhiều user) |
| B8 | Hành động của chính chủ dự án | Nhầm lẫn: xóa hàng loạt, sửa thư mục app trên Drive, duyệt nhầm thiết bị |

## 4. STRIDE theo từng ranh giới

### B1 — Google Drive

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| S | Giả một đề xuất hay một segment log | Mọi object có chữ ký Ed25519 của tác giả. Tác giả phải nằm trong danh sách tin cậy do gốc tin cậy ký. Segment chỉ hợp lệ khi tác giả là hub được chỉ định của item (ADR-005) | AC-01 |
| T | Sửa ciphertext; đổi chỗ object giữa các item hay giữa các loại object | AEAD, với associated data gắn item, loại object, id object và epoch khóa | AC-02 |
| T | Phát lại object cũ, đảo thứ tự, giấu bớt một segment | Segment có `seq` và chuỗi hash `prev`, tính trên bản rõ của body: gặp khoảng trống thì chờ, không đoán; gặp `seq` lùi thì báo động. Batch độc lập với nhau, và chống phát lại bằng `proposal_id`, `last_by_device`, tính duy nhất của `EntryId` (ADR-004 §8) | AC-03 |
| T | Cắt cụt hay ghép lẫn blob | AEAD dạng STREAM có cờ đánh dấu đoạn cuối. SHA-256 của bản rõ nằm trong sự kiện đã ký | AC-04 |
| T | Đưa blob của phiên bản khác vào chỗ phiên bản này | Mỗi phiên bản có id blob riêng, và hash được kiểm sau khi giải mã | AC-05 |
| I | Đọc nội dung hay tên file | Mã hóa đầu-cuối: XChaCha20-Poly1305 cho object nhỏ, STREAM cho blob, HPKE để bọc khóa (ADR-005). Tên object và `appProperties` chỉ chứa id mờ. **Phần còn lộ:** kích thước, số lượng, thời điểm, máy nào ghi lúc nào | AC-06 (V14) |
| D | Xóa hay giữ lại object; hết quota; tài khoản bị khóa | Không bao giờ xóa file cục bộ chỉ vì object vắng mặt (I9). Dựng lại theo V19. Có checkpoint. Báo động khi thấy khoảng trống | AC-07 |
| S | Một hub cũ, hay một bản khôi phục của hub, ghi segment cho cùng một khoảng `seq` | Hub được chỉ định bằng `term` trong chính log. Hub kiểm head trên Drive trước mỗi lần đăng (ADR-004 §6) | AC-33 |
| T | Người dùng sửa object bằng "Upload new version", hay đưa object vào thùng rác từ giao diện Drive | Phát hiện qua `md5Checksum`, `headRevisionId`, `trashed`. Người ghi đăng lại object đó. Thư mục của app bị đưa vào thùng rác thì item chuyển `NeedsUser` (ADR-004 §7) | AC-34 |
| T/D | Xóa checkpoint mới cùng vài segment, để thành viên dựng lại từ một checkpoint cũ rồi xóa nhầm file | Không bao giờ nhận checkpoint cũ hơn `applied_seq`. Checkpoint chỉ được nhận khi manifest đủ phần. Trước khi dọn file lúc tham gia lại, phải có xác nhận (ADR-003 §11, ADR-004 §8) | AC-37 |
| E | JSON độc gây crash hay ăn hết tài nguyên | Giới hạn kích thước trước khi giải mã. Parse thành kiểu có giới hạn. Không bao giờ panic | AC-08 (fuzz) |

### B2 — Thiết bị khác

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| S | Thiết bị đã bị thu hồi vẫn ghi object | Mỗi object được kiểm với danh sách tin cậy **mới nhất**. Tác giả đã bị thu hồi thì object bị bỏ qua và có cảnh báo | AC-09 |
| T | Path traversal (`../`, path tuyệt đối, `..\x` nằm gọn trong một tên), tên dành riêng `.cpfs*` | `RelPath::parse`, `ValidPath` (PM12), lớp chặn root (I6). Hub từ chối với mã `invalid.*` | AC-10 |
| T | Batch khổng lồ, cây quá sâu | Giới hạn kích thước batch, độ sâu, số đề xuất trong một batch | AC-11 |
| D | Một thành viên gửi đề xuất dồn dập | Hub giới hạn tốc độ theo từng máy. Batch vượt giới hạn thì bị hoãn | AC-12 |
| E | Một thành viên tự nhận là hub và ghi segment | Chỉ khóa của hub được chỉ định (trong cấu hình item đã ký) mới ký segment hợp lệ được | AC-13 |
| T | Đăng lại một batch cũ đã ký, hay một bản sửa cũ trong batch mới | Đề xuất đã xử lý thì hub trả lại kết quả cũ. Đề xuất cũ mà hub đã quên thì bị `proposal.stale`, vì base của nó thấp hơn `last_by_device`. `create` cũ thì `EntryId` đã có | AC-14 |
| I | Thành viên của item X đọc item Y | Mỗi item một khóa, chỉ bọc cho các thành viên của item đó | AC-15 |
| T | Một máy chạy với state cũ (khôi phục `state.db` từ backup) gửi lại bản cũ, đè lên chính các thay đổi mới hơn của nó | Hub giữ `last_by_device` và trả `proposal.stale`. Khi khởi động, máy đối chiếu các con số của mình với Drive (ADR-004 §6, §8) | AC-35 |

### B3 — Mạng

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| S/T | MITM trên kết nối TLS tới Google | Kiểm chứng chỉ theo root CA chuẩn, **không bao giờ tắt**. Đã đo: proxy không giải mã TLS (01) | AC-16 |
| D | Proxy chặn Google; kết nối bị cắt (~10 phút) | Item chuyển `NeedsUser`, có cảnh báo. **Không bao giờ thử đi đường khác** (D17) | AC-17 (0 lần thử kết nối thẳng) |
| I | Người vận hành proxy thấy tên miền đích và khối lượng | **Chấp nhận** (R4, D6: IT không cấm). Không ngụy trang traffic (CLAUDE.md) | — |

### B4 — Hệ file cục bộ

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| T | Symlink hay junction bị tráo giữa lúc kiểm và lúc dùng, để sync ghi hay xóa ngoài root | Thao tác theo descriptor, không đi theo link (`openat` từng thành phần, `O_NOFOLLOW`, `FILE_FLAG_OPEN_REPARSE_POINT`). Kiểm định danh của root (ADR-006 luật 5) | AC-18 |
| T | Trình soạn thảo lưu file (ghi file tạm rồi đổi tên) đúng lúc sync đang thay file đó | Đổi chỗ nguyên tử rồi mới kiểm. Thấy thay đổi lạ thì đổi chỗ ngược lại. Có file khóa của trình soạn thảo thì hoãn (ADR-003 §7). Trên Android, việc đổi chỗ nguyên tử qua FUSE còn chờ oracle | AC-36 |
| T | Hardlink trỏ ra file ngoài root | Không bao giờ ghi đè tại chỗ: luôn ghi file tạm rồi đổi tên (ADR-006 luật 6) | AC-19 |
| T | App khác sửa `item.json` trong `.cpfs-trash/` để restore ghi ra chỗ khác | `item.json` là input không tin cậy. Path của nó phải qua `RelPath::parse` và lớp chặn root (ADR-007 §2) | AC-20 |
| D | Root biến mất, hay chỉ còn thấy một phần (mất quyền All files access, unmount) | Marker, định danh root, kiểm quyền, chặn xóa hàng loạt. Item chuyển `NeedsUser` (I9) | AC-21 |
| I | Index (tên file ở dạng rõ) bị đọc | Quyền file `0600`, hồ sơ user trên Windows, thư mục no-backup trên Android. **Chấp nhận phần còn lại:** trên Android, app khác có All files access vốn đã đọc được chính các file được sync | — |
| D | Tên khổng lồ, cây sâu, file cực lớn | Giới hạn của `RelPath`. Transfer dạng stream, không nạp cả file vào RAM | AC-22 |

### B5 — UI cục bộ

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| S/T | Website khác gửi request tới `127.0.0.1` (CSRF) để xóa hẳn hay tạo sync item | Agent mở trình duyệt bằng một **mã khởi động dùng một lần**, sống 60 s. Mã được đổi lấy cookie phiên `HttpOnly`, `SameSite=Strict`. **Mọi** request đổi trạng thái còn phải mang token trong một **header riêng** (`X-CPFS-Token`), nên CSRF không thể xảy ra về mặt cấu trúc. Không bật CORS. Thao tác phá hủy cần xác nhận riêng | AC-23, AC-44 |
| I | Token phiên lọt qua lịch sử trình duyệt hay header `Referer` | Mã trong URL chỉ dùng một lần và hết hạn sau 60 s. `Referrer-Policy: no-referrer`. CSP `default-src 'self'`, không nạp tài nguyên ngoài. Khi khởi động, agent kiểm rằng nó chỉ nghe trên `127.0.0.1` | AC-44 |
| I | DNS rebinding để đọc dữ liệu từ Web UI | Từ chối mọi request có header `Host` khác `127.0.0.1:<port>` hay `localhost:<port>` | AC-24 |
| S | User khác trên cùng máy Ubuntu kết nối vào cổng | Không có token thì không làm được gì. File token có quyền `0600` | AC-25 |
| T | App Android khác gửi intent hay deep link (`cpfs://pair…`) | Không export component nào ngoài launcher. Deep link được kiểm, và luôn đòi người dùng xác nhận | AC-26 |

### B6 — OAuth

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| S | Process khác chen vào cổng loopback để lấy mã | PKCE (mã vô dụng nếu thiếu verifier), tham số `state`, cổng ngẫu nhiên | AC-27 |
| I | Token bị đọc từ đĩa hay từ log | Lưu trong kho bí mật của nền tảng (ADR-005). Không bao giờ log token. Test quét log tìm dạng token | AC-28 |
| I | Client secret của app cài trên máy | Google ghi rằng client secret của app cài trên máy "is obviously not treated as a secret" (05 dữ kiện 7). Vẫn **không** commit vào repo (CLAUDE.md) | — |

### B7 — Chuỗi cung ứng

| STRIDE | Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|---|
| T/E | Crate độc, hay crate bị chiếm | Ít dependency. Crypto chỉ dùng crate đã được kiểm định (ADR-005). `cargo deny` / `cargo audit` cùng việc xem diff lockfile (CONSTRAINTS ở P1.6). Thêm dependency là *Ask first* | AC-29 |
| I/T | Máy build dùng chung (host `test`) làm lộ khóa ký APK hay token | Không để khóa ký, token hay client secret trên host `test`. Khóa ký APK nằm ngoài repo và có bản sao lưu offline (R8) | — |

### B8 — Nhầm lẫn của chủ dự án

| Mối đe dọa | Biện pháp | Abuse case |
|---|---|---|
| Xóa nhầm cả thư mục lớn | Thùng rác (D4); chặn xóa hàng loạt (S-OQ6); V20 | AC-30 |
| Xóa hay sửa thư mục app trên Drive (R13) | V19: không xóa gì ở máy, dựng lại từ các máy | AC-31 |
| Duyệt ghép nhầm thiết bị lạ | Ghép thiết bị cần bí mật dùng một lần lấy từ một thiết bị đã tin cậy. UI hiện tên, loại và fingerprint của thiết bị. Thu hồi được (ADR-005) | AC-32 |

## 5. Abuse case → test

Mỗi dòng là một test **phải viết trước** khi làm tính năng tương ứng (SPEC.md §6.1).

| ID | Abuse case | Module | Tầng |
|---|---|---|---|
| AC-01 | Segment ký bằng khóa không phải của hub được chỉ định thì bị bỏ qua | `identity-crypto`, `sync-engine` | Unit |
| AC-02 | Đổi một byte ciphertext, hoặc chuyển object sang item khác: giải mã thất bại | `identity-crypto` | Unit, property |
| AC-03 | Phát lại segment cũ, đảo thứ tự, hay giấu segment `n`: không áp dụng, và có báo động | `drive-channel`, `sync-engine` | Sim |
| AC-04 | Blob bị cắt cụt hay ghép hai blob: thất bại trước khi ghi đĩa | `transfer` | Unit |
| AC-05 | Blob của phiên bản khác: hash không khớp, không ghi | `transfer` | Unit |
| AC-06 | Quét object trên Drive và log: 0 marker (V14) | Toàn hệ thống | Integration, E2E |
| AC-07 | Thư mục app trên Drive bị xóa: 0 file cục bộ bị xóa (V19) | `core-runtime` | Sim, E2E |
| AC-08 | Fuzz bộ giải mã envelope và JSON: không panic, có giới hạn bộ nhớ | `drive-channel` | Property, fuzz |
| AC-09 | Thiết bị đã bị thu hồi ghi batch: bị bỏ qua, có cảnh báo | `identity-crypto`, hub | Sim |
| AC-10 | Đề xuất có `../`, path tuyệt đối, `..\x`, `.cpfs-trash/x`: bị từ chối với `invalid.path` | `path-model`, hub | Unit |
| AC-11 | Batch vượt giới hạn kích thước hay độ sâu: bị từ chối | Hub | Unit |
| AC-12 | Gửi đề xuất dồn dập: hub hoãn, các item khác không bị ảnh hưởng | Hub | Sim |
| AC-13 | Thành viên ghi segment: bị bỏ qua | `sync-engine` | Unit |
| AC-14 | Đăng lại một batch cũ, hay gửi lại bản sửa cũ trong một batch mới: không thay đổi gì, hoặc `proposal.stale` | Hub | Unit, sim |
| AC-15 | Thiết bị không thuộc item: không giải mã được object của item | `identity-crypto` | Unit |
| AC-16 | Chứng chỉ TLS sai: từ chối kết nối, không có tùy chọn bỏ qua | `drive-channel` | Integration |
| AC-17 | Proxy từ chối, config thiếu proxy, hay biến môi trường lạ: 0 lần `connect()` thẳng | `drive-channel` | Integration (Squid, SPEC.md §6.4) |
| AC-18 | Thư mục cha bị tráo thành symlink sau lúc kiểm: thao tác bị từ chối | `platform-adapters` | Integration (Linux, Windows) |
| AC-19 | Hardlink trỏ ra ngoài root: file ngoài root không đổi | `platform-adapters` | Integration |
| AC-20 | `item.json` độc chỉ path ra ngoài root: restore từ chối | `platform-adapters` (Android) | Instrumented |
| AC-21 | Thu hồi All files access, unmount root: 0 lệnh xóa (I9, V20) | `scanner`, `platform-adapters` | Sim, nền tảng |
| AC-22 | Tên 1 MiB, cây sâu 10 000 cấp: bị từ chối, không cạn bộ nhớ | `path-model`, `scanner` | Unit |
| AC-23 | POST cross-origin không có token: 403 | `agent-desktop` | Integration |
| AC-24 | `Host: attacker.example`: 403 | `agent-desktop` | Integration |
| AC-25 | Kết nối từ process khác, không có token: không đọc được gì | `agent-desktop` | Integration |
| AC-26 | Intent hay deep link từ app khác: không có tác dụng nếu người dùng không xác nhận | `android-app` | Instrumented |
| AC-27 | Mã OAuth bị chặn giữa đường mà không có verifier: không đổi được thành token | `drive-channel` | Integration (fake OAuth) |
| AC-28 | Quét log tìm dạng refresh token hay access token: 0 kết quả | Toàn hệ thống | Integration |
| AC-29 | Thêm crate có advisory ở mức ≥ high: kiểm tra chặn lại | CI / CONSTRAINTS | Tool |
| AC-30 | Xóa ≥ 50 file một lượt: dừng và hỏi (S-OQ6) | `scanner` | Sim |
| AC-31 | Sửa object trên Drive từ ngoài app: chữ ký hỏng, bị bỏ qua, có cảnh báo | `drive-channel` | Sim |
| AC-32 | Ghép thiết bị không có bí mật, bí mật sai, hay bí mật đã hết hạn: bị từ chối | `identity-crypto` | Unit, integration |
| AC-33 | Hub cũ ghi segment sau khi đã chuyển hub; hub vừa khôi phục từ backup định ghi đè `seq` đã có: bị từ chối hoặc tự dừng | `sync-engine`, `drive-channel` | Sim |
| AC-34 | Object bị "upload new version" hay bị đưa vào thùng rác từ giao diện Drive: phát hiện được, 0 file cục bộ bị xóa | `drive-channel`, `core-runtime` | Sim, spike Drive |
| AC-35 | Khôi phục `state.db` cũ rồi chạy lại: không có bản cũ nào thắng; máy không phát hành lại số đã có trên Drive | Hub, `index` | Sim |
| AC-36 | Lưu file kiểu vim hay LibreOffice (ghi file tạm rồi đổi tên) đúng lúc đang thay file: bản của người dùng còn nguyên ở đúng path | `platform-adapters` | Integration (barrier hook) |
| AC-37 | Checkpoint mới bị xóa trên Drive, chỉ còn checkpoint cũ: thành viên không lùi về, 0 file bị xóa | `core-runtime` | Sim |
| AC-38 | Lời mời giả do kẻ nắm Drive đăng (không có `inv_mac` đúng), kể cả khi khóa giả trùng fingerprint: `N` từ chối | `identity-crypto` | Unit |
| AC-39 | `trust_list` mới và mọi `tl_head` bị giấu: sau 72 giờ các item chuyển `NeedsUser`; segment có `trust_list_n` cao hơn bản đang có thì chưa được áp dụng | `identity-crypto`, `core-runtime` | Sim |
| AC-40 | `vouch` có `device` không khớp hash khóa của `join_request`; MAC sai: gốc tin cậy hoặc `T` từ chối | `identity-crypto` | Unit |
| AC-41 | Sửa `appProperties` hay presence, đổi chỗ hay gắn nhãn lại object: 0 ảnh hưởng lên định tuyến, parse, phiên bản, dọn object, phân quyền | `drive-channel` | Sim |
| AC-42 | Thiết bị đã bị thu hồi vẫn ghi lên Drive: object bị bỏ qua, chủ dự án được cảnh báo | `identity-crypto`, `core-runtime` | Sim |
| AC-43 | `dl_request` trỏ ra ngoài root được phép browse, hay có `..`: bị từ chối (I6, `RelPath`) | `browse` | Unit |
| AC-44 | Request phá hủy thiếu header `X-CPFS-Token`: 403. Token không xuất hiện trong `Referer` hay trong URL sau lần khởi động | `agent-desktop` | Integration |

## 6. Rủi ro còn lại (đã nêu và chấp nhận)

| Rủi ro | Vì sao chấp nhận |
|---|---|
| Google thấy metadata: kích thước object (xấp xỉ kích thước file), số lượng, thời điểm, cấu trúc item và thiết bị | Che hết được thì phải đệm và gửi traffic giả, quá đắt so với lợi ích. A1 chỉ đòi che tên và nội dung |
| Thiết bị đã bị thu hồi vẫn giữ dữ liệu đã giải mã cùng khóa cũ. Nó còn đọc được mọi blob ở epoch cũ của các item của nó, kể cả những phiên bản nó chưa từng tải về | Không mã hóa lại blob cũ (ADR-005 §5, Q2). Máy đó vốn đã có bản rõ của chính các item đó |
| Token Google của **bất kỳ** máy nào (máy bị chiếm, hay token bị lộ) cho phép xóa hay giấu **mọi** object của **mọi** item trên Drive: DoS toàn hệ thống, cho tới khi chủ dự án thu hồi quyền của app trong tài khoản Google | Bản chất của mô hình một tài khoản. Dữ liệu cục bộ được I9 bảo vệ. Drive được dựng lại theo V19. Heartbeat làm việc tin thu hồi bị giấu lộ ra trong tối đa 72 giờ (ADR-005 §2). Giao diện thu hồi có checklist kèm bước thu hồi quyền trong tài khoản Google |
| Admin của công ty đọc được khóa, token và file trên máy Ubuntu | D6. `systemd-creds` cộng TPM chỉ chống sao chép đĩa offline |
| Một thiết bị tin cậy bị chiếm thì toàn bộ item của nó bị lộ | Ngoài phạm vi (mục 1) |
| Người vận hành proxy công ty thấy khối lượng traffic tới Google | R4, D6 |
| Index cục bộ có tên file ở dạng rõ | Máy của chính chủ dự án. Đã có quyền file |

## 7. Việc cần làm theo threat model này

- `security-auditor` đã review file này cùng ADR-005 ở P1.5: 0 Critical, 2 High, 5 Medium, 4 Low, 3 Info. Mọi phát hiện đã được gộp, trừ MEDIUM-3, vốn là nhiễu (đã kiểm crates.io: `aead-stream` thuộc RustCrypto). Bảng đối chiếu nằm ở cuối ADR-005.
- Từng abuse case trở thành test đầu tiên của module tương ứng ở Phase 3.
- Mỗi lần thêm một trust boundary (vd LAN direct ở A5) thì cập nhật file này.
