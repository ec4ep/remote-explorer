# 01 — Phát hiện về proxy công ty (Discovery)

- **Ngày đo:** 2026-10-01
- **Máy đo:** host `test`, Ubuntu 24.04.2, kernel 6.8, IP private `172.27.62.139/24`, cùng mạng công ty với máy Ubuntu 26.04 thật
- **Công cụ:** [`tools/proxy_probe.py`](../../tools/proxy_probe.py). Chỉ dùng stdlib Python và mặc định chỉ đọc. Số liệu thô: `proxy-probe-test-20261001.json`, `proxy-probe-long-test-20261001.{json,txt}`

> ⚠️ Đây là số đo trên **máy test**, chưa phải máy Ubuntu 26.04 thật. Máy công ty thật có thể dùng proxy khác: PAC/WPAD, proxy có xác thực NTLM/Kerberos, hoặc agent VPN của công ty. **Việc đầu tiên của Phase 1 là chạy lại probe trên máy thật** (xem mục 5).

## 1. Proxy được cấu hình ở đâu trên máy test

| Nơi | Giá trị | Ai đọc nó |
|---|---|---|
| Shell env (`/etc/environment`) | `http_proxy` = `https_proxy` = `http://proxy.hcm.fpt.vn:80`, có `no_proxy`/`NO_PROXY` | Shell login, phần lớn CLI, và unit `systemd --user` (qua `/usr/lib/environment.d/99-environment.conf`, xem [03 mục 4](03-relay-spike.md)). **Không có** `HTTPS_PROXY` viết hoa |
| `/etc/apt/apt.conf.d/apt.conf` | `Acquire::http(s)::proxy "http://proxy.hcm.fpt.vn:80/"` | Chỉ apt |
| `/etc/systemd/system/docker.service.d/http-proxy.conf` | `http_proxy`, `https_proxy`, `NO_PROXY` | Chỉ Docker daemon |
| GNOME (`org.gnome.system.proxy`) | `none` | Ứng dụng desktop GNOME |

**Hệ quả:** service hệ thống (`systemd --system`) **không thấy** các biến này. Unit `systemd --user` thì thấy, vì generator `environment.d` đọc `/etc/environment` qua một symlink (đo ngày 2026-10-01, xem 03 mục 4). Dù vậy, agent sync vẫn phải nhận cấu hình proxy **tường minh** (file config hoặc `Environment=` trong unit) để không phụ thuộc vào một file do quản trị máy quản lý, và phải tự đọc cả biến chữ thường lẫn chữ hoa.

## 2. Kết quả đo

| Hạng mục | Kết quả |
|---|---|
| Chuỗi proxy | `Via: 1.1 118.70.7.99/.100 (Skyhigh Secure Web Gateway 12.2.15)`, `1.1 Squid-Cache (squid/3.5.20)`. `proxy.hcm.fpt.vn` → `42.113.52.189/.190`. IP egress ra Internet: `42.113.52.189` |
| Xác thực proxy | **Không cần** (không có 407) |
| Direct TCP ra Internet (80/443/22/22000) | **Bị chặn**, timeout |
| Direct UDP (STUN 19302/3478, kể cả STUN của DERP Tailscale) | **Bị chặn**, không có phản hồi |
| DNS | Resolver nội bộ phân giải được tên miền bên ngoài |
| CONNECT qua proxy | **Chỉ được tới 443, 8080, 8443.** Port 80/22/22000/22067/7844 → `403 ERR_ACCESS_DENIED` (Squid) |
| CONNECT tới **IP literal** (`1.1.1.1:443`) | **Được** → hướng relay dùng IP + cert pin là khả thi, nhưng phải test với IP Oracle thật |
| TLS interception | **Không có**: 12 CA khác nhau trên 26 site, chain thật được verify. `discovery.syncthing.net` dùng cert tự ký là do thiết kế (pin theo device ID), không phải bị MITM |
| HTTP/2 (ALPN h2) | **Đi qua được** (3/3 host) |
| WebSocket (`wss://`) | **Đi qua được.** Tunnel sống ≥120 giây idle (`echo.websocket.org`). Lần ngắt sau 30 giây ở `ws.postman-echo.com` là do server đó. **Heartbeat 15 giây giữ kết nối đủ 5 phút** trên cả 2 server |
| Plain HTTP qua proxy (`GET http://…`) | Được (có cache Squid) |
| Download qua proxy | ~**24–26 Mbit/s** (10 MB từ `speed.cloudflare.com`) |
| Upload qua proxy | **Chưa đo.** Chỉ đo khi chủ dự án cho phép (`--upload-test` POST dữ liệu ngẫu nhiên ra Internet) |
| Endpoint với tới được | GitHub, PyPI, npm, Go proxy, crates.io; Google Drive API, Microsoft Graph, Dropbox API; Syncthing discovery/relays; Tailscale control/DERP; Cloudflare API |

## 3. Hệ quả cho thiết kế

1. **Mọi kết nối từ Ubuntu phải là HTTPS/WSS đi qua `HTTP CONNECT` tới port 443 (dự phòng 8443).** Không có UDP: không QUIC, không hole-punching, không WireGuard.
2. **Ubuntu không nhận kết nối vào được.** Agent Ubuntu giữ 1 WebSocket đi ra tới relay, gửi heartbeat mỗi ≤15–20 giây. Mục tiêu thiết kế là ≤20 giây, chừa biên dưới ngưỡng 30 giây của một số server.
3. **Thư viện WebSocket Rust phải tự đi qua proxy.** `tokio-tungstenite` không tự đọc `https_proxy`. Phải mở CONNECT tunnel trước rồi bắt tay TLS/WS trên tunnel đó, và test với proxy thật.
4. **Lớp vận chuyển dùng TLS bình thường + pin cert** (vì không có MITM). Thêm mã hóa đầu-cuối giữa các thiết bị (DECISIONS A1).
5. **Băng thông ~25 Mbit/s là trần**: 10 GB ≈ 1 giờ+ cho lần sync đầu. Cần chunk, resume, giới hạn băng thông, và hàng đợi ưu tiên để tài liệu nhỏ không bị kẹt sau Music.
6. Cloudflare Tunnel **không chạy được từ Ubuntu** (cần 7844). Syncthing thuần không dùng được (22000/22067 bị chặn), trừ khi đi qua relay port 443. VPN (Tailscale) nằm ngoài phạm vi (DECISIONS: không lách proxy).
7. Skyhigh SWG có thể phân loại hoặc chặn **IP/domain mới**. Phải test relay Oracle thật trước khi viết code đồng bộ.

## 4. Câu hỏi còn mở

- [x] Máy Ubuntu 26.04 thật (`isc-B550M-AORUS-ELITE`, 172.30.41.27) có cùng proxy, không auth, cùng ACL port không? **Có** (đo 2026-10-02):
  - Cùng chuỗi Squid 3.5.20 → Skyhigh 12.2, không có 407, CONNECT chỉ được tới 443/8080/8443, không có TLS interception (12 CA/29 site), h2 và WebSocket đi qua được.
  - IP egress là `42.113.52.190`; host `test` ra bằng `.189`.
  - Download đạt 53 Mbit/s.
  - Proxy **không** nằm trong `/etc/environment` mà chỉ ở GNOME (manual), apt, docker và snapd.
  - Đồng hồ máy chưa đồng bộ, lệch khoảng −55 s.
  - Chi tiết: [03 mục 5](03-relay-spike.md).
- [x] ~~CONNECT tới IP Oracle (443 và 8443) có qua được Skyhigh không?~~ **Không cần nữa**: D13 thay relay Oracle bằng Google Drive.
- [x] Băng thông **upload** qua proxy là bao nhiêu? Đo tới Google Drive từ máy 26.04 ngày 2026-10-02, với sự đồng ý của chủ dự án: upload 48.5–114.9 Mbit/s, download 70.1–222.6 Mbit/s, file 200 MB không bị chặn ([05 mục 3](05-drive-channel.md)). Giới hạn dung lượng theo ngày thì chưa đo.
- [ ] Tunnel có giới hạn thời gian sống tối đa không? Kết nối tới echo server công khai bị cắt ở khoảng 10 phút, kể cả khi có heartbeat, nhưng chưa biết bên nào cắt ([03 mục 2.2](03-relay-spike.md)). Với D13 (các request HTTPS ngắn tới Drive) thì điểm này không còn quan trọng.
- [ ] Q3: laptop có mang về nhà không? Nếu có, agent phải tự nhận biết mạng (proxy hoặc direct). Chưa hỏi chủ dự án.

## 5. Chạy lại probe

```bash
# Ubuntu (máy công ty thật) — dùng proxy từ env, thêm test idle/heartbeat ~5 phút
python3 tools/proxy_probe.py --long --json docs/discovery/proxy-probe-$(hostname)-$(date +%Y%m%d).json
# Chỉ khi chủ dự án đồng ý: thêm --upload-test (POST 1 MB + 20 MB dữ liệu ngẫu nhiên)

# Proxy chỉ định tay (vd máy thật dùng proxy khác)
python3 tools/proxy_probe.py --proxy http://<host>:<port> --long

# Windows (mạng nhà) — PowerShell
py tools\proxy_probe.py --direct-only --long --json docs\discovery\proxy-probe-windows.json

# Android (Termux): pkg install python, copy file probe sang máy
python proxy_probe.py --direct-only --long
```
