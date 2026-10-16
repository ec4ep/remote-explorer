# SPEC-core-runtime (vòng điều phối, D44)

D22/D25: `core-runtime` nối `index` (trạng thái bền), `sync-engine` (phân xử, đối chiếu), `transfer` (niêm phong, vùng tên) và `channel` (depot). Theo CAPABILITY-MAP §3 nó được phụ thuộc mọi module lõi. Bản đầu (R1, R2) chưa chạm đĩa người dùng; phần đĩa (scanner, áp thay đổi qua lớp chặn path) là R3.

## R1. Hub (`Hub`)

- Mỗi vòng: với từng thành viên của item (kể cả chính hub), liệt kê `dev/<device>/i/<item>/b/` sau mark `in:<device>`, mở từng batch (`open_batch`), `arbitrate`, rồi commit **trong một transaction**: event, state, log (bảng `log`), mark `in:<device>` = tên batch vừa lấy. Sau đó đăng log theo segment.
- Batch không mở được (không phải envelope, sai tác giả, sai tên, quá `body_limit`): hub phát `BatchReject { BatchInvalid }` và đi tiếp; không kẹt. Batch dưới trust list mới hơn hay epoch chưa có khóa: dừng thiết bị đó tới vòng sau (không tiến mark). Lỗi mạng: dừng vòng, state trong RAM nạp lại từ store.
- Đăng: `log_after(published, SEGMENT_EVENTS = 256)` → `seal_segment` với `prev` (mark `seg_prev`) → `create`. Commit cursor `published`, mark `seg_prev`, `seg_name`.
- Mất phản hồi của lần đăng trước: trước khi niêm phong, hub liệt kê sau `seg_name`; segment đầu tiên ở đó phải thuộc term của hub và bắt đầu ở `published + 1`, có đúng `prev` và là phần đầu của log chưa đăng, thì được nhận (adopt); khác đi là `Fork`. Không bao giờ có hai segment chồng nhau do hub sinh ra.

## R2. Liên kết thành viên (`Link`)

- `pull(fleet, after, head, prev)`: đọc một trang segment sau `after`. Segment bắt đầu ≤ `head` hoặc `prev` không khớp → `Fork`; thiếu segment kế tiếp mà có segment sau → `Gap` (khi chưa đọc được gì). Không commit: người gọi áp event, xử lý kết quả đề xuất của mình, rồi commit tất cả cùng mark `seg_name`, `seg_prev` trong một transaction (một crash không làm mất kết quả của đề xuất đang bay).
- `push(store, fleet, applied_seq)`: đề xuất trong outbox có vị trí > cursor `sent`, tối đa `BATCH_PROPOSALS` = 256, giảm một nửa khi không vừa một envelope. Giữ chỗ `batch_pos` (commit) **trước** khi upload, nên crash sau upload không dùng lại vị trí (hub đọc theo thứ tự tên). Upload xong mới commit `sent`. Gửi lặp vô hại: hub trả `Verdict` cho đề xuất đã xử lý.
- `Fleet` là `Keyring` thật: gốc tin cậy pin, `TrustState` hiện hành, khóa theo scope/epoch, hub theo (item, term).

## R3. Đĩa

**R3b (đã có): trait `Disk`, bản Linux `LinuxDisk`.**
- `scan` đọc cả cây qua `guarded_fs::list` (GF7), định danh bằng `(dev, ino)` (`FileId`, lưu vào bảng `file_ids`). Tên `.cpfs*` và tên bị ignore (PM) bị bỏ qua không báo; symlink, file đặc biệt và tên không thiết bị nào giữ được thì đếm vào `skipped`.
- `create_dir`, `create_file` không bao giờ ghi đè (`Exists`); `rename` không bao giờ thay thế, và cập nhật đường dẫn của mọi thứ bên trong thư mục vừa dời.
- `replace(id, expect, data)` theo ADR-003 §7: stage → `commit_replace` (đúng inode đã quét) → kiểm hash bản bị dời. Khớp: bản cũ vào thùng rác dưới tên thật (GF8); không vào được thùng rác thì giữ cạnh bản mới dưới tên conflict. Không khớp: đổi ngược lại; bản của người dùng ở lại hoặc được giữ dưới tên conflict. Không bao giờ mất một phiên bản.
- `trash(id, expect)`: file phải còn đúng hash và cùng size/mtime với lúc quét.
- Tên dời tạm `~cpfs-aside-*` nhìn thấy được, vì lớp path từ chối mọi tên `.cpfs*`.

**R6 (đã có): file mọi cỡ.** File tới `MAX_INLINE` = 16 MiB đi qua bộ nhớ; lớn hơn đi qua file nháp của lớp path (GF9) ở thư mục gốc của root (tên `.cpfs-tmp-*`, 0600, scan bỏ qua):
- gửi: đọc file theo luồng → mã hóa vào file nháp (kiểm hash bản rõ vừa đọc đúng bằng lúc quét, không thì bỏ, vòng sau quét lại) → băm ciphertext → upload resume từ file nháp → xóa file nháp;
- nhận: tải theo Range vào file nháp ciphertext → giải mã và kiểm (AEAD từng đoạn, SHA-256 và size đã ký) vào file nháp bản rõ → xóa ciphertext → `create_file`/`replace` đọc từ bản rõ đã kiểm → xóa bản rõ. Không byte nào chưa kiểm được đặt vào chỗ;
- hash khi quét và kiểm trước khi đưa vào thùng rác đều đọc theo luồng (`sha256_of`). `Member::with_inline_limit` hạ ngưỡng (test dùng 1 MiB). Giới hạn trên là của định dạng blob (16 TiB).
- **Tiếp tục giữa các vòng:** một lần gửi lớn bị ngắt giữ file nháp đã mã hóa và phiên upload (theo file + hash đã quét), vòng sau gửi tiếp từ offset của depot; một lần tải bị ngắt giữ ciphertext đã tải (theo blob), vòng sau tải tiếp theo Range. Dữ liệu sai (lớp lỗi Rejected) thì bỏ và làm lại từ đầu. Phần dở dang không còn dùng được (file đã đổi, blob không còn được nhắc tới sau khi đã đọc segment) được xóa. **Qua restart (D50):** mỗi file nháp được ghi vào store (mark `kept`: tên + inode, cùng blob/hash/size/phiên với bản gửi đã niêm phong, blob với bản tải) ngay khi tạo, trước khi có dữ liệu; cuối mỗi vòng (kể cả vòng lỗi) ghi lại. Khi khởi động, bản gửi và bản tải đã ghi được mở lại và đi tiếp (phiên upload cũ, depot trả lại phiên khi mở lại đúng upload đó); file đang ghi dở (`Temp`) bị xóa. Mỗi file chỉ được mở lại hay xóa khi tên của nó còn đúng inode đã ghi (`reopen_scratch`); file tạm không có trong bản ghi không bao giờ bị đụng. File nháp của chính member không còn bị báo là leftover. Còn lại: crash trong khoảnh khắc giữa lúc tạo file và lúc ghi bản ghi để lại một file rỗng (được báo).

**R3c (đã có): máy thành viên `Member` trên `Disk`.** Mỗi vòng: quét (hash file đổi size/mtime) → gắn lại định danh → đọc segment, áp event, xử lý kết quả đề xuất của mình → `reconcile` từng entry (cha trước con; xóa con trước cha) → đề xuất item mới → commit một transaction (event, state, lớp b, `file_ids` của entry đã đổi, outbox, mark segment) → gửi outbox.
- **Cùng chỗ mà file-id mới là sửa** (ADR-003 §10 fix #10b, trình soạn thảo lưu qua file tạm rồi rename): chỗ lấy từ lớp (b) nên đúng cả sau restart.
- Nội dung rời máy là blob tải lên **trước** khi đề xuất mang nó vào outbox; blob tải về theo `ver_content.by`, chỉ nhận đúng nội dung đã ký, rồi `replace`/`create_file`.
- Thao tác đĩa trả lỗi thì bỏ qua bước đó (vòng sau thử lại hay `reconcile` tự xử lý); lỗi cần người dùng vào `findings`. Lỗi mạng dừng cả vòng.
- Đề xuất move vào tên mà một đề xuất khác cùng batch giải phóng (move đi hay xóa) được xếp sau nó: chuỗi đổi tên (b→c rồi a→b) tới đúng như người dùng làm. Vòng tròn (a↔b) giữ thứ tự: hub cho một bên tên conflict, không mất bản nào (giới hạn đã biết; xử lý trọn cần hub phân xử move theo nhóm).
- Áp lệnh xóa thư mục: từng file con được kiểm đúng bản rồi vào thùng rác; thư mục chỉ vào thùng rác khi **đã rỗng trên đĩa** (kể cả tên bị ignore), để không file nào chưa kiểm bị dời đi (review R3c, I4). Con bị sửa cục bộ ở lại và được đề xuất (sửa thắng xóa).
- **Vòng thất bại không để lại gì nửa vời** (review R3c, C1): mọi lỗi trước commit làm member nạp lại trạng thái từ store (replica, lớp b, `file_ids`, outbox, mark segment); vòng sau đọc lại segment và làm lại.
- **Không suy ra xóa từ lỗi đọc** (I9; review R3c, I1): thư mục con không liệt kê được (bị từ chối quyền, bị dời giữa lúc quét) làm nội dung của nó thành "không biết" (`Scan::unknown`), không bao giờ thành "vắng".
- Gắn lại định danh chạy cha trước con và lặp tới khi yên (thư mục được tạo lại cả cây, review R3c, I2). Entry đang ở tên dời tạm sau một lần restart lấy lại chỗ thật từ lớp (b) (review R3c, I3); một tên dời tạm không ai biết chỉ được báo, không bao giờ thành item mới.
- `findings` không trùng lặp; lỗi không tự hết (file quá lớn, quyền) không làm member "đang bận" mãi (review R3c, I5). Phiên bản còn dưới tên `.cpfs-tmp-*` được đếm và báo (review R3c, I6).
- **Luật 10 phút** (ADR-003 §7): khi sync thay nội dung một file đang có, lớp (b) giữ base trước lần thay (`Synced::replaced`) trong 10 phút (`HOLD`); một lần lưu từ trình soạn thảo còn giữ bản cũ trong thời gian đó thành xung đột (giữ cả hai bản) thay vì ghi đè âm thầm. Hết hạn thì xóa. Hạn nằm trong RAM; sau restart, hold còn trong lớp (b) được tính lại đủ 10 phút (chỉ có thể thêm một bản conflict, không mất bản nào).
- Giới hạn: batch bị hub từ chối cả batch chỉ được báo (`findings`), đề xuất trong đó còn treo. 
- Windows chờ kết quả `windows-probe` (D30).

## R4. Vào fleet qua depot (`bootstrap`)

- Gốc tin cậy ký trust list kế tiếp và đăng `trust/tl-<n>` (`publish_trust_list`); gửi lại sau khi mất phản hồi vô hại (cùng list, cùng byte). Mọi máy theo các list theo thứ tự, dừng ở số thiếu (`follow_trust`); tên lạ dưới `trust/` bị bỏ qua.
- Hub bọc khóa item của một epoch cho từng thành viên (`publish_item_key`, `hub/i/<item>/kw/<epoch>/<member>`, domain gắn root, item, epoch và người nhận). Thành viên chỉ mở được bản của mình, do hub của term phát hành (`fetch_item_key`); chưa có thì `Ok(false)`.

## R5. Agent (`AgentConfig`, `Agent`, D45)

- `parse_agent_config`: `kind`, `state_dir`, `depot_host`, `depot_key` (khóa trả lời của depot, ghim), `proxy` (bắt buộc trên Ubuntu, D17), `loopback_port` (chỉ máy chạy depot; cấm trên Ubuntu và cấm cùng proxy), `root`, `item`, `item_root`, `home_trash`, `interval_secs` (5–3600, mặc định 30). Khóa lạ, khóa lặp, dòng sai đều bị từ chối; không đọc biến môi trường.
- `init_root` đánh dấu thư mục item (việc của người dùng, một lần). `Agent::start`: khóa thiết bị → theo trust list → lấy khóa item (máy gốc tạo lần đầu và tự bọc cho mình) → mở member, và hub trên máy gốc. `admit(public, kind)` chỉ máy gốc làm: trust list kế tiếp, bọc khóa cho thành viên mới, dựng lại hub. `round()`: theo trust list, member, hub.
- `start_with(config, connector, clock)` nhận đường tới depot từ ngoài (test dùng loopback); `start` lấy từ cấu hình.
- Sau review bảo mật R4/R5: trust list mới nhất đã áp được lưu trong index của máy (mark `trust.list`, cùng transaction SQLite) và áp lại trước khi theo depot, nên depot không kéo được máy (kể cả máy gốc) về list cũ (H1); máy gốc theo depot trước khi ký list mới. Khóa item chỉ được tạo ở lần khởi động đầu tiên của máy gốc; về sau thiếu bản bọc của chính nó là lỗi, không bao giờ sinh khóa thứ hai (M1). `state_dir` 0700; `device.key` 0600, thư mục được fsync sau khi tạo; khóa người khác đọc được hay bị cắt ngắn (crash lúc tạo) bị từ chối kèm cách xử lý (M2, L1). Máy chỉ chạy với `kind` đã được kết nạp (L2). Liệt kê trust list tối đa 64 trang (L3). Bản sao secret đi qua `Identity::duplicate`/`read_secrets` (zeroize, L4).
- **R7a (đã có, D46): heartbeat và thu hồi.** Máy gốc ký head `hub/th/<k>` (list mới nhất, `k` tăng, giờ phát) lúc khởi động, sau mỗi trust list mới và ít nhất mỗi 6 h; head được lưu bền như list (counter không lùi qua restart). Máy khác theo head mỗi vòng: không có head tươi (phát và nhận trong 72 h) thì `TrustStale` và không đồng bộ gì cho tới khi máy gốc lên tiếng lại (ADR-005 §2, Q5). `revoke(device)` (chỉ máy gốc, không thu hồi chính nó): trust list kế tiếp ghi máy đó `revoked` (depot từ chối nó ngay), head mới, khóa item sang epoch kế tiếp chỉ bọc cho máy còn hoạt động; nội dung mới niêm phong bằng khóa mới, nội dung cũ vẫn đọc được bằng khóa cũ; máy bị thu hồi chỉ còn những gì đã có (Q2). Máy thành viên tự nhận epoch mới mỗi vòng và khi khởi động. Sau review bảo mật R7a: counter head cao nhất (`trust.k`) và epoch đang dùng (`item.epoch`) được lưu bền; head đã hết hạn không bao giờ được nhận lại, máy gốc bỏ qua counter đã có trên depot (khởi động lại được sau nhiều ngày vắng hay sau crash giữa lúc đăng head, HIGH-1); thiếu bản bọc của epoch đã lưu thì máy dừng thay vì quay về khóa cũ mà máy bị thu hồi đang giữ (HIGH-2); khi khởi động máy nạp mọi khóa từ epoch đầu tới epoch đã lưu. Thu hồi theo thứ tự không bị crash tách đôi: lấy lại epoch mà lần trước đã đăng (không bao giờ sinh khóa thứ hai cho một epoch), khóa mới + bản bọc của máy gốc + mark epoch trước, rồi bọc cho máy còn lại, rồi list và head (MEDIUM-3). Máy gốc bọc mọi epoch cho mọi thành viên đang hoạt động, nên máy vào sau một lần xoay khóa vẫn đọc được nội dung cũ. Đồng hồ thật lùi quá 10 phút so với mốc cao nhất máy đã thấy (mark `clock.max`) thì máy dừng (`runtime.clock`, cần người dùng chỉnh giờ): lùi đồng hồ không kéo dài được một head cũ (LOW-5).
- **Binary `cpfs-agent`** (crate `agent-desktop`, sau khi chủ dự án duyệt `deny.toml`, D48): `cpfs-agent --config <file>` với `show-key` (chỉ cần `state_dir`: máy gốc xem khóa của chính nó trước khi điền `root`), `init-root`, `once`, `run` (khởi động lại khi gặp lỗi không tự hết, Ctrl-C để dừng), `admit <key hex> <kind>`, `revoke <device id>`. Mỗi vòng một dòng log (đếm và mã lỗi, không tên file). Giờ trong tên conflict là UTC. Trên Windows binary chỉ báo "chưa hỗ trợ" cho tới khi có `Disk` Windows (D30). Kiểm chứng: test trong `main.rs` chạy các lệnh trên agent thật với depot trong process (khóa trước khi có cấu hình đủ, kết nạp, `serve` vài vòng mang file sang máy kia, khởi động thất bại được thử lại, thu hồi); chạy tay binary: khóa 0600 trong thư mục 0700, `init-root` tạo marker.

## R7b. Dọn depot (D47)

- Hub ghi lại blob mà các entry trong batch đang giữ trước khi phân xử; sau batch, blob nào không còn entry nào giữ (`blob_refs == 0`) thì vào danh sách chờ xóa (blob, chủ, hạn = giờ + `GC_GRACE` 24 h), lưu trong mark `gc` cùng transaction với event. Cuối mỗi vòng, blob đến hạn và vẫn không ai giữ thì bị xóa khỏi depot (máy gốc được xóa object của mọi máy); depot không còn nó thì bỏ khỏi danh sách.
- Blob của file đã xóa vẫn được giữ (entry đã xóa vẫn tham chiếu nội dung: depot là thùng rác của nó). Blob tải lên mà chưa từng được đề xuất (crash) không bao giờ bị xóa: rò rỉ nhỏ, an toàn.
- Máy thành viên chỉ tải nội dung hiện tại sau khi áp các segment đã đọc; nếu vẫn hỏi một blob đã bị dọn (đang chậm hơn một trang segment) thì `NotFound` chỉ làm nó chờ vòng sau, không thành finding.

## Kiểm chứng

`tests/hub_link.rs` trên `MemoryDepot` với khóa, trust list và `Store` SQLite thật:
- đề xuất tới hub và log quay về; hub khởi động lại không lấy lại batch, không đăng lại; segment sau nối chuỗi;
- mất phản hồi khi gửi batch (gửi lặp → `Verdict`), lỗi trước và mất phản hồi sau khi đăng (đúng một segment);
- batch hỏng → `BatchReject` cả batch; tên lạ trong vùng của thiết bị bị bỏ qua;
- batch dưới trust list mới hơn chờ tới khi hub có list đó;
- `Gap`, `Fork` ở thành viên (prev sai, chồng lấn) và ở hub (segment lạ sau segment cuối).
- Ca đối chứng đột biến: bỏ kiểm `prev` ở `pull`, bỏ so sánh khi hub nhận segment cũ → test fail.

`tests/linux_disk.rs`: scan theo định danh, bỏ tên `.cpfs`/ignore; tạo không ghi đè; dời thư mục giữ con; thay chỉ khi đúng bản mong đợi, bản cũ vào thùng rác dưới tên thật; không có thùng rác thì giữ cạnh dưới tên conflict; file quá lớn, file biến mất.

`tests/end_to_end.rs`: hai máy trên thư mục tạm thật + hub + `MemoryDepot`: tạo (cả tên tiếng Việt), sửa kiểu trình soạn thảo (file mới rename đè), đổi tên thư mục, xóa (vào thùng rác của máy kia), xóa thư mục (vào thùng rác nguyên khối), sửa file trong thư mục bị xóa ở máy kia (bản sửa còn), chuỗi đổi tên, đổi chéo (giữ cả hai bản), cùng tạo một tên ở hai máy, sửa đồng thời với xóa (sửa thắng), sửa đồng thời, trình soạn thảo lưu bản cũ ngay sau khi file bị thay (xung đột, giữ cả hai) và sau 10 phút (sửa bình thường; đối chứng: thay `replaced` bằng `take_content` → test fail) (giữ cả hai bản, một bản tên conflict), khởi động lại cả hai máy (một vòng là yên, không làm lại gì). Test này đã bắt hai lỗi của `index` (vị trí outbox dùng lại, đổi chéo file-id). Sau review R3c: vòng thất bại sau khi đã áp segment (rồi restart: replica bằng hub), thư mục tạo lại cả cây (không xóa gì), entry kẹt ở tên dời tạm sau restart, thư mục không đọc được (không xóa gì). Ca đối chứng đột biến: bỏ nạp lại sau lỗi, bỏ "không biết" cho cây con → test fail.

`tests/bootstrap.rs`: hai trust list theo thứ tự, tên lạ dưới `trust/`; khóa item chưa có → có; khóa của thành viên mở được batch ở hub; máy khác không mở được bản bọc cho thành viên; thiếu hub hay thiếu khóa thì từ chối.

`tests/http_stack.rs` (toàn tuyến trên một máy): server `cpfs-depot` thật trên loopback (request và reply có ký, luật vùng tên của depot), gốc tin cậy đăng trust list và khóa item, máy kia vào fleet qua depot, hai máy đồng bộ thư mục tạm thật (tên tiếng Việt). Depot không từ chối request nào (0 lần 401/403): bố cục object của `transfer` khớp vùng tên của depot. `cpfs-depot` chỉ là dev-dependency của test này.

`tests/agent.rs`: hai agent từ file cấu hình với depot thật trên loopback: máy chưa được kết nạp bị từ chối, máy gốc `admit` bằng khóa công khai, máy mới vào được, hai bên đồng bộ (tên tiếng Việt), không còn đề xuất treo; máy không phải gốc không `admit` được; máy gốc cấu hình sai loại không khởi động; máy gốc khởi động lại lấy lại khóa item và không còn việc gì.

`tests/end_to_end.rs` thêm: file trên ngưỡng (ngưỡng 1 MiB, file vài MiB ngẫu nhiên) gửi, nhận và thay theo đường file nháp, đến đúng từng byte, bản cũ vào thùng rác, không file nháp nào còn lại; một lần gửi và một lần tải bị cắt giữa chừng (tiêm lỗi ở chunk/range thứ hai) tiếp tục ở vòng sau với tổng byte ≈ một bản blob (đối chứng: tắt dùng lại phần dở → gửi/tải ~1,3 bản → test fail). D50: gửi và tải bị cắt bởi restart tiến trình đi tiếp sau khi mở lại, cùng phiên, ≈ một bản blob, không file nháp và không cảnh báo nào còn lại; file nháp đang ghi dở bị xóa khi khởi động, còn tên đã bị thay bằng inode khác và file tạm không có bản ghi thì giữ nguyên (đối chứng: tắt `resume`, bỏ kiểm inode, bỏ trả lại phiên → test fail).

`tests/agent_safety.rs`: một depot thứ hai chỉ có list cũ hơn (ký hợp lệ) không kéo được máy về list cũ; máy chạy sai `kind` bị từ chối; máy gốc mất bản bọc của chính mình thì không khởi động thay vì sinh khóa thứ hai; khóa 0644 và khóa bị cắt ngắn bị từ chối, thư mục 0700, khóa 0600. Ca đối chứng đột biến: bỏ áp list đã lưu, bỏ điều kiện "chỉ lần đầu" → test fail.

`tests/agent_revoke.rs`: ba agent (gốc, điện thoại, laptop) với depot thật trên loopback và một đồng hồ chung: chỉ máy gốc thu hồi được và không tự thu hồi; laptop bị thu hồi thì depot từ chối; khóa epoch 2 bọc cho điện thoại và máy gốc, không cho laptop; nội dung cũ còn, nội dung mới đi qua khóa mới, điện thoại khởi động lại dùng khóa mới nhất; điện thoại theo head sau 7 h, dừng (`TrustStale`) khi máy gốc im lặng 73 h, chạy lại khi máy gốc ký head mới. Ca đối chứng: bỏ kiểm head, bọc khóa mới cho cả máy bị thu hồi → test fail. Thêm: máy gốc khởi động lại sau 73 h khi counter kế tiếp đã có trên depot; depot giấu bản bọc epoch 2 thì điện thoại không khởi động; máy tính bảng vào sau lần xoay khóa đọc được nội dung epoch 1 (đối chứng: bỏ bước bỏ qua counter, bỏ mark epoch, chỉ bọc epoch hiện tại → test fail).

`tests/end_to_end.rs` (R7b): ba phiên bản của một file và một file đã xóa: sau 23 h depot vẫn giữ cả bốn blob (kể cả qua một lần hub khởi động lại), sau 25 h chỉ còn bản hiện tại và blob của file đã xóa; một máy hỏi blob đã mất thì chờ, không báo lỗi; hai máy vẫn giống nhau (đối chứng: bỏ kiểm `blob_refs` → test fail).

`crates/sim-harness/tests/runtime_random.rs` (S-OQ7, D48): chuỗi ngẫu nhiên trên Ubuntu (tên phân biệt hoa thường) và Windows (không phân biệt) với `Member`, `Hub`, `Link` thật trên đĩa giả, kèm tiêm lỗi depot (trước/sau khi có hiệu lực, 7 loại thao tác) và crash (dừng rồi mở lại từ index, đĩa giữ nguyên): I2 sau mỗi bước, I1 khi đã yên. 5 000 trường hợp (release) qua; đột biến "bỏ nạp lại sau vòng lỗi" bị bắt ngay (0,4 s). Chạy tay thêm với 3 thiết bị (thêm Android) và chuỗi tới 48 bước: 3 000 trường hợp qua (2026-10-16).

**Mở rộng 2026-10-16 (R7c):** thêm bước đổi chỗ hai tên qua tên tạm (`Swap`); lỗi tiêm gồm `Network`, `Unavailable`, `RateLimited`, `Server` và `StorageFull` (depot đầy cần người dùng dọn, sau đó sync chạy tiếp); test thứ hai chạy cố định 3 thiết bị (Ubuntu, Windows, Android), chuỗi tới 48 bước, cùng số ca như mọi property test (256 ở `task`, 10 000 ở `checkpoint`; không hạ số ca theo floor guard). Mô phỏng tìm ra và đã sửa:
- đổi tên vòng trong một batch thành tên conflict, từ Windows/Android còn thua hẳn (D49);
- trên đĩa không phân biệt hoa thường, hai tên đổi chỗ kèm đổi hoa/thường (`a.txt`↔`d` thành `D`/`A.txt`) làm máy nhận lặp vô hạn: chỗ đích bị giữ bởi tên cùng khóa mà tra cứu đúng chữ không thấy, nên không dời tạm được. Nay tra theo `NameKey` khi đĩa không phân biệt hoa thường;
- thư mục bị xóa trong khi file bên trong được sửa ở máy khác: máy sửa báo nhầm `disk.not_empty` cho người dùng (kết quả cuối vẫn đúng). Nay thư mục chỉ được xóa khi đã rỗng trên đĩa, còn thì chờ.

Sau khi sửa: 40 000 ca 2 thiết bị và 10 000 ca 3 thiết bị × 48 bước (release, 6 phút) qua; chuỗi tối giản của hai lỗi sau được ghim thành test tất định trong `tests/runtime_renames.rs` và trong file regression của proptest.

