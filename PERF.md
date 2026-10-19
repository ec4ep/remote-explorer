# Hiệu năng — cross-platform-file-sharing

Ưu tiên theo D22: ứng dụng hoạt động đúng và nhanh trên ba thiết bị của chủ dự án. Đo trước khi tối ưu; mọi cải thiện phải giữ nguyên hành vi sync, khôi phục và bảo vệ dữ liệu.

## Luồng cần đo

| Luồng | Số đo chính | Dữ liệu thử |
|---|---|---|
| Quét ban đầu | file/giây, CPU, RAM đỉnh | 10.000 file nhỏ trong thư mục tạm |
| Quét lại khi không thay đổi | thời gian, số lần đọc nội dung, CPU idle | cùng bộ file, cache ấm |
| Sửa một file | độ trễ tới bản nhận, byte truyền lại | file nhỏ giữa các agent dùng Drive giả |
| Truyền file lớn | MiB/giây, CPU, RAM đỉnh | file giả 100 MiB và 1 GiB, release build |
| Resume sau gián đoạn | byte phải gửi lại, thời gian phục hồi | ngắt ở các ranh giới chunk |
| Xung đột / xóa | thời gian xử lý, giữ đủ bản có thể khôi phục | kịch bản của sim-harness |
| Android chạy nền | pin, thời gian job, độ trễ | chỉ đo trên thiết bị khi được phép |

Mục tiêu độ trễ đã chốt: desktop ≤ 1 phút; Android chạy nền khoảng 15 phút hoặc lâu hơn do hệ điều hành (A3, D16). Throughput cần đo với cùng loại file và môi trường; chưa có baseline của code sản phẩm.

## Cách đo và giữ tối ưu

- Chỉ dùng dữ liệu giả và thư mục tạm trước Phase 5. Benchmark mặc định dùng Drive giả, không gọi Google API thật.
- Dùng release build, cùng dataset và cấu hình; tách kết quả cache lạnh / cache ấm. Lặp đủ để báo median, p95 và biến thiên, không dựa vào một lần chạy.
- Đo một thay đổi mỗi lần. Chỉ giữ thay đổi cải thiện vượt biến thiên và qua kiểm tra đúng hành vi.
- Ưu tiên giảm đọc/hash/upload lặp, tái sử dụng kết nối và giới hạn số tác vụ/queue. Bộ nhớ khi truyền file phải phụ thuộc vào số chunk đang xử lý, không tỷ lệ với kích thước toàn file.
- Ghi lệnh đo, máy/môi trường, baseline → kết quả và kết luận cho mỗi thử nghiệm. Những ý tưởng không cải thiện cũng được ghi để tránh thử lại.

## Kết quả

### P1 — Đồng bộ lần đầu và vòng rảnh, 2 máy + hub (2026-10-15)

- **Lệnh:** `cargo run --release -p cpfs-core-runtime --example sync_probe -- <file> 5` (5 lần, báo median/p95). Máy A giữ `<file>` file nhỏ (50 file/thư mục) trên thư mục tạm thật (`LinuxDisk`, `/tmp` là tmpfs: số đo không gồm fsync của đĩa thật cho file người dùng); máy B và hub trên depot trong bộ nhớ; SQLite thật (WAL, `synchronous=FULL`), khóa và mã hóa thật.
- **Máy:** 12th Gen Intel(R) Core(TM) i5-12400, Linux 7.1.8, release build.
- **Baseline (trước tối ưu, 10 000 file):** ~18 s tới khi hai đĩa giống nhau (đo 3 lần bằng đoạn đo tạm); 1 batch/vòng nên 2 000 file cần 10 vòng.
- **Đo theo pha cho thấy điểm nghẽn ở SQLite, không ở engine:** hub nhận 40 batch 5,1 s, máy B commit 10 200 event 5,3 s.

| Thay đổi (giữ lại hết) | 10 000 file: tới khi giống nhau | Ghi chú |
|---|---|---|
| Baseline | ~18 s | |
| Gửi hết outbox trong một vòng (1 batch → mọi batch) | ~18 s | 10 → 3 vòng; thời gian không đổi (điểm nghẽn khác) |
| Tra view theo (cha, tên), tập "đang bay" | ~18 s | không đáng kể ở cỡ này |
| Index `last_by (item, entry)` (migration 4) | 5,8 s | mỗi lần ghi entry xóa dòng `last_by` bằng quét cả bảng |
| Prepared statement một lần mỗi lần lưu (`save_events`, `commit_member`) | 5,2 s | |
| `Canonical::last_by_of` nhảy theo thiết bị thay vì quét cả bảng | **2,74 s** (p95 2,76) | commit máy B 5,3 s → 0,16 s; hub nhận 5,1 s → 0,5 s |

| Số file | Tới khi giống nhau (median / p95) | Vòng rảnh của cả hai máy (median / p95) |
|---|---|---|
| 1 000 | 159 ms / 167 ms | 8,4 ms / 8,5 ms |
| 10 000 | 2 739 ms / 2 760 ms | 115 ms / 118 ms |

### P2 — Một file lớn qua file nháp (R6), 2026-10-15

- **Lệnh:** `/usr/bin/time -v target/release/examples/sync_probe 0 3 512` (một file 512 MiB byte giả ngẫu nhiên, 3 lần). Cùng máy, `/tmp` tmpfs, depot trong bộ nhớ.
- **Kết quả:** tới khi hai đĩa giống nhau median 3 954 ms, p95 4 004 ms (min 3 941) ≈ 130 MiB/s cho cả chuỗi (băm khi quét, mã hóa vào file nháp, upload, tải theo Range, giải mã + kiểm vào file nháp, đặt vào chỗ).
- **RAM đỉnh của cả tiến trình:** 560 MiB, gần hết là ciphertext 512 MiB do **depot trong bộ nhớ** giữ (cùng tiến trình); phía máy thành viên chỉ giữ vài chunk ≤ 16 MiB. Trước R6 file này không đồng bộ được (trần 256 MiB, đọc cả file vào RAM).
- **Chưa đo:** đĩa thật (fsync), đường mạng thật, RAM riêng của agent khi depot ở máy khác.

### P3 — Thư mục kiểu Music, khởi động lại (2026-10-19)

- **Lệnh:** `TMPDIR=target/perf-tmp target/release/examples/sync_probe music 200 8 3` (200 file × 8 MiB byte giả ngẫu nhiên = 1,6 GB, 50 file/thư mục, trên đĩa thật `/home` thay vì tmpfs; depot trong bộ nhớ). Đo thêm vòng đầu tiên của cả hai máy sau khi cả hai khởi động lại. Baseline: cùng probe build trên commit trước (`cf1aa51`, worktree riêng).
- **Máy:** như P1.
- **Phát hiện:** bảng băm (kích thước, mtime → SHA-256) chỉ nằm trong RAM, nên mỗi lần agent khởi động phải đọc và băm lại cả thư mục. Trên Android, job nền khởi động agent khoảng mỗi 15 phút, tức đọc lại toàn bộ Music mỗi lần. Thêm nữa, file do đồng bộ ghi được ghi nhận với mtime giả nên lần quét sau đọc lại.

| Thay đổi | Đồng bộ lần đầu (median / p95) | Vòng rảnh | Vòng đầu sau khởi động lại |
|---|---|---|---|
| Baseline | 14 742 / 14 933 ms | 5,1 ms | **2 916 ms** |
| Lưu bảng băm trong index (mark `hashes`, có phiên bản; bản hỏng thì băm lại) + mtime thật của file vừa ghi (`Disk::written_mtime`, lấy từ handle trước khi rename) | 14 070 / 14 281 ms | 5,2 ms | **8,5 ms** |

- **Kết luận:** vòng đầu sau khởi động lại nhanh hơn khoảng 340 lần ở 1,6 GB (cache trang đang ấm; với cache nguội hay trên điện thoại, mức chênh lớn hơn nhiều vì baseline phải đọc đĩa). Đồng bộ lần đầu nhanh hơn khoảng 4,5% (khoảng min–max hai bên không chồng nhau), vì bên nhận không đọc lại file vừa nhận.
- **Đồng bộ lần đầu chủ yếu tốn CPU:** 11,0 s user + 2,4 s sys trên 20 s, 66% CPU một luồng. Mỗi byte còn đi qua SHA-256 nhiều lần (quét, niêm phong, digest khi gửi, kiểm khi nhận, giải mã). Đó là hướng tối ưu kế tiếp, chưa làm.
- **Gửi file lớn qua nhiều vòng:** trước đây mỗi vòng gửi tiếp lại đọc và băm toàn bộ file ciphertext để kiểm nó còn nguyên. Nay chỉ kiểm một lần mỗi tiến trình (khi niêm phong, hoặc lần đầu sau khởi động lại); depot vẫn kiểm digest của thứ nó nhận. Với đường qua proxy công ty đo ở H8 (khoảng 0,28 MiB/s), một file 256 MiB cần khoảng 30 vòng: tiết kiệm khoảng 30 × 256 MiB đọc và băm (0,165 s mỗi lần trên máy này với SHA-NI; trên điện thoại chậm hơn). Probe với depot trong bộ nhớ gửi xong trong một vòng nên không thấy khác biệt (512 MiB: median 4 687 → 4 570 ms, trong biến thiên).
- **Giới hạn:** bảng băm tin (inode, kích thước, mtime) như trong một tiến trình; một sửa đổi giữ nguyên cả ba (ghi tại chỗ rồi đặt lại mtime) không được thấy cho tới lần đổi kế tiếp (test `a_restart_reads_again_only_what_changed`). Trên Windows chưa dùng mtime của file vừa ghi, vì handle chỉ cho mtime sau khi rename.

### P4 — CPU của đường truyền (2026-10-19)

- **Lệnh:** `target/release/examples/sync_probe music 100 8 5` trên tmpfs (800 MB, không có I/O đĩa nên thấy rõ phần CPU), A/B với bản build từ commit trước trong worktree riêng; probe nay in thời gian của bên gửi, hub, bên nhận. Tốc độ từng primitive đo bằng một chương trình nhỏ ngoài repo (256 MiB trong RAM, 3 lần).
- **Phân rã (800 MB):** bên gửi ≈ 3,6 s (gồm cả việc depot trong bộ nhớ kiểm digest, ở thật thì việc đó nằm trên máy chạy depot), hub 3 ms, bên nhận ≈ 2,2 s. Primitive: SHA-256 1,9 GiB/s (có SHA-NI); `encrypt_blob` ≈ 600 MiB/s, `decrypt_blob` ≈ 550 MiB/s (cả hai gồm băm bản rõ).

| Thử | Kết quả | Giữ? |
|---|---|---|
| Đưa file tạm đã giải mã vào chỗ bằng rename thay vì chép (`stage_scratch`) | Không khác: số block ghi xuống đĩa như nhau (6,63 triệu ở 1,6 GB), thời gian trong biến thiên. Bản cũ xóa file tạm trước khi nó kịp xuống đĩa nên dữ liệu chỉ ghi một lần | Không (bỏ) |
| Kiểm digest ciphertext ngay trong lượt giải mã thay vì đọc riêng một lượt | Không khác (26,8 s user ở cả hai): lượt đọc từ page cache và SHA-NI rẻ | Không (bỏ) |
| Mã hóa/giải mã từng chunk tại chỗ với một bộ đệm dùng lại (`*_in_place`), cùng định dạng | `decrypt_blob` 552 → 614 MiB/s (+11%), `encrypt_blob` 601 → 608 (trong biến thiên); đầu-cuối 5 698–5 738 → 5 561–5 585 ms (−2,6%, khoảng min–max không chồng nhau), bên nhận 2,2 → 2,0 s | Có |

- **Còn lại:** phần ChaCha20-Poly1305 chỉ khoảng 900 MiB/s; bên gửi băm bản rõ hai lần (lúc quét, và lúc niêm phong để chắc file không đổi giữa hai bước). Bỏ lần sau cần một cách khác để biết file không đổi, chưa làm.

- **Còn lại / chưa đo (P1):** CPU và RAM đỉnh; đường mạng thật (proxy + tunnel, H8 chờ đồng ý); vòng rảnh vẫn tuyến tính theo số file (quét + đối chiếu mọi entry) — chấp nhận ở cỡ hiện tại.
