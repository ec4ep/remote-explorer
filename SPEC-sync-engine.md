# SPEC-sync-engine

D22/D25/D29: triển khai theo ADR-003 (bản 3), PROTOCOL §5, SPEC §6.2. `sync-engine` là hàm thuần: không IO, không đồng hồ, không số ngẫu nhiên; giờ của hub là đầu vào chỉ để ghép tên bản conflict (R11). Kiểu dữ liệu chuẩn nằm ở `cpfs-index::model` (CAPABILITY-MAP: engine chỉ dùng kiểu của `index`).

## SE1. Kiểu chuẩn (`index::model`)

- `EntryId` 16 byte; `Seq` 1..2^53; `ProposalId`, `BlobId`, `Sha256` 32 byte. `Mark { seq, by: DeviceId }`.
- `EntryState { parent: Option<EntryId> (None = gốc item), name: Name (đúng từng code point), kind: File|Dir, status: Live|Deleted|Purged, content: Option<Content>, ver_content, ver_name, ver_exist: Mark }`; `Content { blob, sha256, size, mtime_ms }`.
- Lịch sử theo thuộc tính, giữ vô thời hạn (ADR-003 §1, §9): nội dung `(seq, sha256, by)`, tên–cha `(seq, name, parent, by)`, tồn tại `(seq, status, by)`.
- `Canonical`: entries, lịch sử, `processed: ProposalId → Seq`, `last_by_device: (device, entry, nhóm) → Seq`, `blob_refs`, `aliases`, `next_seq`. Chỉ đổi qua `apply(event)`; chỉ mục tên `(parent, NameKey) → EntryId` của entry `Live` luôn khớp entries (kiểm bằng property).
- `Proposal { id, entry, op, base_content, base_exist, base_name }`, `Op = Create{parent,name,kind,content,unseen} | Edit{content} | Move{parent,name} | Delete | Purge`. `Batch { device, applied_seq, proposals }`.
- `Event` đúng bảng PROTOCOL §5.2: `Accept{renamed_for_collision}`, `Reject{code, existing}`, `BatchReject`, `ConflictCopy`, `RenameForCollision`, `Undelete`, `Purge`, `Verdict`. Mỗi sự kiện mang `state` đầy đủ sau sự kiện để thành viên áp dụng không cần suy luận.

## SE2. Phân xử (`sync-engine::arbitrate`)

`arbitrate(&mut Canonical, &Batch, &Members, hub_time: CivilDateTime) -> Vec<Event>`; sự kiện được `apply` ngay, nên đề xuất sau trong cùng batch thấy kết quả của đề xuất trước.
- Thiết bị không trong `Members` → `batch_reject`. `proposal_id` đã xử lý → `verdict{of_seq}`. Base < `last_by_device` của chính thiết bị cho nhóm đó → `reject proposal.stale`.
- `S` = tác giả ≠ P của thay đổi trong nhóm có `seq` > base (nội dung–tồn tại xét chung; tên–cha riêng). `wins(P,Q)`: khác loại → `P.outranks(Q)`; cùng loại → `DeviceId` lớn hơn theo byte thắng.
- Edit/Delete/Purge/Move/Create/trùng tên/khôi phục cha theo bảng ADR-003 §5.1–§5.2. Bản conflict do hub tạo: `EntryId = SHA-256("cpfs/conflict" ‖ proposal_id)[..16]`, cùng cha, tên `conflict_name(tên, loại máy tác giả của bản thua, giờ hub)`, dùng chung blob (`blob_refs` +1). Không bao giờ xóa entry hay blob trừ `purge` đúng phiên bản.
- Mã từ chối ổn định: `entry.unknown`, `entry.purged`, `entry.exists`, `conflict.lost`, `delete.edited_concurrently`, `delete.not_empty`, `name.lost`, `move.deleted`, `move.cycle`, `move.parent`, `create.parent`, `create.duplicate`, `create.merged_dir`, `purge.newer_version`, `proposal.stale`, `batch.unknown_device`.

## SE3. Kiểm

- Unit theo từng dòng bảng ADR-003 §5.1, §5.2, V5 (U, W, A cùng sửa từ v1).
- Property (proptest, PROPTEST_CASES ở checkpoint): sinh đề xuất đồng thời ngẫu nhiên từ 3 thiết bị trên vài entry; với mọi hoán vị thứ tự đến của các batch, **bản thắng và trạng thái còn/mất giống nhau** (I4b, I3); mọi nội dung đề xuất hoặc được chấp nhận, hoặc thành bản conflict, hoặc bị từ chối với `conflict.lost` (máy gửi tự giữ, I2 phía hub); giao lại cùng batch không đổi trạng thái (I4a); sửa nối tiếp không sinh conflict (I8); chỉ mục tên khớp và không có hai entry `Live` trùng `NameKey` trong một thư mục.
- Kết quả của E4 (2026-10-15): với xóa đồng thời với sửa, nội dung "bên trong" một entry đã xóa phụ thuộc thứ tự đến (nội dung gốc, hoặc nội dung của bên sửa đã thua). Đúng I4b: trạng thái đã xóa giống nhau, và nội dung bên sửa vẫn còn ở bản conflict hoặc quay về máy gửi kèm `conflict.lost`.
- Không dùng chính engine để chấm engine: kỳ vọng tính từ "sự thật" của kịch bản (ai sửa từ base nào).

## SE4. Phía thành viên (`sync-engine::member`, `index::Synced`)

ADR-003 §2–§3. Hàm thuần cho **một entry**; thứ tự giữa các entry (cha trước con, xóa thư mục sau cùng) và việc thực thi (guarded FS, transfer) thuộc runtime.
- `Synced` (lớp b): với mỗi nhóm, `seq` đã đồng bộ (0 = chưa bao giờ) và giá trị ứng với nó: `content_seq`, `exist_seq`, `live`, `sha256`; `name_seq`, `parent`, `name` (đúng từng code point). Runtime chỉ ghi `Synced` **sau** khi bước trên đĩa đã xong.
- `Disk` (scanner, entry đã ánh xạ qua định danh file): `Unknown` (I9, không bao giờ thành lệnh xóa) | `Absent` | `Present{kind, parent, name, sha256}`. Khác `kind` thì không phải entry này.
- `reconcile(a, b, disk, in_flight) -> Plan{content, name}`:
  - đĩa khác (b) → đề xuất (`ProposeEdit`/`ProposeDelete`/`ProposeMove`), base lấy từ (b); đĩa đã bằng (a) → `Adopt`, không đề xuất; có đề xuất đang bay → `Wait`;
  - đĩa khớp (b), (a) đi trước → `Fetch{content, expect}` / `MakeDir` / `Remove{expect}` / `Relocate`; "mong thấy" là giá trị của (b) (ADR-003 §7);
  - (b) chưa có, (a) sống → đặt mới ở chỗ chuẩn; (a) đã xóa trong khi đĩa có sửa → `ProposeEdit` (không bỏ bản sửa vào thùng rác, ADR-003 §5.2);
  - đổi tên chờ sau một đề xuất nội dung của cùng entry (một đề xuất đang bay cho mỗi cặp máy–entry).
- `on_accept(b, proposal, state, requested)`: (b) nhận `seq` của `accept` với **giá trị đã đề xuất** (sửa #5). Hub đổi tên lúc tạo/di chuyển (trùng tên) → (b) giữ tên đã xin ở base cũ, nên lần đối chiếu sau dời file sang tên của hub thay vì đề xuất lại.
- Kiểm R1: unit theo từng luật, cộng kịch bản đi qua `arbitrate` thật (sửa nối tiếp sau `accept` không sinh conflict, I8; tạo bị đổi tên → dời theo hub). Đối chứng 4/4.
- `on_reject(b, proposal, code, existing) -> AfterReject` (R1b), không bước nào hủy dữ liệu (I2):
  - `conflict.lost` → `KeepAsConflict`: dời bản của mình sang tên conflict (thành item mới, gửi `create`), bỏ (b), đặt lại bản chuẩn ở tên gốc (ADR-003 §6);
  - `delete.edited_concurrently`, `delete.not_empty` → `Refetch`;
  - `name.lost`, `move.cycle`, `move.parent`, `move.deleted` → (b) ghi chỗ đã đề xuất, đối chiếu đưa về chỗ chuẩn. Vì vậy `NameStep::Relocate` cũng chạy khi (a) và (b) cùng `seq` mà khác chỗ;
  - `create.merged_dir`, `create.duplicate` → `Join` entry có sẵn, rồi đổi về cách viết chuẩn (ADR-003 §5.2 bước 4);
  - `entry.purged` → `Recreate`; `proposal.stale`, `entry.unknown` → `Rebuild`; `entry.exists`, `create.parent`, `purge.newer_version`, `batch.*` → `Hold` (báo người dùng).
- `unseen(a, parent, name, on_disk)`: entry sống cùng khóa tên mà máy biết nhưng chưa có trên đĩa.
- Luật 10 phút (ADR-003 §7): `Synced::replaced` giữ base trước lần thay vào `held_base`; runtime xóa sau 10 phút; `take_content` cũng xóa. Trong thời gian đó, lần lưu từ trình soạn thảo giữ bản cũ mang base cũ, nên thành xung đột thay vì ghi đè âm thầm.
- Kiểm R1b: kịch bản qua `arbitrate` thật cho từng mã chính; đối chứng 4/4.
- Sửa sau R2 (`sim-harness` tìm ra): `on_accept` lấy `parent` từ trạng thái hub trả về (alias của thư mục gộp); tên do hub đổi được ghi ở `seq` của `accept` (không phải base cũ, nếu không lần đổi tên tiếp theo bị `proposal.stale`); `accept` của sửa/xóa mà hub đổi tên lúc khôi phục cũng nhận `seq` đó cho nhóm tên; `unseen` nhận lớp (b) và chỉ tính entry không có trên đĩa.

## SE5. `sim-harness` (R2)

SPEC.md §6.3, phạm vi Ubuntu ↔ Windows (D36). Hub chạy `arbitrate` thật; mỗi máy có driver (thay cho scanner/transfer/runtime, chỉ dùng trong test) gọi `reconcile`, `on_accept`, `on_reject`, `unseen` thật trên FS giả.
- FS giả độc lập với `path-model`: Ubuntu so từng code point; Windows chuyển hoa từng ký tự bằng bảng của std, không chuẩn hóa. Đổi tên không bao giờ ghi đè; sync thay hay xóa thì bản cũ vào thùng rác; chỉ người dùng ghi đè được nội dung.
- Driver: cha trước con, xóa thư mục sau cùng và chỉ khi mọi thứ bên trong đã bị xóa theo trạng thái chuẩn; dời tạm sang `.cpfs-tmp-*` để gỡ bế tắc chỗ (scanner vẫn báo chỗ cũ); bước bị hoãn tính là còn việc.
- Bất biến: I1 (cùng cây, đúng cách viết, sau khi lặng), I2 (mọi phiên bản từng có trên đĩa còn ở file hay thùng rác, trừ khi người dùng ghi đè) kiểm sau **mọi bước**, không còn tên tạm, không có `hold`/`rebuild`/`batch reject`.
- 8 kịch bản cố định (tạo, sửa nối tiếp I8, sửa đồng thời I3, xóa đối đầu sửa, đổi tên và đổi tên chỉ khác hoa/thường, trùng tên trên Windows, gộp thư mục và nối file, tạo vào thư mục đang bị xóa) và property chuỗi ngẫu nhiên tới 48 bước thiên về va chạm tên: 4 × 100 000 ca qua. Đối chứng 9/9 (6 qua sim, 3 qua test luật).
- Chưa có: Android (NFD + casefold), máy offline lâu/mất index/cài lại, Drive giả có trễ và giao trùng, crash giữa các bước, I3/I7/I8 trên chuỗi ngẫu nhiên (cần "sự thật" của kịch bản).

## Task

| Task | Acceptance (tối đa 3) | Files |
|---|---|---|
| E1 — Kiểu chuẩn | Kiểu SE1 parse/giới hạn; `apply` giữ chỉ mục tên và lịch sử; property chỉ mục khớp | index: Cargo.toml, src/lib.rs, src/model.rs, src/canonical.rs, tests/canonical.rs |
| E2 — Nội dung–tồn tại | Bảng §5.1 đúng; verdict/stale/batch_reject; V5 mọi thứ tự | sync-engine: Cargo.toml, src/lib.rs, src/arbitrate.rs, tests/content.rs |
| E3 — Tên, tạo, trùng tên | Bảng §5.2; khôi phục cha; gộp thư mục; vòng | src/names.rs, tests/names.rs |
| E4 — Property thứ tự đến | I3/I4/I8/chỉ mục qua 10000 ca ở checkpoint | tests/order.rs |
| R1 — Đối chiếu một entry | SE4 đúng từng luật; I8 qua `arbitrate` thật; đối chứng bị bắt | index: src/local.rs, src/lib.rs; sync-engine: src/member.rs, src/lib.rs, tests/member.rs |
| R1b — Kết quả của đề xuất | Mọi `reject` của chính máy có bước tiếp theo, không mất bản nào (I2); `unseen`; luật 10 phút | src/member.rs, tests/member.rs |
| R2 — sim-harness 2 máy | Ubuntu ↔ Windows qua hub giả, FS giả độc lập với path-model; I1/I2 với kịch bản ngẫu nhiên, I3/I8 trong kịch bản cố định | crates/sim-harness/** |
| R3 — sim-harness mở rộng | Drive giả (trễ, giao trùng, gộp), crash giữa bước, máy offline/mất index; I3/I7/I8 trên chuỗi ngẫu nhiên theo sự thật của kịch bản | crates/sim-harness/** |
