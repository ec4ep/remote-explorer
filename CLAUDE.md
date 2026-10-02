# cross-platform-file-sharing — rules cho agent

Đồng bộ thư mục 3 chiều + xem cây thư mục từ xa giữa Ubuntu 26.04 (máy công ty, sau proxy), Windows 11 Pro và Android (ColorOS 16).
Stack: Rust core/agent + app Android Kotlin. Kênh trao đổi giữa các máy là Google Drive cá nhân của chủ dự án (D13, thay cho relay Oracle).

## Đọc trước khi làm bất cứ việc gì
1. `HANDOFF-cross-platform-file-sharing.md`: quy trình 5 phase, prompt mẫu, skill/persona/checklist cho từng phase.
2. `DECISIONS-cross-platform-file-sharing.md`: quyết định của chủ dự án. Đây là **nguồn sự thật**, không tự ý đổi.
3. `docs/discovery/01-proxy-findings.md`: các ràng buộc mạng đã đo.
4. Trạng thái hiện tại: `tasks/todo.md` (nếu có), `git status`, `git log --oneline -20`.

## Quy tắc cứng
- **Quyết định mới** (SPEC/DECISIONS chưa trả lời, mà ảnh hưởng hành vi, kiến trúc hoặc phạm vi) → hỏi chủ dự án qua skill `interview-me`, mỗi lần một câu, kèm phỏng đoán → ghi vào DECISIONS với ID mới (`Supersedes Dx` nếu thay thế quyết định cũ). Không suy diễn "đã duyệt" từ hội thoại cũ.
- **Không lách proxy công ty**: không VPN, không reverse tunnel, không tunnel qua DNS, không ngụy trang traffic. Chỉ dùng `HTTP CONNECT` qua proxy chính thức tới các endpoint đã chốt trong DECISIONS (hiện là Google API, theo D13).
- **Không chạm dữ liệu thật trước Phase 5.** Test chỉ trên thư mục tạm hoặc dữ liệu giả. Mọi thao tác xóa/di chuyển/ghi đè phải đi qua lớp thao tác path có giới hạn: root trong allowlist, `realpath` trước khi kiểm tra, sâu ≥1 cấp dưới root, có bằng chứng sở hữu.
- **Không commit secret**: khóa thiết bị, private key, token (kể cả OAuth client secret và refresh token của Google), thông tin đăng nhập. Log ở mức `info` không được chứa nội dung file hay đường dẫn đầy đủ.
- **Không upload dữ liệu ra Internet để test** (vd `proxy_probe.py --upload-test`) khi chưa được chủ dự án đồng ý.
- **Hành động khó đảo ngược** (deploy, xóa dữ liệu kể cả trên Drive, thay đổi Google Cloud project/OAuth, cài service lên máy công ty) → dừng lại và xin xác nhận.
- Proxy cho service phải **cấu hình tường minh**. Trên máy 26.04 thật, cả shell lẫn unit `systemd --user` đều không có biến proxy (xem `docs/discovery/03-relay-spike.md` mục 5).

## Skills pack
- Vị trí trên máy này: `/root/.claude/plugins/marketplaces/addy-agent-skills/` (`skills/`, `agents/`, `references/`).
- Skill: gọi bằng Skill tool theo tên (vd `spec-driven-development`). Slash command: `/spec` `/plan` `/build` `/test` `/review` `/ship` `/constraints`.
- Persona: dùng Agent tool với `subagent_type` = `code-reviewer` | `security-auditor` | `test-engineer`. Persona không được gọi persona khác.

## Lệnh
Sẽ chốt trong `SPEC.md` ở Phase 1. Dự kiến: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`; Android: `./gradlew testDebugUnitTest`.

## Kết thúc mỗi phiên
Ghi vào `tasks/todo.md`: task đã xong, task kế tiếp, file đã thay đổi, lệnh verify kèm kết quả, câu hỏi/rủi ro còn mở, và các phê duyệt đang chờ.
