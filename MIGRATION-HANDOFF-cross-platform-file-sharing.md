# MIGRATION HANDOFF — cross-platform-file-sharing

> **Dành cho:** agent tiếp quản dự án trên máy mới, và chủ dự án (người chuyển máy, dán prompt và duyệt ở các cổng).
> **Lập ngày:** 2026-10-09, trên host `test` (Ubuntu 24.04), thư mục `/root/ecaep/cross-platform-file-sharing`.
> **Trạng thái lúc lập:** Phase 1, bước P1.6 (Constraints). Agent đang chờ chủ dự án trả lời câu Q2 của `CONSTRAINTS.md`.
> **Nguồn sự thật** vẫn là `DECISIONS-cross-platform-file-sharing.md`. File này chỉ tóm tắt và chỉ đường. Chỗ nào lệch với DECISIONS, SPEC hay CONSTRAINTS thì các file đó đúng.

## 0. Prompt nạp ngữ cảnh

Dán prompt này vào phiên **đầu tiên** trên máy mới, sau khi đã làm xong mục 9.1–9.3:

```text
Bạn là agent tiếp quản dự án cross-platform-file-sharing (thư mục hiện tại). Dự án vừa được chuyển từ host `test`
sang máy này. Phiên trước dừng ở Phase 1, bước P1.6, đang chờ tôi trả lời Q2 của CONSTRAINTS.md.
1. Đọc theo thứ tự: CLAUDE.md → MIGRATION-HANDOFF-cross-platform-file-sharing.md (toàn bộ)
   → DECISIONS-cross-platform-file-sharing.md → tasks/todo.md (2 ghi chú phiên mới nhất) → CONSTRAINTS.md.
   Chạy `git status --short` và `git log --oneline -15`, rồi đối chiếu với mục 2.2 của file migration.
   Lệch thì báo tôi trước khi làm bất cứ việc gì khác.
2. Gọi skill `using-agent-skills` và `context-engineering`. Nếu máy này chưa có plugin `agent-skills`
   (marketplace `addy-agent-skills`) hoặc chưa có 3 persona code-reviewer / security-auditor / test-engineer
   thì dừng lại và báo tôi (mục 9.2).
3. Kiểm môi trường theo mục 9.2 và 9.4. Chỉ chạy lệnh xem phiên bản và `tools/check.sh task`,
   KHÔNG cài gì khi chưa hỏi tôi. Báo một bảng: công cụ nào có, thiếu hay sai phiên bản.
4. Trả lời ngắn gọn:
   (a) phase/bước hiện tại và việc kế tiếp;
   (b) khối ASSUMPTIONS I'M MAKING;
   (c) danh sách việc cần tôi duyệt hoặc trả lời, theo thứ tự ở mục 6;
   (d) hỏi lại Q2 (mục 2.3), đúng một câu, kèm phỏng đoán.
Tuân thủ CLAUDE.md. Chưa viết code sản phẩm. Không commit, không push, không gọi Google API,
không chạy gì trên máy khác. Chờ tôi trả lời.
```

Từ phiên thứ hai trở đi, dùng prompt P0 ở `HANDOFF` §2.7 như bình thường.

## 1. Dự án trong một trang

- **Bài toán:**
  - Ứng dụng **tự build** đồng bộ thư mục theo từng **sync item**, mỗi item gồm 2–3 máy: Ubuntu 26.04 (máy công ty, sau proxy), Windows 11 Pro, Android ColorOS 16.
  - Từ một máy có thể xem cây thư mục của máy khác, tải lẻ file, và tạo sync item ngay từ cây đó. Browse đọc snapshot, còn tải lẻ thì xếp hàng (D9, D16).
  - Chỉ một người dùng là chủ dự án.
- **Stack:** core và agent viết bằng Rust (edition 2024, ghim toolchain 1.99.0); app Android bằng Kotlin và Compose, nối với core qua UniFFI (D10).
- **Kênh:** Google Drive cá nhân của chủ dự án, scope `drive.file`, dùng làm kênh trung chuyển dữ liệu đã mã hóa đầu-cuối (D13, A1). Relay Oracle đã bị bỏ (D13 thay D7).
- **Xung đột:** luật ưu tiên chỉ áp dụng khi có xung đột thật. Thứ tự Ubuntu > Windows > Android. Bản thua được giữ lại thành file conflict (D3).
- **Xóa:**
  - Lan truyền sang mọi máy, và ở mỗi máy file đi vào thùng rác của nền tảng đó; có "xóa hẳn" kèm xác nhận (D4).
  - Riêng Android dùng thùng rác do app quản lý, giữ 30 ngày (D14, D15).
- **Mạng:**
  - Ubuntu chỉ ra ngoài được qua `proxy.hcm.fpt.vn:80`, bằng `CONNECT` tới cổng 443, 8080 hoặc 8443; không có UDP, không nhận kết nối vào.
  - Máy Ubuntu không bao giờ rời mạng công ty, nên dùng một cấu hình proxy cố định (D17, `docs/discovery/01`).
- **Luật cứng:** đọc `CLAUDE.md`. Không lách proxy; không chạm dữ liệu thật trước Phase 5; không commit secret; hành động khó đảo ngược thì phải xin xác nhận trước.

## 2. Đang ở đâu

### 2.1 Các cổng của Phase 1

| Cổng | Nội dung | Trạng thái |
|---|---|---|
| G1.1 | Mạng và kênh (proxy, spike Drive) | Đã duyệt |
| G1.2 | Spike nền tảng | **Còn mở:** chưa chạy Windows probe W1–W9; chưa đo chạy nền Android A/B; chưa thử lại (e3) khi điện thoại lên bản vá 2026-09 |
| G1.3 | `CAPABILITY-MAP.md` | Đã duyệt (cùng đợt với D14) |
| G1.4 | `SPEC.md`, `SPEC-core-types.md`, `SPEC-path-model.md` | Bản nháp, chờ duyệt. Còn **13 spec module chưa viết** (CAPABILITY-MAP có 15 module) |
| G1.5 | ADR-001…008, `PROTOCOL.md`, `threat-model.md` | Bản nháp (Proposed). Mỗi ADR có bảng "Cần chủ dự án quyết" |
| P1.6 | `CONSTRAINTS.md` và các công cụ kiểm | Bản nháp. Q1 đã trả lời (D18), Q2 đang hỏi, Q3 và Q4 chưa hỏi |
| G1 | Thoát Phase 1 | Chưa |

### 2.2 Git và working tree

- `HEAD` là `92f5f8e docs(decisions): D17, the Ubuntu machine never leaves the company network`. Không có remote, và agent không được thêm remote hay push (D11).
- **Chưa commit gì từ 2026-10-02.** Agent chỉ commit sau khi chủ dự án duyệt. `git status --short` lúc lập file:

```text
 M CLAUDE.md                                  # thêm luật đọc CONSTRAINTS.md, sửa mục "Lệnh"
 M DECISIONS-cross-platform-file-sharing.md   # thêm D18
?? .constraintsignore
?? CONSTRAINTS.md
?? MIGRATION-HANDOFF-cross-platform-file-sharing.md
?? SPEC-core-types.md
?? SPEC-path-model.md
?? SPEC.md
?? crates/                                    # chỉ có crates/clippy.toml
?? deny.toml
?? docs/decisions/                            # ADR-001 … ADR-008
?? docs/protocol/                             # PROTOCOL.md
?? docs/security/                             # threat-model.md
?? tasks/                                     # todo.md
?? tools/check.sh
?? tools/floor-guard.mjs
?? tools/selftest-constraints.sh
```

### 2.3 Câu hỏi đang dở

Agent đã hỏi câu dưới đây ngày 2026-10-05, chủ dự án chưa trả lời. Khi được trả lời, ghi thành **D19** trong DECISIONS rồi sửa `CONSTRAINTS.md` (§2 và §9).

> **Q2 (câu 2/4):** Một kiểm tra fail khi agent đang làm task thì chặn hay chỉ cảnh báo?
> - **(a)** Chặn mọi kiểm tra C1–C15. Agent phải sửa cho qua rồi mới được báo xong hay commit.
> - **(b)** Chặn một phần. Floor (C1) và secret (C10) chặn ngay. Các kiểm tra còn lại chỉ cảnh báo trong 2 tuần đầu tính từ S0, sau đó mới chặn.
> - **(c)** Chỉ cảnh báo. Chủ dự án tự quyết khi review.
>
> **Phỏng đoán:** (a). Agent làm phần lớn thời gian mà không có người xem; cảnh báo không ai đọc thì cũng như không có. Cũng chưa có code cũ nào cần được miễn. **Mặc định:** (a).

Hai câu tiếp theo, mỗi lần hỏi một câu:
- **Q3:** ngân sách thời gian của `tools/check.sh task`. Mặc định 90 s; đo được khoảng 40 s khi chạy kèm selftest.
- **Q4:** CI chạy ở đâu (cũng là Q5 của SPEC.md §9). D11 không cho agent push. Mặc định: chưa có CI; giai đoạn "CI" chạy tay bằng `tools/check.sh checkpoint`.

## 3. Luồng làm việc

### 3.1 Chủ dự án điều phối theo phase

- Có 5 phase: Discovery/Requirements/Design → Task Breakdown → Implementation → Review và thẩm định → Deploy.
- **Phase 1** gồm các bước P1.1 → G1.1 → P1.2 → G1.2 → P1.3 → G1.3 → P1.4 → G1.4 → P1.5 → G1.5 → P1.6 → G1. Sơ đồ ở HANDOFF §0.
- **Chủ dự án** dán prompt cho từng bước. Prompt mẫu nằm ở HANDOFF §2.7 (P0), §3.3 (P1.x), §4.3 (P2), §5.3 (P3.x).
- **Agent không tự chuyển phase.** Mỗi bước kết thúc ở một cổng (G…), và agent dừng lại chờ chữ "duyệt" rõ ràng.
- **Mỗi phiên:**
  - mở đầu bằng P0: đọc rules → HANDOFF → DECISIONS → `tasks/todo.md` → `git status`;
  - kết thúc bằng một ghi chú phiên ở **đầu** mục "Ghi chú phiên" trong `tasks/todo.md`, theo mẫu ở HANDOFF Phụ lục B.

### 3.2 Quyết định

- Mỗi lựa chọn mà DECISIONS và SPEC chưa trả lời, và có ảnh hưởng tới hành vi, kiến trúc, phạm vi, chi phí, bảo mật hay dữ liệu, đều phải hỏi qua skill `interview-me`.
- Mỗi lần hỏi **một câu**, đưa phương án kèm hệ quả, và kèm phỏng đoán có lý do.
- Ghi câu trả lời vào DECISIONS:
  - đánh ID kế tiếp: hiện tại là **D19** và A7. R8–R14 đã dùng cho các rủi ro đang đề xuất, nên rủi ro mới bắt đầu từ R15;
  - quyết định thay thế thì ghi `Supersedes Dx` và gạch dòng cũ, không xóa;
  - thêm một dòng vào mục "Lịch sử thay đổi".
- **Không suy diễn "đã duyệt".** Chỉ "duyệt", "yes" hay "đúng", hoặc một lựa chọn rõ ràng như "a", mới được tính là câu trả lời.
- Chỗ nào agent tự đặt ngưỡng hay luật thì ghi *(đề xuất)*. Chủ dự án duyệt cùng với spec.

### 3.3 Review và kiểm chứng đã dùng

| Bước | Cách làm |
|---|---|
| P1.4 | Persona `test-engineer` review phần Testing Strategy; góp ý được gộp vào spec |
| P1.5 | Persona `security-auditor` review threat model và ADR-005. Doubt-driven 2 vòng cho ADR-003 và ADR-004: chỉ đưa ARTIFACT và CONTRACT, không đưa CLAIM. Mỗi phát hiện được xếp vào một trong 4 loại: hiểu sai hợp đồng, phải sửa, đánh đổi, nhiễu |
| P1.6 | Phép thử có ca đối chứng: `tools/selftest-constraints.sh` dựng một workspace demo, cố ý vi phạm từng luật, và kiểm rằng vi phạm nào cũng bị bắt |

Mọi dữ kiện kỹ thuật đều phải có nguồn: docs chính thức đúng phiên bản (skill `source-driven-development`), hoặc số đo thật. Không có nguồn thì ghi UNVERIFIED.

### 3.4 Thanh chất lượng

Agent đọc `CONSTRAINTS.md` trước khi code, và không hạ bar để một thay đổi qua được. Các lệnh kiểm:

| Lúc nào | Lệnh |
|---|---|
| Sau mỗi lần sửa file | `tools/check.sh fast`: C10 (secret, chạy trước tiên), C1 (floor guard), rustfmt, clippy trên crate đã đổi |
| Trước khi báo xong task và trước mỗi commit | `tools/check.sh task`: thêm clippy cả workspace, test kèm coverage, coverage dòng thay đổi ≥ 80%, cargo deny, ranh giới kiến trúc. Chạy cả selftest (C15) khi phần thay đổi có file policy |
| Ở checkpoint (thay cho CI) | `tools/check.sh checkpoint`: tất cả, cộng gitleaks trên cả lịch sử và proptest sâu |

Muốn nới bar (hạ ngưỡng, thêm `#[allow]`, thêm ngoại lệ…) thì phải được chủ dự án duyệt trước, và làm ở commit riêng (`CONSTRAINTS.md` §6–§7).

### 3.5 Git

- Commit nguyên tử, dạng `<type>(<scope>): <mô tả tiếng Anh>`; body giải thích vì sao. Có thể xem các commit hiện có để theo đúng kiểu.
- Chỉ commit local (D11). Không `git add -A` bừa bãi.
- Chỉ commit tài liệu sau khi chủ dự án duyệt. Định danh, comment và commit message viết bằng tiếng Anh; spec và tài liệu viết bằng tiếng Việt.

### 3.6 Hành vi đã thấy ở chủ dự án

- Chủ dự án thường dán prompt của bước kế tiếp mà không trả lời các câu hỏi ở cổng trước. Khi đó agent vẫn làm bước mới ở dạng **bản nháp**, không bao giờ coi bước trước là đã duyệt, và giữ một danh sách việc chờ duyệt ở `tasks/todo.md`.
- Chủ dự án hay phản biện phỏng đoán, hoặc hỏi lại thay vì chọn. Khi đó trả lời câu hỏi trước, rồi mới hỏi lại.
- Luôn trả lời bằng tiếng Việt, ngắn gọn; thuật ngữ kỹ thuật giữ tiếng Anh.

### 3.7 HANDOFF đã cũ ở vài chỗ

HANDOFF được viết trước D13 và D17. Các phần sau còn tả relay Oracle và WSS, và **không còn đúng**:
- §1;
- §4.2 (S0 là "agent ↔ relay Oracle ↔ agent");
- §7.2;
- Phụ lục A.

Đi theo DECISIONS và `SPEC.md` §0. Với S0, walking skeleton giờ là **Ubuntu ↔ Google Drive ↔ Windows**, chạy qua proxy thật.

## 4. Bản đồ tài liệu

| # | File | Vai trò | Trạng thái |
|---|---|---|---|
| 1 | `CLAUDE.md` | Luật cho agent; Claude Code tự nạp | Đã sửa ở P1.6, chưa commit. Dòng "Vị trí trên máy này" của skill pack phải sửa theo máy mới (mục 9.2) |
| 2 | File này | Ngữ cảnh chuyển máy | Mới |
| 3 | `DECISIONS-cross-platform-file-sharing.md` | Nguồn sự thật: D1–D18, A1–A6, R1–R7 | D18 chưa commit |
| 4 | `tasks/todo.md` | Ghi chú phiên, mới nhất ở trên; từ Phase 2 thì chứa cả danh sách task | Chưa commit |
| 5 | `HANDOFF-cross-platform-file-sharing.md` | Quy trình, prompt mẫu, skill và persona cho từng phase | Cũ ở các chỗ nêu ở mục 3.7 |
| 6 | `CAPABILITY-MAP.md` | 15 module id, chiều phụ thuộc, thứ tự build | Đã duyệt (G1.3). Dòng trạng thái đã cũ |
| 7 | `SPEC.md` | Spec cả hệ thống: F1–F11, lệnh, cấu trúc repo, code style, testing strategy, I1–I9, V1–V20, N1–N7, open questions | Bản nháp (G1.4) |
| 8 | `SPEC-core-types.md`, `SPEC-path-model.md` | Spec 2 module đầu theo thứ tự build | Bản nháp (G1.4) |
| 9 | `docs/decisions/ADR-001` … `ADR-008` | Thiết kế (mục 5) | Proposed (G1.5) |
| 10 | `docs/protocol/PROTOCOL.md` | Message, lỗi, idempotency, version trên Drive | Bản nháp (G1.5) |
| 11 | `docs/security/threat-model.md` | Trust boundary, STRIDE, abuse case AC-01…AC-44 kèm test | Bản nháp, đã qua `security-auditor` |
| 12 | `CONSTRAINTS.md` | Floor, C1–C15, số đo M1–M3, Q1–Q4 | Bản nháp (P1.6) |
| 13 | `docs/discovery/01` … `05` | Dữ kiện đo được: proxy (01), nghiên cứu (02), spike relay đã bỏ (03, chỉ còn giá trị tham khảo về proxy client và `systemd --user`), spike nền tảng (04), kênh Drive (05) | Đã commit |
| 14 | `tools/` | `proxy_probe.py`, `check.sh`, `floor-guard.mjs`, `selftest-constraints.sh` | 3 file sau chưa commit |
| 15 | `spikes/` | Code bỏ đi của Phase 1, nằm ngoài workspace và ngoài floor guard | Đã commit |

## 5. Thiết kế đang đề xuất

Tất cả ở trạng thái Proposed, chưa được duyệt. Chi tiết và các câu "Cần chủ dự án quyết" nằm trong từng ADR.

- **ADR-001:** tự build core Rust dùng chung cho desktop và Android. Học từ Syncthing, rclone bisync và Unison, không chép code.
- **ADR-002:**
  - Kênh duy nhất là Drive API v3, scope `drive.file`. Không có server nào khác.
  - Một thư mục gốc, chỉ máy gốc tin cậy (Ubuntu) tạo.
  - Mỗi sync item có một hub là máy có ưu tiên cao nhất trong item, kèm term và sự kiện chuyển giao.
- **ADR-003:**
  - Hub ghi một log chuẩn chỉ ghi thêm, có `seq`. Máy khác gửi đề xuất kèm phiên bản gốc của từng thuộc tính (nội dung, tên, tồn tại), thay cho version vector.
  - Xóa và sửa xung đột được phân xử chung bằng luật ưu tiên D3; bản thua luôn được giữ lại.
  - Ghi đĩa theo kiểu dời chỗ rồi kiểm: `renameat2` với `RENAME_EXCHANGE`/`RENAME_NOREPLACE` trên Linux, `ReplaceFileW` kèm bản sao lưu trên Windows.
- **ADR-004:**
  - Object trên Drive là bất biến. Phát hiện thay đổi bằng polling `changes.list`.
  - Tạo object idempotent nhờ `generateIds`, upload resumable, download theo Range.
  - Dùng lại kết nối, và thay kết nối trước khi nó được 5 phút tuổi.
- **ADR-005:**
  - Mã hóa: XChaCha20-Poly1305 cho object nhỏ, STREAM 64 KiB cho blob, khóa riêng cho mỗi blob dẫn xuất bằng HKDF.
  - Ghép thiết bị: HPKE, chữ ký Ed25519 `verify_strict`, lời mời dùng bí mật 128 bit dùng một lần.
  - Heartbeat danh sách tin cậy, để việc giấu một lần thu hồi thiết bị bị phát hiện.
- **ADR-006:** khóa so sánh tên là `NFC(gộp_bổ_sung(toCasefold(NFD(tên))))`; không gian tên chuẩn không có hai tên trùng khóa.
- **ADR-007:** freedesktop Trash trên Ubuntu, Recycle Bin trên Windows, `.cpfs-trash/` do app quản lý trên Android; "xóa hẳn" chỉ hủy đúng phiên bản đã được xác nhận.
- **ADR-008:** SQLite qua `rusqlite` 0.40 (feature `bundled`), một file DB cho mỗi máy và mỗi user.

## 6. Việc chờ chủ dự án

Theo thứ tự ưu tiên:
1. **Q2, Q3, Q4 của CONSTRAINTS.md** (mục 2.3). Hỏi lần lượt, mỗi lần một câu.
2. **Xác nhận cách hiểu D18.** Chủ dự án trả lời "a"; agent hiểu là không dùng mutation testing, kể cả ở dạng chỉ đo.
3. **Việc bị sót ở P1.6.** ADR-005 §1 hẹn chốt ở P1.6 cách kiểm chủ sở hữu crate khi thêm hay nâng dependency (`cargo vet` hoặc tương đương). `CONSTRAINTS.md` chưa có mục này. Cần hỏi: thêm thành một kiểm tra C mới, hay chỉ làm tay mỗi lần *Ask first* về dependency.
4. **Duyệt CONSTRAINTS.md và các công cụ kiểm**, sau khi có Q2–Q4. Kèm 2 lựa chọn agent đã tự đặt:
   - C7 chặn advisory ở mọi mức, chặt hơn mặc định "từ high trở lên" của HANDOFF;
   - danh sách license chỉ gồm đúng 6 license mà cây tokio + rustls đang dùng.
5. **G1.4** cho 3 spec, kèm các open question:
   - **S-OQ5:** khi sync ghi bản mới lên file của máy nhận, bản cũ có vào thùng rác không? Phỏng đoán: có.
   - S-OQ1, S-OQ3, S-OQ6, S-OQ7, OQ-PM4, OQ-PM7.
6. **G1.5:** duyệt 8 ADR, mỗi ADR kèm bảng "Cần chủ dự án quyết". Thêm hai câu:
   - ADR-003 và ADR-004 kiểm tiếp bằng cách nào? Agent đề xuất dựng một mô hình chạy được (ADR-003 Q9), thay vì thêm một vòng review bằng văn bản.
   - Có làm spike Drive trước S0 không (ADR-004 Q1)?
7. **Các spec module còn lại.** Cần một quyết định: viết đủ 13 spec trước khi sang Phase 2 (đúng như HANDOFF), hay viết từng spec ngay trước lát dùng tới nó.
8. **Rủi ro R8–R14:** xác nhận để chép sang DECISIONS.
   - Riêng **R12**: OAuth app đang ở chế độ Testing, nên refresh token hết hạn sau 7 ngày. Token của spike được cấp khoảng 2026-10-02, nên hết hạn vào khoảng hôm nay (2026-10-09).
   - Muốn token sống lâu thì phải publish app, mà publish cần có trang chủ và privacy policy.
9. **G1.2 còn mở:** chưa chạy Windows probe W1–W9; chưa đo chạy nền Android A/B; chưa thử lại (e3) khi điện thoại lên bản vá 2026-09.
10. **Phê duyệt phụ:**
    - chạy thử Android lint (C11–C12) trên spike `android-probe` ở máy 26.04;
    - gắn `tools/check.sh fast` vào hook PostToolUse của Claude Code;
    - thêm git pre-commit hook.
11. **Commit:** toàn bộ phần chưa commit ở mục 2.2 đang chờ các cổng trên.

## 7. Lộ trình tới implementation

1. Chạy prompt ở mục 0. Kiểm môi trường. Trả lời Q2–Q4, rồi duyệt CONSTRAINTS.md.
2. Duyệt G1.4 và G1.5, từng spec và từng ADR. Commit theo từng nhóm đã duyệt.
3. Viết các spec module còn lại theo thứ tự build ở CAPABILITY-MAP §4: `drive-channel` → `identity-crypto` → `index` và `platform-adapters` → `sync-engine` với `sim-harness` → `scanner` và `transfer` → `core-runtime` → `agent-desktop` → `core-ffi` → `android-app` → `browse`. Hoặc viết theo lát, nếu bước 7 của mục 6 chọn như vậy.
4. Qua cổng G1, rồi sang Phase 2. Dùng prompt P2 dưới đây; đây là bản P2 của HANDOFF §4.3, đã sửa theo D13.
5. Phase 3 dùng prompt P3.1, P3.2, P3.3 ở HANDOFF §5.3. Ở chỗ ghi "chạy các kiểm tra theo CONSTRAINTS.md" thì chạy `tools/check.sh fast`, rồi `tools/check.sh task`.
   - S0 tạo workspace đúng như SPEC.md §4, chép khối `[workspace.lints]` ở CONSTRAINTS.md §3.2, và ghim Rust 1.99.0 trong `rust-toolchain.toml`.
   - Sau S0 thì C2–C9 bắt đầu chạy thật trên repo.

```text
Phase 2 — Task Breakdown. Gọi /plan (skill `planning-and-task-breakdown`). Chỉ đọc, KHÔNG code.
Đọc CAPABILITY-MAP.md, SPEC*.md, ADR đã Accepted, PROTOCOL.md, threat-model.md, CONSTRAINTS.md, DECISIONS.
Kênh là Google Drive (D13), không còn relay. S0 là walking skeleton Ubuntu ↔ Drive ↔ Windows qua proxy thật
(SPEC.md §0). Lấy bảng S0–S10 ở HANDOFF §4.2 làm điểm xuất phát, sửa theo D13, và phản biện nếu thứ tự sai.
Mỗi task gồm: mô tả, acceptance (≤3 bullet), verify (lệnh theo CONSTRAINTS.md §4), dependencies, files (≤5),
size S/M, "context cần nạp" (file + đoạn spec/ADR). Gắn nhãn [HIGH-RISK] cho task chạm vào xóa/ghi đè file,
crypto/pairing, cài service hoặc cấu hình máy công ty. Đặt checkpoint sau mỗi 2–3 task.
Ghi tasks/plan.md, và đặt danh sách task ở đầu tasks/todo.md (giữ nguyên các ghi chú phiên).
Trình bày plan và chờ tôi "duyệt" (G2).
```

## 8. Ngữ cảnh không nằm trong repo

Đây là bộ nhớ của agent trên host `test`. Máy mới không có bộ nhớ này. Bản gốc nằm trong gói chuyển, ở thư mục `claude-memory/` (mục 9.1).

- **Người dùng:**
  - Viết tiếng Việt, xen thuật ngữ tiếng Anh, nên luôn trả lời bằng tiếng Việt.
  - Làm kỹ thuật và tự quản trị máy; có sudo trên máy Ubuntu 26.04, nơi apt và Docker đã có cấu hình proxy riêng.
  - Thiết bị: máy Ubuntu 26.04 ở công ty, hầu như không tắt; Windows 11 Pro ở nhà; điện thoại ColorOS 16 (CPH2743).
  - Làm việc với skill pack `addy-agent-skills`, và thích bàn giao giữa các phiên bằng các file HANDOFF và DECISIONS.
- **Mạng công ty** (đo ngày 2026-10-01, chi tiết ở `docs/discovery/01`):
  - Mọi kết nối ra ngoài đi qua `http://proxy.hcm.fpt.vn:80` (Squid 3.5.20 nối tiếp Skyhigh SWG 12.2), không cần xác thực.
  - `CONNECT` chỉ được tới cổng 443, 8080 và 8443. TCP đi thẳng và mọi UDP đều bị chặn.
  - Proxy không chặn giữa TLS; h2 và WebSocket đều đi qua được.
  - Service của hệ thống không thừa hưởng biến proxy. Trên máy 26.04, cả shell lẫn unit `systemd --user` đều không có biến proxy.
- **Máy 26.04 thật:**
  - Hostname `isc-B550M-AORUS-ELITE`, user `binh1`, nằm trong nhóm sudo và docker, shell zsh.
  - Từ host `test` vào được bằng `ssh cpfs-ubuntu2604` (binh1@172.30.41.27).
  - Khóa SSH đó nằm trên host `test` và chỉ dùng được từ IP của host `test` (`from=…,restrict`). Chủ dự án muốn **giữ** khóa đó cho các dự án khác.
  - Máy mới muốn SSH vào 26.04 thì chủ dự án phải tạo khóa mới. Không chép private key.
  - Đây là thông tin mạng nội bộ: không đưa ra ngoài.
- **Quy ước hỏi đáp:** hỏi qua `interview-me`, mỗi lần một câu kèm phỏng đoán; mọi quyết định đều ghi vào DECISIONS (mục 3.2).

## 9. Chuyển máy và thiết lập môi trường

### 9.1 Gói chuyển

Trên host `test`, agent cũ đã đóng gói thành `/root/ecaep/cpfs-migration-2026-10-09.tar.gz`. File SHA-256 nằm ngay cạnh, cùng tên thêm `.sha256`. Trong gói có:
- `cpfs-migration-2026-10-09/cross-platform-file-sharing/`: toàn bộ repo, gồm cả `.git` và các file chưa commit. Không gồm các file bị gitignore: `target/`, `.venv/`, `__pycache__/`.
- `cpfs-migration-2026-10-09/claude-memory/`: 5 file bộ nhớ của agent cũ (mục 8).

Trên máy mới:

```bash
sha256sum -c cpfs-migration-2026-10-09.tar.gz.sha256
tar -xzf cpfs-migration-2026-10-09.tar.gz
mv cpfs-migration-2026-10-09/cross-platform-file-sharing <thư mục làm việc>/
cd <thư mục làm việc>/cross-platform-file-sharing && git status --short && git log --oneline -1
```

- **Không nên** đặt repo trong thư mục sẽ được chính app này đồng bộ sau này.
- Bộ nhớ của agent (tùy chọn): với Claude Code, chép `claude-memory/*.md` vào `~/.claude/projects/<đường dẫn tuyệt đối của repo, mọi "/" đổi thành "-">/memory/`. Nếu không chép thì mục 8 đã đủ.

### 9.2 Công cụ

| Công cụ | Phiên bản đã dùng | Cài | Dùng cho |
|---|---|---|---|
| Claude Code + plugin `agent-skills` | plugin 0.6.11 (commit `2686b62`), marketplace `addy-agent-skills` | Trong Claude Code: `/plugin marketplace add addyosmani/agent-skills`, rồi `/plugin install agent-skills@addy-agent-skills` | 25 skill và các persona `code-reviewer`, `security-auditor`, `test-engineer`. Sửa dòng "Vị trí trên máy này" trong CLAUDE.md theo đường dẫn mới |
| git | bất kỳ | gói hệ điều hành | |
| Node.js | v22 | gói hệ điều hành hoặc nvm | `tools/floor-guard.mjs`, bước C9 |
| Python | 3.10+ | gói hệ điều hành, kèm `python3-venv` | `tools/proxy_probe.py`, selftest, diff-cover |
| Rust (rustup) | ghim 1.99.0; bản demo đã chạy trên 1.98.1 | `rustup toolchain install 1.99.0`, rồi `rustup component add --toolchain 1.99.0 rustfmt clippy llvm-tools` | C2–C6 |
| cargo-deny | 0.20.2 | `cargo install --locked cargo-deny@0.20.2` | C7–C9 |
| cargo-llvm-cov | 0.9.1 | `cargo install --locked cargo-llvm-cov@0.9.1` | C5–C6 |
| diff-cover | 10.6.0 | `python3 -m venv tools/.venv && tools/.venv/bin/pip install diff-cover==10.6.0` | C6 |
| gitleaks | 8.30.1 | binary trong GitHub release của gitleaks | C10 |
| Docker | bất kỳ | | Squid giống proxy công ty, từ Phase 3 |
| Android SDK, NDK r28c, JDK ≥ 17, cargo-ndk 4.1.2 | xem SPEC.md §2 | đã có trên máy 26.04 (spike P1.2) | C11, C12, C14 |

### 9.3 Nếu máy mới ở sau proxy công ty

Mọi công cụ phải được cấu hình proxy **tường minh**. Đừng giả định shell đã có biến proxy.
- **Claude Code:** chạy với `HTTPS_PROXY=http://proxy.hcm.fpt.vn:80`.
- **cargo:** thêm vào `~/.cargo/config.toml`:
  ```toml
  [http]
  proxy = "http://proxy.hcm.fpt.vn:80"
  ```
- **git:** `git config --global http.proxy http://proxy.hcm.fpt.vn:80`. Claude Code dùng git khi tải plugin.
- **cargo-deny** tải advisory DB từ GitHub. Nếu báo lỗi mạng thì chạy với `HTTPS_PROXY=http://proxy.hcm.fpt.vn:80`. Việc này **chưa được thử qua proxy**.
- **pip:** `pip install --proxy http://proxy.hcm.fpt.vn:80 …`.
- **Lệnh tải lẻ:** chạy với `HTTPS_PROXY=http://proxy.hcm.fpt.vn:80`.
- **Không** dùng VPN hay tunnel để lách proxy (CLAUDE.md).

**Thứ không mang theo:**
- không có secret nào trong gói;
- token OAuth và file client của spike Drive nằm trên máy 26.04 (chmod 0600);
- khóa SSH của host `test` ở lại host `test`.

### 9.4 Kiểm sau khi chuyển

| Lệnh | Kết quả mong đợi |
|---|---|
| `git log --oneline -1` | `92f5f8e docs(decisions): D17, …` |
| `git status --short` | Đúng danh sách ở mục 2.2 |
| `node tools/floor-guard.mjs` | `floor-guard: clean` |
| `tools/check.sh fast` | exit 0. C2–C9 và C13–C14 in `SKIP`, vì chưa có workspace |
| `tools/check.sh task` | exit 0 trong khoảng 40 s, gồm `selftest: all 47 controls behaved as expected`. Cần tải được từ crates.io |

## 10. Nếu máy mới chính là máy Ubuntu 26.04

- **Đây là máy công ty.** Các luật cứng áp dụng trọn vẹn:
  - không cài service khi chưa xin xác nhận;
  - không chạm dữ liệu thật trước Phase 5;
  - mọi test chạy trong thư mục tạm.
- **Đã có sẵn từ spike P1.2:** Rust 1.99.0, Docker, Android SDK và NDK. Vì vậy C11, C12 và C14 có thể chạy ngay trên máy này.
- **Shell và unit `systemd --user` không có biến proxy.** Đặt proxy cho từng công cụ như ở mục 9.3.
- **Token Drive của spike nằm ở máy này.** Token ở chế độ Testing hết hạn vào khoảng 2026-10-09 (R12). Muốn làm việc với Drive thì phải chạy lại `auth`, và chủ dự án nhập mã trên điện thoại.
