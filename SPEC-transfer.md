# SPEC-transfer (đưa object và blob qua depot, D42, D43)

D22/D25: viết theo PROTOCOL §3 (wire v2, D26), ADR-004 §3 (không mã hóa lại), ADR-005 (envelope, khóa theo epoch), ADR-009 §2 (vùng tên của depot). `transfer` phụ thuộc `channel`, `identity-crypto`, `index`, `platform-adapters` (CAPABILITY-MAP §3); bản đầu chưa cần `platform-adapters`: crate chỉ đọc/ghi stream do người gọi đưa vào, còn file trên đĩa (ciphertext trong outbox, file tải dở, quarantine) thuộc `core-runtime` qua lớp chặn path.

## T1. Vùng tên trên depot (`layout`)

| Object | Tên | Ai ghi |
|---|---|---|
| batch | `dev/<device>/i/<item>/b/<pos:016x>-<batch hex>` | thành viên đó; `pos` tăng dần theo item, nên thứ tự liệt kê là thứ tự gửi |
| blob | `dev/<device>/i/<item>/blob/<blob hex>` | thiết bị có đề xuất mang blob đó; người tải tìm theo `ver_content.by` của state nêu blob (conflict copy dùng blob của bên thua, `ver_content.by` cũng là bên thua) |
| segment | `hub/i/<item>/s/<term:016x>-<from:016x>-<to:016x>` | gốc tin cậy (hub, D5') |

- `DeviceId`, `SyncItemId` in base32 chữ thường; ID còn lại và số in hex chữ thường cố định độ rộng. Tên không chứa gì ngoài ID mờ và số (A1).
- Parse ngược chỉ nhận đúng dạng do hàm sinh ra; tên của thiết bị hay item khác không parse được.

## T2. Niêm phong (`seal`)

- Batch và segment nằm trong envelope `CPF2` (`seal_object`). `Domain.object`: batch ID; với segment là `from ‖ to` (u64 big-endian). `term` = 0 với batch, term của hub với segment.
- **Tên quyết định object phải là gì**: item, tác giả (batch) hay term (segment), object ID lấy từ tên. Epoch và `trust_n` đọc trước từ header chưa xác thực (`claimed_domain`), rồi kiểm: `trust_n` lớn hơn list mới nhất đã áp → `TrustBehind` (tải list trước); không có khóa epoch → `MissingKey`. Sau đó `verify_object` kiểm lại toàn bộ dưới chữ ký. Object bị chuyển sang tên khác → `Mismatch`.
- Batch: tác giả phải là thiết bị trong tên và là thành viên đang hoạt động; `batch.id`, `batch.device` sau giải mã phải khớp tên. Người gửi không niêm phong được batch mang tên thiết bị khác.
- Segment: tác giả phải là hub của term (`Keyring::hub`). Body = `prev` (SHA-256 bản rõ của body segment trước, 0 với segment đầu) ‖ `encode_segment`. Event đầu và cuối phải đúng `from`, `to` của tên. Trả kèm hash để segment sau nối chuỗi; so `prev` với hash segment đã áp trước đó là việc của người gọi (`core-runtime`).
- `pos` trong tên batch không được ký: depot có thể đổi thứ tự batch của một máy (cũng như trì hoãn chúng); batch độc lập với nhau (PROTOCOL §6) nên hub chỉ dùng `pos` để liệt kê.

## T3. Blob (`blob`)

- `seal_blob` mã hóa một lần ra stream ciphertext (`CPB2`, domain: object = 16 byte đầu của blob ID, `term` = `trust_n` = 0). Người gọi giữ file đó trong outbox; mọi lần thử lại gửi đúng các byte đó.
- `ciphertext_size(size)` tính chính xác kích thước ciphertext từ size đã ký: giới hạn trên của mọi lần tải.
- `send_blob`: mở phiên (hay dùng phiên cũ trong `Progress`), hỏi offset của depot rồi gửi tiếp từ đó, chunk theo `ChunkSizer`. Depot không còn phiên (`NotFound`) → xóa phiên, lần sau mở lại; nếu blob đã được đăng thì `open_upload` trả `Present`; mở lại đúng upload đó (cùng tên, size, digest) thì nhận lại phiên đang mở (D50). Offset trả về không tiến (kể cả lùi) hay vượt size, hoặc offset ban đầu vượt size → `Mismatch`: mỗi bước phải tiến, nên depot không giữ được vòng gửi (review bảo mật, M1).
- `fetch_blob`: tải theo Range nối vào file dở của người gọi; mỗi lần đọc kiểm `size` bằng giá trị mong đợi, digest không đổi giữa các lần đọc, độ dài đúng. Xong thì băm lại cả file, phải khớp digest của depot. File đã đủ vẫn đọc một byte cuối để biết digest. Size lớn hơn ciphertext của blob lớn nhất (`MAX_PLAINTEXT`) bị từ chối trước khi tải. Gặp `Mismatch` thì byte trong file dở không tin được: người gọi bỏ file dở trước lần thử sau.
- `open_blob` đọc domain đã khai, kiểm root/item/blob ID, chọn khóa theo epoch rồi `decrypt_blob` ra quarantine, kiểm SHA-256 và size đã ký.

## T4. Kiểm chứng

- `tests/layout.rs`: proptest tên hợp lệ, parse ngược, thứ tự liệt kê; tên sai dạng không parse.
- `tests/seal.rs`: mở đúng chỗ; chuyển sang thiết bị/ID/item khác → `Mismatch`; người ngoài hay thành viên không phải hub → lỗi crypto; `TrustBehind`, `MissingKey`, khóa sai; chuỗi `prev`.
- `tests/blob.rs`: `ciphertext_size` khớp từng biên 64 KiB; blob mở được chỉ với đúng content đã ký; upload qua mất phản hồi sau chunk và sau commit (`MemoryDepot` tiêm lỗi); tải tiếp file dở, file đã đủ, byte cục bộ hỏng, size sai, file dài hơn blob, mất phản hồi giữa chừng; depot nói dối offset (lùi về 0 sau khi đã tiến, đứng yên, vượt size) → `Mismatch` sau tối đa hai chunk, có ca đối chứng đột biến (`next == offset` thay `next <= offset` → test bắt được vòng lặp); size vượt blob lớn nhất.

## Việc sau

- T5: checkpoint và item_config, keywrap theo item (khi có xoay khóa).
- T6: hàng đợi ưu tiên và giới hạn băng thông (CAPABILITY-MAP), dọn blob khi mọi máy đích đã nhận.
