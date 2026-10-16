# ADR-003: Mô hình phiên bản và xung đột — hub cấp số thứ tự, máy gửi đề xuất kèm phiên bản gốc

## Status

**Proposed, bản 3.** Chờ chủ dự án duyệt (G1.5).

Đã qua hai vòng `doubt-driven-development`:
- **Vòng 1:** 13 lỗi chặn, sinh ra bản 2.
- **Vòng 2:** 1 Critical, 8 High, 3 Medium. Một phần là lỗi do chính các bản sửa ở vòng 1 sinh ra.

Bản 3 sửa vòng 2. Bảng đối chiếu nằm ở cuối file.

**Ghi chú về quy trình:** mỗi vòng review bằng văn bản đều tìm ra lỗi mới ở các chi tiết. Agent đề nghị kiểm phần lõi của ADR này bằng **mô hình chạy được** (sim-harness thu nhỏ) trước khi chấp nhận hẳn. Đây là câu hỏi ở phần "Cần chủ dự án quyết".

## Date

2026-10-02

## Context

**Yêu cầu từ DECISIONS:**
- **D3.** Ưu tiên chỉ áp dụng khi có xung đột thật. Thứ tự Ubuntu > Windows > Android. Bản thua được giữ lại thành `ten.conflict-<máy>-<yyyymmdd-hhmmss>.ext`. Sửa nối tiếp lan đi bình thường. Hệ thống phải phân biệt được hai loại thay đổi này, bằng version vector hay một cách tương đương.
- **D4.** Xóa có lan truyền và đi vào thùng rác. Đổi tên hay di chuyển không được sinh bản trùng.
- **D5', A4.** Ubuntu là hub logic; hub vắng thì các máy khác dừng.
- **R11.** Không quyết định nào dựa vào đồng hồ.

**Bất biến:** I1–I9 ([SPEC.md §6.2](../../SPEC.md)).

**Bài học từ prior art** ([ADR-001](ADR-001-build-vs-reuse.md)):
- so với trạng thái sync lần cuối;
- không tự xóa bản conflict;
- giữ tombstone vô thời hạn;
- lỗi đọc đĩa không bao giờ là lệnh xóa.

**Kênh truyền** (ADR-002, ADR-004): các máy chỉ gặp nhau qua Drive, theo kiểu hỏi định kỳ. Android chạy từng lúc. Drive giữ blob của bản hiện tại.

## Decision

### 1. Log chuẩn do hub ghi

- **Log.** Mỗi item có một hub (ADR-002). Hub là nơi **duy nhất** ghi log chuẩn: một dãy sự kiện chỉ ghi thêm, có `seq`.
- **Entry.** Mỗi file hay thư mục là một entry, có `EntryId` 128 bit không đổi suốt đời entry. Trạng thái của entry gồm:
  - `parent`, `name` (đúng từng code point), `kind`, `content`, `status` (`live`, `deleted`, `purged`);
  - ba dấu phiên bản theo thuộc tính: `ver_content`, `ver_name`, `ver_exist`.
- **Lịch sử theo thuộc tính.** Hub giữ, cho mỗi entry, **lịch sử** của:
  - nội dung: mỗi mục gồm `seq`, SHA-256, tác giả;
  - tên và cha: mỗi mục gồm `seq`, tên đầy đủ, `parent`, tác giả;
  - sự tồn tại: mỗi mục gồm `seq`, tác giả.

  Lịch sử được giữ **vô thời hạn**, kể cả cho entry đã bị xóa. Mỗi mục chỉ vài chục byte. Luật `wins` (mục 4) và việc tham gia lại (mục 11) cần đến nó.

### 2. Hai lớp trạng thái ở mỗi thành viên

| Lớp | Nội dung | Luật |
|---|---|---|
| **(a) Bản sao trạng thái chuẩn** | Kết quả áp dụng log tới `applied_seq` | Áp dụng đúng thứ tự `seq`, chỉ là metadata, **không bao giờ chờ đĩa hay blob** |
| **(b) Trạng thái trên đĩa** | Với mỗi entry: path, định danh, stat, cộng ba dấu đã đồng bộ `synced_content`, `synced_name`, `synced_exist`. Mỗi dấu kèm **nội dung (hash) hay tên** ứng với nó | Đối chiếu từng entry riêng rẽ |

**Lớp (b) tiến lên khi nào:**
- **Khi đưa thay đổi từ máy khác xuống đĩa:** đặt `synced_<thuộc tính>` = `seq` của sự kiện vừa áp dụng.
- **Khi đề xuất của chính máy được chấp nhận** (sửa #5): đặt `synced_<thuộc tính>` = `seq` của event `accept`, với **nội dung hay tên đã đề xuất**, không phải thứ đang có trên đĩa lúc đó. Nếu người dùng đã sửa tiếp, thì đĩa khác lớp (b), và một đề xuất mới đi ra với base = `seq` đó. Đây là sửa nối tiếp, không phải `proposal.stale`.
- **Khi chính sync dời một file khỏi chỗ**, vd đưa vào thùng rác cùng thư mục cha: lớp (b) ghi "do sync dời". Scanner **không bao giờ** biến việc đó thành một lệnh xóa của người dùng (sửa #1).

**Đối chiếu một entry:**
- **Đĩa khớp lớp (b), lớp (a) đi trước:** đưa xuống đĩa theo mục 7 và 8.
- **Đĩa khác lớp (b):** gửi đề xuất cho đúng thuộc tính đã đổi.

**Thứ tự giữa các entry khi đưa xuống đĩa** (sửa #1):
1. Thư mục cha có trước file con.
2. **Một lệnh xóa thư mục `D` chỉ được đưa xuống khi mọi entry đang nằm trong `D` trên đĩa đều đã được xử lý theo lớp (a)**:
   - entry đã bị chuyển ra ngoài thì chuyển ra trước;
   - entry đã bị xóa thì vào thùng rác cùng `D`;
   - entry mà lớp (a) vẫn đặt trong `D` và còn sống: **không xóa `D`**, chờ.

### 3. Đề xuất

**Base theo thuộc tính, lấy từ lớp (b):**

| Thao tác | Base |
|---|---|
| `edit` | `base_content`, cộng `base_exist` (sửa #3) |
| `move` | `base_name` |
| `delete` | `base_content`, cộng `base_exist` |
| `purge` | Phiên bản người dùng đã xác nhận |
| `create` | Không có base. Batch mang `applied_seq`, và đề xuất mang `unseen` (sửa #4): danh sách các entry trùng khóa tên mà lớp (a) của máy đã biết nhưng **chưa có trên đĩa** của máy, nên người dùng chưa thể thấy |

**Các quy tắc khác:**
- **Một đề xuất đang bay** cho mỗi cặp (máy, entry). Thay đổi tiếp theo được giữ lại, rồi gửi trạng thái mới nhất trên đĩa khi đã có kết quả.
- **Đề xuất phụ thuộc** vào một entry đang bay (vd file trong một thư mục vừa tạo) thì **nằm cùng batch** với entry đó, hoặc chờ kết quả của nó.
- **Nội dung được kiểm khi upload:** mã hóa ra file tạm, rồi kiểm lại nguồn (ADR-004 §3). Đề xuất chỉ được ghi khi blob đã có trên Drive.

### 4. Xung đột thật và ai thắng

**Định nghĩa.** Với một đề xuất `p` của `P`, xét nhóm thuộc tính mà nó chạm tới:
- **nhóm nội dung–tồn tại**: `edit`, `delete`. Hai thuộc tính này được xét **chung** (sửa #3);
- **nhóm tên–cha**: `move`.

Đặt `S` = tập tác giả **khác `P`** của các thay đổi trong nhóm đó có `seq` > base. `p` xung đột thật khi và chỉ khi `S` khác rỗng.

**Ai thắng.** `P` thắng khi và chỉ khi `wins(P, Q)` đúng với **mọi** `Q ∈ S`:
- khác loại máy: `wins(P, Q) = P.outranks(Q)`;
- cùng loại máy: so `DeviceId` theo thứ tự byte.

**Hệ quả** (cần chủ dự án duyệt, Q6): một chuỗi sửa nối tiếp mang ưu tiên của **máy cao nhất có mặt trong chuỗi**. Ví dụ: Ubuntu sửa, rồi Android sửa nối tiếp lên bản đó. Bản sửa đồng thời của Windows (từ gốc cũ) thua cả chuỗi, vì nó xung đột với bản sửa của Ubuntu, mà D3 cho Ubuntu thắng Windows.

### 5. Luật phân xử

Hub là hàm `(trạng thái chuẩn, đề xuất, giờ của hub) → sự kiện`. Giờ của hub là **đầu vào**, chỉ dùng để ghép tên bản conflict.

#### 5.1 Nhóm nội dung–tồn tại: sửa và xóa theo cùng một luật

Đây là sửa #3: bản 2 dùng "sửa luôn thắng xóa", và kết quả phụ thuộc thứ tự đến. Bản 3 dùng một luật:
- **Bên thắng theo `wins` quyết định file còn hay mất.**
- **Nội dung của bên thua luôn được giữ thành bản conflict.**
- Một lệnh xóa thua thì không có gì để giữ: máy xóa chỉ tải bản hiện tại về lại.

| Đề xuất của `P` | `S` | Kết quả |
|---|---|---|
| `edit` | rỗng | Chấp nhận |
| `edit` | `P` thắng | Chấp nhận nội dung của `P`. Nếu entry đang `deleted`, thì khôi phục nó (kèm các thư mục cha), qua luật trùng tên ở 5.2. Nếu bản hiện tại là một **nội dung** của bên kia, thì hub tạo bản conflict từ nó (mục 6) |
| `edit` | `P` thua | Từ chối (`conflict.lost`). `P` tạo bản conflict từ nội dung mới nhất của mình (mục 6). Entry giữ trạng thái chuẩn: còn hay đã xóa, theo bên thắng |
| `delete` | rỗng | Chấp nhận. Các máy đưa file vào thùng rác |
| `delete` | `P` thắng | Chấp nhận. Hub tạo bản conflict từ nội dung hiện tại của bên kia, nếu bên kia đã sửa |
| `delete` | `P` thua | Từ chối (`delete.edited_concurrently`). `P` tải bản hiện tại về |
| `delete` | Entry đã bị xóa rồi | Máy gửi đã thấy lần xóa đó (`base_exist` ≥ `ver_exist`): không làm gì, không ghi sự kiện. **Xóa đồng thời** (`base_exist` < `ver_exist`): vẫn ghi `accept` (entry giữ `deleted`, `ver_exist` thuộc máy này), để lệnh xóa được tính vào `S` của các bản sửa đồng thời đến sau. Sửa 2026-10-15 (D22): mô hình chạy được của Q9 cho thấy nếu bỏ qua, thì với U xóa, W sửa, A xóa và thứ tự A → U → W, bản sửa của W chỉ phải thắng A và làm file sống lại, trái D3 |
| `delete` thư mục | — | `P` gửi `delete` cho từng entry con mà nó đã thấy (kèm base của từng cái), rồi mới tới thư mục. Thư mục chỉ bị xóa khi không còn con nào sống, bất kể con đó được tạo, được sửa hay được chuyển vào sau đó (`delete.not_empty`) |
| `purge` (`v`) | — | Chấp nhận nếu nội dung hiện tại vẫn là `v`. Không thì `purge.newer_version` |
| `edit`, `delete` trên entry đã bị xóa hẳn | — | `entry.purged`. Bản `edit` được gửi lại như một entry mới |

**Ví dụ.** Ubuntu xóa, Android sửa cùng lúc:
- U thắng, nên file bị xóa ở mọi máy và vào thùng rác.
- Bản sửa của Android còn lại ở mọi máy, dưới tên `x.conflict-android-…`.
- Kết quả như nhau với mọi thứ tự đến.

Nếu thay vào đó Android xóa và Windows sửa, thì W thắng: file vẫn còn, mang nội dung của W.

#### 5.2 Nhóm tên–cha, và trùng tên

**`move`:**
- `S` rỗng: chấp nhận, nếu không tạo vòng và không trùng tên.
- `S` khác rỗng: theo `wins`.
  - Bên thua nhận `name.lost`, và đưa file về **đúng tên và thư mục cha chuẩn**.
  - Không mất dữ liệu, vì nội dung không đổi.
- Entry đã bị xóa: **xóa thắng** (Q2), `move.deleted`. `P` xử lý file của mình như mọi lệnh xóa: dời chỗ rồi kiểm (mục 7). File cục bộ có sửa chưa gửi thì **không** bị bỏ vào thùng rác; bản sửa đó đi theo luật 5.1.
- Tạo vòng: `move.cycle`.
- *(D49, 2026-10-16)* Tên đích đang thuộc một entry mà **cùng batch** còn một lệnh `move` sau đó (người dùng đổi chỗ a↔b hay xoay vòng tên): hub ghi `rename_for_collision` dời tạm entry đó sang tên conflict, entry đang xét nhận đúng tên yêu cầu, và lệnh `move` sau đưa entry kia về tên của nó. Đổi tên `rename_for_collision` không phải lựa chọn của ai nên không bao giờ tính vào `S` của một lệnh `move`, kể cả sau những lần đổi tên thật về sau (mục lịch sử tên được đánh dấu `forced`).

**Trùng tên giữa hai entry khác nhau.** Không gian tên chuẩn không có hai entry `live` trùng `NameKey` trong cùng một thư mục. Hub xét theo thứ tự:
1. **Tạo đồng thời.** Entry kia được tạo sau `applied_seq` của batch, hoặc nằm trong danh sách `unseen` của đề xuất:
   - **hai thư mục:** gộp (`create.merged_dir`, kèm bảng alias);
   - *(ghi chú 2026-10-15)* entry còn lại sau khi gộp thư mục hay nối file trùng hash giữ cách viết của lần tạo đến trước. Không đổi tên chỉ khác hoa/thường theo `wins`, vì kiểu đổi tên đó không tin cậy trên Android/Windows (04 e1). Đây là ngoại lệ được ghi của I4b;
   - **hai file cùng hash:** nối vào entry đã có (`create.duplicate`);
   - **còn lại:** xung đột thật theo D3. Bên thắng theo `wins` giữ tên. Entry của bên thua nhận tên dạng conflict, kèm nhãn của bên thua. Nếu bên thua là entry đã có, hub ghi event `rename_for_collision` cho nó, và **không** đổi `by_name`: tác giả của tên vẫn là người đã đặt tên đó.
2. **Máy gửi đã thấy entry kia trên đĩa của nó.** Trường hợp này chỉ có trên Ubuntu, khi người dùng cố ý tạo `A.txt` cạnh `a.txt`. Entry đến sau nhận tên dạng conflict. Thư mục cũng vậy: **không gộp** (sửa #9).
3. **Trùng tên do chính hub gây ra** (khôi phục một entry, di chuyển một thư mục): entry vừa được khôi phục hay vừa được dời tới nhận tên dạng conflict. Không gộp.
4. **Không bao giờ có hai file trên cùng một đĩa ứng với một entry.** Máy được nối (bước 1) phải đổi tên file cục bộ về **đúng cách viết chuẩn**.

*(Làm rõ 2026-10-15, D22, do `sim-harness` tìm ra; mỗi điểm có test luật và ca đối chứng.)*
- "Tạo đồng thời" ở bước 1 **không** gồm entry do chính máy gửi tạo (trong cùng batch hay batch trước): máy đã tự tạo nó, nên cặp đó thuộc bước 2. Thiếu điểm này, Ubuntu gửi `a` và `A` trong một batch thì hai thư mục bị gộp.
- Trong một batch, entry mà máy gửi vừa được gộp hay nối vào thì từ đó máy đã biết: đề xuất sau của batch không được gộp tiếp vào nó.
- `parent` của `create`/`move` đi theo bảng alias tới thư mục còn lại. Nếu `parent` phải đi qua alias, máy gửi chưa thấy gì trong thư mục còn lại, nên mọi entry trùng khóa ở đó tính là đồng thời (file cùng nội dung thì nối, không đặt tên conflict).
- `unseen` chỉ gồm entry **không có trên đĩa** của máy gửi, dưới tên nào cũng vậy. Một entry đang chờ đổi tên từ máy khác vẫn nằm trên đĩa dưới tên cũ; gộp thư mục mới vào nó sẽ cho hai thư mục ứng với một entry (bước 4), nên cặp đó thuộc bước 2.
- Phía thành viên: được nối vào một entry mà đĩa đã giữ ở chỗ khác thì item cục bộ được gửi lại như item mới. Một chỗ bị chiếm bởi entry đang phải dời đi hay đã bị xóa thì entry đó được dời tạm sang tên `.cpfs-tmp-*` (có journal, §7) để gỡ bế tắc, rồi về chỗ của nó.

Tên dạng conflict sinh bằng PM7. Nếu tên đó lại trùng, thêm hậu tố `-2`, `-3`… như PM7 quy định.

### 6. Bản conflict

- **Bên thua là bản hiện tại của bên kia** (`P` thắng): **hub** ghi `conflict_copy`.
  - Entry mới có `EntryId` tính tất định từ id của đề xuất.
  - Entry mới **dùng chung blob** của bản thua, nên phải đếm tham chiếu (mục 9).
  - Nhãn là tác giả của bản đó.
- **Bên thua là `P`:** `P` tự tạo bản conflict:
  1. dời file của mình sang tên conflict (mục 7);
  2. gửi `create` với nội dung **mới nhất** của nó;
  3. tải bản hiện tại về tên gốc.
- **Bản conflict không bao giờ bị tự xóa.**
- **Số bản conflict có thể phụ thuộc thứ tự đến** trong một trường hợp hẹp. Đây là sửa #2: bản 2 ghi điều này là "ngoại lệ", bản 3 nêu thẳng ra và đưa vào SPEC.
  - Khi một chuỗi sửa nối tiếp của bên thua bị cắt ngang, có thể có thêm một bản conflict cho phiên bản trung gian. Ví dụ: W sửa, A sửa nối tiếp lên bản của W, còn U sửa từ gốc cũ.
  - **Bản thắng không đổi**, và **mọi nội dung đều còn**, ở bản conflict hoặc trong thùng rác (S-OQ5).
  - Chỉ số lượng, nhãn và timestamp của bản conflict là có thể khác. SPEC I4(b) được viết lại cho đúng điều này. *Cần duyệt (Q8).*

### 7. Đưa thay đổi xuống đĩa an toàn: "dời chỗ rồi kiểm"

**Mỗi thao tác phải nêu rõ nó mong thấy gì ở đích** (sửa #7b):

| Thao tác | Mong thấy |
|---|---|
| Thay bằng bản mới | Đúng nội dung `synced_content` |
| Dời bản thua sang tên conflict | Đúng nội dung mới nhất mà máy đã quét |
| Xóa hẳn `v` | Đúng nội dung `v`. Máy chưa bắt kịp, còn bản cũ hơn `v`, thì không xóa: bản đó sẽ được thay theo đường bình thường (khớp ADR-007 §6) |
| Đưa vào thùng rác khi áp dụng lệnh xóa | Đúng nội dung `synced_content` |

**Các bước:**
1. **Chuẩn bị xong trước.** Bản mới được tải về, giải mã, kiểm hash và `fsync` trong file tạm `.cpfs-tmp-*` cùng thư mục.
2. **Dời chỗ nguyên tử:**
   - **Linux:** `renameat2(RENAME_EXCHANGE)` để thay; `RENAME_NOREPLACE` để dời đi.
   - **Windows:** `ReplaceFileW` với file backup để thay; `MoveFileExW` không cờ thay thế để dời đi. Gặp `ERROR_UNABLE_TO_MOVE_REPLACEMENT_2`, tức là đích đang trống, thì đưa file backup về lại chỗ cũ ngay và coi là thất bại (sửa #7d).
   - **Android:** qua FUSE, oracle phải đo xem có hỗ trợ các cờ trên không (sửa #7e). Không hỗ trợ thì dùng `rename` thường, với khe hở nhỏ nhất có thể. Đây là **rủi ro còn lại**: một lần lưu rơi đúng vào khe đó có thể mất.
3. **Kiểm thứ vừa bị dời:**
   - So định danh, size và mtime trước, vì nhanh.
   - Sau đó so **hash nội dung**. "Đúng phiên bản" nghĩa là **cùng hash**. Người dùng lưu lại đúng nội dung cũ vẫn khớp (sửa #7c).
4. **Khớp:** làm tiếp (vào thùng rác dưới tên dễ đọc theo ADR-007 §3, đổi sang tên conflict, hay xóa hẳn).
5. **Không khớp:**
   - Đổi chỗ ngược lại, **cũng bằng cách đổi chỗ nguyên tử**, rồi kiểm cả thứ nhận về.
   - **Không bao giờ xóa một file mà mình chưa kiểm.** Mọi thứ bị dời chỗ ngoài dự kiến đều được giữ lại thành một bản conflict cục bộ (sửa #7a).
   - Sau đó luật xung đột lo phần còn lại: đề xuất mang base cũ, và hub phân xử theo `wins`.

**Trình soạn thảo đang mở file** (sửa #8):
- **Có file khóa thì hoãn.** File khóa gồm `.~lock.<tên>#` của LibreOffice, và bất kỳ `~$*` nào cùng thư mục có phần đuôi khớp với tên file. Word bỏ bớt ký tự đầu của tên dài: `Document1.docx` thành `~$cument1.docx`.
  - File khóa còn quá 24 giờ thì coi là sót lại sau khi trình soạn thảo bị crash, và không hoãn nữa.
- **Trình soạn thảo giữ nội dung trong bộ nhớ** (VS Code, Notepad, app trên Android) thì không có file khóa. Luật bù: nếu người dùng sửa một file **trong vòng 10 phút** sau khi sync vừa thay nó, thì đề xuất mang base = **phiên bản trước lần thay**. Nhờ vậy một lần lưu đè từ bộ nhớ thành **xung đột** (không mất bản nào), thay vì một bản sửa nối tiếp âm thầm ghi đè.
  - Cái giá: người dùng vừa mở lại file rồi sửa thật thì có thể sinh một bản conflict thừa. *Cần duyệt (Q7).*
- **Rủi ro còn lại:**
  - trình soạn thảo lưu sau quá 10 phút từ một bản đã cũ;
  - chương trình ghi thẳng vào file qua file descriptor sau bước 3.

### 8. Đưa lệnh xóa xuống đĩa

- **Một file:** khuôn ở mục 7, với "mong thấy" = `synced_content`.
- **Một thư mục:**
  1. Chờ đủ điều kiện ở mục 2.
  2. **Dời cả thư mục sang tên tạm** bằng một lần đổi chỗ nguyên tử.
  3. Liệt kê và so với index.
     - Có file **lạ** không thuộc diện ignore, hay có file đã đổi: đổi chỗ ngược lại, rồi quét và gửi đề xuất. Luật "tạo vào thư mục đã xóa thì khôi phục" lo phần còn lại.
     - Chỉ có entry đã bị xóa theo lớp (a), cùng file bị ignore: đưa cả thư mục vào thùng rác.
  4. Mọi entry bên trong được lớp (b) ghi là "do sync dời".

### 9. Tombstone, lịch sử, blob

- **Tombstone** giữ:
  - `EntryId`;
  - cha;
  - **tên đầy đủ, đúng từng code point** (sửa #11). `NameKey` là phép biến đổi mất thông tin, nên không đủ để khôi phục tên.
  - lịch sử của entry (mục 1);
  - `seq`.

  Tombstone được giữ vô thời hạn.
- **Blob** được đếm tham chiếu theo `blob id`. Bản conflict do hub tạo dùng chung blob của bản thua. `purge` chỉ xóa blob khi không còn tham chiếu nào khác.
- **Không dedup chủ động.**

### 10. Phát hiện thay đổi

**Nội dung:**
- So `!=` trên size, mtime và file-id. ctime chỉ là gợi ý để quét lại.
- Chờ ổn định, rồi hash. Hash bằng hash đã lưu thì chỉ cập nhật stat.
- **Cùng path mà file-id mới** (Word lưu qua `~WRL*.tmp` rồi đổi tên) là **sửa** của cùng entry, không phải xóa + tạo (sửa #10b).

**Di chuyển:**
- Nhận theo định danh file.
- Không có định danh thì ghép theo hash, ưu tiên theo thứ tự: **cùng tên file**, rồi cùng thư mục cha, rồi thứ tự path (sửa #10a).
- **Rủi ro còn lại:** nhiều file cùng hash và cùng tên, trên hệ file không có định danh.

**Không suy ra lệnh xóa từ lỗi (I9):**
- Lỗi `readdir` hay `stat` làm **cây con đó thành "không biết"**.
- Mount lồng bên trong root không được sync. Ranh giới mount được nhận bằng `st_dev` **và** mount ID (`statx` `STATX_MNT_ID`, hay `/proc/self/mountinfo`), nên bắt được cả bind mount trên cùng hệ file (sửa #10c). Trên Windows, dùng serial của volume và reparse point.

**Kiểm root** trước mỗi lần quét và mỗi lần đưa xuống đĩa:
- marker `.cpfs-root` có mặt;
- định danh root không đổi;
- trên Android, quyền All files access vẫn còn;
- root từng có file thì không được rỗng.

**Chặn thay đổi hàng loạt** (S-OQ6; sửa #10d):
- **Ngưỡng tuyệt đối tối thiểu:** cần ≥ 10 file, để item nhỏ không bị dừng mỗi lần sửa.
- **Một lượt quét:** mất ≥ 50 file, hoặc ≥ 20%; hay sửa nội dung ≥ 50%.
- **Cửa sổ trượt 24 giờ:** sửa nội dung tích lũy ≥ 50% số file. Ngưỡng này để bắt mã độc tống tiền chạy chậm.

### 11. Tham gia, tham gia lại

Áp dụng khi máy không có index cho item: lần đầu tham gia, kể cả khi đã có sẵn dữ liệu (S-OQ4), hoặc sau khi mất index (sửa #6).

**Đối chiếu theo path trước, theo hash sau:**

| Tình huống của file cục bộ ở path `X` | Xử lý |
|---|---|
| Có entry sống ở `X`, cùng hash với bản hiện tại | Nối vào entry đó |
| Có entry sống ở `X`, hash nằm trong lịch sử (bản cũ) | Bản cũ: *chờ dọn* (xem rào chắn) |
| Có entry sống ở `X`, hash lạ | Sửa của máy này, coi như base = 0, tức xung đột với mọi thay đổi kể từ khi entry được tạo. Luật `wins` quyết định, và nội dung của bên thua thành bản conflict |
| Không có entry sống ở `X`, nhưng có tombstone ở `X` và hash nằm trong lịch sử của nó | Bản đã bị xóa: *chờ dọn* |
| Không có entry nào ở `X`, nhưng hash khớp nội dung hiện tại của **đúng một** entry sống ở chỗ khác, file **khác rỗng**, và entry đó chưa có trên đĩa ở path chuẩn | Có vẻ là file đã bị di chuyển: *chờ sắp xếp*, sau đó chuyển về path chuẩn nếu chỗ đó còn trống. Không thì thành `create` |
| Mọi trường hợp còn lại, kể cả file rỗng và hash khớp nhiều entry | Dữ liệu mới: `create`. Trùng tên thì theo 5.2 bước 1, vì máy chưa thấy gì |

**Ràng buộc:**
- Không bao giờ nối hai file cục bộ vào cùng một entry. Thừa ra thì thành `create`.

**Rào chắn trước khi dọn hay sắp xếp:**
1. Máy đã áp dụng tới checkpoint mới nhất và mọi segment sau nó. Máy không bao giờ nhận checkpoint cũ hơn `applied_seq` (ADR-004 §8).
2. Người dùng xác nhận **một lần** trên UI, với số lượng của từng loại: "dọn N bản cũ hay đã bị xóa", "sắp xếp M file về chỗ chuẩn".
3. **Hash lại ngay trước khi làm.** Hash đã đổi thì file trở thành `create`.

Trước khi được xác nhận, file được giữ nguyên, không bị gửi lên như dữ liệu mới.

**Kết quả đề xuất và chống phát lại:** theo ADR-004 §8. Kết quả đầy đủ nằm trong log và trong checkpoint. Hub giữ `last_by_device`. Không còn counter liền mạch.

### 12. Đồng hồ

- Không quyết định nào dùng đồng hồ của máy khác.
- Giờ của hub chỉ dùng để ghép tên bản conflict và để hiển thị.
- Đồng hồ của chính một máy chỉ dùng cho lịch của chính máy đó: khung 10 phút ở mục 7, hạn 24 giờ của file khóa, cửa sổ 24 giờ ở mục 10, hạn 30 ngày của thùng rác (D15).

## Alternatives Considered

| Phương án | Kết luận |
|---|---|
| Version vector theo từng máy, mỗi máy tự phân xử (kiểu Syncthing) | Bác bỏ: khó chứng minh rằng ba máy tự đi tới cùng một kết quả, và đi ngược D5' |
| CRDT cây | Bác bỏ: phức tạp hơn nhu cầu. D3 vẫn phải chồng thêm lên trên |
| Bản ghi sau thắng, theo timestamp | Bác bỏ: vi phạm R11 |
| Hợp nhất 3 bên theo từng cặp máy (kiểu Unison, rclone) | Giữ ý tưởng dưới dạng `base`. Bác bỏ cách làm theo từng cặp |
| "Sửa luôn thắng xóa", bất kể ưu tiên (bản 2) | Bác bỏ sau vòng 2: kết quả phụ thuộc thứ tự đến (#3) |
| So `wins` chỉ với tác giả mới nhất (bản 1) | Bác bỏ: cho phép Windows thắng Ubuntu |
| Hub phân xử "mù" | Xem ADR-002, phương án A |

## Consequences

**Tốt:**
- Bản thắng không phụ thuộc thứ tự đến, kể cả khi trộn sửa với xóa.
- Nội dung của bên thua luôn còn.
- Lớp (a) không bao giờ bị chặn.
- Phân xử là một hàm thuần, nên kiểm được bằng sim-harness.

**Phải chấp nhận:**
- Hub vắng thì không tiến được (A4).
- **Android:** nếu FUSE không hỗ trợ đổi chỗ nguyên tử, còn một khe nhỏ.
- **Trình soạn thảo giữ file trong bộ nhớ:** chỉ được bù bằng luật 10 phút.
- **Ghép theo hash** trên hệ file không có định danh vẫn có thể sai, với file cùng hash và cùng tên.
- **Số bản conflict** có thể phụ thuộc thứ tự đến trong một trường hợp hẹp (Q8).
- **Ubuntu:** file có thể bị đổi tên tự động khi người dùng cố ý tạo hai tên trùng khóa.
- **Lịch sử** tăng mãi, mỗi phiên bản vài chục byte.

**Kiểm V5** (U, W, A cùng sửa từ `v1`): mọi thứ tự đến đều cho bản Ubuntu là bản hiện tại, cùng hai bản conflict `windows` và `android`.

## Đối chiếu với review doubt-driven

**Vòng 1** (13 phát hiện): đã sửa ở bản 2. Các bản sửa nào bị vòng 2 bác thì đã được sửa lại ở bảng dưới.

**Vòng 2:**

| # | Phát hiện | Phân loại | Sửa ở |
|---|---|---|---|
| 1 | Lệnh xóa thư mục đưa xuống trước lệnh di chuyển file ra; file sống bị xóa ở mọi máy (Critical) | Actionable | §2 (thứ tự, "do sync dời"), §8 |
| 2 | Tập bản conflict phụ thuộc thứ tự đến | Trade-off, đã nêu và đưa sang SPEC | §6, Q8 |
| 3 | "Sửa thắng xóa" phụ thuộc thứ tự; bản sửa thiếu `base_exist`; `move.deleted` không qua bước kiểm | Actionable | §3, §4, §5.1, §5.2 |
| 4 | "Đã thấy" được tính theo lớp (a), không theo đĩa | Actionable | §3 (`unseen`), §5.2 |
| 5 | Không rõ lớp (b) tiến lên ra sao khi đề xuất của chính máy được chấp nhận | Actionable | §2 |
| 6 | Tham gia lại chỉ ghép theo hash, bỏ qua path và file trùng | Actionable | §11 |
| 7 | "Đổi chỗ rồi kiểm" còn hở (a–e) | Actionable, cộng một rủi ro còn lại trên Android | §7 |
| 8 | Trình soạn thảo giữ file trong bộ nhớ | Actionable (luật 10 phút), cộng rủi ro còn lại | §7, Q7 |
| 9 | Thư mục bị gộp cả khi máy gửi đã thấy; trùng tên do hub gây ra; event đổi tên không có định nghĩa | Actionable | §5.2 |
| 10 | Phát hiện thay đổi và di chuyển (a–d) | Actionable, cộng rủi ro còn lại cho (a) | §10 |
| 11 | Hub dựng lại từ checkpoint thiếu thông tin cần thiết | Actionable | §1, §9 |
| 12 | ADR-006 mâu thuẫn; số mục tham chiếu đã cũ; luật "chuỗi mang ưu tiên" được chốt mà không hỏi | Actionable | ADR-006 đã sửa; §4 kèm Q6 |

## Kiểm bằng mô hình chạy được (Q9, 2026-10-15)

`crates/sync-engine` cài §4–§6 thành hàm thuần; `tests/order.rs` sinh đề xuất đồng thời của 3 máy và giao theo cả 6 thứ tự. `crates/sim-harness` chạy thêm phía thành viên (§2–§3) trên FS giả Ubuntu ↔ Windows với chuỗi thao tác ngẫu nhiên (I1, I2): tìm ra các điểm làm rõ ở §5.2 và ba lỗi phía thành viên (đã sửa trong SPEC-sync-engine SE4). Mô hình tìm ra một lỗi ở bảng §5.1 (xóa đồng thời lên entry đã xóa, xem dòng tương ứng) và xác nhận một hệ quả đúng I4b: nội dung bên trong một entry đã xóa có thể khác theo thứ tự, còn trạng thái đã xóa và việc giữ nội dung bên thua thì không đổi.

## Cần chủ dự án quyết

Duyệt ADR này nghĩa là duyệt các phương án khuyến nghị dưới đây. Các mục ảnh hưởng tới hành vi người dùng thấy sẽ được ghi vào DECISIONS với ID mới.

| ID | Câu hỏi | Khuyến nghị |
|---|---|---|
| Q1 | Một máy xóa, máy khác sửa cùng lúc | **Theo ưu tiên:** bên thắng quyết định file còn hay mất, còn bản sửa của bên thua luôn được giữ thành bản conflict (§5.1) |
| Q2 | Di chuyển đồng thời với xóa | **Xóa thắng.** File vào thùng rác |
| Q3 | Trùng tên | Theo §5.2: tạo đồng thời thì theo D3; hai thư mục tạo đồng thời thì gộp; trùng tên cục bộ thì entry đến sau nhận tên conflict |
| Q4 | Mount lồng bên trong root | Không sync, coi là ranh giới |
| Q5 | Tombstone và lịch sử | Giữ vô thời hạn |
| Q6 | Chuỗi sửa nối tiếp mang ưu tiên của máy cao nhất trong chuỗi (§4) | **Đồng ý.** Đây là cách duy nhất để mọi cặp xung đột đều đúng D3 |
| Q7 | Luật 10 phút cho trình soạn thảo giữ file trong bộ nhớ (§7) | **Đồng ý** |
| Q8 | Số bản conflict có thể phụ thuộc thứ tự đến trong một trường hợp hẹp; SPEC I4(b) được viết lại tương ứng | **Đồng ý** |
| S-OQ4 | Lần sync đầu, tham gia lại | Theo §11 |
| S-OQ5 | Bản cũ có vào thùng rác khi bị thay không | **Có** |
| S-OQ6 | Chặn thay đổi hàng loạt | Theo §10 |
| **Q9** | Có kiểm phần lõi (§4–§8) bằng một mô hình chạy được trước khi chấp nhận ADR này không? | **Có.** Viết sim-harness thu nhỏ cho hàm phân xử và bước đưa xuống đĩa, chạy property test I1–I9. Làm như một spike ở cuối Phase 1, hoặc làm task đầu của Phase 3 |

## Liên quan

D3, D4, D5', A4, D8, R11 · SPEC.md §6.2 · SPEC-path-model PM3, PM7 · ADR-001, ADR-002, ADR-004, ADR-006, ADR-007, ADR-008 · [PROTOCOL.md](../protocol/PROTOCOL.md).
