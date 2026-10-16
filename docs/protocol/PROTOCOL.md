# PROTOCOL — giao thức trên Google Drive (bản 1)

> **Trạng thái: bản nháp (P1.5)**, chờ duyệt cùng ADR-002 đến ADR-005 (G1.5). Đã khớp với ADR-003 bản 3, ADR-004 bản 3 và ADR-005 bản 2.
> File này là **hợp đồng** giữa các máy: định dạng byte, schema, mã lỗi, luật version. Lý do của từng lựa chọn nằm trong các ADR. File này mâu thuẫn với ADR thì ADR đúng, và file này phải được sửa lại.
> Theo One-Version Rule: chỉ **thêm** field tùy chọn hay loại object mới, không sửa ý nghĩa của field đã có (mục 8).

## 1. Thuật ngữ

| Từ | Nghĩa |
|---|---|
| Item | Sync item. Hub của item được chỉ định bằng event `config` trong log, kèm `term` (ADR-004 §6) |
| Entry | File hay thư mục, có `EntryId` 128 bit không đổi suốt đời entry |
| Proposal | Đề xuất của một thành viên, kèm base theo thuộc tính (ADR-003 §3) |
| Event | Sự kiện trong log chuẩn, có `seq` |
| Object | File trên Drive do app tạo. Bất biến, trừ presence |
| Blob | Object chứa nội dung của một phiên bản file, đã mã hóa |

## 2. Bố cục và tên logic

Bố cục thư mục: ADR-004 §4. Mỗi thư mục có đúng một người tạo (ADR-004 §3).

| Object | Tên logic (là tên file trên Drive, chỉ gồm ID mờ) |
|---|---|
| batch | `b-<batch_id>`: 16 byte ngẫu nhiên, base32 |
| segment | `s-<term>-<seq_from>-<seq_to>` |
| checkpoint | `c-<seq>-m` (manifest), `c-<seq>-p<k>` (các phần) |
| item_config | `cfg-<n>` |
| keywrap | `kw-<item hay "fleet">-<epoch>-<16 ký tự đầu của DeviceId người nhận>` |
| trust_list, tl_head | `tl-<n>`, `th-<k>` |
| invitation, join_request, vouch | `inv-<I>`, `join-<I>`, `vouch-<I>` |
| hub_takeover | `to-<item>-<term>` |
| snapshot | `<device>-<root id mờ>-<n>` |
| blob | `<blob_id>`: 16 byte ngẫu nhiên, base32 |

**Định tuyến** theo ID của thư mục cha và tên logic. `appProperties` chỉ là gợi ý để lọc nhanh, cho tới khi spike trả lời được G5. Các khóa dùng:

| Khóa | Giá trị |
|---|---|
| `cpfs_k` | Loại object |
| `cpfs_v` | Version bố cục (chỉ ở thư mục gốc) |
| `cpfs_seen` | Presence: thời điểm cuối (Unix ms, đồng hồ của máy đó) |
| `cpfs_proto` | Presence: `proto_max` |

Metadata **không được ký** (`appProperties`, presence) **không bao giờ** được dùng cho định tuyến chưa kiểm, chọn bộ parse, phiên bản, việc dọn object hay phân quyền (ADR-005 §7, AC-41).

**Hai object cùng tên logic** (do đăng lại, hay do nhiều thành viên upload lại cùng một blob):
- kiểm cả hai;
- bản rõ của body giống nhau thì là cùng một object;
- khác nhau thì `chain.fork` (với segment) hoặc `drive.tampered` (ADR-004 §5).

## 3. Định dạng byte

### Revision implementation v2 (D26, chưa có client phát hành)

V1 bên dưới giữ làm lịch sử thiết kế. Implementation chỉ nhận magic v2, không đoán parser qua input. Envelope `CPF2 | kind:u8 | header_len:u32be=147 | header | body_len:u32be | ciphertext | sig64`.

Header147: `v:u8=2 | kind:u8 | root:DeviceId32 | scope_tag:u8 (fleet=0,item=1) | scope_id16 (fleet=zero) | obj16 | epoch:u64be | term:u64be | trust_n:u64be | author32 | nonce24`. Canonical integers <2^53, epoch>0; unknown v/kind/tag, nonzero fleet id, wrong length/trailing bytes bị từ chối. AAD bao toàn bộ prefix đến body_len; Ed25519 phủ toàn prefix+ciphertext. Decrypt chỉ qua VerifiedEnvelope sau signature, authorization và expected domain. Body giới hạn1MiB; snapshot/checkpoint8MiB.

Keywrap `CPW2`: purpose từ scope (fleet1,item2), domain89, issuer32, recipient32, HPKE enc32, ciphertext48, signature64. Info là `cpfs/v2/keywrap\0` + toàn metadata prefix; AAD cùng prefix; toàn packet trừ sig được ký. Trust root/current hub phải được pin trước unwrap; scope/epoch/root/recipient phải khớp. Không bọc lại key giữa các scope.

Trust head v2 chứa issued_at_ms đã ký; heartbeat cũ không kéo dài72h từ thời điểm nhận. Revoked anchor gồm term,seq,seg_hash. Admission giữ invitation_id/join_hash/device bền sau cleanup/restart.

Blob `CPB2 | header_len:u32be=153 | v2:u8 | domain89 | salt32 | nonce_prefix19 | segment:u32be=65536 | plaintext_size:u64be | frames`. Frame là `last:u8 | ciphertext_len:u32be | ciphertext`; mỗi đoạn dùng StreamBE32 và toàn prefix làm AAD. Last flag phải đúng vị trí dựa trên plaintext_size; frame cuối kể cả file rỗng bắt buộc. SHA256/size từ manifest đã ký phải khớp trước publish; output chỉ là quarantine cho tới thành công. File≤16TiB; cap này giữ counter STREAM xa giới hạn và kiểm trước IO/allocation. RAM theo đoạn, không theo size file.

Pairing v2: CPI2 invitation có I16, hai public key pairs của inviter/root, created/expires, drive root opaque bounded, signature và HMAC-invite. CPJ2 join có I16/root32/public64/kind/signature/HMAC-join; CPV2 vouch có I16/full join hash32/device32/root32/inviter32/created/expires/signature. Root admission consume ledger transaction cùng trust/outbox; cùng tuple retry idempotent, khác tuple và revoked device bị từ chối.

Trust v2: CPT2/root32/n64/prev32/count16/member66*/signature64 (≤64 records); CPH2/root32/n64/k64/issued_at_i64/trust_hash32/signature64. Dấu RootDeviceId đầy đủ nằm trong chữ ký; không nhận hai member dùng cùng Ed25519 hoặc X25519 public key. Member/kind và revoked records được giữ, không tự reactivate qua việc bỏ record. Head duplicate idempotent nhưng không reset monotonic receipt/freshness; head cũ được nhả với k tăng vẫn hết hạn theo issued_at.

### 3.1 Envelope cho mọi object trừ blob

| Đoạn | Kích thước | Nội dung |
|---|---|---|
| magic | 4 byte | `43 50 46 31` (`CPF1`) |
| kind | 1 byte | Mục 4 |
| header_len | u32 big-endian | ≤ 4 096 |
| header | `header_len` byte | JSON UTF-8, bản rõ (mục 3.3) |
| body_len | u32 big-endian | ≤ giới hạn ở mục 9 |
| body | `body_len` byte | XChaCha20-Poly1305 của JSON UTF-8, nonce 24 byte lấy từ header. `invitation`, `join_request` và `hub_takeover` thì không mã hóa |
| sig | 64 byte | Ed25519 của `author`, phủ mọi byte phía trước |
| inv_mac | 32 byte | Chỉ có ở `invitation`: `HMAC-SHA256(k_inv, mọi byte phía trước)` (ADR-005 §3) |

**Associated data của AEAD:** mọi byte từ `magic` tới hết `header`.

**Chuỗi hash** (`prev`, `seg_hash`) tính trên **bản rõ của body**. Một object được đăng lại với nonce mới vẫn giữ nguyên chuỗi.

**Thứ tự kiểm khi nhận** (dừng ở bước đầu tiên thất bại):
1. Kích thước, kể cả `size` trong metadata của Drive **trước** khi tải về.
2. `magic`; parse `header` có giới hạn. Đây là một fuzz target riêng.
3. **Tra `author` trong danh sách tin cậy:**
   - thường thì tác giả phải đang `active`;
   - object có trong chuỗi đã được neo trước một lần thu hồi thì vẫn hợp lệ (ADR-004 §6).

   Với segment, máy phải đang có `trust_list` có `n` ≥ `trust_list_n` của segment, và ≥ `min_trust_list` của item. Chưa có thì tải về trước (ADR-005 §2).
4. Kiểm `sig` bằng `verify_strict`.
5. `kind`, `item`, `epoch`, `term` khớp với chỗ object nằm. Với segment, `author` phải là hub của `term` đó.
6. Giải mã `body`.
7. Parse JSON có giới hạn. Field lạ có trong `crit` thì từ chối.
8. Kiểm ngữ nghĩa: path qua `RelPath::parse`; các giới hạn khác.

Không bước nào được panic (AC-08).

### 3.2 Blob

| Đoạn | Nội dung |
|---|---|
| magic | `43 50 42 31` (`CPB1`) |
| header | JSON: `v`, `item`, `blob`, `epoch`, `salt` (32 byte ngẫu nhiên, **mới cho mỗi lần mã hóa**), `nonce_prefix` (19 byte ngẫu nhiên), `seg` (65 536) |
| stream | STREAM `StreamBE32<XChaCha20Poly1305>`: đoạn 64 KiB bản rõ cộng tag 16 byte; đoạn cuối có cờ "cuối". File rỗng là một đoạn cuối rỗng |

- **Khóa của blob** = `HKDF-SHA256(khóa item, salt, "cpfs/v1/blob" ‖ item ‖ blob ‖ epoch)`. **Associated data** là header của blob.
- **Không bao giờ mã hóa lại.** Blob được mã hóa **một lần** ra file tạm ciphertext trong outbox. Mọi lần retry gửi lại đúng các byte đó (ADR-004 §3).
- **Blob không có chữ ký riêng.** Nó được tin vì chỉ thành viên mới có khóa item, và SHA-256 cùng size của bản rõ nằm trong một đề xuất hay event đã ký. Máy nhận kiểm hash của bản rõ trước khi đưa file vào chỗ.

### 3.3 Header

```json
{ "v": 1, "kind": "segment", "item": "q2ztb6xwk7m4a3vy5n8c1d0e9f",
  "author": "<DeviceId, 52 ký tự base32>", "obj": "s-3-1176-1181",
  "epoch": 3, "term": 3, "nonce": "<24 byte, base64url>", "crit": [] }
```

`term` chỉ có ở `segment`, `checkpoint` và `item_config`.

## 4. Các loại object

| Mã | `kind` | Ai ghi | Khóa body | Nơi nằm |
|---|---|---|---|---|
| 1 | `batch` | Thành viên | Khóa item | `i-<item>/in-<device>/` |
| 2 | `segment` | Hub của `term` | Khóa item | `i-<item>/log/` |
| 3 | `checkpoint` | Hub | Khóa item | `i-<item>/ckpt/` |
| 4 | `item_config` | Hub | Khóa item | `i-<item>/cfg/` |
| 5 | `keywrap` | Hub (khóa item), gốc tin cậy (khóa fleet) | HPKE tới một máy | `cfg/`, `fleet/` |
| 6 | `trust_list` | Gốc tin cậy | Khóa fleet | `fleet/` |
| 7 | `join_request` | Máy mới | Không mã hóa | `fleet/` |
| 8 | `vouch` | Máy đã mời | Khóa fleet | `fleet/` |
| 9 | `snapshot` | Máy chủ của root; từ ADR-010: bản tóm tắt share của máy đó | Khóa fleet | `snap/`; nay `dev/<máy>/browse/s-<n>` |
| 10 | `dl_request` | Máy muốn tải | Khóa fleet | `req/` |
| 11 | `dl_response` | Máy có file | Khóa fleet | `req/` |
| 12 | `presence` | Chủ của nó | — (body rỗng) | `presence/` |
| 13 | `invitation` | Máy mời | Không mã hóa, có `inv_mac` | `fleet/` |
| 14 | `tl_head` | Gốc tin cậy | Khóa fleet | `fleet/` |
| 15 | `hub_takeover` | Gốc tin cậy | Không mã hóa (chỉ có ID mờ) | `fleet/` |
| 16 | `remote_op` | Máy gửi lệnh (ADR-010 §3) | Khóa fleet | `dev/<từ>/ops/<tới>/<id>` |
| 17 | `remote_op_result` | Máy đã nhận lệnh | Khóa fleet | `dev/<tới>/opres/<từ>/<id>` |
| — | blob (`CPB1`) | Thành viên | Khóa item (khóa fleet với tải lẻ) | `blob/`, `req/` |

## 5. Schema của body

Các quy ước chung:
- Hash là hex chữ thường; ID là base32 chữ thường.
- Số nguyên luôn < 2^53.
- Field không có giá trị thì bỏ hẳn.

### 5.1 `batch`

```json
{ "batch_id": "…", "applied_seq": 1180, "proto_max": 1,
  "proposals": [
    { "id": "<sha256>", "entry": "<EntryId>",
      "op": { "t": "edit", "content": { "blob": "<blob_id>", "sha256": "…", "size": 52311, "mtime_ms": 1790000000000 } },
      "base_content": 1175, "base_exist": 1003 } ] }
```

| `op.t` | Base | Field khác |
|---|---|---|
| `create` | Không có. Hub dùng `applied_seq` của batch | `parent`, `name`, `kind`, `content` (với file), `join` (bool), `unseen` (danh sách `EntryId` trùng khóa tên mà máy biết nhưng chưa có trên đĩa, ADR-003 §3) |
| `edit` | `base_content`, `base_exist` | `content` |
| `move` | `base_name` | `parent`, `name` |
| `delete` | `base_content`, `base_exist` | — |
| `purge` | `base_content` = phiên bản người dùng đã xác nhận | — |

- **`proposal_id`** = `SHA-256(device ‖ entry ‖ op chuẩn hóa ‖ các base ‖ hash nội dung hoặc tên mới)` (ADR-004 §8).
- **Batch rỗng** xác nhận `applied_seq`. Máy rảnh gửi một batch rỗng mỗi giờ.

### 5.2 `segment`

```json
{ "term": 3, "from": 1176, "to": 1181, "prev": "<sha256 bản rõ của segment kết thúc ở 1175>",
  "trust_list_n": 5, "hub_time": { "unix_ms": 1790000123456, "offset_s": 25200 },
  "events": [
    { "seq": 1176, "t": "accept", "proposal": "…", "entry": "…", "by": "<device>", "state": { "…": "…" } },
    { "seq": 1177, "t": "reject", "proposal": "…", "entry": "…", "code": "conflict.lost" },
    { "seq": 1178, "t": "batch_reject", "batch_id": "…", "device": "…", "code": "invalid.too_large" },
    { "seq": 1179, "t": "conflict_copy", "entry": "<EntryId mới>", "from_entry": "…", "loser": "<device>", "state": { "…": "…" } },
    { "seq": 1180, "t": "verdict", "proposal": "…", "of_seq": 1177 } ] }
```

**`state`** là trạng thái đầy đủ của entry sau sự kiện. Hub **giữ nguyên và phát lại mọi field lạ** trong đó (ADR-004 §12).

```json
{ "parent": "…", "name": "…", "kind": "file", "status": "live",
  "content": { "blob": "…", "sha256": "…", "size": 52311, "mtime_ms": 1790000000000 },
  "ver_content": 1176, "by_content": "<device>", "ver_name": 1003, "by_name": "<device>",
  "ver_exist": 1003, "by_exist": "<device>" }
```

| `t` | Ý nghĩa |
|---|---|
| `accept` | Đề xuất được chấp nhận. Có thể kèm `"renamed_for_collision": true`, khi đó máy gửi đổi tên file cục bộ theo `state.name` |
| `reject` | Đề xuất bị từ chối. Kèm `code`, và `existing` với `create.duplicate` hay `create.merged_dir` |
| `batch_reject` | Cả batch không dùng được, bị bỏ qua. Không có gì để kẹt |
| `conflict_copy` | Hub tạo bản conflict. Blob được dùng chung, nên phải đếm tham chiếu |
| `rename_for_collision` | Hub đổi tên một entry đã có, vì nó thua một lần tạo đồng thời (ADR-003 §5.2). `by_name` không đổi |
| `undelete` | Khôi phục entry, hay thư mục cha của nó |
| `purge` | Xóa hẳn đúng phiên bản đó |
| `verdict` | Phát lại kết quả của một đề xuất đã xử lý, khi máy gửi gửi lại nó. `of_seq` trỏ tới sự kiện gốc. Kết quả đầy đủ được chép kèm, nếu sự kiện gốc đã bị dọn |
| `config` | `n`, `hub`, `term`, `members`, `epoch`, `min_proto`, `min_trust_list` |

### 5.3 `checkpoint`

**Manifest** `c-<seq>-m`:

```json
{ "seq": 1181, "term": 3, "seg_hash": "<sha256 bản rõ của segment kết thúc ở 1181>", "config_n": 7,
  "parts": [ { "k": 1, "sha256": "…", "size": 1048576 } ] }
```

**Các phần**, nối lại theo thứ tự `k`, cho ra JSON:

```json
{ "entries": [ { "entry": "…", "state": { "…": "…" } } ],
  "tombstones": [ { "entry": "…", "parent": "…", "name": "<tên đầy đủ>", "seq": 1012 } ],
  "history": { "<EntryId>": {
      "content": [ { "seq": 900, "sha256": "…", "by": "<device>" } ],
      "name":    [ { "seq": 400, "name": "…", "parent": "…", "by": "<device>" } ],
      "exist":   [ { "seq": 100, "status": "live", "by": "<device>" } ] } },
  "verdicts": { "<proposal_id>": { "seq": 1177, "t": "reject", "code": "conflict.lost", "device": "…", "entry": "…" } },
  "last_by_device": { "<device>:<EntryId>:content": 1176 },
  "aliases": { "<EntryId thư mục bị gộp>": "<EntryId còn lại>" },
  "blob_refs": { "<blob_id>": 2 } }
```

- `verdicts` được giữ cho tới khi máy gửi xác nhận `applied_seq` ≥ `seq` của kết quả (ADR-004 §8).
- Tối đa 4 096 phần.
- Thành viên chỉ nhận checkpoint khi manifest đã ký và đủ mọi phần, và **không bao giờ** nhận checkpoint có `seq` < `applied_seq` của mình.

### 5.4 `item_config`

```json
{ "n": 7, "hub": "<device>", "term": 3, "epoch": 3, "min_proto": 1, "min_trust_list": 5,
  "class": "normal",
  "members": [ { "device": "…", "kind": "ubuntu" }, { "device": "…", "kind": "android" } ],
  "roots": { "<device>": "<root id mờ>" } }
```

`class` là `normal` hoặc `bulk` (ADR-004 §9).

### 5.5 Ghép thiết bị, độ mới của danh sách tin cậy, tiếp quản

| Object | Body |
|---|---|
| `invitation` (ký bởi `T`, có `inv_mac`) | `{ "id": "<I>", "inviter": "<DeviceId đầy đủ của T>", "root_device": "<DeviceId đầy đủ>", "drive_root": "…", "expires_ms": … }`. `N` **phải** kiểm `inv_mac` bằng `k_inv = HKDF-SHA256(S, "cpfs/v1/invite")` trước khi tin bất cứ field nào |
| `join_request` (ký bởi `N`) | `{ "invitation": "<I>", "ed25519_pk": "…", "x25519_pk": "…", "kind": "…", "name": "…", "mac": "<HMAC-SHA256(k_join, I ‖ ed25519_pk ‖ x25519_pk)>" }`, với `k_join = HKDF-SHA256(S, "cpfs/v1/join")` |
| `vouch` (ký bởi `T`) | `{ "invitation": "<I>", "device": "<DeviceId của N>" }`. Gốc tin cậy **phải** kiểm `device` khớp hash khóa của `join_request`, và kiểm `T` đang `active` (AC-40) |
| `trust_list` (ký bởi gốc tin cậy) | `{ "n": 5, "prev": "…", "min_proto": 1, "devices": [ { "id": "…", "kind": "…", "name": "…", "ed25519_pk": "…", "x25519_pk": "…", "status": "active", "vouched_by": "…", "revoked_anchor": { "<item>": <seq> } } ] }`. `revoked_anchor` ghi head của từng item tại lúc thu hồi |
| `tl_head` (ký bởi gốc tin cậy) | `{ "n": 5, "k": 1234 }`, mỗi 6 giờ. Không thấy `k` mới trong 72 giờ thì mọi item chuyển `NeedsUser` |
| `hub_takeover` (ký bởi gốc tin cậy) | `{ "item": "…", "new_hub": "…", "term": 4, "last_valid_seq": 1181, "last_valid_seg_hash": "…" }` |
| `keywrap` | Ciphertext HPKE của khóa 32 byte |

### 5.6 Thư mục chia sẻ và lệnh từ xa (ADR-010, crate `browse`)

Body nhị phân, không phải JSON: byte đầu là version `1`; số nguyên big-endian độ rộng cố định; chuỗi là `len:u32 | UTF-8`. Mọi số đếm và độ dài được kiểm với giới hạn trước khi cấp phát; byte thừa, tag lạ và cờ khác 0/1 bị từ chối, nên mỗi giá trị chỉ có một cách mã hóa.

| Object | Body |
|---|---|
| `snapshot` (tóm tắt share) | `at_ms:i64 \| n:u32 (≤ 64) \| n × (share16 \| label:str ≤ 256 \| quyền:u8) \| m:u32 (≤ 64) \| m × (item16 \| label:str ≤ 256) \| k:u32 (≤ 64) \| k × item16`; quyền: bit 0 sửa, bit 1 gắn, bit khác phải 0. Danh sách item chỉ được tin trong bản của máy gốc; `k` là các item máy đó đang đồng bộ. Không bao giờ có đường dẫn trên đĩa |
| `remote_op` | `id16 \| từ32 \| tới32 \| share16 \| phát_hành_ms:i64 \| hết_hạn_ms:i64 \| loại:u8 \| tham số`. Đường dẫn là `str ≤ 32 768` tương đối trong share (`""` là root), tên là `str ≤ 1 024`, dấu là `dev:u64 \| ino:u64 \| size:u64 \| mtime_ns:i64`. Loại 1 `List`: `dir`. Loại 2 `Download`: `path \| có_dấu:u8 \| [dấu]`. Loại 3 `Upload`: `dir \| tên \| size:u64 \| sha256:32`. Loại 4 `Mkdir`: `dir \| tên`. Loại 5 `Rename`: `path \| dấu \| to_dir \| to_name`. Loại 6 `Delete`: `path \| dấu`. Loại 7 `CreateItem`: `label` (gửi máy gốc; `share` của lệnh là ID item đề xuất). Loại 8 `Attach`: `item16 \| path` (cần quyền "gắn") |
| `remote_op_result` | `id16 \| máy_hỏi32 \| xong_ms:i64 \| kết_quả:u8 \| …`. Kết quả 1 `Listed`: `bị_cắt:u8 \| không_utf8:u32 \| n:u32 (≤ 20 000) \| n × (tên:str ≤ 1 024 \| loại:u8 (1 file, 2 thư mục, 3 symlink, 4 khác) \| dev:u64 \| ino:u64 \| size:u64 \| mtime_ns:i64)`. Kết quả 2 `Error`: `mã:str ≤ 64`, chỉ `[a-z0-9._]`. Kết quả 3 `Done`: `có_mục:u8 \| [mục]` (mục như trong danh sách; không có sau khi xóa). Kết quả 4 `Blob`: `size:u64 \| sha256:32` của nội dung tải về |

- **Domain:** scope fleet, `term = 0`. `object` là `id` của lệnh (với `remote_op` và `remote_op_result`), hoặc `0⁸ ‖ n:u64` (với bản tóm tắt thứ `n`).
- **Mở một object:** tác giả trong envelope phải là máy mà tên trên depot nêu, và là gốc tin cậy hoặc thành viên **active** của trust list máy nhận đang giữ. `trust_n` không lớn hơn của máy nhận (lớn hơn thì theo trust list trước). Máy nhận phải có khóa fleet của epoch đó. Body phải nói đúng như tên: `id`, `từ`, `tới` hay `máy_hỏi`.
- **Máy đích chỉ làm khi:** lệnh gửi cho nó; `0 < hết_hạn − phát_hành ≤ 24 h`; `phát_hành ≤ bây_giờ + 10 phút`; chưa hết hạn; `id` chưa từng làm (lưu bền tới khi hết hạn quá 10 phút); share đang được chia sẻ trên chính máy đó; path qua được `RelPath` và profile tên của máy đó (tên `.cpfs*` không bao giờ tới được). Sai một điều thì trả `Error` với mã `op.*` hay `path.*`, không chạm đĩa.
- **Tên trên depot không bao giờ dùng lại**, kể cả sau khi xóa. Vì vậy mỗi bản tóm tắt lấy số `n` kế tiếp, và bản cũ bị xóa sau khi bản mới đã lên.
- **Nội dung file** của `Download` và `Upload` nằm ở `dev/<máy tạo>/xfer/<id>`: blob `CPB2` mã hóa bằng khóa fleet, domain scope fleet, `object = id` của lệnh, `trust_n = 0`. Blob không được ký; lệnh `Upload` (ký bởi máy gửi) hay kết quả `Blob` (ký bởi máy đích) nêu size và SHA-256 của bản rõ, và máy nhận kiểm cả hai sau khi giải mã. Tối đa 256 MiB mỗi lần.
- **Lệnh sửa** (`Upload`, `Mkdir`, `Rename`, `Delete`) cần quyền "sửa" của share. `Rename` và `Delete` chỉ chạy khi mục vẫn đúng dấu người gửi thấy (`op.changed`), không bao giờ ghi đè (`fs.exists`), không bao giờ đổi tên hay xóa chính root của share (`op.share_root`); xóa chỉ đưa vào thùng rác của máy đích.

## 6. Idempotency, thứ tự, không kẹt

Chi tiết ở ADR-004 §3, §6, §8.

| Quy tắc | Chi tiết |
|---|---|
| Tạo object | `files.get(ID)` trước, rồi tạo bằng **cùng ID và cùng byte**. Nhận 409 thì kiểm lại. 409 mà `get` trả 404 thì tạo lại với ID mới, cùng tên logic |
| Batch | Độc lập, xử lý ngay khi thấy. Không có counter liền mạch |
| Đề xuất trùng | Hub trả lại kết quả cũ, và ghi `verdict` nếu được gửi lại |
| Đề xuất cũ | Base < `last_by_device` thì `proposal.stale`. `create` với `EntryId` đã có thì `create.entry_exists` |
| Đề xuất phụ thuộc | Cùng batch với entry nó phụ thuộc, hoặc chờ kết quả của entry đó |
| Blob | Hub kiểm blob có mặt và đúng size trước khi chấp nhận; thiếu thì `content.missing_blob` |
| Kết quả | Không thấy kết quả sau 1 giờ (desktop) hay 2 lượt chạy (Android) thì gửi lại cùng đề xuất |
| Segment | Theo `seq`; kiểm `prev` (trên bản rõ) và `term` |
| Khi khởi động | Đối chiếu mọi con số mà máy phát hành với Drive. Drive có số lớn hơn thì không phát hành, không dọn, dựng lại (`hub.stale_head`) |
| Lớp (a) | Áp dụng segment không bao giờ chờ đĩa hay blob |
| Page token | Lưu sau khi commit. Gặp 410 thì lấy token mới trước, rồi mới liệt kê |
| Object biến mất, bị đưa vào thùng rác, bị sửa, bị dời chỗ | Không bao giờ dẫn tới xóa file cục bộ. Xử lý theo ADR-004 §4 và §7 |

## 7. Mã lỗi

Mã có dạng `<nhóm>.<tên>` (CT7). Chỉ được thêm, không được đổi tên.

| Mã | Lớp | Nghĩa |
|---|---|---|
| `conflict.lost` | — | Thua xung đột ở nhóm nội dung–tồn tại (D3) |
| `name.lost` | — | Thua xung đột tên hay thư mục cha |
| `delete.edited_concurrently` | — | Lệnh xóa thua bản sửa của một máy ưu tiên cao hơn |
| `delete.not_empty` | — | Thư mục còn con sống sót |
| `move.cycle` | — | Di chuyển tạo vòng |
| `move.deleted` | — | Xóa thắng di chuyển |
| `entry.purged` | — | Entry đã bị xóa hẳn |
| `purge.newer_version` | — | Đã có nội dung mới hơn bản được xác nhận |
| `create.duplicate` | — | Tạo đồng thời, cùng hash: nối vào `existing` |
| `create.merged_dir` | — | Hai thư mục tạo đồng thời: gộp vào `existing` |
| `create.entry_exists` | `Rejected` | `EntryId` đã có, kể cả dưới dạng tombstone |
| `content.missing_blob` | `Retryable` | Blob được tham chiếu không có trên Drive. Máy gửi upload lại |
| `proposal.stale` | `NeedsUser` | Base cũ hơn thay đổi mới nhất của chính máy đó. Máy phải dựng lại từ Drive |
| `invalid.path` | `Rejected` | Path không hợp lệ, hoặc nằm trong vùng `.cpfs*` |
| `invalid.parent` | `Rejected` | Thư mục cha không tồn tại |
| `invalid.schema` | `Rejected` | Body sai schema |
| `invalid.too_large` | `Rejected` | Vượt giới hạn ở mục 9 |
| `auth.unknown_device` | `Retryable` (≤ 1 giờ), rồi `Rejected` | Tác giả chưa có trong danh sách tin cậy |
| `auth.revoked` | `Rejected` | Tác giả đã bị thu hồi, và object nằm ngoài chuỗi đã neo |
| `auth.bad_signature` | `Rejected` | Chữ ký sai |
| `auth.not_hub` | `Rejected` | Segment không do hub của `term` ký |
| `auth.stale_trust_list` | `NeedsUser` | Không thấy `tl_head` mới trong 72 giờ |
| `hub.stale_head` | `Invariant` | State cục bộ cũ hơn Drive |
| `chain.gap` | `Retryable` | Thiếu một segment; đang chờ |
| `chain.fork` | `Invariant` | `prev` hay `term` không khớp; hai bản cùng tên logic mà khác bản rõ |
| `proto.unsupported` | `NeedsUser` | `v` hay `min_proto` vượt phiên bản app hiểu |
| `proto.critical_field` | `NeedsUser` | Field lạ có trong `crit` |
| `drive.rate_limited` | `Retryable` | 403 rate limit, 429 |
| `drive.daily_limit` | `Retryable` | `dailyLimitExceeded` |
| `drive.server` | `Retryable` | 5xx |
| `drive.quota` | `NeedsUser` | `storageQuotaExceeded`, `activeItemCreationLimitExceeded` |
| `drive.folder_full` | `Invariant` | `numChildrenInNonRootLimitExceeded`: việc dọn không theo kịp |
| `drive.auth` | `NeedsUser` | Token hỏng (V18) |
| `drive.not_found` | — | Object biến mất, kể cả `appNotAuthorizedToFile` và `insufficientFilePermissions` khi đọc object của app |
| `drive.trashed` | `NeedsUser` | Thư mục của app bị đưa vào thùng rác. Object không thiết yếu trong thùng rác thì chỉ bị bỏ qua |
| `drive.tampered` | — | Object bất biến bị đổi nội dung. Người ghi đăng lại nó |
| `drive.gone` | `Retryable` | 410 |
| `drive.bad_request` | `Invariant` | 400, 413: lỗi của chính app |
| `drive.range` | `Retryable` | 416 |
| `net.proxy_denied` | `Retryable`, sau 3 lần thì `NeedsUser` | Proxy trả 403 cho `CONNECT` |
| `net.tls_cert` | `NeedsUser` | Lỗi chứng chỉ. Không bao giờ bỏ qua |
| `net.tls_io` | `Retryable` | Lỗi I/O lúc bắt tay TLS |
| `net.timeout` | `Retryable` | Timeout, đứt kết nối |

## 8. Version

| Thứ | Luật |
|---|---|
| `v` trong header | Major version của định dạng |
| `proto_max` | Có trong mỗi batch đã ký, và trong presence (chỉ để hiển thị) |
| `min_proto` | Của item thì nằm trong `config`; của fleet thì nằm trong `trust_list`. Chỉ được nâng khi mọi máy liên quan đã báo đủ, qua object đã ký |
| Field mới | Không phát **bất kỳ** field mới nào, dù tùy chọn hay `crit`, vào trạng thái dùng chung trước khi `min_proto` cho phép. Hub giữ nguyên và phát lại field lạ |
| Hạ phiên bản | Chỉ được làm trước khi `min_proto` được nâng |
| `kind` lạ | Trong inbox thì `batch_reject`; ở chỗ khác thì bỏ qua và log |
| Bố cục | `cpfs_v` của thư mục gốc; đổi bố cục là một migration riêng |

## 9. Giới hạn

| Thứ | Giới hạn |
|---|---|
| Header | 4 KiB |
| `batch` | 1 MiB, tối đa 1 000 đề xuất |
| `segment` | 4 MiB, tối đa 5 000 sự kiện |
| `checkpoint` | 16 MiB mỗi phần, tối đa 4 096 phần |
| `snapshot` | 64 MiB; bản tóm tắt share 8 MiB, tối đa 64 share |
| `remote_op` | 1 MiB |
| `remote_op_result` | 8 MiB; danh sách tối đa 20 000 mục và 3,5 MiB, quá thì cắt và báo `bị_cắt` (object đã niêm phong phải dưới 4 MiB, giới hạn của một object nhỏ trên depot) |
| `name`, path | PM1, PM2 |
| Đoạn STREAM | 64 KiB bản rõ |
| Chunk upload, khúc download | Bắt đầu từ 1 MiB, tăng tới 16 MiB theo throughput đo được; bội số của 256 KiB (ADR-004 §1) |

## 10. Câu hỏi on-call và tín hiệu

Đây là bước 1 của `observability-and-instrumentation`: định nghĩa trước câu hỏi người vận hành sẽ hỏi. Mọi tín hiệu phải phục vụ ít nhất một câu.

| # | Câu hỏi | Metric (nhãn chỉ lấy từ tập nhỏ, cố định) | Sự kiện log (có cấu trúc, không có tên file) |
|---|---|---|---|
| 1 | **Item có đang tụt hậu không?** | `sync_lag_seq{item,device}` (head của hub − `applied_seq` trong batch đã ký); `proposal_oldest_pending_seconds{item,device}`; `hub_inbox_backlog{item}`; `device_last_seen_seconds{device}` (chỉ để hiển thị) | `segment_published`, `segment_applied`, `proposal_sent`, `proposal_resent` |
| 2 | **Vì sao file X chưa sang máy Y?** | `entries_by_state{item,state}`, với state là `in_flight`, `rejected`, `unrepresentable`, `detached`, `blocked_local_change`, `unknown_subtree`, `awaiting_cleanup_confirmation` | `proposal_rejected{code}`, `event_deferred{reason}`, `entry_unrepresentable{code}`, có `entry_id`, `proposal_id`, `correlation_id`. UI có màn "chi tiết file" |
| 3 | **Kênh Drive và proxy có sống không?** | `drive_requests_total{method,status_class}`; `drive_request_seconds` (histogram); `drive_last_success_timestamp`; `oauth_token_state`; `upload_restarts_total` | `drive_error{code}`, `proxy_denied`, `token_refresh_failed`, `drive_tampered`, `drive_trashed`, `object_recreated` |
| 4 | **Có xóa hay sửa bất thường không?** | `deletes_proposed_total{item}`; `mass_change_guard_total{item,kind}`; `root_guard_tripped_total{item,reason}`; `trash_items{item}`; `purges_total{item}` | `mass_change_paused`, `root_guard_tripped`, `purge_applied`, `hub_stale_head`, `stale_trust_list` |

Quy tắc:
- Không dùng tên file, path, `entry_id` hay `proposal_id` làm nhãn metric.
- Mỗi sự kiện log có `correlation_id` và `entry_point` (`poll`, `watcher`, `ui`, `startup_recovery`).
