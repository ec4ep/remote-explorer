# 03 — Spike relay và đường WSS qua proxy (Phase 1, P1.1)

- **Ngày:** 2026-10-01
- **Máy đo:** host `test` (Ubuntu 24.04.2, cùng mạng công ty). ⚠️ Chưa phải máy Ubuntu 26.04 thật.
- **Trạng thái:** đang làm.
  - Relay Oracle: chờ Q4 (home region) và VM.
  - Client Rust: chờ quyết định nơi build, vì ổ đĩa host `test` gần đầy (mục 4).
- **Code:** [`spikes/relay-echo/`](../../spikes/relay-echo/). Đây là code bỏ đi sau Phase 1, chỉ kết luận ở file này được giữ lại.

## 1. Công cụ

| File | Vai trò |
|---|---|
| `echo_server.py` | Echo WSS trên nhiều cổng (443 + 8443 trên VM), dùng cert tự ký. Chỉ phục vụ một path bí mật, sai path thì trả 404, để máy quét không rút được băng thông của VM. Lệnh `dl:<n>` / `ul:<n>` (tối đa 256 MiB) dùng để đo throughput. Tắt keepalive phía server và tắt nén: client tự điều khiển heartbeat, còn nén deflate sẽ làm sai số đo |
| `measure.py` | Client đo. Đi qua proxy (`--proxy`, hoặc `https_proxy`/`HTTPS_PROXY` có tôn trọng `no_proxy`), hoặc `--direct`. Pin cert tự ký của relay (`--cert`). Ping mỗi `--interval` giây trong `--duration` giây, rớt thì kết nối lại. Khi proxy từ chối CONNECT, ghi lại status, `Via`, `X-Squid-Error` và đoạn đầu block page. Log không chứa path bí mật. Có `--json`. `--upload-bytes` chỉ chạy khi chủ dự án đồng ý |
| `make_cloud_init.sh` | Sinh cloud-init cho instance A1 chạy "Canonical Ubuntu 24.04". File này cài echo server thành service systemd (user riêng, `CAP_NET_BIND_SERVICE`, không chạy root) và mở 443/8443 trong `/etc/iptables/rules.v4`. **Không cần SSH.** Output nằm ngoài repo vì chứa private key tạm. Script từ chối sinh lại khi output đã tồn tại, để không làm lệch cert đã pin |

API `websockets` 16.1.1 được đối chiếu với mã nguồn đã cài (`asyncio/server.py`, `asyncio/client.py`, `proxy.py`). Docs: <https://websockets.readthedocs.io/en/stable/reference/asyncio/server.html>, <https://websockets.readthedocs.io/en/stable/reference/asyncio/client.html>, <https://websockets.readthedocs.io/en/stable/topics/proxies.html>. Với URI `wss://`, thư viện chọn proxy theo thứ tự `wss` → `socks` → `https` lấy từ `urllib.request.getproxies()`, **không** rơi về `http_proxy` (`websockets/proxy.py`, hàm `get_proxy`).

## 2. Kết quả trên host `test`

### 2.1 Thử cục bộ (127.0.0.1, đi thẳng vì `127.0.0.1` nằm trong `no_proxy`)

| Ca | Kết quả |
|---|---|
| Cổng 18443: mở kết nối, dl 50 MB, ul 20 MB, echo, 5 ping | PASS, exit 0 |
| Cổng thứ hai 18444 | PASS |
| Sai path | `HTTP 404` được ghi lại, exit 1 |
| Pin sai cert | `CERTIFICATE_VERIFY_FAILED` được ghi lại, exit 1 |
| `dl` vượt 256 MiB | Server trả `error:size…`, được ghi lại, exit 1 |

### 2.2 Qua proxy công ty tới echo công khai `wss://echo.websocket.org`

| Phép đo | Kết quả |
|---|---|
| Smoke 65 giây, heartbeat 20 giây | Mở kết nối mất 0.64 s, TLSv1.3, echo 217 ms, 3/3 pong, RTT ~217 ms. Proxy lấy từ `https_proxy` (`proxy.hcm.fpt.vn:80`) |
| Soak 30 phút, heartbeat 20 giây | ĐANG CHẠY. Số liệu thô: `ws-soak-public-echo-test-20261001.{txt,json}` |

Nếu soak bị rớt thì chưa phân biệt được lỗi do proxy hay do server công khai. Phép đo quyết định là soak tới relay Oracle (mục 3).

## 3. Relay Oracle (chưa làm)

### 3.1 Dữ kiện từ docs Oracle (đọc ngày 2026-10-01)

| Dữ kiện | Nguồn |
|---|---|
| A1 Always Free: "1,500 OCPU hours and 9,000 GB hours per month … equivalent to 2 OCPUs and 12 GB of memory". Con số 4 OCPU / 24 GB trong nhiều tài liệu cũ **không còn đúng** | <https://docs.oracle.com/en-us/iaas/Content/FreeTier/resourceref.htm> |
| "You must create the Always Free compute instances in your home region." | như trên |
| Thu hồi khi idle: trong 7 ngày, CPU p95 < 20%, network < 20%, memory < 20% (memory chỉ áp dụng cho A1). Khớp R1 | như trên |
| 10 TB/tháng dữ liệu đi ra | như trên |
| Image có sẵn firewall chỉ cho SSH. Mở port bằng cách sửa `/etc/iptables/rules.v4` rồi `iptables-restore`, **không** dùng UFW (có thể làm instance không boot được) | <https://docs.oracle.com/en-us/iaas/Content/Compute/References/images.htm>, <https://docs.oracle.com/en-us/iaas/Content/Compute/known-issues.htm> |
| Initialization script (cloud-init) nằm ở Advanced options → Management, tổng tối đa 32 000 byte, không được làm instance reboot | <https://docs.oracle.com/en-us/iaas/Content/Compute/Tasks/launchinginstance.htm> |
| Cloud Shell mặc định chỉ tới được tài nguyên nội bộ OCI ở home region, trừ khi bật Cloud Shell Public Network. Vì vậy dựng VM bằng cloud-init, không qua SSH | <https://docs.oracle.com/en-us/iaas/Content/API/Concepts/cloudshellintro.htm> |

**UNVERIFIED:** nội dung `/etc/iptables/rules.v4` trên image Ubuntu của Oracle. Lệnh `sed` trong cloud-init chèn 2 rule ACCEPT lên trước dòng `-A INPUT` đầu tiên. Lệnh đã chạy đúng trên một file mẫu viết theo trí nhớ. Phải kiểm tra trên VM thật.

### 3.2 Kế hoạch đo (P1.1 bước 2–3)

1. `spikes/relay-echo/make_cloud_init.sh` sinh file, chủ dự án tải lên khi tạo instance. Cấu hình instance: Ubuntu 24.04, `VM.Standard.A1.Flex` 1 OCPU / 6 GB, public subnet, có public IPv4.
2. Security list: mở ingress TCP 443 và 8443, nguồn là IP egress của proxy. Trên host `test` IP đó là `42.113.52.189/32`; cần xác nhận lại bằng probe trên máy 26.04.
3. Từ host `test`, sau đó từ máy 26.04, chạy `measure.py wss://<IP>:443/<path> --cert <cert.pem> --download-bytes 50000000 --duration 1800`, rồi chạy lại với 8443. Upload chỉ chạy khi chủ dự án đồng ý (Q2).
4. Theo dõi vài ngày xem Skyhigh có chặn hay phân loại IP relay không (R5).

## 4. Client Rust (P1.1 bước 4): đang chặn

Host `test` có `/` còn 4.0 GB (dùng 97%). Volume group `vg0` không còn dung lượng trống. Swap đã dùng 6.4/6.6 GiB. Máy đang chạy nhiều container của người khác (mssql, prometheus, airflow, fluentbit/vector…). Ước lượng toolchain Rust cộng crate và build của spike là 1.2–1.6 GB (UNVERIFIED, chưa cài để đo). Đang chờ chủ dự án chọn:
- (A) chuyển agent sang máy 26.04;
- (B) cài tối thiểu ở đây;
- (C) chủ dự án tự build trên máy thật;
- (D) giải phóng ổ đĩa trước.

## 5. Câu hỏi còn mở

- [ ] Q1: probe trên máy 26.04 thật (chủ dự án chạy, lệnh đã gửi trong phiên).
- [ ] Q4: home region Oracle.
- [ ] CONNECT tới IP Oracle trên 443/8443 có qua được Skyhigh không, và có bị chặn sau vài ngày không.
- [ ] Tunnel sống tối đa bao lâu. Cần ≥30 phút với relay Oracle, lý tưởng là 24 giờ.
- [ ] Q2: upload qua proxy (chờ đồng ý).
- [ ] Nơi build Rust (mục 4).

### Session note — 2026-10-01 18:20 (UTC+7) — Phase 1
- Phạm vi và quyết định trong phiên: P1.1. Chủ dự án đã duyệt 3 việc:
  - `git init` và commit local. Không push lên git công ty; sau này dùng GitHub cá nhân (DECISIONS **D11**).
  - Agent làm trên host `test`, chủ dự án chạy probe và spike trên máy 26.04.
  - Cài `rustup` trên host `test`. Việc này **đang tạm dừng** vì ổ đầy 97% (mục 4).
- Task đã xong: `8d25f4b` (tài liệu gốc), `79368b9` (D11), `b481886` (spike relay-echo + cloud-init). Đã test cục bộ và smoke qua proxy.
- Task kế tiếp: hoàn tất soak 30 phút tới echo công khai (đang chạy) → khi có VM thì đo relay Oracle (mục 3.2) → client Rust (mục 4).
- File thay đổi và working tree: file này, cộng `ws-soak-public-echo-test-20261001.{txt,json}` đang được ghi và chưa commit. Cloud-init thật nằm **ngoài repo** ở `/root/.local/state/relay-echo-spike/`, chứa private key tạm.
- Verify đã chạy:
  - 5 ca cục bộ của `measure.py` (mục 2.1): đúng kỳ vọng.
  - `measure.py wss://echo.websocket.org/ --interval 20 --duration 65` qua proxy: 3/3 pong.
  - `make_cloud_init.sh`: YAML hợp lệ (PyYAML), file nhúng giống hệt bản gốc, guard chặn sinh lại hoạt động. `py_compile` và `bash -n` sạch.
- Câu hỏi, rủi ro và phê duyệt đang chờ:
  - Q4 (home region).
  - Chọn A/B/C/D cho Rust.
  - Q1 (probe trên máy thật).
  - Q2 (upload).
  - R8–R11 chưa được xác nhận.
  - Commit đang ký `danhdc4 <danhdc4@fpt.com>` (cấu hình riêng repo). Nếu muốn email khác thì đổi trước lần push đầu.
