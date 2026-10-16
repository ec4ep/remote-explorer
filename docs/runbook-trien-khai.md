# Runbook triển khai (bản đầu)

Dành cho chủ dự án, khi tự cài các máy. Các bước ở đây đều là thao tác khó đảo ngược (cài service, tên miền, khóa gốc), nên agent không tự làm: chủ dự án chạy, agent chỉ hướng dẫn và kiểm tra kết quả.

## 0. Trạng thái và điều kiện

- **Chưa dùng dữ liệu thật trước Phase 5** (CLAUDE.md). Trong lúc thử, `item_root` phải là một thư mục mới, chỉ chứa file giả.
- Đã chạy được:
  - depot trên Windows: `cpfs-depot.exe`;
  - agent trên Ubuntu: `cpfs-agent`, vừa là máy gốc tin cậy vừa là hub.
- Chưa có:
  - agent cho Windows đã build được (D51) nhưng chưa chạy đồng bộ thật lần nào;
  - app Android.

  Vì vậy hiện chỉ cài được depot và máy Ubuntu. Hai máy kia sẽ vào sau theo mục 4.
- Thử nhanh bằng quick tunnel (`*.trycloudflare.com`) thì xem `HUONG-DAN.txt` trong gói `cpfs-depot-test.zip`. Runbook này dành cho cài lâu dài.

## 1. Thành phần

| Máy | Chạy gì | Giữ gì |
|---|---|---|
| Windows (nhà) | `cpfs-depot.exe` (chỉ nghe `127.0.0.1`) và `cloudflared` (tunnel đi ra, `--protocol http2`) | `depot.db` (mọi object đã mã hóa), `depot.key` (khóa trả lời của depot) |
| Ubuntu (công ty) | `cpfs-agent run`: máy gốc tin cậy và hub | `state_dir`: `device.key` (**khóa gốc của cả hệ thống**), `index.db` |
| Windows, Android | agent (sau này) | `state_dir` của máy đó |

Máy công ty chỉ gửi HTTPS qua proxy chính thức tới đúng một tên miền depot. Không có tunnel hay VPN nào chạy trên máy công ty. `cloudflared` chỉ chạy ở nhà.

## 2. Depot trên Windows

### 2.1 Tên miền cố định (named tunnel)

Quick tunnel đổi tên mỗi lần chạy lại, mà chữ ký của mọi request lại gắn với tên miền. Vì vậy dùng lâu dài cần một tên miền của chủ dự án đã thêm vào Cloudflare (ADR-009; khoảng 10 USD/năm).

1. Thêm tên miền vào tài khoản Cloudflare (gói Free) và đổi nameserver ở nơi mua theo hướng dẫn của Cloudflare.
2. Trên máy Windows, trong PowerShell:
   ```
   cloudflared tunnel login
   cloudflared tunnel create cpfs-depot
   cloudflared tunnel route dns cpfs-depot depot.<tên miền>
   ```
   Lệnh `create` in ra một UUID và ghi file credential `%USERPROFILE%\.cloudflared\<UUID>.json`. **Không chép file này đi đâu, không đưa vào git.**
3. Tạo `%USERPROFILE%\.cloudflared\config.yml`:
   ```yaml
   tunnel: <UUID>
   credentials-file: C:\Users\<user>\.cloudflared\<UUID>.json
   protocol: http2
   ingress:
     - hostname: depot.<tên miền>
       service: http://127.0.0.1:8787
     - service: http_status:404
   ```
   Phải có `protocol: http2`, vì mạng nhà chặn QUIC (đã đo, ADR-009).
4. Chạy thử: `cloudflared tunnel run cpfs-depot`. Sau đó cài thành service để tunnel tự chạy khi máy khởi động: `cloudflared service install` (PowerShell quyền Administrator).
5. **Trước khi dựa vào tên miền mới**, kiểm từ máy công ty xem proxy có cho qua không (chỉ đọc, không gửi dữ liệu):
   ```
   curl -sS -o /dev/null -w '%{http_code}\n' -x http://proxy.hcm.fpt.vn:80 https://depot.<tên miền>/v1/health
   ```
   Kết quả `200` (khi depot đang chạy) là qua. `403`, hoặc lỗi ngay ở bước CONNECT, nghĩa là proxy chặn tên miền mới. Khi đó dừng lại; không tìm cách lách.

### 2.2 Cấu hình depot

Thư mục gợi ý: `C:\cpfs-depot\` (chương trình) và `C:\cpfs-depot\data\` (dữ liệu). File `C:\cpfs-depot\depot.conf`:

```
host = depot.<tên miền>
port = 8787
data_dir = C:\cpfs-depot\data
# khóa công khai của máy gốc (Ubuntu), lấy ở mục 3.2 bước 2
root = <128 hex>
# trần tổng dung lượng (byte); vượt thì depot từ chối ghi (StorageFull)
max_bytes = 200000000000
```

Chạy `C:\cpfs-depot\cpfs-depot.exe --config C:\cpfs-depot\depot.conf`. Lần đầu chạy, depot tự tạo `data\depot.key` và in ra hai dòng:
```
cpfs-depot key (pin on every device): <128 hex>   ← chép vào depot_key của mọi agent
cpfs-depot listening on 127.0.0.1:8787
```

`host` phải đúng là tên miền ở 2.1, viết thường. Nếu sai, mọi request bị `401`.

### 2.3 Tự chạy khi máy khởi động

Dùng Task Scheduler (không cần công cụ ngoài):

1. Create Task → General: "Run whether user is logged on or not", tài khoản thường (không cần quyền admin).
2. Triggers: At startup.
3. Actions: chương trình `C:\cpfs-depot\cpfs-depot.exe`, tham số `--config C:\cpfs-depot\depot.conf`, thư mục làm việc `C:\cpfs-depot`.
4. Settings: bỏ "Stop the task if it runs longer than…"; bật "If the task fails, restart every 1 minute".

Depot chỉ nghe `127.0.0.1`, nên không cần mở cổng trên router hay trên Windows Firewall.

### 2.4 Sao lưu depot

- `depot.db` dùng WAL, nên **không chép file khi depot đang chạy**. Cách an toàn: dừng task, chép cả `data\` (gồm `depot.db`, `depot.db-wal` nếu có, `depot.key`), rồi chạy lại.
- `depot.key` mất thì phải ghim lại khóa mới (`depot_key`) trên mọi máy. Dữ liệu trong `depot.db` vẫn đọc được, vì nó được mã hóa bằng khóa của các thiết bị, không bằng khóa depot.
- Depot chỉ chứa dữ liệu đã mã hóa. Mất `depot.db` thì các máy vẫn giữ file của mình, nhưng phải dựng lại fleet (mục 6).

## 3. Máy gốc Ubuntu

### 3.1 Chuẩn bị

- Binary: `target/release/cpfs-agent` (build bằng `cargo build --release --locked -p cpfs-agent-desktop`), chép vào `~/.local/bin/`.
- Tạo một **thư mục thử mới**, ví dụ `~/cpfs-test`. Chưa dùng thư mục thật (mục 0).
- Item ID (26 ký tự base32, tạo **một lần** rồi dùng chung cho mọi máy):
  ```
  head -c 16 /dev/urandom | base32 | tr -d '=' | tr 'A-Z' 'a-z'
  ```

### 3.2 Cấu hình và khóa

1. File `~/.config/cpfs/agent.conf`:
   ```
   kind = ubuntu
   state_dir = /home/<user>/.local/state/cpfs
   depot_host = depot.<tên miền>
   depot_key = <128 hex in ra ở mục 2.2>
   proxy = http://proxy.hcm.fpt.vn:80
   root = <điền ở bước 3>
   item = <item ID ở 3.1>
   item_root = /home/<user>/cpfs-test
   home_trash = /home/<user>/.local/share/Trash
   interval_secs = 30
   ```
   Trên Ubuntu bắt buộc có `proxy`. Proxy chỉ được đọc từ file này, không lấy từ biến môi trường.
2. `cpfs-agent --config ~/.config/cpfs/agent.conf show-key`. Lệnh tạo `device.key` (0600, trong thư mục 0700) và in hai dòng: `key <128 hex>` là khóa công khai của máy này, cũng là **khóa gốc tin cậy**; `device <52 base32>` là ID của máy.
3. Chép khóa đó vào `root =` của file này, vào `root =` trong `depot.conf` ở Windows (rồi chạy lại depot), và vào `root =` của mọi máy sau này.
4. `cpfs-agent --config ~/.config/cpfs/agent.conf init-root`: đánh dấu `item_root` là thư mục đồng bộ (tạo file marker).
5. `cpfs-agent --config ~/.config/cpfs/agent.conf once`: chạy một vòng. Lần đầu, máy gốc đăng trust list và tạo khóa item.

### 3.3 Chạy nền bằng `systemd --user`

Đây là thao tác cài service lên máy công ty, nên chủ dự án tự quyết và tự chạy. File `~/.config/systemd/user/cpfs-agent.service`:

```ini
[Unit]
Description=cpfs agent (sync thư mục thử)

[Service]
ExecStart=%h/.local/bin/cpfs-agent --config %h/.config/cpfs/agent.conf run
Restart=on-failure
RestartSec=60

[Install]
WantedBy=default.target
```

Bật bằng `systemctl --user daemon-reload && systemctl --user enable --now cpfs-agent`; xem log bằng `journalctl --user -u cpfs-agent -f`. Unit không cần biến proxy: proxy nằm trong `agent.conf` (mục 5 của `docs/discovery/03-relay-spike.md`: unit `systemd --user` trên máy này không có biến proxy).

### 3.4 Sao lưu khóa gốc

`state_dir/device.key` của Ubuntu là khóa gốc của cả hệ thống. Mất khóa này thì không kết nạp hay thu hồi thiết bị được nữa, và phải dựng lại fleet. Nên giữ một bản sao trên USB đã mã hóa, cất riêng. Không chép khóa này sang máy khác để chạy.

## 4. Thêm một máy (Windows, Android; khi đã có agent)

1. Trên máy mới, viết file cấu hình với đúng `kind` của máy, rồi chạy `show-key`. Dòng `key` là khóa công khai; ghi lại dòng `device` để sau này thu hồi được (mục 5).
   - Máy chạy depot (Windows) dùng `loopback_port = 8787` thay cho `proxy`.
2. Gửi khóa công khai (128 hex) cho máy gốc qua kênh nào cũng được, vì khóa công khai không phải bí mật. **Không bao giờ gửi `device.key`.**
3. Trên Ubuntu: `cpfs-agent --config ~/.config/cpfs/agent.conf admit <128 hex> windows` (hoặc `android`).
4. Trên máy mới: `init-root` (thư mục thử của máy đó), rồi `run`.

### 4.1 Windows (D51)

- **Cùng máy với depot.** Dùng `loopback_port = 8787` thay cho `proxy`. Agent đi thẳng vào `127.0.0.1` nhưng vẫn ký request theo `depot_host`.
- **`item_root` phải nằm trên ổ NTFS**, ví dụ `C:\Users\<user>\Sync`.
- **Thùng rác:** file bị xóa vào `item_root\.cpfs-trash\<thời điểm>-<ngẫu nhiên>\<tên>`, không vào Recycle Bin. Không cần `home_trash`.
- **Khóa thiết bị:** `state_dir` nên ở `%LOCALAPPDATA%\cpfs`. Agent tạo thư mục và `device.key` với quyền chỉ cho tài khoản này và SYSTEM. Khóa mà tài khoản khác đọc hay ghi được thì agent từ chối chạy.
- **Chạy thử:** gói `cpfs-windows-pilot.zip` (`tools/build-windows-pilot.sh`) có cấu hình mẫu và hướng dẫn từng bước.

## 5. Thu hồi một máy (mất máy, bán máy)

Trên Ubuntu: `cpfs-agent --config ~/.config/cpfs/agent.conf revoke <device id>`.
- `device id` là 52 ký tự base32: dòng `device` mà `show-key` in trên máy đó (mục 4 bước 1). Khi khởi động, agent chỉ in 8 ký tự đầu (`started: device …`), nên hãy ghi lại ID đầy đủ lúc kết nạp.
- Depot từ chối máy bị thu hồi ngay khi nhận list mới. Nội dung mới được mã hóa bằng khóa item thế hệ sau, chỉ bọc cho các máy còn lại.
- Giới hạn đã chấp nhận (D46, Q2): máy bị thu hồi vẫn giải mã được những gì nó đã tải về trước đó.

## 6. Sự cố thường gặp

| Hiện tượng | Nguyên nhân thường gặp | Xử lý |
|---|---|---|
| Agent báo `Unavailable` (Cloudflare `530`, lỗi 1033) | Máy nhà tắt, depot hoặc `cloudflared` không chạy | Bật lại. Agent tự thử lại, không mất gì (D36) |
| Mọi request `401` | `host` trong depot.conf khác tên miền; đồng hồ lệch quá 10 phút; máy chưa được `admit` | Sửa `host`; chỉnh giờ; `admit` |
| `channel.storage_full` | Vượt `max_bytes` | Tăng `max_bytes` hoặc dọn ổ, rồi chạy lại depot. Agent đi tiếp từ chỗ dừng |
| Mọi máy dừng, báo heartbeat cũ | Máy gốc Ubuntu tắt quá 72 giờ (máy gốc ký heartbeat mỗi 6 giờ, D46) | Bật Ubuntu |
| "… version(s) left under a temp name" | Một thao tác ghi bị ngắt để lại file `.cpfs-tmp-*` mà agent không có bản ghi | Xem file đó (thường là bản tải về dở) rồi tự xóa. Agent không bao giờ tự xóa file mà nó không chứng minh được là của nó |
| File `*.conflict-<máy>-<giờ UTC>.*` | Hai máy sửa cùng lúc; bản thua được giữ lại | Mở cả hai, giữ bản đúng, xóa bản kia |
| Proxy trả `403` hoặc lỗi ở CONNECT tới tên miền depot | Proxy chặn tên miền | Dừng; hỏi bộ phận IT. Không lách |

## 7. Dựng lại từ đầu (mất khóa gốc hoặc mất depot)

1. Dừng agent trên mọi máy.
2. Trên mỗi máy, giữ lại `item_root` (dữ liệu của người dùng) và **đổi tên** `state_dir` (không xóa, để còn đối chiếu).
3. Tạo item ID mới (3.1). Làm lại mục 2.2 với `data_dir` mới và mục 3, rồi kết nạp lại từng máy (mục 4).
4. Lần sync đầu sau khi dựng lại, các máy coi file đang có là tạo đồng thời. File trùng nội dung được nối lại; file khác nội dung thành bản conflict. Không có gì bị xóa.
