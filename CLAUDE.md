# cross-platform-file-sharing — rules cho agent

Đồng bộ thư mục 3 chiều + xem cây thư mục từ xa giữa Ubuntu 26.04 (máy công ty, sau proxy), Windows 11 Pro và Android (ColorOS 16).
Stack: Rust core/agent + app Android Kotlin. Kênh trao đổi giữa các máy là "depot" trên máy Windows ở nhà, mở qua Cloudflare Tunnel (D42, thay Google Drive của D13).

## Đọc trước khi làm bất cứ việc gì
1. `HANDOFF-cross-platform-file-sharing.md`: quy trình 5 phase, prompt mẫu, skill/persona/checklist cho từng phase.
2. `DECISIONS-cross-platform-file-sharing.md`: quyết định của chủ dự án. Đây là **nguồn sự thật**, không tự ý đổi.
3. `docs/discovery/01-proxy-findings.md`: các ràng buộc mạng đã đo.
4. Trạng thái hiện tại: `tasks/todo.md` (nếu có), `git status`, `git log --oneline -20`.

## Quy tắc cứng
- **Quyết định kỹ thuật/quy trình mới:** chủ dự án đã ủy quyền agent tự chốt theo D22. Chọn phương án phù hợp cho ứng dụng cá nhân, ghi lý do vào DECISIONS với ID mới và kiểm chứng; ưu tiên hoạt động đúng, an toàn dữ liệu và hiệu năng có số đo. Các cổng duyệt tài liệu/kế hoạch của HANDOFF dùng làm điểm tự kiểm kỹ thuật, không hỏi lại từng chi tiết. Chỉ hỏi khi cần quyền chưa được cấp hoặc đổi mục đích/phạm vi sử dụng; quyết định thay thế vẫn ghi `Supersedes Dx`. Không coi quyền tự quyết là bằng chứng bản nháp đã qua kiểm chứng.
- **Không lách proxy công ty**: không VPN, không reverse tunnel, không tunnel qua DNS, không ngụy trang traffic. Chỉ dùng `HTTP CONNECT` qua proxy chính thức tới các endpoint đã chốt trong DECISIONS (hiện là tên miền depot qua Cloudflare, theo D42). `cloudflared` của D42 chỉ chạy trên máy Windows ở nhà, không bao giờ trên máy công ty. Ngoại lệ duy nhất (D40, chủ dự án chọn): git over SSH tới `ssh.github.com:443` qua CONNECT của proxy chính thức, chỉ để push/fetch repo của dự án.
- **Không chạm dữ liệu thật trước Phase 5.** Test chỉ trên thư mục tạm hoặc dữ liệu giả. Mọi thao tác xóa/di chuyển/ghi đè phải đi qua lớp thao tác path có giới hạn: root trong allowlist, `realpath` trước khi kiểm tra, sâu ≥1 cấp dưới root, có bằng chứng sở hữu.
- **Không commit secret**: khóa thiết bị, private key, token (kể cả token/credential của Cloudflare Tunnel), thông tin đăng nhập. Log ở mức `info` không được chứa nội dung file hay đường dẫn đầy đủ.
- **Không upload dữ liệu ra Internet để test** (vd `proxy_probe.py --upload-test`) khi chưa được chủ dự án đồng ý.
- **Hành động khó đảo ngược** (deploy, xóa dữ liệu kể cả trên depot, thay đổi cấu hình Cloudflare/tên miền, cài service lên máy công ty) → dừng lại và xin xác nhận.
- Proxy cho service phải **cấu hình tường minh**. Trên máy 26.04 thật, cả shell lẫn unit `systemd --user` đều không có biến proxy (xem `docs/discovery/03-relay-spike.md` mục 5).
- **Đọc CONSTRAINTS.md trước khi code, không hạ bar để cho pass.**

## Skills pack
- Vị trí trên máy này: `/home/tun/.codex/plugins/cache/agent-skills/agent-skills/0.6.12/` (`skills/`, `agents/`, `references/`). Plugin của Addy Osmani; manifest marketplace ghi `addy-agent-skills`.
- Skill: nạp `skills/<tên>/SKILL.md` trước khi dùng workflow; tên trong danh mục phiên Codex có tiền tố `agent-skills:` (vd `agent-skills:spec-driven-development`). Trong Claude Code, gọi bằng Skill tool theo tên. Slash command: `/spec` `/plan` `/build` `/test` `/review` `/ship` `/constraints`.
- Persona: `code-reviewer` | `security-auditor` | `test-engineer`, hướng dẫn nằm ở `agents/<persona>.md`. Khi workflow yêu cầu review bằng persona, nạp hướng dẫn tương ứng cho agent review. Trong Claude Code, dùng Agent tool với `subagent_type` tương ứng. Persona không được gọi persona khác.

## Lệnh
Theo D25, triển khai liên tục các Sprint; không dừng ở gate tài liệu hay để hỏi từng mục. Ghi quyết định/câu hỏi vào `tasks/pending-owner.md`, gom một lần sau Sprint cuối. Tự xử lý lỗi kiểm tra, không hạ bar; giữ các lệnh cấm thao tác cụ thể ở trên.

Lệnh build và test ở `SPEC.md` §3. Các kiểm tra chất lượng chạy theo giai đoạn (`CONSTRAINTS.md` §4):
- `tools/check.sh fast` sau mỗi lần sửa file;
- `tools/check.sh task` trước khi báo xong một task và trước mỗi commit;
- `tools/check.sh checkpoint` ở mỗi checkpoint (thay cho CI khi chưa có CI).

## Kết thúc mỗi phiên
Ghi vào `tasks/todo.md`: task đã xong, task kế tiếp, file đã thay đổi, lệnh verify kèm kết quả, câu hỏi/rủi ro còn mở, và các phê duyệt đang chờ.
