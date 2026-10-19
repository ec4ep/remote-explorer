# tasks/todo.md

> Kế hoạch hiện tại: `tasks/plan.md`. D22 cho phép agent tự chốt kỹ thuật và tiến hành các lát cục bộ; ghi chú phiên được giữ đầy đủ bên dưới.

## Task hiện tại

- [x] N0 — Môi trường native, C15 49/49 qua, gồm dev-only license controls.
- [x] N1 — Workspace và vai trò thiết bị; `task` qua.
- [x] N2 — Định danh mờ canonical; 10 test qua, changed-line coverage 100%, `task` qua.
- [x] N3 — Clock/lịch, 3035 fixture Python và compiler contracts đúng diagnostic.
- [x] N4 — Clock giả, fractional overflow và concurrent advances qua.
- [x] N5 — Phân loại lỗi và log che dữ liệu; bytes/Unicode và trạng thái hasher qua.
- [x] K1 — Checkpoint core; review test-engineer đã sửa; property 10000 và cross Windows/Android Rust thuần qua. Packaging/runtime thiết bị chưa kiểm.
- [x] P1 — Tên và path giữ nguyên cách viết; task qua.
- [x] P2 — ICU4X2.3.0, 6056 Python fixtures và SHA256 full Unicode golden qua.
- [x] P3 — Kiểm theo profile và ValidPath; compiler từ chối raw/wrong/forged profiles.
- [x] P4 — Conflict/collision/ignore; review sửa reserved-name truncation, original key và canonical dot segments.
- [x] K2 — Checkpoint native/property10000 qua sau sửa review; NTFS/ColorOS oracle chưa được chạy.
- [x] C1–C3 — Identity/envelope/HPKE/STREAM unit, RFC8032/9180/5869 và checkpoint native qua; security review chưa thấy bypass trong primitive, có yêu cầu integration đã ghi.
- [x] C4 — Pairing/trust: security-auditor review 2026-10-15 (0 Critical/High); sửa M1 restore theo floor, L1 signer có kiểm, L2/L3 admission theo trust state; đối chứng 3/3 bị bắt; `task` qua. Ledger spent-invitation bền và revoked anchor (M2) chuyển sang index/wire trước phát hành.
- [x] D1a — `cpfs-drive-channel`: trait async, `FakeDrive` (ID sinh sẵn/409, changes gộp, resumable 256 KiB/7 ngày, Range/416, lỗi tiêm, thao tác ngoài luồng), contract suite 14 test; đối chứng 3/3 bị bắt; `task` qua.
- [x] D1b — `publish_small`: 9 test gồm duyệt 259 chuỗi lỗi (≤ 3 lỗi get/create), 0 xóa, 0 bản trùng; thêm `Misplaced`; đối chứng 2/2; `task` qua.
- [x] D2a — Tunnel: `NetConfig` (hồ sơ công ty bắt buộc proxy), `ProxyAddr`/`Host` chặt, CONNECT đọc từng byte (≤ 8 KiB), rustls(ring)+webpki-roots, lỗi cert → `Tls`, proxy 403 → `ProxyDenied`; 5 test với proxy/TLS giả trong process + 3 unit. Lint siết `tokio::net::{TcpStream,TcpSocket}::connect`, `UdpSocket::bind` (đối chứng 3/3). rustls nâng 0.23.46 do RUSTSEC-2026-0346…0349. `task` qua.
- [x] D2b — `HttpClient` HTTP/1.1 keep-alive (hyper conn), thay kết nối ở 270 s, tối đa 4 idle/host, `Limited` body → `Malformed`, timeout cả exchange, path origin-form chặt; không retry tự động. 5 test + 2 unit; đối chứng 2/2; `task` qua.
- [x] D3a — `TokenSource` (refresh qua `HttpTransport`, cache tới 60 s trước hạn, `invalidate` sau 401, header sensitive, secret `Zeroizing`), `classify_error` theo bảng DC5; 3 test kịch bản + 5 unit; đối chứng 2/2; `task` qua.
- [x] D3b — `GoogleDrive` cài `DriveChannel` (generateIds, multipart, resumable 308, Range, changes, list `q`, 401 → refresh + 1 retry, session chỉ trên `www.googleapis.com`, tên lạ → `.foreign`). Contract suite chạy qua emulator REST (chỉ trả trường `fields` yêu cầu), cả trang 1 mục; test bắt lỗi `from_str_radix` nhận `+`. Đối chứng 3/3; `task` qua.
- [x] D3c — `Uploader` resumable (get trước khi mở session, đồng bộ offset khi tiếp tục và sau lỗi, mở lại 1 lần khi session hết hạn, chặn stall/offset vô lý, `LocalIo`), `ChunkSizer` EWMA 1–16 MiB bội 256 KiB, `backoff` 2ⁿ s + jitter trần 64 s, timeout theo kích thước (DC4/DC6). 15 test (gồm DriveChannel kịch bản cho stall, offset vô lý, session mất giữa chừng, mất phản hồi chunk cuối) + 2 unit; đối chứng 3/3; `task` qua.
- [x] K3 — Checkpoint Sprint 2: `tools/check.sh checkpoint` qua (57 s; gitleaks toàn lịch sử, property 10000, build chéo Windows, 49 controls; C14 Android SKIP, chưa kiểm). Review `security-auditor`: 0 Critical/High; đã sửa M (403 lạ → `Forbidden` NeedsUser thay vì `IdBurned`), range tràn số/trần 16 MiB, kiểm `Content-Range` 206, id/digest của object vừa tạo, 308 báo nhận vượt số đã gửi, `Debug` của `HttpResponse`, `Host` từ chối IPv4, status line CONNECT; thêm test biến môi trường proxy bị bỏ qua. Đối chứng 3/3. Trade-off giữ: bản sao form body token không zeroize sau khi vào hyper (D6).
- [x] E1 — `cpfs-index` kiểu chuẩn (`EntryId`, `Seq`, `Mark`, `EntryState`, lịch sử, `Proposal`, `Event`, `RejectCode`) và `Canonical::apply` nguyên tử + `verify()`. Property `verify()` tìm ra 2 lỗi thật (thư mục còn con rời `Live`; dời thư mục vào con cháu) — đã sửa và ghim test; đối chứng 3/3; property 10000; `task` qua.
- [x] E2 — `sync-engine::arbitrate` (§5.1 sửa/xóa/purge, verdict, stale, batch_reject, bản conflict id tất định), V5 cả 6 thứ tự; đối chứng 3/3.
- [x] E3 — Move/name.lost/vòng/parent, create (gộp thư mục + alias, trùng hash, xếp hạng tên, `unseen`), khôi phục cha bị xóa (đổi tên nếu trùng), create dưới thư mục purged bị từ chối. 11 test luật.
- [x] E4 — Property 6 thứ tự đến (I3/I4b/I2 phía hub/I4a/I8), 10000 ca. **Mô hình tìm ra lỗi ADR-003 §5.1**: xóa đồng thời lên entry đã xóa bị bỏ qua → bản sửa thấp hơn làm file sống lại; đã sửa (ghi lại lệnh xóa đồng thời), sửa ADR-003, ghim test hồi quy. `task` qua.
- [x] E4b — Property tạo đồng thời (file/thư mục, gốc và trong thư mục, tên trùng khóa, nội dung trùng): tìm ra và sửa (1) bản sinh đôi đã bị đổi tên không được nối → thêm `concurrent_twin` theo tên gốc; (2) tên yêu cầu bị mất khi hub cấp tên conflict lúc tạo → `Accept.requested_name`, `History.created_as`. Hai ngoại lệ I4b được ghi (cách viết của entry gộp; entry giữ tên khi có gộp). 10000 ca qua.
- [x] E4c — Quyết định giữ ngoại lệ tên khi gộp (D64); mô hình thứ tự mở rộng sang thư mục lồng nhau; nhiều vòng do bộ mô phỏng R3 phủ (D63).
- [x] S1 — `index::Store` SQLite (rusqlite 0.40.2 bundled, không `cache`): schema v1 + migration chỉ đi tới (backup `VACUUM INTO`), từ chối schema mới hơn, WAL + `synchronous=FULL`, khóa một writer (`File::try_lock`), file 0600; `save` một transaction theo batch sự kiện, `load` → `Canonical::restore` + `verify`. 7 test gồm property mọi tiền tố lưu/nạp đúng; đối chứng 3/3; C8 bắt `foldhash` Zlib → tắt default features; `task` qua 19 s.
- [x] G1–G2 — `platform-adapters::guarded_fs` (Linux/Android, rustix `*at`): root allowlist + realpath + marker + kiểm danh tính trước mỗi ghi; đi path theo fd không theo symlink, chặn mount (st_dev + mount ID) và root lồng; ghi hai bước `stage`/`commit_*`, chỉ xóa inode của chính mình. Review đối kháng `security-auditor`: 1 High (rollback xóa bản lưu mới của người dùng) + 5 Medium + 4 Low — đã sửa hết trừ 4 đánh đổi ghi ở SPEC; 14 test gồm tái hiện từng phát hiện và bind mount qua `unshare`; đối chứng 5/5 + 4/4; lint siết `rustix::fs::{unlinkat, renameat, renameat_with}`.
- [x] G3a — Thùng rác freedesktop (home + `$topdir`, tên dài, trùng tên, untrash). Review đối kháng: 0 xóa/ghi đè; 1 Medium (thư mục chứa mount/root khác vào thùng rác → "Empty Trash" xóa file system lạ) + 6 Low đã sửa (không trả lỗi sau khi đã dời, errno không tự hết, siết quyền 0700, kiểm lại thùng rác, tên từ bản ghi, tên `..`), `$topdir` theo `statx`, `.Trash` kiểm trên fd + lùi về `.Trash-$uid`, birth time chống tái dùng inode. 10 test + 3 unit, probe namespace cho `$topdir` và mount trong thư mục; đối chứng 5/5; `task` qua.
- [x] G3b — Thùng rác app Android (D58); dự phòng Windows có sẵn; journal ý định riêng không làm, lý do ở D66.
- [x] F1 — `tools/fs-oracle` + gói thử Windows (D41): review `code-reviewer` 1 Critical (ghi ra ngoài `--dir` trên Windows qua `Path::join("x:y.txt")`) + 7 Required đã sửa; 8 test gồm đối chứng chấm điểm; tmpfs casefold 179 854 tên 0 vi phạm, casefold vẫn bỏ default-ignorable, đổi tên chỉ khác hoa/thường bằng `rename(2)` không có tác dụng. Gói chờ chủ dự án chạy.
- [x] R1/R1b — Phía thành viên thuần (`reconcile`, `on_accept`, `on_reject`, `unseen`, luật 10 phút), `index::Synced`; đối chứng 4/4 + 4/4.
- [x] R2 — `sim-harness` Ubuntu ↔ Windows: 8 kịch bản + property ngẫu nhiên 4×100 000 ca; tìm và sửa 4 lỗi engine (alias, đồng thời của chính máy, gộp trong batch, `unseen`) và 3 lỗi phía thành viên; đối chứng 9/9.
- [x] H0 — D42: depot trên Windows + Cloudflare Tunnel thay Google Drive; `drive-channel` → `channel` (giữ `net`, `pace`, thêm `ChannelError`), xóa client Google, FakeDrive, publish/upload kiểu Drive và spike Oracle/Drive (−6 488 dòng); floor guard theo được file đổi tên và crash → exit 2 (G31/G32); `cargo clean` giải phóng 10,6 GiB.
- [x] H1–H6 — Kênh depot (SPEC-channel): kiểu giao thức (`2821960`), trait + depot trong bộ nhớ + contract (`3d688db`), kho SQLite (`fc73805` deny đã duyệt, `1f9e560`), server + xác thực + client (`bcffef2`), review `security-auditor` 2 High + 6 Medium + Low đã sửa (`e719119`, trừ M6 → H7). Đường thật: máy công ty → proxy → Cloudflare quick tunnel (HTTP/2) → máy Windows: 200, kể cả bằng client Rust.
- [x] H7 — Depot ký phản hồi (M6 của review): khóa riêng của depot, client ghim qua `Verifier`; đối chứng 2/2.
- [ ] H8 — Depot thật trên Windows sau quick tunnel, từ máy công ty qua proxy. Lần 1 (2026-10-16): contract suite PASS (31,9 s), request nhỏ trung vị 494 ms, p95 722 ms; tải về dừng vì range 8 MiB quá timeout ở ~60 KiB/s. Lần 2 (range 1 MiB): request nhỏ trung vị 473 ms, p95 622 ms; 64 MiB lên 231,7 s (0,28 MiB/s), xuống 379,5 s (0,17 MiB/s, 106–300 KiB/s theo đoạn), đúng từng byte, đã dọn. Contract suite lần 2 fail đúng một kiểm tra mới (phiên khác byte cùng tên) vì depot đang chạy là bản trước `6696989`. Còn: chạy lại contract với `cpfs-depot-test.zip` mới; tìm nút thắt tốc độ (uplink nhà, WARP, proxy hay quick tunnel).
- [x] R3 — sim-harness: mất index, hub khởi động lại, crash ngay sau thao tác depot, luật tên theo loại máy; tìm và sửa 3 lỗi khôi phục (D63) và lỗi tên không chứa được (D59). Lượt lớn 2000 ca mỗi bài qua.
- [x] S2 — Codec nhị phân có giới hạn cho `Proposal`/`Batch` (property round-trip, byte ngẫu nhiên không panic); migration v2 (expand-only, backup `VACUUM INTO`): `synced` (lớp b), `file_ids`, `outbox` (byte đóng băng, giữ thứ tự), `cursors`, `intents`; `commit_member` một transaction cho sự kiện + lớp (b) + outbox + con trỏ; `load_member`; journal ý định. Ghi chú gốc của task: lớp (b) `local_files`, outbox (byte đóng băng, ID sinh sẵn, `UploadState`), `drive_state` (page token cùng transaction), journal ý định.

- [x] S3 — Codec segment log của hub (`CPS1`, seq ngầm theo vị trí, mã reject cố định) `9110c72`; schema 3: bảng `log`, `marks`, vị trí outbox `eff760a`; sửa vị trí outbox dùng lại + đổi chéo `file_ids` `279a03e`.
- [x] T1–T4 — `cpfs-transfer` (D43): vùng tên trên depot, niêm phong batch/segment (đọc trước domain chưa xác thực rồi `verify_object` kiểm lại), blob upload/download resume `7fa896c`; review `security-auditor` 0 Critical/High, sửa M1 (depot lùi offset → lặp vô hạn) + L `eab637c`, đối chứng bắt được.
- [x] R1/R2 (runtime) — `cpfs-core-runtime` hub loop + liên kết thành viên (D44) `3ab6224`; đối chứng 2/2.
- [x] R3a–R3c — GF7 liệt kê `780adf2`, GF8 thùng rác bản bị thay dưới tên thật `449cc3a`, `Disk`/`LinuxDisk` `fc5c4f8`, máy thành viên trên đĩa thật `26d1f94`, chuỗi đổi tên `d18de69`; review `code-reviewer` 1 Critical + 6 Important đã sửa `44a1b0a` (đối chứng C1, I1 bị bắt).
- [x] R4 — Vào fleet qua depot (trust list, keywrap item) `abf88ab`; test toàn tuyến qua server depot thật trên loopback `a7f5325` (0 lần 401/403).
- [x] R5 — Cấu hình + khởi động agent (D45) `1906877`; review `security-auditor` 1 High + 2 Medium + 4 Low đã sửa `e982563` (đối chứng H1, M1 bị bắt).
- [x] PERF P1 — 10 000 file 18 s → 2,74 s (index `last_by`, prepared statement, `last_by_of`) `41e7234`; P2 — file 512 MiB 3,95 s `26758bf`.
- [x] R6 — File mọi cỡ qua file nháp (GF9 `ee7c6b0`, `b7436e7`); luật 10 phút trình soạn thảo `c8b4aa3` (đối chứng bị bắt).
- [x] A1 — Binary `cpfs-agent` (Linux/Android) `94a3cf6` sau khi chủ dự án duyệt `deny.toml` (D48, `7705409`); bản Windows chờ `Disk` Windows (windows-probe).
- [x] S-OQ7 — Mô phỏng ngẫu nhiên với runtime thật (`sim-harness::runtime`) `1ca3384`; floor-guard che token chỉ gồm chữ `8e8c74b` (D48).
- [x] R7a — Heartbeat + thu hồi + xoay khóa (D46) `7754479`; review `security-auditor` 2 High + 1 Medium + Low đã sửa `7bd6d87`, `72318da` (đối chứng bị bắt).
- [x] R7b — Dọn blob đã bị thay trên depot sau 24 h (D47) `855461b`; transfer lớn tiếp tục giữa các vòng `6e42806`.
- [x] R7c — Đổi tên vòng (a↔b, vòng 3) ở hub (D49 `d661514`, sửa sau code review `8f7a0f2`: cờ `forced`, migration 5, property thứ tự cho batch đổi tên); transfer lớn qua restart tiến trình (D50 `47d3e9b`, sửa sau review bảo mật `6696989`); mô phỏng 3 máy × 48 bước tìm và sửa 2 lỗi member (`edfda7d`).
- [x] W1 — Lớp path và `Disk` Windows theo D51 (`2a53dcc`, bảng lint D52 `95bf542`), review bảo mật 0 Critical/High đã sửa; test trên máy chủ dự án lần 1: 11/15 qua, 4 fail ở hàm `cmd` của test (sửa `6563f43`, chờ chạy lại).
- [x] P1 — **Chạy thử đồng bộ thật Ubuntu ↔ Windows (2026-10-16)**, thư mục thử, file giả, depot trên Windows sau quick tunnel, agent Ubuntu qua proxy công ty, agent Windows qua loopback. Chủ dự án xác nhận "ok hết":
  - Windows → Ubuntu: tạo thư mục, tạo file, copy, sửa, xóa;
  - Ubuntu → Windows: tạo file 3 MB, sửa, đổi tên, xóa thư mục (vào `.cpfs-trash`);
  - 0 finding.
  - Lỗi quy trình của agent: cấu hình pilot Ubuntu trỏ `home_trash` vào thùng rác thật, và dùng `gio trash` để giả lập xóa. Kết quả là 3 mục giả vào thùng rác thật (chủ dự án tự dọn). Đã đổi sang `~/cpfs-pilot/Trash`.

Các lát dọc tiếp theo được ghi ở `tasks/plan.md` và sẽ có task chi tiết trước khi code.

- [x] S2 — Share, khóa fleet, List, duyệt kiểu Explorer: `ee477f9` (S2a), `a660df5` (S2b), `5b4fe3b` (S2c), `19034a5` (S2d). Review `code-reviewer`: REQUEST CHANGES, sửa hết trong `b5b5e25`.
- [x] S3 — Thao tác từ xa (tải về, tải lên, tạo thư mục, đổi tên, xóa vào thùng rác, nhật ký): `b5b5e25`. Review `security-auditor` bắt buộc (ADR-010): F1–F8, sửa hết trong `b6be1cc` (D56).
- [x] S4 — Nhiều thư mục đồng bộ chọn từ giao diện (CreateItem, Attach, member/hub theo item): `b6be1cc`.
- [x] T-Android — Thùng rác app (liệt kê, khôi phục, xóa hẳn, tự xóa sau 30 ngày) và "Tải về" trong app (D58) `c5ed271`; review `security-auditor` 0 Critical, 1 High, 2 Medium, 8 Low, đã sửa hết.
- [x] A-Android — App Android (D57): `core-ffi` JNI + vỏ Kotlin `WebView` `5f5b783`; sửa sau khi chạy trên emulator (đánh dấu thư mục khi lưu, thùng rác trên FUSE) `32b81c7`. Chưa chạy trên CPH2743.

## Ghi chú phiên

### Session note — 2026-10-16 (chiều) — đổi tên vòng, restart, mô phỏng sâu, review, H8, Windows

- **Xong:**
  - D49: đổi tên vòng ở hub.
  - D50: file nháp và phiên upload qua restart; depot trả lại phiên, bỏ phiên cũ cùng tên, bỏ phiên lâu nhất khi đủ 16.
  - Sửa 2 lỗi member mà mô phỏng 3 máy tìm ra.
  - Runbook triển khai: `docs/runbook-trien-khai.md`.
  - Lock của depot trên Windows (lỗi 5) `3a8b387`.
  - Review bảo mật D50 (1 Medium + 3 Low + 2 Info) và code review D49 (2 Important + 1 Required + 3 Suggestion) đã sửa hết, trừ gợi ý cho thư mục chỉ còn tên bị bỏ qua (chỉ sửa chú thích).
  - D51 và `docs/discovery/04-windows-probe.md` từ kết quả Windows.
- **Verify:** `check.sh task` qua trước mỗi commit code. Riêng `539ac4f` (chỉ thêm runbook) bị commit khi lần chạy check lỗi C2/C5 do file test tạm của agent review: lỗi quy trình, đã báo chủ dự án. Mô phỏng: 40 000 ca 2 máy + 10 000 ca 3 máy × 48 bước qua (release). Order property batch đổi tên: 20 000 ca qua.
- **Còn mở:**
  - Test cho nhánh niêm phong lại khi epoch đổi (cần fleet riêng cho từng máy trong test).
  - Thư mục chỉ còn tên bị bỏ qua thì không xóa được (đã có từ trước, có báo).
  - H8 chiều tải về chậm.
  - `checkpoint` cuối phiên.


### Session note — 2026-10-16 (tiếp) — chủ dự án duyệt, binary agent, mô phỏng runtime thật

- **Duyệt (D48):** floor-guard (commit riêng `8e8c74b`, C1 chỉ báo `guard-changed` theo thiết kế), `deny.toml` bỏ `wrappers = []` của binary/cdylib + S-OQ7 (commit riêng `7705409`).
- **Xong:** binary `cpfs-agent` (`show-key` chỉ cần `state_dir`, `init-root`, `once`, `run`, `admit`, `revoke`), test với depot trong process; `sim-harness::runtime` (Member/Hub/Link thật trên đĩa giả, lỗi depot, crash), 5 000 + 3 000 trường hợp qua, đột biến C1 bị bắt.
- **Chờ chủ dự án:** H8 (depot thật trên Windows sau tunnel; agent báo trước khi gửi dữ liệu giả), gói thử Windows (để làm `Disk` Windows và bản Windows của agent).

### Session note — 2026-10-16 (Claude Code, tự chạy) — thu hồi, heartbeat, dọn depot

- **Xong:** R7a (heartbeat 6 h/72 h, thu hồi + xoay khóa, D46) và sửa 2 review bảo mật (counter head + epoch + mốc đồng hồ lưu bền; thu hồi theo thứ tự an toàn khi crash; máy vào sau xoay khóa đọc được nội dung cũ); R7b dọn blob cũ (D47); tiếp tục transfer lớn giữa các vòng.
- **Verify:** `check.sh task` qua trước mỗi commit; checkpoint qua và đã push `7bd6d87`; các ca đối chứng đột biến (H1, H2, bọc mọi epoch, heartbeat, khóa cho máy bị thu hồi, GC `blob_refs`, resume gửi/tải) đều bị bắt.
- **Sự cố:** một lần sửa tài liệu chạy hai lần (check fail giữa chừng) làm trùng mục R7b/D47 → đã gỡ `37b0b6e`. Từ đây sửa tài liệu chỉ sau khi check code qua, hoặc bằng thao tác không lặp.
- **Chờ chủ dự án:** như trước (`deny.toml` cho binary agent, floor-guard, S-OQ7, H8, gói Windows).

### Session note — 2026-10-15 (tiếp 2, Claude Code, tự chạy) — agent, hiệu năng, file lớn

- **Xong:** R5 agent (cấu hình, khóa thiết bị, kết nạp thủ công qua máy gốc, D45) + sửa review bảo mật (trust list lưu bền chống quay lui, khóa item không bao giờ sinh lần hai, quyền file khóa); PERF P1/P2 có số đo lặp (median/p95) bằng `examples/sync_probe.rs`; R6 file mọi cỡ (GF9 file nháp); luật 10 phút trình soạn thảo.
- **Verify:** `check.sh task` qua trước mỗi commit; `check.sh checkpoint` qua (lần đầu fail C14 vì example chỉ chạy Linux → đã sửa `7542564`); đã push `7542564`. Đối chứng đột biến: H1, M1, luật 10 phút đều bị bắt.
- **Tiếp theo:** A1 khi `deny.toml` được duyệt; R7 (heartbeat + thu hồi, dọn depot).
- **Rủi ro mở:** chưa có thu hồi thiết bị (mất máy thì chưa loại được khỏi fleet); depot không bao giờ xóa blob cũ (dung lượng tăng theo số lần sửa); tải lớn bị ngắt phải tải lại từ đầu sau restart.

### Session note — 2026-10-15 (tiếp, Claude Code, tự chạy theo yêu cầu "làm tiếp liên tục") — transfer, runtime, đồng bộ end-to-end trên Linux

- **Xong:** S3, T1–T4, R1/R2 runtime, R3a–R3c, R4 (xem danh sách task). Hai máy đồng bộ thư mục tạm thật qua server depot thật trên loopback; kịch bản: tạo (tên tiếng Việt), sửa kiểu trình soạn thảo, đổi tên, chuỗi đổi tên, xóa file/thư mục, sửa đồng thời, sửa vs xóa, cùng tên mới, vòng lỗi, restart, thư mục không đọc được, thư mục tạo lại.
- **Review:** `security-auditor` cho transfer (1 Medium sửa), `code-reviewer` cho member engine (1 Critical + 6 Important sửa). Lỗi thật do test tìm ra: vị trí outbox dùng lại (đề xuất mới không bao giờ được gửi), đổi chéo `file_ids` vi phạm UNIQUE, trình soạn thảo lưu qua rename bị coi là xóa + tạo.
- **Verify:** `tools/check.sh task` qua trước mỗi commit; `check.sh checkpoint` qua 2 lần (đã push `d7c3772`, lần này push sau ghi chú); end-to-end 10/10 lần chạy liên tiếp.
- **Sự cố đã xử lý:** một lần commit trước khi check pass (C2 format) → đã format và amend commit local chưa push; một lần thay chuỗi Python với khoảng cắt rỗng làm hỏng file test → khôi phục chính xác bằng cách bỏ chuỗi chèn. Từ đó chỉ commit khi `rc=0` thật.
- **Tiếp theo:** cấu hình/khởi động agent trong `core-runtime` (đọc config, khóa thiết bị, vòng lặp), rồi `agent-desktop` khi `deny.toml` được duyệt; R5.
- **Rủi ro mở:** phía Windows chưa có `Disk` (chờ `windows-probe`); file > 256 MiB chưa sync; đổi chéo tên ra tên conflict; G30 flaky 0,2% (đề xuất sửa guard trong pending-owner).
- **Chờ chủ dự án:** xem `tasks/pending-owner.md` mục "Cần chủ dự án duyệt" (floor-guard che token chỉ gồm chữ, S-OQ7, `deny.toml` cho binary, H8), chạy gói Windows.

### Session note — 2026-10-15 (tiếp) — D42: bỏ Google Drive, chọn depot trên Windows

- Gói Google 5 TB của D13 không còn; chủ dự án xem các phương án (B2, R2, Hetzner, Google One, Oracle, kho miễn phí) và chọn **máy Windows ở nhà + Cloudflare Tunnel** (D42, ADR-009). Chủ dự án duyệt 3 cờ floor guard của việc dọn (xóa test Google, dời ngoại lệ mạng sang `crates/channel/src/net/**`, sửa guard).
- **Commit:** `c38fe97` (guard theo file đổi tên, crash → exit 2), `a5e646b` (dọn + đổi tên + D42/ADR-009/SPEC-channel). Đã push.
- **Verify:** `check.sh checkpoint` qua; `task` từ build sạch 47 s; selftest 51/51; `target/` 9,3 GB → 2,6–3,5 GB sau `cargo clean`.
- **Tiếp theo:** H1 kiểu giao thức → H2 depot trong bộ nhớ + contract → H3/H4 server depot (cần lát Windows của `platform-adapters` để chạy thật trên Windows) → H5 client → H6 review + thử qua quick tunnel.
- **Chờ chủ dự án:** chạy `cloudflared tunnel --hello-world` trên Windows để thử đường đi từ máy công ty; tài khoản Cloudflare, tên miền (tùy chọn); gói thử Windows (D30).

### Session note — 2026-10-15 (tiếp, Claude Code) — fs-oracle, phía thành viên, sim-harness

- **Xong:** F1 fs-oracle + gói Windows (D41, `faf7910`); R1 `2fe7103`, R1b `eed2011`; sửa engine do sim tìm ra `40541d6`; R2 sim-harness `9420755`. Đã push GitHub (`9420755`).
- **Verify:** `tools/check.sh checkpoint` qua (gồm C13 property 10000, C14 Windows, C15 49/49; C14 Android SKIP); `task` 35–60 s; coverage dòng thay đổi 94%; property sim 4×100 000 ca; đối chứng: member 8/8, sim+engine 9/9, oracle 2 control thành test.
- **File chính:** `tools/fs-oracle/**`, `tools/windows-bundle/**`, `tools/build-windows-bundle.sh`, `tools/platform-env.sh` (shim libgcc_eh), `tools/check.sh` (bước fs-oracle), `crates/path-model/tests/fixtures/{names.txt,fs-equivalence/}`, `crates/index/src/local.rs`, `crates/sync-engine/src/{member.rs,arbitrate.rs}`, `crates/sim-harness/**`, SPEC-path-model, SPEC-sync-engine (SE4, SE5), ADR-003 §5.2, DECISIONS D41.
- **Tiếp theo:** R3 (Drive giả + crash + offline trong sim, I3/I7/I8 ngẫu nhiên), rồi S2 lưu lớp (b)/outbox/journal vào SQLite, G3b journal ý định (gồm dời tạm `.cpfs-tmp-*` mà sim cần), rồi lát Windows của platform-adapters và scanner/transfer/runtime cho demo Ubuntu ↔ Windows (D36).
- **Rủi ro mở:** kết quả NTFS chưa có (chờ gói thử); Android chưa mô hình hóa trong sim; oracle chưa đo rename không ghi đè trên Windows (`MoveFileExW`).
- **Chờ chủ dự án:** chạy gói Windows; chọn chỗ chứa Drive (tài khoản hết bộ nhớ); OAuth client (D32).

### Session note — 2026-10-15 (tiếp) — Sprint 2 đóng, Sprint 3 mở bằng lõi phân xử (D28, D29)

- **Quyền mới:** chủ dự án cho phép commit local (D28); push vẫn chưa. Working tree cũ được tách thành 8 commit nguyên tử, mỗi commit có code được build/clippy/test trong worktree tạm; gitleaks sạch. `docs/references/Ticket System.html` không thuộc dự án, để ngoài.
- **Sprint 2 xong:** D3b `GoogleDrive` REST + emulator (contract suite qua lớp REST), D3c `Uploader` resumable + backoff, checkpoint qua (C14 Android chưa kiểm). Review `security-auditor`: sửa 403 lạ → `Forbidden`, range/Content-Range, id/digest object vừa tạo, 308 vượt số đã gửi, `Debug` HttpResponse; thêm test biến môi trường proxy.
- **Sprint 3 theo D29:** `cpfs-index` kiểu chuẩn + `Canonical::apply`/`verify` (property tìm 2 lỗi: thư mục còn con rời Live, vòng thư mục). `cpfs-sync-engine::arbitrate` theo ADR-003 §5. Mô hình thứ tự đến (Q9) tìm ra **lỗi ADR-003 §5.1** (xóa đồng thời lên entry đã xóa bị bỏ qua → file sống lại) và hai lỗi tạo đồng thời; đã sửa, sửa ADR-003, ghi hai ngoại lệ I4b.
- **Verify:** mỗi commit `tools/check.sh task` qua (13–34 s); property 10000 ca cho index/engine; coverage dòng thay đổi 96%.
- **Commit trong phiên:** `7c0d8f2`…`6fbf978` (tách), `7fe877a`, `f93f019`, `53ca1cf`, `2215b07`, `186c4b2`, `5eeb61c`.
- **Tiếp theo:** E4c (ưu tiên nhóm gộp, mô hình nhiều vòng/thư mục lồng) hoặc chuyển sang lưu SQLite cho `index` (rusqlite bundled, ADR-008) và phía thành viên (lớp b, đối chiếu đĩa); sau đó `platform-adapters` (guarded FS, trash).
- **Chờ chủ dự án:** như `tasks/pending-owner.md` (push/remote, Drive thật + 3 điểm emulator chưa kiểm, thiết bị, deploy).

### Session note — 2026-10-15 — Sprint 2: C4 đóng, drive-channel D1a xong (Claude Code tiếp quản từ Codex)

- **Kiểm tiến độ:** HEAD vẫn `92f5f8e`, mọi thay đổi chưa commit như phiên trước. `cargo test` và `tools/check.sh task` qua trước khi sửa gì (25 s, 49/49 controls). C4 đã có sửa lỗi revoked/duplicate head ghi ở phiên trước.
- **C4:** chạy `security-auditor` (chỉ đưa artifact + hợp đồng): 0 Critical/High; M1 restore nhận list rollback, L1 signer ký list phá chuỗi, L2/L3 admission/joiner chưa kiểm theo trust state. Đã sửa: `TrustFloor` + `restore(list, head?, floor)`, head khôi phục cần tươi lại, `sign_trust_list(root, &prior, members)` chạy thử `apply`, `sign_raw_trust_list` chỉ sau feature `testing`, `verify_admission(vouch, join, &TrustState, clock)`, `confirm_admitted`, `InviteSession::restore(bootstrap, vouch)`. Đối chứng: tắt từng kiểm floor/dry-run/known đều làm test fail. M2 (revoked anchor) và ledger bền ghi ở pending-owner.
- **drive-channel:** D27 (HTTP stack), `SPEC-drive-channel.md`, crate `cpfs-drive-channel`: `model.rs` (kiểu parse, `DriveError` theo ADR-004 §11), trait async `DriveChannel`, `FakeDrive` (feature `fake`), `tests/contract.rs` 9 test + 5 unit. Đối chứng 3 lỗi cố ý trong bản giả đều bị suite bắt. ADR-004 §10 đổi sang giữ mọi `trust_list`.
- **Verify:** `tools/check.sh task` exit 0, 26–34 s; C6 93% dòng thay đổi; cargo deny qua; floor-guard sạch.
- **File thay đổi:** `Cargo.toml`, `Cargo.lock`, `crates/clippy.toml`, `CONSTRAINTS.md` §3.1 (siết), `crates/drive-channel/**`, `crates/identity-crypto/{Cargo.toml,src/lib.rs,src/trust.rs,src/admission.rs,tests/trust.rs,tests/pairing.rs}`, `SPEC-drive-channel.md`, `SPEC-identity-crypto.md`, `SPEC.md`, `DECISIONS…` (D27, sửa bảng, lịch sử D26–D27), ADR-004 §10, `docs/dependencies.md`, `tasks/*`.
- **Cùng phiên, làm tiếp:** D1b `publish_small` (duyệt 259 chuỗi lỗi, thêm `Misplaced`); D2a tunnel CONNECT + rustls, siết lint `tokio::net` (đối chứng 3/3), nâng rustls 0.23.46 vì RUSTSEC-2026-0346…0349 do C7 bắt; D2b `HttpClient` keep-alive, thay kết nối ở 270 s; D3a OAuth `TokenSource` + `classify_error`. Mỗi bước `task` qua (26–34 s), floor guard sạch, coverage dòng thay đổi 94%.
- **Tiếp theo:** D3b client REST + server Drive giả, D3c resumable/backoff, rồi checkpoint Sprint 2 và review bảo mật drive-channel. Không gọi Google API thật; máy này không có Docker nên Squid/strace (SPEC §6.4) chưa chạy, dùng proxy CONNECT cục bộ trong test.
- **Chờ chủ dự án:** như `tasks/pending-owner.md` (commit/push, Drive thật, thiết bị, deploy).

### Session note — 2026-10-09 — D25: triển khai liên tục các Sprint

- Theo yêu cầu mới nhất, thực hiện Sprint 0–8 không dừng gate tài liệu hay hỏi từng quyết định. Câu hỏi/kiểm chứng ngoài quyền ghi ở `tasks/pending-owner.md` và gom cuối Sprint 8. Không commit/push, API Google thật, máy khác, dữ liệu thật hay deploy.
- Core-types K1 đã qua checkpoint native và cross check thuần Windows/Android; review test-engineer đã sửa PeerWallTime raw getter, property calendar false-negative và test hasher bytes. Trybuild có đối chứng diagnostic sai bị bắt.
- C8 phát hiện cargo-deny mặc định không kiểm license dev-only: bật include-dev, fixture dependency nằm ngoài workspace roots; C15 49/49, không nới allowlist.
- Path P1 task qua. P2a key Unicode và `.cpfs` giả dạng qua task. P2b 6056 fixture Python độc lập khớp; đo fingerprint toàn bộ Unicode trước khi đóng băng golden. P3 đang kiểm target profiles; chưa coi P2b/P3 hoàn tất trước full task.
- Tiếp theo: hoàn thiện path, Drive/crypto, SQLite/guarded FS, engine/sim, scanner/transfer/runtime, desktop/Android, packaging và benchmark. Không coi native cross check là oracle thiết bị hay chứng minh runtime đã dùng được.

### Tiến độ tiếp nối — 2026-10-09 — Sprint1 qua, Sprint2 đang làm

- Path checkpoint native đã qua property10000/golden/Python/compiler và49controls. Test-engineer tái hiện 3 lỗi conflict/dot namespace; regressions fail trước sửa và suite qua sau sửa. Oracle NTFS/ColorOS vẫn chưa kiểm chứng.
- Identity-crypto C1–C3 checkpoint native qua (target/crypto-intermediate-checkpoint.log); changed-line coverage91%. Security-auditor standalone flip/truncate/context/re-sign probes qua; caller phải resolve issuer từ hub config đã xác thực, giữ original Blob Domain trong manifest, quarantine không được publish trên lỗi.
- Pairing invitation/join/vouch/restore session unit qua; trust list/heartbeat/hub policy unit qua. Regression mới bắt mất revoked record và duplicate head: đang sửa và task chạy; chưa mark C4 hoàn tất trước durable root admission ở index/runtime.
- Wire revisionD26 CPF2/CPB2/CPW2 đã ghi trước interoperability, v1 chưa phát hành bị từ chối. Không hạ license allowlist. UniFFI MPL và notify CC0 ngoài allowlist đang xem phương án JNI/polling khi tới Android/scanner.
- Tiếp theo: crypto C4 task/review/cross checks; Drive offline fake + Google client implementation qua proxy/local HTTP tests; SQLite và guarded FS. Không dừng gate/câu hỏi; cần triển khai tiếp toàn bộ Sprint2–8, không kết thúc chỉ ở foundation.


### Session note — 2026-10-09 — Phase 3: bootstrap qua, đang triển khai core-types

- **Quyền / hướng đi:** tiếp tục theo D22. Cài native bootstrap đã được cấp quyền và hoàn thành; không cần hỏi lại các lựa chọn kỹ thuật. Chưa commit/push, Google API, dữ liệu thật hay máy khác.
- **Môi trường:** Rust 1.99.0, cargo-deny 0.20.2, cargo-llvm-cov 0.9.1, diff-cover 10.6.0 đã chạy được. Venv cũ được giữ ở `/tmp/cpfs-migrated-venv.hlZGIv/venv`. Rust std cho Windows GNU/Android ARM64 đã tải; SDK/NDK/cargo-ndk và môi trường chạy Windows/ColorOS vẫn chưa có.
- **Verify bootstrap:** C15 47/47 ca dương/âm, 0 log chứa token giả. `tools/check.sh task` qua trong 15.406 s trước khi có workspace.
- **Đã làm:** `tasks/plan.md` có lát nền tảng N1–K2 và thứ tự các lát đồng bộ tiếp theo. Tạo workspace Rust 2024 kế thừa lint, core-types không có dependency thường. N1/N2 đã qua `fast` và `task`: vai trò D3 đúng mọi cặp, ID canonical và fixture Python độc lập, coverage phần thay đổi 100%. C15 tiếp tục qua.
- **Đang làm:** N3. Numeric clock và lịch đã qua unit/property; 3035 fixture Python khớp. Kiểm hợp đồng kiểu bằng trybuild đang dựng snapshot chẩn đoán. N3 chưa coi xong cho tới khi `task` và compiler contracts qua.
- **Bằng chứng công cụ:** rustdoc stable 1.99.0 vẫn exit 0 với `compile_fail,E0000` dù compiler thật trả E0369; vì vậy dùng trybuild so `.stderr`, kèm ca hợp lệ, thay vì dựa vào annotation mã lỗi của rustdoc.
- **Rủi ro / việc tiếp:** hoàn thiện FakeClock, lỗi và redaction, K1 review test-engineer rồi path-model. Cross `cargo check` cho crate thuần không chứng minh hành vi NTFS/ColorOS hay Android packaging. Không coi app đã chạy đồng bộ cho tới khi có demo end-to-end và số đo.
- **Phê duyệt đang chờ:** chưa có hành động cần duyệt cho lát core cục bộ. Các quyền Google API thật/thiết bị/dữ liệu thật/deploy/commit/push vẫn chưa cấp.

### Session note — 2026-10-09 — Phase 1, P1.6: chủ dự án ủy quyền tự quyết kỹ thuật

- **Yêu cầu / quyết định:** chủ dự án không muốn tiếp tục duyệt từng chi tiết quy trình, yêu cầu agent tự chọn phương án phù hợp cho ứng dụng cá nhân, ưu tiên hoạt động đúng và hiệu năng. Ghi quyền này thành **D22**; **D23** chốt bỏ mutation testing, review nguồn/chủ sở hữu dependency khi thêm/nâng, giữ các kiểm tra và ngưỡng hiện có. Các cổng tài liệu/kế hoạch được agent tự kiểm thay vì hỏi lại từng mục; các quyền thao tác chưa được cấp vẫn cần xác nhận.
- **Đã làm:**
  - Đồng bộ D22–D23 vào `CLAUDE.md`, `CONSTRAINTS.md`, `SPEC.md` và ADR-005. Không tiếp tục phỏng vấn D18 hay kiểm chủ sở hữu crate.
  - Thêm `PERF.md`: đo quét, sync file nhỏ, truyền file lớn, resume, RAM/CPU trên dữ liệu giả trước khi tối ưu. Chưa có baseline code sản phẩm.
  - Khôi phục bit thực thi của `tools/check.sh`, `tools/selftest-constraints.sh` và hai script spike. Hai thay đổi mode của spike ngoài danh sách migration đã hết; `docs/references/` chưa track vẫn giữ nguyên.
  - C15 kiểm tra công cụ cần thiết trước khi dựng workspace demo; thiếu công cụ thì exit 2 rõ ràng, không chạy ca đối chứng với môi trường thiếu và không coi là pass.
  - Chuẩn bị `tools/bootstrap-dev.sh`: mặc định chỉ in kế hoạch; `--install` cài Rust 1.99.0, rustfmt/clippy/llvm-tools, cargo-deny 0.20.2, cargo-llvm-cov 0.9.1 và diff-cover 10.6.0. Dùng proxy cấu hình sẵn, giữ venv cũ trong `/tmp`, không sửa startup shell. Chưa cài đặt.
- **Verify:** `bash -n tools/bootstrap-dev.sh tools/selftest-constraints.sh` qua; `tools/bootstrap-dev.sh --plan` qua; `tools/check.sh fast` exit 0, C10 và C1 qua. `tools/check.sh task` exit 1 tại C15: thiếu cargo, cargo-deny, cargo-llvm-cov, rustfmt và diff-cover có thể thực thi. Chưa xác nhận task qua toàn bộ kiểm tra. URL manifest Rust 1.99.0 trên static.rust-lang.org trả HTTP 200 qua proxy; cc/make/pkg-config đã có trên máy Fedora 44.
- **File thay đổi / working tree:** D22–D23 và các tài liệu trên; `tools/selftest-constraints.sh`, quyền thực thi của script, `tools/bootstrap-dev.sh`, `PERF.md`, ghi chú này. Chưa commit/push; HEAD vẫn `92f5f8e`. Không gọi Google API hay chạy trên máy khác, không đụng dữ liệu thật.
- **Task kế tiếp:** cài bộ công cụ kiểm native bằng script đã chuẩn bị sau khi được cấp quyền cài đặt; chạy đủ C15; tiếp tục tự rà spec/ADR, viết spec theo lát cần dùng, lập kế hoạch lát đồng bộ chạy được trước khi tối ưu bằng benchmark.
- **Phê duyệt còn cần:** chạy `tools/bootstrap-dev.sh --install`, vì prompt tiếp quản yêu cầu hỏi trước khi cài và việc ghi vào `~/.cargo` / `~/.rustup` nằm ngoài workspace được phép. Các lựa chọn kỹ thuật/quy trình còn lại được agent xử lý theo D22, không hỏi lại hàng loạt.

### Session note — 2026-10-09 — Phase 1, P1.6: Q4 đã trả lời, chờ xác nhận D18

- **Quyết định trong phiên:** chủ dự án trả lời Q4 là "tạm chạy tay". Ghi thành **D21**: tạm chưa có CI tự động; chạy tay `tools/check.sh checkpoint` trên máy tiếp quản ở mỗi checkpoint của Phase 2 và 3, khi môi trường đủ công cụ. D11 giữ nguyên. Q1–Q4 đã có câu trả lời; chưa coi CONSTRAINTS hay các spec được duyệt toàn bộ.
- **File đã sửa** (chưa commit): `DECISIONS-cross-platform-file-sharing.md` thêm D21 và dòng lịch sử; `CONSTRAINTS.md` cập nhật trạng thái Q4 và nơi chạy checkpoint; `SPEC.md` đồng bộ phần CI ở §6.5, §6.8 và §9 theo D21; `tasks/todo.md` thêm ghi chú phiên này.
- **Verify:** `bash tools/check.sh task` → exit 1: C10 qua, C1 `floor-guard: clean`; C15 bị chặn vì `tools/selftest-constraints.sh` không có bit thực thi. Các kiểm Rust và Android SKIP do chưa có workspace / dự án Android. Chưa xác nhận task qua kiểm tra; chưa chạy giai đoạn checkpoint.
- **Working tree:** HEAD vẫn `92f5f8e`; các thay đổi chưa commit từ trước còn nguyên. Không cài đặt, sửa quyền script, viết code sản phẩm, commit/push, gọi Google API hay chạy trên máy khác.
- **Task kế tiếp:** mục 6, bước 2 của migration — xác nhận D18 nghĩa là không dùng mutation testing, kể cả chỉ đo; phỏng đoán đúng. Sau đó chốt cách kiểm chủ sở hữu crate đã bị sót ở P1.6.
- **Đang chờ chủ dự án:** xác nhận D18; các mục migration §6 từ bước 3 trở đi. Các vấn đề môi trường vẫn còn như ghi chú kiểm môi trường; việc khôi phục quyền thực thi, dựng lại venv và cài/chỉnh công cụ chưa được cho phép.

### Session note — 2026-10-09 — Phase 1, P1.6: Q3 đã trả lời, chờ Q4

- **Quyết định trong phiên:** chủ dự án trả lời Q3 là "90". Ghi thành **D20**: ngân sách `tools/check.sh task` tối đa 90 giây, gồm C15 khi phải chạy. Không coi câu trả lời này là duyệt toàn bộ CONSTRAINTS.
- **File đã sửa** (chưa commit): `DECISIONS-cross-platform-file-sharing.md` thêm D20 và dòng lịch sử; `CONSTRAINTS.md` cập nhật phần đầu, ngân sách ở §4 và trạng thái Q3 ở §9; `tasks/todo.md` thêm ghi chú phiên này.
- **Verify:** `bash tools/check.sh task` → exit 1: C10 qua, C1 `floor-guard: clean`; C15 bị chặn vì `tools/selftest-constraints.sh` không có bit thực thi. Các kiểm Rust và Android SKIP theo trạng thái chưa có workspace / dự án Android. Chưa đo được thời gian chạy đầy đủ hay xác nhận task qua kiểm tra.
- **Working tree:** HEAD vẫn `92f5f8e`; các thay đổi chưa commit từ trước còn nguyên. Không cài đặt, sửa quyền script, viết code sản phẩm, commit/push, gọi Google API hay chạy trên máy khác.
- **Task kế tiếp:** Q4 — nơi chạy CI; phỏng đoán chưa có CI, chạy tay `tools/check.sh checkpoint` trên máy mới sau khi môi trường đủ công cụ.
- **Đang chờ chủ dự án:** Q4; sau đó các mục còn lại theo migration §6, bắt đầu bằng xác nhận cách hiểu D18. Các vấn đề môi trường đã ghi ở phiên trước vẫn chưa được xử lý; việc khôi phục quyền thực thi, dựng lại venv và cài/chỉnh công cụ chưa được cho phép.

### Session note — 2026-10-09 — Phase 1, P1.6: đã có skill/persona, kiểm môi trường và chờ Q3

- **Yêu cầu:** chủ dự án nói "tiếp tục đi" sau khi trả lời Q2 là "a". Tiếp tục kiểm tra tiếp quản và P1.6; D19 giữ nguyên, Q3 và Q4 chưa có câu trả lời. Chưa chuyển phase hay coi bản nháp đã được duyệt.
- **Skill/persona:** đã nạp `using-agent-skills` và `context-engineering`; đọc thêm `constraint-driven-development` và `interview-me` để tiếp tục các câu hỏi P1.6. Plugin `agent-skills` 0.6.12 hiện có trong danh mục skill của phiên, tại `/home/tun/.codex/plugins/cache/agent-skills/agent-skills/0.6.12/`; manifest marketplace ghi `addy-agent-skills`. Đã xác nhận đủ ba file persona `code-reviewer`, `security-auditor`, `test-engineer` của chính plugin này. Bản bàn giao dùng plugin 0.6.11.
- **File đã sửa** (chưa commit): `CLAUDE.md` cập nhật vị trí và cách nạp skill/persona trên máy mới; `tasks/todo.md` thêm ghi chú phiên này. Không sửa code sản phẩm, các script kiểm hay quyền thực thi.
- **Môi trường đo bằng lệnh phiên bản / metadata phiên bản:**

  | Công cụ | Yêu cầu / bản bàn giao | Kết quả trên máy này |
  |---|---|---|
  | Claude Code / Codex CLI | Claude Code; dùng phiên Codex để tiếp quản | 2.1.295 / 0.162.0; lệnh phiên bản Codex có cảnh báo không tạo được PATH aliases trên filesystem chỉ đọc |
  | git | bất kỳ | 2.55.0 |
  | Node.js | v22 | 26.8.1, khác bản bàn giao |
  | Python + venv | 3.10+ | 3.14.6, import `venv` được |
  | Rust/rustup/Cargo, rustfmt, clippy, llvm-tools | Rust 1.99.0 và các component | Không tìm thấy Rust/rustup/Cargo trên PATH, kể cả sau khi thêm `~/.cargo/bin`; chưa kiểm được component |
  | cargo-deny | 0.20.2 | Không tìm thấy binary trên PATH |
  | cargo-llvm-cov | 0.9.1 | Không tìm thấy binary trên PATH |
  | diff-cover | 10.6.0 trong `tools/.venv` | Metadata ghi 10.6.0; script mode `664`, shebang còn trỏ tới `/root/ecaep/cross-platform-file-sharing/tools/.venv/bin/python3` của host cũ; chưa chạy được. Không có lệnh global trên PATH |
  | gitleaks | 8.30.1 | 8.30.0, khác bản bàn giao |
  | Docker | bất kỳ | Không tìm thấy lệnh trên PATH |
  | JDK | ≥ 17 | OpenJDK 25.0.4 |
  | Android SDK / NDK | SDK 36 / r28c | Không có `adb` hay `sdkmanager` trên PATH; không tìm thấy metadata SDK/NDK tại các biến môi trường và vị trí thường dùng đã kiểm |
  | cargo-ndk | 4.1.2 | Không tìm thấy binary trên PATH |

- **Verify:**
  - `tools/check.sh task` → exit 126: `tools/check.sh` vẫn mode `664`, không có bit thực thi.
  - `bash tools/check.sh task` → exit 1: C10 qua; C1 `floor-guard: clean`; C15 bị chặn vì `tools/selftest-constraints.sh` cũng mode `664`. C2–C9, C13–C14 SKIP do chưa có workspace; C11–C12 SKIP do chưa có dự án Android.
  - Chưa có kết quả 47/47 ca đối chứng hay thời gian chạy đầy đủ trên máy mới. Không coi task đã qua kiểm tra theo D19.
- **Working tree:** HEAD vẫn `92f5f8e`. Hai file spike mất bit thực thi và thư mục `docs/references/` ngoài migration §2.2 đã báo ở phiên trước, chưa sửa. Không commit/push, cài đặt, gọi Google API hay chạy trên máy khác.
- **Task kế tiếp:** hỏi Q3 (ngân sách thời gian `tools/check.sh task`, phỏng đoán 90 s), rồi Q4. Việc khôi phục quyền thực thi, dựng lại venv và cài/chỉnh công cụ cần được chủ dự án cho phép trước khi thực hiện trong phạm vi kiểm tra tiếp quản hiện tại.
- **Đang chờ chủ dự án:** Q3–Q4; sau đó các mục migration §6 theo thứ tự (xác nhận D18, kiểm chủ sở hữu crate, duyệt CONSTRAINTS và công cụ, G1.4, G1.5, 13 spec module còn lại, R8–R14, G1.2, phê duyệt phụ và commit). Các giới hạn thao tác môi trường từ prompt tiếp quản vẫn áp dụng.

### Session note — 2026-10-09 — Phase 1, P1.6: Q2 đã trả lời, tiếp quản còn bị chặn

- **Quyết định trong phiên:** chủ dự án trả lời Q2 là "a". Ghi thành **D19**: chặn mọi kiểm tra C1–C15; agent phải sửa cho qua trước khi được báo xong task hay commit. Q3 và Q4 chưa được trả lời; CONSTRAINTS vẫn là bản nháp.
- **File đã sửa** (chưa commit):
  - `DECISIONS-cross-platform-file-sharing.md`: thêm D19 và dòng lịch sử.
  - `CONSTRAINTS.md`: cập nhật trạng thái Q2 ở phần đầu, §2 và §9 theo D19.
  - `tasks/todo.md`: thêm ghi chú phiên này.
- **Tiếp quản:** đã đọc CLAUDE → toàn bộ MIGRATION-HANDOFF → DECISIONS → hai ghi chú phiên mới nhất → CONSTRAINTS; chạy `git status --short` và `git log --oneline -15`.
  - HEAD khớp `92f5f8e`. Ngoài danh sách migration §2.2 còn hai file spike mất bit thực thi (`100755` → `100644`): `spikes/android-probe/build.sh`, `spikes/relay-echo/make_cloud_init.sh`; và thư mục chưa track `docs/references/`. Đã báo chủ dự án; chưa sửa các mục này.
  - Registry local chưa có `agent-skills@addy-agent-skills` hay marketplace `addy-agent-skills`. Không tìm thấy `using-agent-skills` và `context-engineering`; các file persona cùng tên ở marketplace khác chưa được coi là bộ persona yêu cầu. Phần kiểm môi trường dừng theo migration §9.2; chưa cài gì.
- **Verify:**
  - `tools/check.sh task` → exit 126, script không có bit thực thi (mode `664`).
  - `bash tools/check.sh task` → exit 1: C10 qua, C1 `floor-guard: clean`; C15 không chạy được vì `tools/selftest-constraints.sh` cũng không có bit thực thi (mode `664`). C2–C9, C13–C14 SKIP do chưa có workspace; C11–C12 SKIP do chưa có dự án Android.
  - Không coi task đã qua kiểm tra; chưa sửa quyền script hay hạ bar.
- **Task kế tiếp:** hoàn tất điều kiện skill/persona và môi trường tiếp quản, khắc phục việc mất bit thực thi; sau đó hỏi Q3 rồi Q4, mỗi lần một câu qua `interview-me`.
- **Đang chờ chủ dự án:** Q3–Q4 và các mục còn lại theo migration §6; xác nhận cách hiểu D18 vẫn còn mở. Không viết code sản phẩm, commit/push, gọi Google API hay chạy trên máy khác.

### Session note — 2026-10-09 — Phase 1, P1.6: chuẩn bị chuyển máy

- **Yêu cầu:** chủ dự án chuyển dự án sang máy khác để làm tiếp phần implementation ở đó.
- **Đã làm** (vẫn **chưa commit**):
  - `MIGRATION-HANDOFF-cross-platform-file-sharing.md`: prompt nạp ngữ cảnh (mục 0); trạng thái các cổng; luồng làm việc; bản đồ tài liệu; việc chờ chủ dự án; bộ nhớ của agent cũ; cách thiết lập máy mới.
  - Gói chuyển `/root/ecaep/cpfs-migration-2026-10-09.tar.gz`, kèm file `.sha256`.
    - Gồm: repo đầy đủ, có `.git` và mọi file chưa commit; thư mục `claude-memory/` chứa 5 file bộ nhớ của agent.
    - Không gồm: các file bị gitignore (`target/`, `.venv/`, `__pycache__/`).
- **Phát hiện:** ADR-005 §1 hẹn chốt ở P1.6 cách kiểm chủ sở hữu crate (`cargo vet` hoặc tương đương), nhưng `CONSTRAINTS.md` chưa có mục này. Đã đưa vào danh sách việc chờ (mục 6, bước 3 của file migration).
- **Verify gói chuyển:** đã giải nén thử vào một thư mục trống.
  - `sha256sum -c` OK. HEAD là `92f5f8e`, `git fsck` sạch.
  - `git status`, diff của các file đã track và 22 file chưa track đều giống hệt repo gốc. Bit thực thi của `tools/*.sh` còn nguyên.
  - gitleaks (`dir` trên cả gói, `git` trên lịch sử) không thấy secret.
  - Trong bản giải nén: floor guard sạch, `tools/check.sh fast` exit 0.
- **Task kế tiếp:** trên máy mới, chạy prompt ở mục 0 của file migration, rồi hỏi lại Q2.
- **Đang chờ chủ dự án:** như mục 6 của file migration.

### Session note — 2026-10-05 — Phase 1, P1.6: Q1 đã trả lời, chờ Q2

- **Quyết định trong phiên:** chủ dự án trả lời Q1 là "a". Ghi thành **D18**: ép ranh giới kiến trúc (C9); không dùng mutation testing, kể cả ở dạng chỉ đo. Cách hiểu "không chọn (b)" chưa được xác nhận riêng.
- **Đã sửa** (vẫn **chưa commit**):
  - `DECISIONS-cross-platform-file-sharing.md`: thêm dòng D18 và một dòng lịch sử.
  - `CONSTRAINTS.md`: C9 bỏ dấu *(Q1)*; xóa số đo mutation; M3, M4 đổi thành M2, M3; Q1 ghi đã trả lời.
  - `SPEC.md` §2, §3, §6.1: bỏ đề xuất `cargo-mutants`.
  - `tools/check.sh`: bỏ dòng SKIP về mutation.
- **Verify:** `tools/check.sh task` exit 0 trong 44 s. Floor guard sạch; selftest 47/47 ca ra đúng kết quả.
- **Task kế tiếp:** Q2 (chặn hay cảnh báo), rồi Q3, Q4, mỗi lần một câu. Sau đó trình G1.
- **Đang chờ chủ dự án:** như ghi chú bên dưới, trừ Q1.

### Session note — 2026-10-02 (tối, UTC+7) — Phase 1, P1.6 chờ Q1 và G1

- **Trạng thái:** đã có `CONSTRAINTS.md` bản nháp cùng các công cụ kiểm. **Chưa commit.** Q1–Q4 đang dùng giá trị mặc định (CONSTRAINTS.md §9).
- **Phát hiện stack:**
  - Chưa có code sản phẩm. Chỉ có 4 crate spike và spike Gradle `android-probe`. Chưa có test, CI hay AGENTS.md.
  - Trên host `test`: có sẵn gitleaks 8.30.1; đã cài thêm cargo-deny 0.20.2, cargo-llvm-cov 0.9.1 (kèm llvm-tools) và diff-cover 10.6.0 (trong `tools/.venv`, đã gitignore).
  - rustc trên host `test` là 1.98.1. SPEC ghim 1.99.0, nên S0 sẽ cài bản đó.
- **Đã làm:**
  - `CONSTRAINTS.md`: Floor, C1–C15 kèm lệnh kiểm và thời điểm chạy, số đo M1–M4, Q1–Q4.
  - `tools/floor-guard.mjs`, chuyển thể từ bản tham chiếu của skill.
  - `tools/check.sh` với 3 giai đoạn `fast`, `task`, `checkpoint`.
  - `tools/selftest-constraints.sh`: 47 ca đối chứng dương và âm, chạy trên một workspace demo dựng tạm.
  - `deny.toml`, `crates/clippy.toml`, `.constraintsignore`.
  - Sửa `CLAUDE.md`: thêm dòng "Đọc CONSTRAINTS.md trước khi code, không hạ bar để cho pass", và sửa mục "Lệnh".
  - Sửa `SPEC.md` §4 (vị trí clippy.toml, kiểm tra chiều phụ thuộc).
- **Verify đã chạy:**
  - `tools/selftest-constraints.sh`: 47/47 ca ra đúng kết quả, 0 log chứa token giả, khoảng 38 s.
  - `tools/check.sh fast|task|checkpoint` trên repo thật: cả ba exit 0, lần lượt 2.3 s, 39.1 s (có C15, vì phần thay đổi có file policy) và 41.9 s. Các kiểm tra Rust và Android in `SKIP`, vì chưa có workspace hay `android/`.
  - `cargo deny` trên spike `rust-proxy-ws` (67 crate, tokio + rustls): advisories, bans, sources đều ok. License chỉ lỗi ở chính crate spike, vì nó không khai license; crate sản phẩm có `publish = false` nên không bị.
  - `gitleaks git --redact` trên cả lịch sử repo: sạch.
- **Phát hiện nhờ chạy thử, đã sửa:**
  - Khi có secret trong code, gitleaks che giá trị, nhưng clippy in lại nguyên dòng code chứa nó. Giờ C10 chạy trước tiên và dừng toàn bộ nếu fail; guard cũng che chuỗi dạng token trong báo cáo.
  - Mỗi lần gọi gitleaks tốn khoảng 0.7 s. Quét từng file chưa track làm `fast` mất 15 s; gom lại quét một lần còn 2.3 s.
  - `allow-unwrap-in-tests` không áp cho helper của integration test. Cách đúng: đặt `#![cfg(test)]` (đã thử).
  - Danh sách license rút về đúng cây dependency thật: bỏ 5 license không dùng, thêm CDLA-Permissive-2.0 của webpki-roots.
  - Guard từng báo nhầm khi siết ngưỡng 80 → 85, vì số trong `--fail-under=` không có chiều. Giờ guard hiểu đó là ngưỡng tối thiểu.
- **Chưa chạy được:**
  - C11–C12 (Android lint và unit test): cần `android/` và Android SDK, mà SDK chỉ có trên máy 26.04. Chạy thử trên spike `android-probe` ở máy đó cần chủ dự án cho phép (SPEC.md §7, *Ask first*).
  - C14: cần `tools/cross-windows.sh` (viết ở S0) và `cargo-ndk`.
- **Task kế tiếp:**
  1. Chủ dự án trả lời Q1, rồi Q2–Q4, mỗi lần một câu. Ghi vào DECISIONS và sửa CONSTRAINTS.md.
  2. Duyệt G1: CONSTRAINTS.md cùng các gate trước đó.
- **Đề xuất chờ duyệt (chưa làm):**
  - gắn `tools/check.sh fast` vào hook PostToolUse của Claude Code (`.claude/settings.json`);
  - thêm git pre-commit hook chạy `tools/check.sh task`.
  - Lý do chưa làm: cả hai đều đổi môi trường làm việc của chủ dự án.
- **Đang chờ chủ dự án:**
  - Q1–Q4 của CONSTRAINTS.md;
  - cho phép chạy Android lint trên máy 26.04;
  - hai hook ở trên;
  - các mục cũ: G1.4, S-OQ5, G1.5, câu hỏi về cách kiểm tiếp ADR-003 và ADR-004, spike Drive (ADR-004 Q1), R8–R14, R12 (token hết hạn khoảng 2026-10-09), G1.2.

### Session note — 2026-10-02 (cuối phiên, UTC+7) — Phase 1, P1.5 chờ G1.5

- **Trạng thái:** đủ 8 ADR, cùng PROTOCOL và threat model, ở dạng bản nháp. **Chưa commit.**
- **Review đã chạy:**

  | Thứ được review | Vòng 1 | Vòng 2 | Hiện ở |
  |---|---|---|---|
  | ADR-003 (doubt-driven) | 13 lỗi chặn | 1 Critical, 8 High, 3 Medium | Bản 3 |
  | ADR-004 (doubt-driven) | 15 vấn đề | 4 Critical, 5 High, 5 Medium | Bản 3 |
  | Threat model + ADR-005 (`security-auditor`) | 0 Critical, 2 High, 5 Medium | — | ADR-005 bản 2 |

  Phân loại: hầu như mọi phát hiện đều phải sửa. MEDIUM-3 của security-auditor là nhiễu, vì đã kiểm crates.io và `aead-stream` thuộc RustCrypto. Vài mục là rủi ro còn lại đã nêu tên.
- **Thay đổi thiết kế đáng chú ý ở bản 3:**
  - bỏ counter liền mạch của batch;
  - mã hóa blob ra file tạm ciphertext, không mã hóa lại;
  - xóa và sửa phân xử chung bằng `wins`;
  - ưu tiên truyền theo sync item (`normal`, `bulk`);
  - mọi máy đối chiếu các con số của mình với Drive khi khởi động;
  - ghép thiết bị dùng `k_inv`, bỏ fingerprint 64 bit;
  - có heartbeat cho danh sách tin cậy.
- **Đã sửa I4 trong SPEC.md**; phần (b) chờ ADR-003 Q8.
- **Doubt-driven đã đủ 2 vòng** cho ADR-003 và ADR-004, và vòng nào cũng còn phát hiện đáng kể. Đề nghị kiểm phần lõi bằng mô hình chạy được (ADR-003 Q9), thay vì thêm một vòng review bằng văn bản. Đây là câu hỏi đang chờ chủ dự án. Review cross-model: máy này không có CLI `gemini` hay `codex`.
- **Đang chờ chủ dự án:**
  - câu hỏi về cách kiểm tiếp ADR-003 và ADR-004;
  - G1.4 (3 spec);
  - G1.5 (8 ADR);
  - S-OQ5;
  - spike Drive (ADR-004 Q1);
  - R8–R14;
  - R12 (token hết hạn khoảng 2026-10-09);
  - G1.2.

### Session note — 2026-10-02 (chiều, UTC+7) — Phase 1, P1.5 (đang chạy)

- **Phạm vi và quyết định trong phiên:**
  - Chủ dự án ra lệnh chạy P1.5 trong khi **G1.4 chưa được duyệt** và **S-OQ5 chưa có câu trả lời**. Ba spec vẫn là bản nháp. Các ADR được xây trên đó.
  - Prompt mẫu ở HANDOFF còn tả relay Oracle và WSS. ADR-002 và ADR-004 thiết kế cho Google Drive theo D13.
  - **Không** ghi quyết định mới nào vào DECISIONS. Mọi lựa chọn mới đều nằm trong các ADR với trạng thái Proposed, có bảng "Cần chủ dự án quyết".
- **Đã làm** (bản nháp, **chưa commit**):
  - `docs/decisions/ADR-001` … `ADR-008`;
  - `docs/protocol/PROTOCOL.md`;
  - `docs/security/threat-model.md`;
  - sửa I4 trong `SPEC.md` theo review ADR-004.
- **Nghiên cứu qua subagent:**
  - prior art (Syncthing, rclone bisync, Unison), dùng cho ADR-001;
  - thư viện crypto và kho bí mật, dùng cho ADR-005;
  - dữ kiện Drive API, dùng cho ADR-004.
- **Doubt-driven, vòng 1:**
  - ADR-003: 13 lỗi chặn, sửa thành bản 2.
  - ADR-004: 15 vấn đề, sửa thành bản 2, và PROTOCOL cập nhật theo.
  - Phân loại: không có lỗi nào do hiểu sai hợp đồng hay là nhiễu. Hầu hết đều phải sửa; vài mục là rủi ro còn lại đã nêu tên.
- **Đang chạy:** `security-auditor` trên threat model và ADR-005; doubt-driven vòng 2 cho ADR-003 và ADR-004.
- **Task kế tiếp:**
  1. Gộp kết quả của ba review trên.
  2. Hỏi chủ dự án về review cross-model. Máy này **không có** CLI `gemini` hay `codex`, nên chỉ còn review tay ở ngoài, hoặc bỏ qua.
  3. Trình G1.5, từng ADR một.
- **File thay đổi:** chưa commit gồm `SPEC*.md`, `docs/decisions/`, `docs/protocol/`, `docs/security/`, `tasks/todo.md`.
- **Verify đã chạy:** script kiểm link, số cột bảng và tham chiếu chéo trên 14 file → OK.
- **Đang chờ chủ dự án:**
  - G1.4 (3 spec).
  - S-OQ5.
  - G1.5 (8 ADR), kèm các bảng "Cần chủ dự án quyết".
  - Spike Drive trước S0 (ADR-004 Q1).
  - R8–R14.
  - R12: trang chủ và privacy policy (token Testing hết hạn khoảng 2026-10-09).
  - G1.2 còn mở.
- **Thấy nhưng không sửa (NOTICED BUT NOT TOUCHING):**
  - HANDOFF vẫn tả relay.
  - Dòng trạng thái của CAPABILITY-MAP đã cũ.
  - Mục "Lệnh" trong CLAUDE.md chưa trỏ tới `SPEC.md` §3.
  - OQ-CT1 (đã trả lời ở ADR-003), OQ-PM2 (đổi theo ADR-003 §5.2) và S-OQ6 (đã mở rộng sang "sửa hàng loạt" ở ADR-003 §10): cập nhật spec sau khi ADR được duyệt.

### Session note — 2026-10-02 13:43 (UTC+7) — Phase 1

- **Phạm vi và quyết định trong phiên:**
  - Bắt đầu P1.4. Đã viết bản nháp `SPEC.md`, `SPEC-core-types.md` và `SPEC-path-model.md`.
  - Persona `test-engineer` đã review phần Testing Strategy: 15 phát hiện, 7 ở mức Critical. Đã gộp vào spec, trừ việc mở rộng `sim-harness`. Việc đó đổi CAPABILITY-MAP nên đang chờ duyệt (S-OQ7).
  - Trong lúc phiên chạy, chủ dự án commit D17 (Q3: máy Ubuntu không rời mạng công ty), sha `92f5f8e`.
  - Phiên này **không** ghi quyết định mới nào vào DECISIONS.
- **Task đã xong:** bản nháp của 3 spec trên. **Chưa commit**, chờ G1.4.
- **Task kế tiếp:**
  1. Chủ dự án duyệt 3 spec (G1.4).
  2. Viết `SPEC-drive-channel.md`, rồi `SPEC-identity-crypto.md`, theo thứ tự build trong CAPABILITY-MAP §4.
  3. `SPEC-platform-adapters` và `SPEC-android-app` chờ phần còn lại của G1.2.
- **File thay đổi, trạng thái working tree:** chưa commit gồm `SPEC.md`, `SPEC-core-types.md`, `SPEC-path-model.md` và `tasks/todo.md` (file mới).
- **Verify đã chạy:**
  - Script Python kiểm link nội bộ, số cột của mọi bảng và các tham chiếu chéo (S-OQ*, I8, I9, V20, PM12, PM13) → OK.
  - Đọc nguyên văn nguồn qua proxy, lưu ở scratchpad, không đưa vào repo:
    - Microsoft *Naming Files* và *Maximum Path Length*;
    - Unicode 18.0 chương 3 (D145);
    - AOSP MediaProvider `FileUtils.java` và `MediaProvider.java`.
- **Câu hỏi, rủi ro và phê duyệt đang chờ:**
  - G1.4 cho cả 3 spec.
  - **S-OQ5:** khi sync ghi bản mới lên file của máy nhận, bản cũ có vào thùng rác không. Đang hỏi qua `interview-me`.
  - Đang chờ: S-OQ1 (test với Drive thật), S-OQ3, S-OQ6 (lớp chặn khi một lượt quét thấy mất nhiều file), S-OQ7 (mở rộng `sim-harness`, đổi map), OQ-PM4, OQ-PM7, Q5 (CI), R8–R14.
  - R12: nơi đặt trang chủ và privacy policy. Token Drive ở chế độ Testing hết hạn khoảng 2026-10-09.
  - G1.2 còn mở: Windows probe, lượt đo chạy nền A/B, (e3) khi máy lên bản vá 2026-09.
  - Nhận định của `test-engineer` rằng `tcpdump` không thấy kết nối thẳng trong mạng `internal` chưa được đo. Persona này đã thử dựng mạng Docker tạm để kiểm nhưng bị chặn quyền; agent chính không chạy lại. Spec đã chuyển sang đếm `connect()` ở mức syscall.
- **Thấy nhưng không sửa (NOTICED BUT NOT TOUCHING):**
  - HANDOFF §1, §4.2 (S0 vẫn là relay), §7.2 và Phụ lục A vẫn mô tả relay Oracle. `SPEC.md` §0 và §8 đã ghi lại cách điều chỉnh theo D13.
  - Dòng trạng thái của CAPABILITY-MAP vẫn ghi "chưa viết spec module nào".
  - Mục "Lệnh" trong CLAUDE.md chưa trỏ tới `SPEC.md` §3. Sẽ sửa sau khi spec được duyệt.

### Phiên 2026-10-16 (tiếp): S2–S4, hai review, gói Windows

- **Xong:** S2a–S2d, S3, S4 như trên; review `code-reviewer` cho S2 (9 nhóm phát hiện) và `security-auditor` cho S3 (F1–F8), tất cả đã sửa và có test hồi quy. D55, D56. ADR-010, PROTOCOL §5.6, SPEC-control-api cập nhật.
- **File chính:** `crates/browse/*` (mới), `crates/core-runtime/src/{remote.rs, share_ops.rs, xfer.rs, agent/items.rs}` (mới), `agent.rs`, `bootstrap.rs`, `fleet.rs`; `crates/transfer/src/blob.rs` (`send_blob_until`, `fetch_blob_until`); `crates/platform-adapters/src/guarded_fs/{unix,windows}` (`list_up_to`, `check_movable`); `crates/agent-desktop/src/{ui.rs, main.rs}`, `ui/*`; `tools/windows-app/HUONG-DAN.txt`.
- **Verify:** `tools/check.sh checkpoint` rc=0 (4 phút; C14 Android SKIP, C11–C12 SKIP: chưa có dự án Android). `task` rc=0 trước mỗi commit. Test: core-runtime 65+ (tests/remote.rs 16 ca đầu-cuối với depot thật trên loopback), browse 26, agent-desktop 14, JS 15. Thử HTTP thật bằng binary: CSP, 401, 413 (>64 KiB), 403 Origin, 421 Host đúng.
- **Gói Windows:** `target/windows-app/cpfs-windows-app.zip`, SHA-256 `c881da131c7b0870f5a5b728ffa822b0559131ed6102353c9296f4e24f0f07ef` (cpfs.exe, cpfs-agent.exe, cpfs-depot.exe, HUONG-DAN.txt). Máy Ubuntu (máy gốc) cũng phải chạy agent bản mới thì tính năng từ xa mới hoạt động (danh sách item nằm trong tóm tắt của máy gốc).
- **Chưa kiểm chứng:** chưa chạy thật giữa hai máy qua depot Internet (cần chủ dự án chạy gói mới trên Windows và cập nhật agent Ubuntu); lệnh "sửa" mặc định tắt theo từng share.
- **Rủi ro mở:** niêm phong file lớn vẫn chạy trên luồng của vòng agent (giới hạn 1 file mỗi vòng, tối đa 256 MiB); object của thiết bị đã bị thu hồi không được máy gốc dọn khỏi depot; kiểm tên ngắn 8.3 dựa trên hình dạng tên, chưa so tên dài thật trên Windows.
- **Tiếp theo:** app Android khi chủ dự án trả lời hai mục trong `pending-owner.md`.

### Phiên 2026-10-19: app Android (D57)

- **Xong:** chủ dự án duyệt cài bộ công cụ Android và JNI. `crates/core-ffi` (6 hàm JNI, dùng lại `host.rs`/`ui.rs` của `agent-desktop`), `android/` (Kotlin không AndroidX: thiết lập, xin quyền truy cập mọi tệp, Web UI trong `WebView`, FGS `dataSync`, job `JobScheduler`), `home_trash` bắt buộc trên Android, `claim_item_root`, luật thư mục riêng trên FUSE của Android. D57, SPEC, CAPABILITY-MAP, ADR-010, dependencies, mốc M2 = 6 cảnh báo lint.
- **Bộ công cụ (gitignored, `tools/.platforms`, hash trong `provenance.json`):** JDK Temurin 21.0.12.1 (máy chỉ có JRE 25), emulator 37.2.12, system image API 36 google_apis x86_64 r07 (có dịch arm64), AVD `cpfs36`. Emulator chỉ chạy được với `-gpu swangle_indirect` (SwiftShader crash trên máy này).
- **File chính:** `crates/core-ffi/*`, `crates/agent-desktop/src/host.rs` (tách từ `main.rs`), `ui.rs` (`request_stop`), `crates/core-runtime/src/{agent.rs, config.rs, lib.rs}`, `crates/platform-adapters/src/guarded_fs/unix/trash.rs`, `android/**`, `tools/{build-android.sh, platform-env.sh, check.sh, bootstrap-platforms.py}`, `tools/android-app/HUONG-DAN.txt`.
- **Verify:** `tools/check.sh task` rc=0 trước mỗi commit (C11 lint 0 lỗi/6 cảnh báo, C12 test Kotlin, coverage dòng đổi 94–100%, C15 qua). Test JNI gọi thật qua JVM (`-Xcheck:jni`). **Chạy trên emulator API 36** với depot + máy gốc cục bộ (harness tạm ngoài repo, dữ liệu giả): khóa hiện đúng; Web UI mở trong `WebView`; root → điện thoại (file 300 KB, SHA-256 khớp) 10 s; điện thoại → root 15 s; xóa ở root → điện thoại dời vào `.cpfs-trash/files` + `info`; job nền ép chạy: 2 vòng, nhận file mới, kết thúc.
- **APK:** `target/android-app/cpfs.apk` (ký bằng khóa release cục bộ).
- **Chưa kiểm chứng:** CPH2743/ColorOS thật (pin, Doze, quyền); service giành quyền chạy từ job (`busy`); tải lên từ `WebView`.
- **Rủi ro/việc mở:** thùng rác app chưa có hạn 30 ngày và màn khôi phục (D15); "Tải về" trong `WebView` chưa lưu được (`blob:`); một vòng với depot không tới được kéo dài lâu (chỉ dừng khi `stop`); đề xuất crate `cpfs-host` thay `#[path]` cần đổi `deny.toml` (chờ duyệt).
- **Checkpoint:** `tools/check.sh checkpoint` rc=0, không còn SKIP (C11, C12, C14 Android chạy trên máy này; C14 nay nạp `platform-env.sh`).
- **Tiếp theo:** chủ dự án thử APK trên CPH2743.

### Phiên 2026-10-19 (tiếp): phần không cần điện thoại thật

- **Xong:** D58: thùng rác app Android (tab "Thùng rác", khôi phục không ghi đè, xóa hẳn qua `expunged/` có kiểm inode, tự xóa sau 30 ngày mỗi giờ), "Tải về" trong WebView qua `CpfsAndroid.save` → MediaStore `Download/CPFS`. Review bảo mật bắt buộc: H1 (app khác chiếm cổng UI cố định lấy token) sửa bằng cổng do hệ thống chọn + app chỉ hỏi agent trong process; M1, M2, L1–L8 sửa hết. Bảng duyệt vừa màn hẹp. Tên trong hộp xác nhận hiện ký tự điều khiển/đảo chiều thành "?". Đã đo: vòng với depot không tới được kết thúc ngay (`channel.unavailable`/`channel.network`); lần "treo" trước là do test cũ gọi lặp.
- **File chính:** `crates/platform-adapters/src/guarded_fs/unix/trash.rs` (`entries`, `entry`, `purge`, `clean_expunged`, `untrash` kiểm loại), `crates/core-runtime/src/app_trash.rs` (mới), `agent.rs` (`sweep_trash`), `remote.rs` (`trash_*`), `crates/agent-desktop/src/{ui.rs, host.rs}` (route `trash`, `start_ui` trả cổng), `ui/*` (tab Thùng rác, `plainName`, CSS), `crates/core-ffi/src/lib.rs` (`check`, cổng UI), `android/.../{Downloads.kt, MainActivity.kt, SyncService.kt, AgentConf.kt}`, `tools/android-app/HUONG-DAN.txt`.
- **Verify:** `tools/check.sh task` rc=0 trước commit (coverage dòng đổi 93%); test mới: trash 18 (gồm namespace: xóa hẳn dừng ở mount khác, file trong mount còn nguyên), app_trash 4, ui route thùng rác, core-ffi cổng UI, JS 17, Kotlin. **Emulator API 36:** khôi phục từ tab Thùng rác → file về `CPFS/docs/a.txt` và về máy gốc sau 5 s; xóa hẳn có hộp xác nhận, `files/` và `info/` trống; tải về 2 file (5 MB, SHA-256 khớp) vào `Download/CPFS`, tải lần hai thành `bao-cao (1).txt`; tải lên từ bộ chọn file → máy gốc 5 s; service giành quyền chạy từ job nền sau 2 s; UI nghe cổng ngẫu nhiên (41957).
- **Gói:** APK `target/android-app/cpfs.apk`; Windows `target/windows-app/cpfs-windows-app.zip` SHA-256 `a9b10e1e07935621ffd91d7e3fd9cccc828b7ede145b6728ea9add3417f3bdb4` (Web UI mới).
- **Rủi ro mở:** trên desktop (Ubuntu, app Windows) UI vẫn nghe cổng cố định 47390: một chương trình khác của cùng máy chiếm cổng trước thì trình duyệt/app vỏ mở trang của nó cùng token trong địa chỉ (giống H1, có từ trước D58; máy cá nhân một người dùng nên rủi ro thấp) — ghi vào `pending-owner.md`. Chưa thử trên CPH2743.

### Phiên 2026-10-19 (tiếp 2): các việc không cần thiết bị thật (chủ dự án duyệt "làm liên tục tất cả")

- **Xong (mỗi mục một commit, `check.sh task` rc=0 trước commit):**
  - D59 `e8194a7`: luật tên Android; tên máy không chứa được không bị tải lại mãi (trước: `busy=true` mãi, cả trên Windows); chỗ cấm đặt thư mục đồng bộ trên Android.
  - D60 `ed0ecd5`: UI desktop chứng minh giữ mã (`/proof`, HMAC) trước khi app vỏ Windows đưa mã; `cpfs-agent ui` chỉ in địa chỉ khi `ui.live` đang bị khóa.
  - D61 `b598f36`: máy gốc dọn object tính năng từ xa của thiết bị đã thu hồi.
  - D62 `e85c2a0`: niêm phong file của thao tác từ xa trên thread riêng (trước: chặn vòng và cả Web UI).
  - D63 `a2fd182`: mô phỏng mất index, hub khởi động lại, crash sau thao tác depot; sửa 3 lỗi khôi phục.
  - D64 `cf1aa51`: E4c giữ ngoại lệ tên khi gộp; mô hình thứ tự cho thư mục lồng nhau.
  - D65 `fb9b10a`: bảng băm qua khởi động lại (vòng đầu sau restart 2 916 → 8,5 ms ở 1,6 GB), không đọc lại file vừa nhận; `1647b30`: kiểm ciphertext một lần mỗi tiến trình khi gửi file lớn qua nhiều vòng.
- **Verify:** `tools/check.sh checkpoint` rc=0, không SKIP. Mô phỏng ngẫu nhiên 2000 ca mỗi bài qua. Emulator API 36 (bộ thử dựng lại vì scratchpad bị dọn): file 20 MiB khớp SHA-256, hai chiều 15 s, khởi động lại bình thường; trước đó đã thử tên `a:b.txt`/`q?.txt` (không tạo, có cảnh báo, `busy=false`).
- **Gói:** APK SHA-256 `0ed3a70a60486c0cc134716e67c739e1ce5edf8ca7ee46a812d0d3188e5a6c9f`; Windows zip `e00f26dd23f8685a7094a6f48e37c458517612b67f858e90fe6ba1f4efb67616`.
- **Chưa kiểm chứng:** phần `/proof` của app vỏ Windows chưa chạy trên Windows thật (C# build sạch, công thức ghim bằng vector Python); CPH2743.
- **Còn mở:** G3b (thùng rác dự phòng trên Windows + journal ý định) cần Windows thật để kiểm; tối ưu SHA-256 lặp trên đường truyền (PERF.md P3); đề xuất crate `cpfs-host` (cần duyệt `deny.toml`).
- **Tiếp (cùng ngày):** P4 `364c438` mã hóa/giải mã chunk tại chỗ (giải mã +11%, đầu-cuối −2,6%); hai ý tưởng đo không có lợi đã bỏ và ghi ở PERF.md P4. D66: G3b đóng.
- **D67** `261f57c`: đề xuất stale sau khi mất index được nhận lại thay vì treo cờ "rebuild" (tìm bởi lượt sâu 10 000 ca). Checkpoint rc=0.
- **Gói mới nhất:** APK `dc08f33ac6e9c300c1d62be38d6d63dc8d9621f55f47e0dfd7700aa55c712250`; Windows zip `f94279da235d07e0cf5b9154fdda26f54dd3e0ccfaf4289bdfe1bd40b25a625e`.
