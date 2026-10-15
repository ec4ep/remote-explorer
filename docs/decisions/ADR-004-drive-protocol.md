# ADR-004: Giao thức trên Google Drive — object bất biến, polling, chunk và resume

## Status

**Một phần bị thay bởi [ADR-009](ADR-009-home-depot-channel.md) (D42, 2026-10-15):** kênh vận chuyển giờ là depot trên máy Windows ở nhà qua Cloudflare Tunnel, không còn Google Drive. Phần còn áp dụng được nêu ở ADR-009 §7; mọi chỗ "Drive" dưới đây đọc là "depot", trừ các dữ kiện riêng của Drive API.

**Proposed, bản 3.** Chờ chủ dự án duyệt (G1.5).

Đã qua hai vòng `doubt-driven-development`:
- **Vòng 1:** 15 vấn đề, sinh ra bản 2.
- **Vòng 2:** 4 Critical, 5 High, 5 Medium, 7 Low. Một phần là lỗi do chính các bản sửa ở vòng 1 sinh ra.

Bản 3 **đơn giản hóa** thay vì vá thêm:
- bỏ yêu cầu counter liền mạch;
- mã hóa blob ra file tạm rồi mới upload;
- ưu tiên truyền theo sync item.

Bảng đối chiếu nằm ở cuối file.

Prompt mẫu ở HANDOFF ghi "WSS qua CONNECT, heartbeat ≤20s". D13 đã bỏ relay, nên phần đó được thay bằng polling (mục 2).

## Date

2026-10-02

## Context

**Yêu cầu:**
- **ADR-002:** Drive là kênh duy nhất. Hub ghi log. Drive giữ bản hiện tại.
- **ADR-003:** đề xuất có base theo thuộc tính; mỗi máy có hai lớp trạng thái.
- **D8:** chunk, resume, giới hạn băng thông, và Music không được làm nghẽn tài liệu.
- **A1:** mã hóa đầu-cuối.
- **A3:** desktop ≤ 1 phút; Android chạy nền ≤ 15 phút.
- **I4, N1, N6, R4:** idempotent; không mất dữ liệu khi chết giữa chừng; định dạng có version; lập lịch được cho traffic qua proxy.

**Dữ kiện về Drive API v3.** Do subagent đọc nguyên văn tài liệu chính thức ngày 2026-10-02, và reviewer vòng 2 kiểm lại. Các đường dẫn tương đối với `https://developers.google.com/workspace/drive/api/`.

| # | Dữ kiện | Nguồn |
|---|---|---|
| G1 | Không có cập nhật có điều kiện (không ETag, If-Match hay 412) | guides/v2-to-v3-reference |
| G2 | `changes.list` gộp thay đổi: mỗi file chỉ một mục, mang trạng thái cuối. Mục trả theo thứ tự thời gian | guides/change-overview |
| G3 | `removed` không phân biệt xóa với mất quyền. Đưa vào thùng rác không phải là `removed`. Page token không hết hạn | guides/about-changes, guides/delete |
| G4 | Retry việc tạo với ID sinh sẵn: "subsequent retries return a 409 Conflict … duplicate files aren't created". Google chỉ nói điều này cho trường hợp lần tạo trước **đã thành công** | guides/manage-uploads |
| G5 | `appProperties`: 30 property mỗi app trên một file, mỗi cái ≤ 124 byte. **Chưa xác minh:** dùng chung theo project hay theo client | guides/properties |
| G6 | 500 000 item trong một thư mục; 500 triệu item cho mỗi tài khoản | guides/folder |
| G7 | Quota: 325 000 unit/phút cho mỗi user trong mỗi project. Chi phí của `changes.list` chưa xác minh | guides/limits |
| G8 | "For any 4xx errors (including 403) during a resumable upload, restart the upload". 404 nghĩa là session đã hết hạn | guides/manage-uploads |
| G9 | `Range` khi download; có `md5Checksum` | guides/manage-downloads |
| G10 | "Upload new version" trong giao diện ghi đè nội dung trên **cùng ID**. Đổi tên hay di chuyển trong giao diện chỉ đổi metadata | guides/manage-revisions |
| G11 | Lỗi 403 có các lý do `appNotAuthorizedToFile`, `insufficientFilePermissions`, `activeItemCreationLimitExceeded`, `numChildrenInNonRootLimitExceeded` | guides/handle-errors |

## Decision

### 1. Kênh vận chuyển

- **REST qua HTTPS** tới Drive API v3 và endpoint OAuth.
- **Ubuntu:** đi qua proxy trong config, bằng `CONNECT` tới cổng 443 (D17). Biến môi trường không vượt mặt được config.
- **Kết nối:**
  - Dùng lại kết nối (keep-alive hoặc h2).
  - Thay kết nối trong pool trước khi nó được 5 phút tuổi.
- **Chunk và timeout theo throughput đo được, không theo giới hạn trong config** (sửa M4):
  - chunk khởi đầu 1 MiB, tăng dần tới 16 MiB theo throughput trung bình trượt (EWMA) đo được;
  - timeout = `chunk / (0,5 × throughput đo được) + 30 s`, tối thiểu 60 s.
- **TLS:** `rustls`, root CA chuẩn, không bao giờ tắt kiểm chứng chỉ.

### 2. Không có heartbeat

- Thay cho heartbeat là chu kỳ polling (ADR-002 §5), cộng một object presence cho mỗi máy, do chủ của nó cập nhật metadata.
- Presence **không được ký**, nên chỉ dùng cho UI. Không quyết định nào về dữ liệu dựa vào nó (ADR-005 §7).

### 3. Object bất biến, mỗi object một người ghi

- **Bất biến.** Mọi object mang dữ liệu chỉ ghi một lần. Presence là ngoại lệ duy nhất, và chỉ chủ của nó sửa.
- **Mỗi thư mục có đúng một người tạo** (sửa M2):

  | Thư mục | Người tạo |
  |---|---|
  | Gốc, `fleet/`, `presence/`, `snap/`, `req/` | Gốc tin cậy |
  | `i-<item>/` và `cfg/`, `log/`, `ckpt/`, `blob/` bên trong | Hub lúc tạo item |
  | `in-<device>/` | Chính máy đó |

  ID thư mục được sinh sẵn.
- **Tạo một object nhỏ** (batch, segment, checkpoint…):
  1. Dựng xong byte, rồi lưu byte đó vào outbox **trước** lần thử đầu tiên.
  2. Xin ID bằng `generateIds`, lưu cùng.
  3. Mỗi lần thử, **trước** khi tạo, gọi `files.get(ID)`. Có object với đúng `size` và `md5Checksum` thì coi là xong.
  4. Tạo, có retry với **cùng ID và cùng byte**. Nhận 409 thì làm lại bước 3.
  5. **409 mà `get` trả 404** (object đã tồn tại rồi biến mất): **không** coi là đã giao. Tạo lại với một **ID mới**, cùng tên logic (sửa C2). Hai bản cùng tên logic được xử lý theo mục 5.
- **Tạo một blob** (sửa H3, tránh dùng lại nonce):
  1. Mã hóa file nguồn ra một **file tạm ciphertext** trong thư mục riêng của app (`outbox/`). Lần mã hóa này dùng salt ngẫu nhiên **mới**, và tính SHA-256 của bản rõ cùng lúc. Xong thì `fsync`.
  2. Stat lại file nguồn. Size, mtime, file-id hay hash khác trước thì hủy file tạm, chờ file ổn định rồi làm lại (ADR-003 §3).
  3. Upload **chính file tạm đó** (resumable). Retry gửi lại đúng các byte đó, nên **không bao giờ mã hóa lại** cùng một khóa với nội dung khác.
  4. File tạm bị xóa khi đề xuất đã có kết quả.

  Cái giá: cần chỗ trống trên đĩa bằng kích thước các file đang upload cùng lúc, tối đa 3 file.

### 4. Bố cục, định tuyến, và object bị đụng ngoài luồng

```
CPFS — không sửa thủ công/        (gốc tin cậy tạo)
├── fleet/      trust_list, tl_head, invitation, join_request, vouch, keywrap fleet, hub_takeover
├── presence/
├── i-<item>/   cfg/, in-<device>/, log/, ckpt/, blob/
├── snap/
└── req/
```

- **Định tuyến** theo ID của thư mục cha (đã biết) và tên logic. `appProperties` chỉ dùng để lọc nhanh.
- Gặp thư mục cha lạ (inbox của một máy mới) thì liệt kê lại ngay.
- **Object nằm ở chỗ lạ**, vd người dùng di chuyển hay đổi tên nó trong giao diện Drive. Hiện tượng: object được nhắc tới mà không tìm thấy theo (thư mục cha, tên), hoặc lần liệt kê 6 giờ thấy một object của app nằm ngoài cây. Cách xử lý:
  - Object được tìm lại theo **ID trên Drive** đã ghi trong state, đọc, và kiểm chữ ký như mọi object.
  - Object **thiết yếu** thì được tạo lại đúng chỗ (mục 7).
  - Đổi chỗ không bao giờ dẫn tới xóa file cục bộ (sửa C2).

### 5. Envelope, chuỗi hash và các bản cùng tên logic

Định dạng byte nằm ở [PROTOCOL.md §3](../protocol/PROTOCOL.md).
- **Chuỗi hash** (`prev` của segment, `seg_hash` của checkpoint) tính trên **bản rõ của body** (sửa M2). Một segment được đăng lại với nonce mới vẫn giữ nguyên chuỗi.
- **Hai object cùng tên logic** (do đăng lại, hay do nhiều thành viên cùng upload lại một blob):
  - cả hai đều phải qua kiểm chữ ký và giải mã;
  - **bản rõ giống nhau** thì là cùng một object, dùng bản nào cũng được, và bản thừa bị dọn;
  - **bản rõ khác nhau** thì là `chain.fork` (với segment) hay `drive.tampered` (với thứ khác), và có báo động.
- **Blob** được chấp nhận theo SHA-256 của bản rõ đã ký, nên bản sao hợp lệ nào cũng dùng được.

### 6. Hub, nhiệm kỳ, chuyển hub, tiếp quản

- **Hub do log chỉ định.** Hub của item do event `config` trong log chỉ định, kèm `term`. Segment ở `seq` = s chỉ hợp lệ nếu được ký bởi hub của `term` đang hiệu lực tại s.
- **Chuyển hub:** hub hiện tại ghi `config{hub mới, term + 1}` làm sự kiện cuối trong nhiệm kỳ của mình.
- **Tiếp quản**, khi hub mất hẳn hay bị thu hồi (sửa M1):
  - Gốc tin cậy ký một object `hub_takeover{item, hub mới, term, last_valid_seq, last_valid_seg_hash}` trong `fleet/`. Object này không mã hóa (chỉ có ID mờ), nên gốc tin cậy **không cần** khóa item. Điều đó đúng cả với item Windows ↔ Android (V10).
  - Hub mới tiếp tục log từ `last_valid_seq`.
  - Segment của hub cũ có `seq` > `last_valid_seq` thì vô hiệu.
  - **Lịch sử không bị vô hiệu khi thu hồi.** Một segment do một thiết bị sau này bị thu hồi ký vẫn hợp lệ, nếu nó nằm trong chuỗi hash đã được neo **trước** lần thu hồi (`seq ≤ last_valid_seq` của bản tiếp quản, hoặc ≤ head tại lúc thu hồi, được ghi trong `trust_list`).
- **Đối chiếu khi khởi động** (sửa C4, áp cho **mọi** máy, không chỉ hub). Trước khi làm bất cứ gì khác, máy đọc **giá trị lớn nhất đang có trên Drive** của từng con số mà nó phát hành:
  - `seq` lớn nhất, xét cả `log/` lẫn manifest trong `ckpt/`;
  - `n` của `cfg-<n>`;
  - epoch;
  - riêng gốc tin cậy: `n` của `tl-<n>` và `k` của `tl_head`.

  Trên Drive mà có số lớn hơn số cục bộ, nghĩa là state cục bộ đã cũ (vd vừa khôi phục từ backup). Khi đó máy **không phát hành** gì, **không dọn** gì, dựng lại từ Drive, và báo động (`hub.stale_head`).

  Hub còn kiểm lại head ngay trước mỗi lần đăng.

### 7. Vòng polling

1. **Đẩy outbox lớp `normal`:** batch đã sẵn sàng, cộng blob của item `normal` (mục 9).
   - Đề xuất chỉ vào batch khi blob của nó đã upload xong.
   - **Đề xuất phụ thuộc** vào một entry còn đang bay (vd tạo file trong một thư mục vừa tạo) thì phải **nằm cùng batch** với entry đó, hoặc chờ kết quả của entry đó (ADR-003 §3).
2. **`changes.list`.** Với từng mục:
   - **Mục `removed` hay 404 mà là việc dọn bình thường** (mục 10): bỏ qua. Bình thường gồm segment có `seq` ≤ checkpoint mới nhất, batch đã xử lý, blob đã hết tham chiếu.
   - **Object được nhắc tới mà chưa thấy:** coi là trễ hiển thị, retry kèm backoff tới 10 phút.
   - **Object thiết yếu biến mất, bị đưa vào thùng rác, hay bị đổi nội dung.** Object thiết yếu gồm thư mục gốc, thư mục item, blob đang được tham chiếu, batch chưa xử lý, checkpoint mới nhất và các segment sau nó. Cách xử lý:
    - người ghi của object **tạo lại** nó từ bản cục bộ (với ID mới, cùng tên logic);
    - blob thì thành viên nào có nội dung cũng upload lại được;
    - chỉ khi không ai tạo lại được thì mới vào đường V19.
    - Object **không** thiết yếu bị đưa vào thùng rác thì chỉ bị bỏ qua: không dừng item (sửa Low).
   - **Thư mục của app bị đưa vào thùng rác, hay thư mục item trống bất thường:** `NeedsUser` (I9).
   - **Không bao giờ** xóa file cục bộ vì bất kỳ trường hợp nào trên.
3. **Hub:** đọc batch theo **thứ tự đến**, và mỗi batch xử lý **độc lập** (mục 8). Không chờ batch nào khác.
4. **Thành viên:** áp dụng segment vào lớp (a) theo `seq`. Bước này không bao giờ chờ blob.
5. **Đối chiếu đĩa** theo từng entry. Tải về theo lớp ưu tiên (mục 9).
6. **Lưu page token** sau khi các bước trên đã commit.
7. **Cứ 6 giờ, liệt kê đầy đủ.**
   - Khi page token hỏng (410), làm theo thứ tự này (sửa M5): **lấy page token mới trước**, rồi liệt kê đầy đủ, rồi poll từ token mới. Nhờ vậy không mất thay đổi nào xảy ra giữa chừng.

### 8. Idempotency và không bao giờ kẹt

**Batch độc lập, không còn counter liền mạch** (sửa C1, C2):
- Mỗi batch có một `batch_id` ngẫu nhiên. Tên logic là `b-<batch_id>`.
- Hub xử lý từng batch ngay khi thấy nó, và không chờ batch nào khác. Thứ tự giữa các entry trong cùng một máy chỉ quan trọng khi có phụ thuộc, và luật ở mục 7 bước 1 đã lo phần đó.

**Phát lại an toàn mà không cần counter:**

| Tình huống | Vì sao vô hại |
|---|---|
| Đề xuất trùng `proposal_id` mà hub còn nhớ | Hub trả lại đúng kết quả cũ, và ghi một event `verdict` để máy gửi biết |
| Đề xuất cũ mà hub đã quên id | Base của nó thấp hơn `last_by_device` của chính máy đó, nên bị `proposal.stale` (ADR-003 §11) |
| `create` cũ | `EntryId` đã có (kể cả dưới dạng tombstone), nên bị từ chối (`create.entry_exists`) |
| `delete` cũ | Entry đã bị xóa, nên không làm gì và không ghi sự kiện |

**Kết quả của đề xuất phải tới được máy gửi** (sửa C3):
- Event `accept` hay `reject` mang **đầy đủ** kết quả: `t`, `code`, `existing`, `renamed_for_collision`, các dấu phiên bản mới.
- Checkpoint giữ `verdicts` với **cùng mức đầy đủ đó**, cho tới khi máy gửi đã xác nhận `applied_seq` ≥ `seq` của kết quả (qua batch đã ký).
- Máy có đề xuất đang bay mà không thấy kết quả, cả trong log lẫn trong checkpoint, thì sau 1 giờ (desktop) hay sau 2 lượt chạy (Android) **gửi lại cùng đề xuất**, trong một batch mới. Hub thấy id đã xử lý thì ghi lại event `verdict`. Thấy id chưa xử lý thì phân xử như thường.
- Máy bỏ qua mọi `verdict` của đề xuất không còn nằm trong outbox của nó.

**Blob phải có mặt** (sửa M3). Trước khi chấp nhận một đề xuất có nội dung, hub kiểm blob được tham chiếu có tồn tại và đúng size. Thiếu thì `reject{content.missing_blob}`. Máy gửi upload lại (nó vẫn còn file), rồi gửi lại.

**Batch không dùng được** (sai schema, quá lớn, `kind` lạ, tác giả bị thu hồi) thì hub ghi `batch_reject{batch_id, code}` và bỏ qua. Không có gì để kẹt.

**Thành viên không bao giờ nhận checkpoint cũ hơn `applied_seq` của mình.** Checkpoint chỉ được nhận khi manifest đã ký và có đủ mọi phần đúng hash. Số phần tối đa là 4 096.

**I4 được hiểu chính xác như sau:**
- giao lại cùng một object thì không đổi gì;
- thứ tự đến của các đề xuất khác nhau không đổi bản thắng (ADR-003 §4);
- thứ tự đến chỉ có thể đổi ba chi tiết:
  - timestamp trong tên bản conflict;
  - entry nào bị đổi tên khi trùng tên cục bộ;
  - trong một trường hợp hẹp, việc có thêm một bản conflict thứ hai (ADR-003 §6).

### 9. Truyền nội dung: ưu tiên theo sync item

Đây là sửa H4. Ưu tiên theo kích thước không bảo vệ được tài liệu, vì phần lớn bài nhạc chỉ 3–10 MB.

**Mỗi sync item có một lớp**, `normal` hoặc `bulk`, do người dùng chọn khi tạo item. Item lớn hơn 1 GB thì UI gợi ý `bulk`. *Cần duyệt (Q5).*

| Lớp truyền | Gồm | Giới hạn băng thông | Song song | Khung giờ |
|---|---|---|---|---|
| P0 | Object điều khiển nhỏ (≤ 4 MiB) | Không áp, vì nhỏ sẵn. N3 chỉ đo traffic nội dung | Luôn chạy | — |
| P1 | Nội dung của item `normal`. Trong đó thay đổi mới đi trước phần tồn của lần sync đầu | Có | 2 | Không |
| P2 | Nội dung của item `bulk` (Music), và file ≥ 256 MiB của item `normal` | Có | 1, chia đều giữa các item `bulk` | **Có** (R4): mặc định chỉ ngoài 08:00–18:00 trên Ubuntu, theo đồng hồ của chính máy đó |

- P1 và P2 cùng lấy từ một token bucket; P1 được lấy trước.
- **Bị Google giới hạn tốc độ** (429): giảm nhịp P2 trước, rồi tới P1. P0 vẫn chạy kèm backoff.
- **Mỗi máy tự giới hạn** số request mỗi giây, để tổng của 3 máy không chạm quota chung.

**Upload resumable** (sửa H2):
- Trước khi mở **bất kỳ** session nào cho một ID, gọi `files.get(ID)`: object có thể đã được tạo xong.
- Gặp 4xx trong lúc upload: hỏi trạng thái session một lần.
  - Còn sống (308) thì tải tiếp.
  - Không thì mở lại session, theo G8: **từ đầu**, nhưng từ chính file tạm ciphertext (mục 3), nên không phải mã hóa lại.
- **401:** làm mới token trước khi hỏi.
- **V9** ("≤ 1 chunk mỗi lần ngắt") chỉ được hứa khi session còn sống. Lần nào phải mở lại từ đầu thì được log riêng và đếm vào metric.
- Spike Q1 đo xem 429 có làm hỏng session không.

**Download:**
- Theo khúc `Range` có kích thước thích ứng.
- Kiểm `size` theo metadata của Drive **trước** khi tải (giới hạn ở PROTOCOL §9).
- **416:** đọc lại metadata. Object ngắn hơn chỗ đang tải tới thì tải lại từ đầu. `md5Checksum` đổi thì xử lý như object bị sửa (mục 7).

**Ghi xuống đĩa bền:** `fsync` file tạm, đổi chỗ (ADR-003 §7), `fsync` thư mục. Trên Windows: `FlushFileBuffers` và `MOVEFILE_WRITE_THROUGH`.

### 10. Dọn object trên Drive

Mọi quyết định dọn đều dựa vào dữ liệu **đã ký**: batch, segment, checkpoint. Không dựa vào presence.

| Object | Ai dọn | Xóa khi |
|---|---|---|
| Batch | Hub | Mọi đề xuất trong batch đã có kết quả, và các kết quả đó đã nằm trong một checkpoint |
| Segment | Hub | **Luôn phải** đã nằm trong một checkpoint đầy đủ. Thêm một trong hai điều kiện: mọi thành viên đã xác nhận `applied_seq` ≥ `seq_to`; hoặc segment quá 30 ngày theo đồng hồ của hub **và** cách head ≥ 10 000 `seq`. Một lần đồng hồ nhảy tới không xóa được hàng loạt (sửa H1) |
| Checkpoint | Hub | Mỗi checkpoint cách nhau ≥ 24 giờ, hoặc ≥ 5 000 sự kiện. Giữ **2** checkpoint mới nhất. Một checkpoint cũ chỉ bị xóa khi checkpoint mới hơn đã tồn tại ≥ 24 giờ, nên máy đang tải checkpoint cũ không bị mất nó giữa chừng |
| Blob | Hub | Theo số tham chiếu (ADR-003 §9). Blob mồ côi chỉ bị xóa khi đã mồ côi ≥ **30 ngày** |
| `keywrap` | Hub, gốc tin cậy | Khi trên Drive không còn object nào dùng epoch đó |
| Đối tượng trong `fleet/` | Gốc tin cậy | Giữ **mọi** `trust_list` (mỗi bản ≤ ~4.3 KB): máy offline lâu phải nối lại chuỗi `n → n+1` qua từng bản, chỉ giữ 2 bản thì máy lỡ ≥ 2 lần đổi sẽ kẹt (sửa 2026-10-15, theo D22). Lời mời đã dùng hay đã hết hạn thì xóa |
| Snapshot | Máy chủ của nó | Khi bản mới đã đăng xong |
| `req/` | Máy yêu cầu, hoặc gốc tin cậy | Đã xong, hoặc sau 7 ngày |

**Việc dọn thất bại** chỉ được log và thử lại sau. **Không bao giờ** làm dừng item (sửa M5).

### 11. Phân loại lỗi

Mã lỗi theo PROTOCOL §7.

| Tình huống | Hành vi |
|---|---|
| 401 | Làm mới token một lần. Thất bại với `invalid_grant` thì `NeedsUser` (V18) |
| 403 rate limit, 429, 5xx | Backoff lũy thừa có jitter, tối đa 64 s; ưu tiên theo mục 9 |
| 403 `dailyLimitExceeded` | Chờ quota được đặt lại; vẫn `Retryable`, kèm cảnh báo |
| 403 `storageQuotaExceeded`, `activeItemCreationLimitExceeded` | `NeedsUser` |
| 403 `numChildrenInNonRootLimitExceeded` | Việc dọn đang không theo kịp: `Invariant` kèm báo động |
| 403 `appNotAuthorizedToFile`, `insufficientFilePermissions` khi đọc object của app | Coi như object biến mất (mục 7 bước 2) |
| 400, 413 | Lỗi của chính app: `Invariant` |
| 404 | Mục 7 bước 2 |
| 409 ngoài lúc tạo object | Log, đọc lại |
| 410 | Mục 7 bước 7 |
| 416 | Mục 9 |
| Lỗi chứng chỉ TLS | `NeedsUser`. Không bao giờ bỏ qua |
| Lỗi I/O lúc bắt tay TLS | `Retryable` |
| Proxy trả 403 cho `CONNECT` | Backoff 5 phút, thử 3 lần rồi mới `NeedsUser`. Không đi đường khác |

Item ở `NeedsUser` tự thử lại mỗi 15 phút.

### 12. Version

- **`proto_max`:** mỗi máy báo trong batch đã ký.
- **`min_proto`:** hub chỉ nâng khi mọi thành viên đã báo đủ.
- **Field mới:** trước khi `min_proto` cho phép, máy **không phát bất kỳ field mới nào** vào trạng thái dùng chung, dù là field tùy chọn hay field `crit`. Đây là sửa H5.
- **Field lạ:** hub **giữ nguyên và phát lại** mọi field lạ trong `state` của entry, không làm rơi.
- **Object của fleet** có `min_proto` riêng, nằm trong `trust_list`.
- **Hạ phiên bản** chỉ được làm **trước** khi `min_proto` được nâng. Sau đó, bản cũ dừng với `proto.unsupported`, và đó là hành vi đúng. Runbook rollback ghi rõ điều này.
- `kind` lạ trong inbox thì `batch_reject`; ở chỗ khác thì bỏ qua và log.

## Alternatives Considered

### Counter liền mạch cho mỗi máy (bản 2)
- **Bác bỏ** sau vòng 2. Counter có thể bị cấp lại sau khi chết, và một batch biến mất là kẹt vĩnh viễn. Việc chống phát lại đã có `proposal_id`, `last_by_device` và tính duy nhất của `EntryId` lo.

### Mã hóa lại có tất định, bằng salt và nonce đã lưu (bản 2)
- **Bác bỏ:** file đổi giữa hai lần mã hóa thì dùng lại keystream (H3).

### Ưu tiên theo kích thước file (bản 1, 2)
- **Bác bỏ:** Music cũng là file nhỏ (H4).

### Object có thể sửa, kèm cập nhật có điều kiện
- **Bác bỏ:** Drive không có If-Match (G1).

### CBOR hay protobuf thay JSON
- **Bác bỏ ở MVP:** chữ ký tính trên byte đã truyền, chuỗi hash tính trên bản rõ đã lưu.

## Consequences

**Tốt:**
- Không còn kiểu kẹt vì thiếu counter.
- Retry an toàn ở mọi tầng, và không bao giờ dùng lại nonce.
- Tài liệu không phải chờ Music, ở cả bước gửi lẫn bước nhận.
- Mọi máy phát hiện được state cũ của mình khi khởi động.
- Object bị đụng ngoài luồng được tạo lại, không dẫn tới xóa file cục bộ.

**Phải chấp nhận:**
- Cần chỗ trống trên đĩa cho file tạm ciphertext.
- Nhiều object, phải dọn đều.
- Nếu Google hủy session khi gặp 429, file lớn phải upload lại từ đầu. Spike đo việc này.
- Hạ phiên bản sau khi `min_proto` đã nâng là không được hỗ trợ.

## Đối chiếu với review doubt-driven

**Vòng 1** (15 phát hiện): đã sửa ở bản 2. Những gì bản 3 không giữ lại được ghi trong bảng vòng 2 dưới đây.

**Vòng 2:**

| # | Phát hiện | Phân loại | Sửa ở |
|---|---|---|---|
| C1 | Counter của batch bị cấp lại | Actionable | §8: bỏ counter liền mạch |
| C2 | Batch hay segment biến mất ngoài luồng làm kẹt vĩnh viễn; luật "409 rồi 404 là đã giao" không có cơ sở | Actionable | §3, §4, §7, §8 |
| C3 | Chuyển nhanh lên checkpoint làm mất kết quả của đề xuất đang bay | Actionable | §8 (kết quả đầy đủ, event `verdict`) |
| C4 | Kiểm hub cũ bỏ sót trường hợp khôi phục từ backup | Actionable | §6 (mọi máy đối chiếu với Drive khi khởi động) |
| H1 | Luật 30 ngày cho segment | Actionable | §10 |
| H2 | V9 mâu thuẫn với luật resumable của Google | Actionable, cộng một rủi ro còn lại | §9 |
| H3 | Dùng lại nonce khi mã hóa lại | Actionable | §3 (file tạm ciphertext) |
| H4 | Lớp ưu tiên không bảo vệ tài liệu | Actionable | §9 (ưu tiên theo item) |
| H5 | N6 | Actionable | §12 |
| M1 | Tiếp quản không làm được; thu hồi làm vô hiệu cả lịch sử | Actionable | §6 |
| M2 | Trùng tên logic; chuỗi hash tính trên ciphertext | Actionable | §3, §5 |
| M3 | Dọn blob mồ côi đụng với Android offline lâu | Actionable | §8, §10 |
| M4 | Chunk và timeout theo giới hạn trong config | Actionable | §1 |
| M5 | Bảng lỗi còn thiếu | Actionable | §7, §10, §11 |
| Low | Vài lỗi nhỏ | Actionable | §7, §9, §10; PROTOCOL §9 |

## Cần chủ dự án quyết

| ID | Câu hỏi | Khuyến nghị |
|---|---|---|
| Q1 | Cho chạy một spike Drive nhỏ trước S0, dữ liệu giả < 10 MB | **Đồng ý.** Spike đo:<br>• `appProperties` có dùng chung giữa các client không;<br>• một client có xóa hay trash được object do client khác tạo không;<br>• 409 và 429 ảnh hưởng thế nào tới upload resumable;<br>• checksum có trong response không;<br>• thao tác trong giao diện Drive hiện ra thế nào;<br>• chi phí của `changes.list` |
| Q2 | Chunk thích ứng tối đa 16 MiB; khung giờ cho P2 | **Đồng ý** |
| Q3 | Thân object là JSON đã mã hóa | **Đồng ý** |
| Q4 | Luật dọn segment ở mục 10 | **Đồng ý** |
| Q5 | Mỗi sync item có lớp `normal` hoặc `bulk` (Music là `bulk`); khung giờ chỉ áp cho `bulk` | **Đồng ý** |

## Liên quan

D8, D13, D17, A1, A3, R4, R13 · SPEC.md I4, I9, N1–N3, N6, V9, V13, V18, V19 · ADR-002, ADR-003, ADR-005, ADR-008 · [PROTOCOL.md](../protocol/PROTOCOL.md).
