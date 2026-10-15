# Sprint triển khai liên tục

D25: không dừng để xin duyệt tài liệu. Mỗi lát chạy kiểm phù hợp, sửa lỗi và đi tiếp. Chi tiết nền tảng ở `tasks/plan.md`; ghi kết quả thật trong `tasks/todo.md`. Ranh giới module giữ CAPABILITY-MAP. Mọi thao tác filesystem/crypto có review đối kháng trước khi coi hoàn tất.

| Sprint | Task / kết quả bắt buộc | Kiểm hoàn thành |
|---|---|---|
| 0 — Công cụ | N0 bootstrap, Rust targets, C15; toolchain pin | native task, controls |
| 1 — Hợp đồng | N1–N5 core-types; K1; P1–P4 path-model; K2 | property sâu, compiler contracts, fixtures độc lập, cross-check |
| 2 — Kênh và mã hóa | DriveChannel + fake durable; proxy tường minh, polling, quota/backoff, resumable upload; identity, pairing/trust/revoke, envelope và chunk E2E | hợp đồng fake/HTTP local, hostile payload, auth/tag tamper, retry/resume, security review |
| 3 — State và filesystem | Index SQLite, vectors/tombstones/journal; guarded adapters, atomic write, native/app trash, rename, recovery | temp dirs, traversal/symlink/race controls, failpoint/restart, compiler path profile |
| 4 — Phân xử | sync-engine D3/D4; sim-harness 3 thiết bị; idempotency, rename, hub-offline pause | toàn ma trận edit/delete/conflict, randomized ordering, I1–I5 |
| 5 — Truyền và phát hiện | scanner ổn định/hash/cache; transfer streaming/chunk/resume/priority/rate cap; demo đồng bộ 3 root giả | sửa/tạo/rename/xóa end-to-end, lỗi/restart, file lớn và tài liệu không bị nghẽn |
| 6 — Desktop và browse | core-runtime/config/health; agent desktop + Web UI localhost; snapshots có tuổi, queue tải lẻ, tạo sync item | demo CLI/Web UI thực, validation/auth local, keyboard/error states, browse không có remote mutation |
| 7 — Android | core-ffi UniFFI; Kotlin/Compose; WorkManager/Sync ngay, quyền storage/ColorOS, trash 30 ngày | build Rust ARM64 và APK, unit/lint, native bridge smoke khi có emulator cục bộ |
| 8 — Gói và hiệu năng | Linux/Windows/APK artifact; runbook/rollback; benchmark scan/transfer/resume; tối ưu được đo; cuối review 3 persona | full native checkpoint, build khả dụng, số đo release, review findings sửa hoặc giới hạn được ghi rõ |

Spec của module được viết ngắn trước lát cần dùng, không chờ một cổng duyệt toàn bộ. Các task thẩm định Google/thiết bị/dữ liệu thật nằm ngoài quyền thực thi hiện tại; artifact và hướng dẫn được chuẩn bị, câu hỏi gom trong `pending-owner.md`.
