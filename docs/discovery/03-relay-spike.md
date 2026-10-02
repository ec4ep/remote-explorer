# 03 — Spike relay và đường WSS qua proxy (Phase 1, P1.1)

- **Ngày:** 2026-10-01
- **Máy đo:** host `test` (Ubuntu 24.04.2, cùng mạng công ty). ⚠️ Chưa phải máy Ubuntu 26.04 thật.
- **Trạng thái:** đang làm.
  - Máy 26.04 thật: probe và spike **xong** (mục 5).
  - Client Rust qua proxy, kể cả dưới `systemd --user`: **xong** (mục 4).
  - Relay Oracle: chờ Q4 (home region) và VM.
- **Code:** [`spikes/relay-echo/`](../../spikes/relay-echo/) và [`spikes/rust-proxy-ws/`](../../spikes/rust-proxy-ws/). Đây là code bỏ đi sau Phase 1, chỉ kết luận ở file này được giữ lại.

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
| Soak 30 phút, heartbeat bằng ping mỗi 20 giây | 3 phiên, 2 lần rớt, cả hai đều ở **612.7 s**. Lỗi là `ConnectionClosedError` (không có close frame), nối lại sau ~6 s. 85/87 pong, RTT 207/209/253 ms (min/trung vị/max). Số liệu thô: `ws-soak-public-echo-test-20261001.{txt,json}` |
| Soak 12.5 phút, heartbeat bằng text echo mỗi 20 giây | Vẫn rớt ở **607.5 s**, cùng loại lỗi, nối lại sau ~5 s. 35/36 echo, RTT 203/215/219 ms. Số liệu thô: `ws-soak-public-echo-text-test-20261001.{txt,json}` |

**Kết luận:** mỗi kết nối trên đường này bị giới hạn cứng khoảng **10 phút**, kể cả khi dữ liệu đi lại liên tục.
- Trang của echo server chỉ ghi "Connections timeout after 10 minutes of inactivity" (<https://websocket.org/tools/websocket-echo-server>). Nhưng heartbeat bằng text vẫn bị cắt, nên có hai khả năng: server thực ra cắt theo tuổi kết nối, hoặc proxy (Squid/Skyhigh) giới hạn tuổi của tunnel CONNECT.
- Soak ≥30 phút tới relay Oracle (mục 3.2) sẽ phân định, vì server đó của mình và không có giới hạn này.

Dù bên nào cắt, thiết kế (ADR-004) phải coi mất kết nối định kỳ là chuyện bình thường:
- reconnect nhanh (mở lại đo được ~0.5 s);
- message idempotent (I4);
- file truyền theo chunk và resume được (D8).

Nếu là proxy cắt thì nên cân nhắc mở sẵn kết nối mới trước mốc 10 phút rồi mới đóng kết nối cũ.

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

## 4. Client Rust (P1.1 bước 4)

Lúc đầu host `test` chỉ còn 4.0 GB trên `/` (97%). Chủ dự án chọn build ngay trên host này. Đến lúc cài thì `/` đã còn 21 GB vì có người vừa dọn ổ.
- **Toolchain:** rustc 1.98.1 stable, profile minimal kèm clippy và rustfmt, khoảng 620 MB. `rustup-init` khớp checksum với file `.sha256` chính thức.
- **Build:** `target/` của spike khoảng 170 MB (profile dev, `debug = false`, build với `-j 4`).

**Cách làm** (`spikes/rust-proxy-ws/src/main.rs`):
1. Tự gửi `CONNECT host:port` tới proxy, rồi đọc response head **từng byte** để không nuốt mất byte nào của TLS phía sau.
2. Proxy trả 200 thì chạy `tokio-rustls` (provider `ring`), rồi `tokio_tungstenite::client_async` trên chính stream đó.
3. TLS có hai chế độ: pin SHA-256 của cert, dùng verifier riêng nhưng vẫn kiểm chữ ký handshake; hoặc `webpki-roots`.
4. Chọn proxy theo thứ tự: `--proxy` hoặc `--direct`, rồi `https_proxy`, rồi `HTTPS_PROXY`. Có tôn trọng `no_proxy`.
5. Heartbeat: gửi ping mỗi `--interval` giây. Pong phải về trước khi tới hạn ping kế tiếp. Giữa hai ping client vẫn đọc frame liên tục.

Phiên bản lấy từ `Cargo.lock`: tokio 1.53.1, tokio-rustls 0.26.6, rustls 0.23.45, tokio-tungstenite 0.30.0, webpki-roots 1.0.9. `cargo fmt --check` và `cargo clippy --all-targets -- -D warnings` đều sạch.

| Ca | Kết quả |
|---|---|
| R1. Cục bộ, pin đúng, đi thẳng vì `127.0.0.1` khớp `no_proxy` | 6/6 pong, exit 0 |
| R2. Pin sai | `invalid peer certificate: ApplicationVerificationFailure`, exit 1 |
| R3. Pin ở dạng `AA:BB:…` (fingerprint do openssl in ra) | Được chấp nhận, exit 0 |
| R4. Không pin, server dùng cert tự ký | webpki từ chối (`CaUsedAsEndEntity`), exit 1 |
| R5. Qua proxy lấy từ `https_proxy`, tới `wss://echo.websocket.org` | CONNECT 161 ms, TLS 222 ms (TLS 1.3), WebSocket 439 ms (HTTP 101), echo 210 ms, 3/3 pong, RTT ~209 ms |
| R6. `--proxy` tường minh, đã xóa hết biến proxy | 2/2 pong |
| R7. CONNECT tới cổng 80 | `HTTP/1.1 403 Forbidden X-Squid-Error: ERR_ACCESS_DENIED 0`, exit 1. Khớp với kết quả probe |

### 4.1 Proxy dưới systemd

| Ca | Kết quả |
|---|---|
| S1. Unit hệ thống tạm (`systemd-run … env`) | 0 biến proxy |
| S2. Unit `--user` tạm, có `UnsetEnvironment=` cho các biến proxy | 0 biến proxy |
| S3. Unit `--user`, không cấu hình gì | **Tự có** `https_proxy`; client chạy được, 2/2 pong |
| S4. Unit `--user`, đã xóa biến proxy, dùng `--proxy` tường minh | 2/2 pong |

**Nguồn gốc của S3:** symlink `/usr/lib/environment.d/99-environment.conf -> /etc/environment`. Generator `30-systemd-environment-d-generator` tự sinh các biến proxy từ file đó mà không cần session đăng nhập nào.
- `environment.d(5)` của systemd 255 trên máy viết: "For backwards compatibility, a symlink to /etc/environment is installed, so this file is also parsed."
- `systemd.exec(5)` viết rằng `UnsetEnvironment=` "is applied as final step … it may undo assignments from any configuration source, including assignments made through Environment=". Vì vậy S4 truyền proxy bằng tham số, đóng vai file config.

**Hệ quả cho ADR:** agent Ubuntu chạy dưới `systemd --user` sẽ có proxy từ `/etc/environment` một cách ngầm định. Vẫn phải giữ quy tắc proxy tường minh (CLAUDE.md, D6): agent đọc proxy từ file config của chính nó và log ra nguồn proxy đã dùng. Trên máy 26.04 cần kiểm tra lại symlink này.

## 5. Máy Ubuntu 26.04 thật (`isc-B550M-AORUS-ELITE`, 172.30.41.27)

Agent truy cập máy bằng SSH từ host `test` với user `binh1`. Key riêng chỉ nhận kết nối từ `172.27.62.139` và có tùy chọn `restrict`. Chủ dự án đã xác minh host key `SHA256:MerJg4nU…` và yêu cầu giữ key này lại cho các dự án sau. Mọi file nằm trong `~/cpfs-spike/` (22 MB): không dùng sudo, không cài service.

| Hạng mục | Kết quả |
|---|---|
| Hệ điều hành | Ubuntu 26.04.1 LTS, kernel 7.0.0, Python 3.14.4, glibc 2.43, uutils coreutils 0.8.0, sudo-rs 0.2.13. Shell đăng nhập là zsh |
| Nơi cấu hình proxy | `/etc/environment` chỉ có `PATH`. Proxy nằm ở GNOME (`mode 'manual'`, `proxy.hcm.fpt.vn:80`), apt, `docker.service.d` và `snapd.service.d`. Shell qua SSH **không có** biến proxy nào |
| `systemd --user` | Symlink `99-environment.conf -> /etc/environment` vẫn có, nhưng file đó không chứa proxy, nên unit `--user` có **0 biến proxy**. `binh1` đã bật Linger |
| Đồng hồ (R11) | `System clock synchronized: no`, NTP inactive, máy không có `chronyc`. Đồng hồ **chậm ~55 s**: −54.7 s so với host `test` (đã đồng bộ), và cùng mức so với header `Date` của Cloudflare qua proxy |
| Probe `--long --proxy …` | Khớp host `test`. Riêng IP egress là **`42.113.52.190`**, download **53 Mbit/s**. Heartbeat 15 s sống đủ 300 s trên cả 2 echo server. Số liệu thô: `proxy-probe-isc-B550M-AORUS-ELITE-20261002.{txt,json}` |
| Client Rust, shell, `--proxy` | 2/2 pong, CONNECT 47 ms, TLS 98 ms, RTT ~208 ms |
| Client Rust, cổng 80 | `403 Forbidden X-Squid-Error: ERR_ACCESS_DENIED 0` |
| Client Rust dưới `systemd-run --user`, `--proxy` | 2/2 pong |
| `measure.py`, `--proxy` | 3/3 pong, RTT ~210 ms |

Log của các lần chạy: `spike-runs-ubuntu2604-20261002.txt`. Giờ trong file này là giờ của máy 26.04, tức chậm ~55 s.

**Hệ quả:**
- Trên máy thật, agent **chỉ chạy được nếu cấu hình proxy tường minh**: env không có, và `/etc/environment` cũng không có.
- Security list của relay phải cho phép cả `42.113.52.189` lẫn `42.113.52.190`.
- R11 đã thấy trên máy thật: thiết kế không được dựa vào đồng hồ, đúng như ADR-003 dự kiến.
- Việc bật NTP/NTS trên máy công ty là chuyện của chủ dự án hoặc IT, không thuộc phạm vi dự án.

## 6. Câu hỏi còn mở

- [x] Q1: probe trên máy 26.04 thật (mục 5).
- [x] Q4: Singapore (DECISIONS D12).
- [ ] CONNECT tới IP Oracle trên 443/8443 có qua được Skyhigh không, và có bị chặn sau vài ngày không.
- [ ] Giới hạn ~10 phút mỗi kết nối (mục 2.2) do echo server hay do proxy? Phân định bằng soak ≥30 phút tới relay Oracle, lý tưởng là 24 giờ. Nếu do proxy thì đề xuất rủi ro mới **R12**, chờ chủ dự án xác nhận rồi mới chép vào DECISIONS.
- [ ] Q2: upload qua proxy (chờ đồng ý).
- [x] Nơi build Rust: host `test` (mục 4).

### Session note — 2026-10-02 09:15 (UTC+7) — Phase 1
- Phạm vi và quyết định trong phiên: P1.1.
  - DECISIONS **D11** (remote là GitHub cá nhân) và **D12** (home region Singapore).
  - Build Rust trên host `test`.
  - Agent SSH vào máy 26.04 (`cpfs-ubuntu2604` trong `~/.ssh/config` của root@test). Chủ dự án yêu cầu **giữ** key này.
- Task đã xong:
  - Spike relay-echo, client Rust, heartbeat text, 2 soak.
  - Probe và spike trên máy 26.04.
  - Commit gần nhất: xem `git log`.
- Task kế tiếp: chủ dự án đăng ký Oracle (Singapore), tải API key `~/.oci/cpfs_oci_api_key_public.pem` lên (fingerprint `a3:da:6b:09:…:45:f2`) và gửi user/tenancy OCID. Sau đó agent cài OCI CLI và dựng VM theo kế hoạch ở mục 3.2, **sau khi chủ dự án trả lời "duyệt"**. Rồi đo soak ≥30 phút từ cả 2 máy.
- File thay đổi và working tree: `01-proxy-findings.md`, file này và số liệu thô của máy 26.04. Cloud-init nằm ngoài repo ở `/root/.local/state/relay-echo-spike/`.
- Verify đã chạy: probe `--long` trên 26.04, các ca E1–E5 (mục 5), cùng các ca R1–R7, S1–S4 và 2 soak trên host `test`.
- Câu hỏi, rủi ro và phê duyệt đang chờ:
  - "Duyệt" kế hoạch dựng VM Oracle.
  - Q2 (upload).
  - R8–R11 chưa được xác nhận. R11 đã thấy trên máy thật (lệch −55 s).
  - Giới hạn ~10 phút mỗi kết nối.
  - Root trên host `test` dùng chung, nên các private key ở `~/.ssh` và `~/.oci` lộ với mọi admin của host này.
