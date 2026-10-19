# Capability Map — cross-platform-file-sharing

> **Trạng thái: ĐÃ DUYỆT (G1.3, 2026-10-02).** Từ giờ module id cố định. Chưa viết spec module nào; bước tiếp theo là P1.4.
> Lập ngày 2026-10-02, ở bước P1.3. Dựa trên DECISIONS (D1–D13, A1–A6, R1–R7) và báo cáo discovery 01–05.
> Module id dùng kebab-case, **chốt một lần và không đổi tên** trong suốt dự án. Spec module sẽ đặt tên theo id, dạng `SPEC-<id>.md`.

## 1. So với danh sách gợi ý ở HANDOFF

| Gợi ý | Đề xuất | Lý do |
|---|---|---|
| `relay` | **Bỏ**, rồi thành **`depot`** (D42) | D13 từng thay relay bằng Google Drive; D42 thay Drive bằng `depot`: kho object chạy trên máy Windows ở nhà, mở ra Internet qua Cloudflare Tunnel (ADR-009) |
| `transport` | Đổi thành **`channel`** (trước là `drive-channel`) | Client HTTPS tới depot qua proxy tường minh (D42, ADR-009); lớp `net` (CONNECT + rustls) giữ từ thời Drive |
| `identity-pairing` | **`identity-crypto`** | Gộp thêm phần mã hóa đầu-cuối (A1). Pairing và mã hóa dùng chung khóa thiết bị. Tách riêng thì sinh phụ thuộc hai chiều |
| (chưa có) | Thêm **`core-types`** | Kiểu dữ liệu dùng chung, đồng hồ giả lập cho test tất định, log đã che dữ liệu nhạy cảm (CLAUDE.md: log mức info không có tên hay nội dung file) |
| (chưa có) | Thêm **`path-model`** | Chuẩn hóa và kiểm tra tên file đa nền tảng. Spike đã cho thấy đây là chỗ dễ mất dữ liệu nhất: Android gộp casefold và NFC/NFD, đổi tên chỉ khác hoa/thường bị bỏ qua, `ENAMETOOLONG` trên Ubuntu, tên dành riêng và ADS trên Windows |
| `index` | Giữ | |
| (chưa có) | Thêm **`scanner`** | Phát hiện thay đổi (quét định kỳ cộng gợi ý từ watcher) là logic chung. Phần gọi API watcher của từng hệ điều hành nằm ở `platform-adapters` |
| `sync-engine` | Giữ, **chỉ chứa logic thuần, không IO** | Để test tất định và property-based (I1–I5) |
| `transfer` | Giữ | |
| `browse` | Giữ | |
| `platform-adapters` | Giữ | |
| (chưa có) | Thêm **`core-runtime`** | Vòng điều phối dùng chung cho desktop và Android. Không có module này thì logic điều phối bị viết hai lần |
| `agent-desktop` | Giữ | Host chạy trên Ubuntu/Windows kèm Web UI |
| (chưa có) | Thêm **`core-ffi`** | Lớp JNI mỏng (D57), để `core-runtime` không bị gắn với JNI |
| `android-app` | Giữ | |
| (chưa có) | Thêm **`sim-harness`** (chỉ dùng trong test) | Mô phỏng 3 thiết bị với đồng hồ, mạng và filesystem giả, như HANDOFF mục 5.2 yêu cầu. Không có code sản phẩm nào phụ thuộc vào nó |

## 2. Bảng module

| Module id | Trách nhiệm | Phụ thuộc | Truy về |
|---|---|---|---|
| `core-types` | ID thiết bị, sync item, phiên bản; kiểu lỗi chung; trait `Clock`; tiện ích log che dữ liệu (path chỉ hiện dạng hash) | — | CLAUDE.md (log), HANDOFF 5.2 (mô phỏng tất định) |
| `path-model` | Khóa path chuẩn **NFC + casefold** dùng chung cho 3 máy; kiểm tra tên theo nền tảng đích (ký tự cấm, tên dành riêng, dấu chấm/dấu cách cuối tên, `:` sinh ADS, giới hạn 255 byte, path dài); sinh tên file conflict hợp lệ trên cả 3 hệ file; danh sách ignore mặc định. Hàm thuần | `core-types` | D3 (tên conflict), D4 (rename/move), B6, `04` mục 1 và 2.1 |
| `identity-crypto` | Khóa thiết bị; pairing; danh sách thiết bị tin cậy; thu hồi thiết bị; **mã hóa đầu-cuối nội dung, tên file và metadata** bằng thư viện đã được kiểm định (chọn ở ADR-005) | `core-types` | A1, D5', Q7, "chỉ một người dùng" |
| `channel` | Client tới depot: **proxy tường minh** (CONNECT + rustls), request ký bằng khóa thiết bị; tạo-nếu-chưa-có, upload resumable theo chunk, đọc theo Range, liệt kê, feed thay đổi, xóa có kiểm digest; backoff, cỡ chunk theo thông lượng; kiểu giao thức dùng chung với depot; bản giả trong bộ nhớ cho test. Chỉ nhìn thấy dữ liệu đã mã hóa | `core-types` | D42, D17, ADR-009 |
| `depot` | Server kho object chạy trên máy Windows ở nhà, chỉ nghe `127.0.0.1` (Cloudflare Tunnel nối vào): kiểm chữ ký theo `trust_list`, giới hạn dung lượng/tần suất, lưu object thành khối trong một file SQLite (không xóa hay đổi tên file nào), feed thay đổi. Không phân xử | `core-types`, `identity-crypto`, `channel` (chỉ kiểu giao thức) | D42, ADR-009 |
| `index` | State cục bộ của mỗi máy: các mục theo khóa path, file-id, size/mtime/hash, version vector, tombstone, cấu hình sync item, nhật ký thay đổi, xuất snapshot phục vụ browse | `core-types`, `path-model` | D3 (lịch sử phiên bản), D4 (tombstone), D9, ADR-008 |
| `platform-adapters` | Cách cài đặt cho từng hệ điều hành: thùng rác (freedesktop / Recycle Bin / MediaStore hoặc thùng rác do app quản lý), ghi an toàn (file tạm + rename, `ReplaceFile` + retry), watcher (inotify / ReadDirectoryChangesW / FileObserver), file identity, path dài, **lớp chặn thao tác path ngoài root** | `core-types`, `path-model` | D4, R7, B1–B5, CLAUDE.md (thao tác path có giới hạn), `04` |
| `scanner` | Phát hiện thay đổi cục bộ: quét định kỳ, watcher chỉ là gợi ý, quét lại khi overflow, chỉ hash khi file đã ổn định → sinh sự kiện thay đổi so với `index` | `index`, `platform-adapters`, `path-model` | A3, B6 |
| `sync-engine` | **Logic thuần, tất định:** phát hiện xung đột thật bằng version vector (D3); ưu tiên Ubuntu > Windows > Android; tạo bản conflict; lan truyền xóa thành hành động trash (D4); "xóa hẳn" chỉ khi có xác nhận (I5); nhận diện rename/move; luật "chỉ file chưa từng thấy mới là thiếu"; vai trò trọng tài trên Ubuntu (D5'); tạm dừng khi hub offline (A4). Đầu ra là một kế hoạch hành động, không tự làm IO | `core-types`, `path-model`, `index` (chỉ dùng kiểu dữ liệu) | D3, D4, D5', A4, I1–I5 |
| `transfer` | Thực thi kế hoạch: chia chunk, hash, mã hóa, upload/download resume được qua `channel`; giới hạn băng thông và **hàng đợi ưu tiên** (tài liệu đi trước Music); ghi nguyên tử xuống đĩa qua `platform-adapters`; dọn blob trên depot khi mọi máy đích đã nhận | `channel`, `identity-crypto`, `platform-adapters`, `index` | D8, D42, A1 |
| `browse` | Mỗi máy **tự cấu hình** thư mục chia sẻ và quyền của từng thư mục; đẩy snapshot cây (đã mã hóa) lên depot; nhận và thực hiện lệnh từ xa đã ký (tải về, tải lên, tạo thư mục, đổi tên, xóa vào thùng rác, gắn sync item) qua lớp path có giới hạn của chính máy đó; tạo sync item từ cây (ADR-010) | `index`, `transfer`, `channel`, `identity-crypto`, `path-model` | D16, D54, ADR-010 |
| `core-runtime` | Vòng điều phối: scanner → sync-engine → transfer; lịch chạy theo nền tảng (vòng lặp liên tục trên desktop, các lượt chạy có giới hạn trên Android); chọn vai trò hub; mô hình cấu hình (sync item, root, proxy tường minh); health và metric | tất cả module lõi ở trên | D5', A3, A4, CLAUDE.md (proxy tường minh) |
| `agent-desktop` | Host trên Ubuntu (`systemd --user` + linger) và Windows (process của user lúc logon); file cấu hình; Web UI chỉ bind `127.0.0.1` (trạng thái, conflict, thùng rác, browse, pairing, đăng nhập OAuth loopback) | `core-runtime` | A2, D6, B4, B5, `03` mục 4 và 5 |
| `core-ffi` | Lớp JNI viết tay (crate `jni`) bọc agent cho Kotlin: khóa thiết bị, kiểm cấu hình, chạy/dừng vòng sync kèm Web UI local, log; dùng lại `host.rs`/`ui.rs` của `agent-desktop` | `core-runtime` | D10, D57 |
| `windows-shell` *(ngoài workspace Rust, `apps/windows-shell`)* | Vỏ Windows: cửa sổ WinForms + WebView2 hiển thị Web UI của agent, biểu tượng khay hệ thống, chạy và giữ tiến trình `cpfs-agent.exe`; không tự chạm file đồng bộ hay mạng ngoài `127.0.0.1` | Web UI của `agent-desktop` qua HTTP cục bộ | D53 |
| `android-app` | App Kotlin vỏ `WebView` quanh Web UI của agent (D57): job `JobScheduler` định kỳ, FGS `dataSync` khi app mở (**không** có service thường trú); hướng dẫn cấp All files access và chỉnh cài đặt ColorOS; OAuth trên Android; hiển thị "lần sync cuối"; xử lý window insets | `core-ffi` | D10, A2, A3, A6, B1–B3, R8, `04` mục 2 |
| `sim-harness` | *(chỉ dùng trong test)* Mô phỏng 3 thiết bị với clock, network và FS giả; sinh chuỗi thao tác ngẫu nhiên; kiểm các bất biến I1–I5 | `sync-engine`, `index`, `path-model`, cùng bản giả của `channel` và `platform-adapters`; từ S-OQ7 (duyệt 2026-10-16, D48) cả `scanner`, `transfer`, `core-runtime`, `identity-crypto` thật | HANDOFF 5.2 |

## 3. Đồ thị phụ thuộc (chỉ một chiều, không có vòng)

```
core-types ─┬─► path-model ─┬─► index ─────────────┬─► sync-engine ──┐
            │               ├─► platform-adapters ─┼─► scanner ──────┤
            ├─► identity-crypto ───────────────────┤                 ├─► core-runtime ─┬─► agent-desktop
            └─► channel ───────────────────────────┴─► transfer ─────┤                 └─► core-ffi ─► android-app
                                                        └─► browse ──┘
depot (binary trên Windows) ─► core-types, identity-crypto, channel (kiểu giao thức)
sim-harness (chỉ test) ─► sync-engine, index, path-model, bản giả của channel và platform-adapters; từ S-OQ7: scanner, transfer, core-runtime, identity-crypto
```

## 4. Thứ tự build (làm phần rủi ro trước, tôn trọng phụ thuộc)

1. **`core-types` → `path-model`.** Hàm thuần, mọi module khác đều dùng. Các bẫy về tên file đã được spike đo sẵn.
2. **`channel` + `depot`** (D42). Rủi ro bên ngoài lớn nhất: proxy công ty với tên miền mới, Cloudflare Tunnel, máy nhà. Dùng làm walking skeleton Ubuntu ↔ depot ↔ Windows.
3. **`identity-crypto`.** Phải có trước khi đưa bất kỳ dữ liệu thật nào lên depot (A1).
4. **`index`** và **`platform-adapters`**, làm song song.
5. **`sync-engine` + `sim-harness`.** Đây là lõi giá trị và cũng là chỗ có rủi ro mất dữ liệu, nên property test phải có sớm.
6. **`scanner`** và **`transfer`**, làm song song.
7. **`core-runtime` → `agent-desktop`**: Ubuntu trước, Windows sau.
8. **`core-ffi` → `android-app`.**
9. **`browse`.** Phụ thuộc nhiều module nhất, nhưng ít rủi ro mất dữ liệu nhất (chỉ đọc, D9).

Phase 2 sẽ cắt lát dọc qua các module này theo bảng S0–S10 ở HANDOFF. Thứ tự ở đây chỉ là thứ tự phụ thuộc giữa các module.

## 5. Không phải module

- **Đóng gói, CI, runbook:** để cho S10 và Phase 5.
- **Tài liệu ADR, PROTOCOL, threat model:** làm ở P1.5.

## 6. Câu hỏi mở ảnh hưởng tới map (các mục đang chờ không làm đổi ranh giới module)

| Câu hỏi | Ảnh hưởng |
|---|---|
| ~~Q8~~ → **D16:** browse đọc snapshot, tải lẻ xếp hàng (mọi máy) | Phạm vi của `browse` |
| ~~Q3~~ → **D17:** không rời mạng công ty, proxy cố định | Cấu hình proxy trong `core-runtime` và `channel` |
| ~~D4/R7 trên Android~~ → **D14: thùng rác do app quản lý, D15: giữ 30 ngày** | Phần bên trong của `platform-adapters` |
| **ADR-005:** chọn thư viện mã hóa và cách pairing | Phần bên trong của `identity-crypto` |
