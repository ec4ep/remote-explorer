# Kế hoạch triển khai — ứng dụng sync cá nhân

Theo D22, agent tự chốt thiết kế và kiểm chứng từng bước. Mục tiêu là ứng dụng đúng hành vi D1–D21, có số đo hiệu năng; các quyền thao tác ngoài phạm vi vẫn được giữ. Viết spec module ngay trước lát cần dùng thay vì chờ đủ 13 tài liệu.

Walking skeleton dùng Drive giả tại máy phát triển để kiểm tự động; cấu hình Google Drive thật và kiểm trên thiết bị của chủ dự án là bước riêng cần quyền đã nêu trong CLAUDE.md. Không còn relay Oracle.

## Lát nền tảng đang triển khai

Mỗi task chạy `tools/check.sh fast` sau sửa và `tools/check.sh task` trước khi coi xong. Task chưa được coi xong nếu kiểm cần thiết chưa chạy được.

| Task | Acceptance (tối đa 3) | Verify | Phụ thuộc | Files (≤5), size | Context |
|---|---|---|---|---|---|
| N0 — Môi trường native | Rust 1.99.0 và công cụ đúng bản; venv hoạt động; 47 ca C15 qua | `tools/check.sh task` | — | bootstrap/check/selftest, S | CONSTRAINTS §2–4 |
| N1 — Workspace và vai trò thiết bị | Workspace edition 2024 kế thừa lint; D3 đúng mọi cặp; không dùng thứ tự enum làm ưu tiên | `cargo test -p cpfs-core-types`, task | N0 | Cargo.toml, rust-toolchain.toml, core-types/Cargo.toml, src/lib.rs, src/device.rs; M | SPEC-core-types CT1/CT9 |
| N2 — Định danh mờ | Ba độ dài đúng hợp đồng; base32 canonical duy nhất; input bất kỳ không panic | unit/property ID, task | N1 | src/ids.rs, src/lib.rs, src/device.rs, tests/prop_ids.rs, Cargo.toml; M | CT2/CT3, RFC 4648 |
| N3a — Numeric clock | Tách local/peer/mono; offset tường minh; tuổi snapshot không overflow | unit/property, task | N2 | src/time.rs, src/lib.rs, tests/prop_time.rs; M | CT4–CT5, R11 |
| N3b — Lịch | Lịch 1970–9999 khớp Python; biên timezone đúng; input bất kỳ không panic | fixture/property, task | N3a | src/time.rs, src/lib.rs, tests/prop_time.rs, fixtures/civil.txt, tools/civil-reference.py; M | CT6, D3 |
| N3c — Compiler contract | Từ chối đúng 9 phép bị cấm; ca hợp lệ qua; mã lỗi sai bị checker bắt | trybuild + đối chứng E0000, task | N3b | Cargo.toml, tests/type_contracts.rs, tests/ui/valid_contracts.rs, tests/ui/type_boundaries.rs, tests/ui/type_boundaries.stderr; S | SC-CT4 |
| N4 — Clock giả | Kịch bản tất định; wall nhảy lùi không kéo mono lùi; overflow không sửa state | `cargo test --all-features`, task | N3 | src/fake_clock.rs, src/lib.rs, src/time.rs; S | CT4, SPEC §6.3 |
| N5a — Phân loại lỗi | ID/time có class và mã ổn định; mã đúng dạng; không trùng | unit, task | N3c | src/error.rs, src/lib.rs; S | CT7 |
| N5b — Log che dữ liệu | Redacted có dạng cố định; hasher chỉ cài một lần; test state tách binary | 2 binary + property, task | N5a | src/redact.rs, src/lib.rs, tests/redact_installed.rs, tests/redact_uninstalled.rs; M | CT8 |
| K1 — Checkpoint core | Property sâu qua; 0 normal dependency; Linux/Windows/Android check | checkpoint + cross `cargo check` | N3–N5 | không thêm code | SC-CT1–10 |
| P1a — Tên | Giữ nguyên Unicode; giới hạn và lỗi đúng; Debug/Display được che | unit/property, task | K1 | Cargo.toml, path-model/Cargo.toml, src/lib.rs, src/name.rs, tests/names.rs; M | PM1/PM13 |
| P1b — Path | Path độc bị từ chối; join/parent/leaf đúng; giới hạn byte/thành phần | unit/property, task | P1a | src/name.rs, src/lib.rs, tests/names.rs; M | PM2/PM13 |
| P2a — Khóa Unicode | Canonical casefold; giữ hai extra-fold; cố định bảng phiên bản | unit/property, task | P1b | Cargo.toml, src/key.rs, src/lib.rs, tests/keys.rs; M | PM3/PM11, ADR-006 |
| P2b — Tham chiếu và golden | Rust khớp Python ở repertoire chung; fingerprint full Unicode cố định; khóa ổn định | fixture/golden, task | P2a | Cargo.toml, fixtures/keys.reference, fixtures/keys.golden, tests/keys.rs, tools/key-reference.py; M | SC-PM8 |
| P3 — Kiểm theo profile | Linux/Windows/Android/strictest đúng biên; reserved app bị chặn; chỉ ValidPath chạm disk | bảng luật + compile-fail, task | P2 | src/target.rs, src/lib.rs, tests/rules.rs, tests/type_contracts.rs; M | PM5/PM12, I6 |
| P4 — Conflict và ignore | Đúng ví dụ D3; tên dài vẫn hợp lệ; mọi vùng app/system ignore đúng | unit/property, task | P3 | src/conflict.rs, src/ignore.rs, src/collide.rs, src/lib.rs, tests/conflict.rs; M | PM4/PM6–PM9 |
| K2 — Checkpoint path | Property sâu qua; golden keys qua; scope kiểm thực tế được ghi rõ | checkpoint | P2–P4 | không thêm code | SC-PM1–12 |

N0 đã qua trên máy mới: 47/47 ca đối chứng, khoảng 15.4 s. Không coi kiểm native là bằng chứng NTFS hay ColorOS đã qua oracle.

## Các lát dọc tiếp theo

Sprint2: C1 identity + known vectors (identity/lib/tests ≤5files); C2a envelope/domain/framing (context/wire/envelope/lib/tests ≤5); C2b HPKE (wrap/lib/tests ≤5); C3 STREAM (stream/context/lib/tests ≤5); C4 pairing/trust (pairing/trust/lib/tests ≤5 per increment). Chấp nhận tối đa3 mục: đúng context và vectors; tamper/hostile/replay bị chặn; task và security review qua. Drive D1 trait/fake, D2 proxy HTTP local, D3 OAuth+resumable/poll/quota; tối đa5files/increment và contract tests cục bộ, không gọi Google API thật.

Chi tiết task (≤5 file, acceptance, verify) được thêm trước khi code mỗi lát, theo đúng thứ tự dependency CAPABILITY-MAP:

1. Kênh Drive và identity-crypto: fake có hành vi thật, envelope/blob mã hóa, polling/resume/proxy và giới hạn request được kiểm bằng hợp đồng cục bộ. Viết SPEC-drive-channel và SPEC-identity-crypto trước.
2. Index + platform-adapters + engine: sync hai thư mục giả, giữ bản cũ, xung đột D3, journal/recovery. Mọi task ghi/xóa/rename mang nhãn **[HIGH-RISK]**, có ca lỗi và review đối kháng trước khi coi xong.
3. Scanner/transfer/runtime: phát hiện sửa, hash có điều kiện được kiểm, stream và queue có giới hạn; demo end-to-end và benchmark PERF.md.
4. Agent desktop: config tường minh, Web UI local, snapshot browse và tải lẻ; đóng gói Linux/Windows, kiểm build và trải nghiệm cục bộ.
5. UniFFI + Kotlin/Compose: Android sync có giới hạn job, trash 30 ngày, sync ngay, UI; cần SDK/NDK và kiểm thiết bị riêng.
6. Kiểm định trên ba thiết bị, Google Drive thật và triển khai: chỉ sau khi có quyền thực hiện các thao tác này; giữ đường khôi phục dữ liệu.

## Tự kiểm kế hoạch

- Module id và chiều phụ thuộc giữ nguyên; không có product dependency tới sim-harness hay spike.
- N1–P4 là hàm thuần, chưa có thao tác trên dữ liệu thật. Các kiểm filesystem Android/Windows còn cần thiết bị; không tạo kết quả oracle giả.
- Thử compiler với ca đối chứng sai mã lỗi trước khi chọn rustdoc hay trybuild cho hợp đồng kiểu.
- Tối ưu sau baseline, cùng dữ liệu/môi trường, ghi kết quả trong PERF.md; hiệu năng không thay thế tính đúng và khả năng khôi phục.
- Không commit/push tự động. Các ghi chú phiên và task status là điểm tiếp tục khi chuyển phiên.
