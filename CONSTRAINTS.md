# CONSTRAINTS — cross-platform-file-sharing

> Thanh chất lượng của dự án. Mỗi luật có con số, có lệnh kiểm và có thời điểm chạy. Agent đọc file này trước khi code (CLAUDE.md). **Không hạ bar để một thay đổi qua được.** Muốn nới bar thì phải có một dòng ở §6, có chủ và có hạn, do chủ dự án duyệt.

- Last reviewed: 2026-10-02, agent soạn ở P1.6. **Bản nháp, chờ chủ dự án duyệt ở G1.**
- Q1–Q4 đã có câu trả lời (D18–D21). Theo quyền tự quyết D22, agent đã chốt các chi tiết P1.6 còn lại ở D23; không cần phỏng vấn lại từng chi tiết. Các công cụ kiểm vẫn phải chạy đủ và qua kiểm chứng trước khi coi task hoàn thành.
- Nguồn: HANDOFF P1.6, skill `constraint-driven-development`, SPEC.md §3–§7, CAPABILITY-MAP §3, CLAUDE.md.

## 1. Floor (luôn áp dụng, không cần cài gì)

Kiểm bằng `node tools/floor-guard.mjs`. Guard chỉ đọc diff từ base, nên dùng được từ ngày đầu (§5).

- **Không thêm chỗ tắt kiểm tra**: `#[allow(..)]`, `#[expect(..)]`, `#![allow(..)]`, `@Suppress`, `//noinspection`, `gitleaks:allow`, `#[coverage(off)]`, `cfg(not(coverage))`, `mutants::skip`, mục mới trong `.gitleaksignore`. Chỉ được dùng các mẫu có cấu trúc đã duyệt trong `.constraintsignore` (§3.4).
- **Không để code dở**: `todo!()`, `unimplemented!()`, `panic!("not implemented")`, `Err(_) => {}`, `TODO()` hay `NotImplementedError` của Kotlin, `catch {}` rỗng, comment `TODO`/`FIXME`/`XXX` trong code.
- **Không làm test dễ đi**: `#[ignore]`, `@Ignore`, `@Disabled`, `#[cfg(false)]`, đặt cứng số case của proptest, xóa file test hay seed trong `proptest-regressions/`, giảm số test hay số assertion của một file test còn giữ lại.
- **Không có secret trong source**: khóa thiết bị, private key, token OAuth, refresh token, keystore (CLAUDE.md). Kiểm bằng C10.
- **`unsafe` chỉ có ở `platform-adapters` và `core-ffi`** (SPEC.md §5).
- **Không nới cấu hình lint hay policy**: hạ mức một lint, thêm `"allow"`, bỏ qua một advisory, nới `wrappers`, thêm license, bỏ một mục `disallowed-methods`, thêm một `clippy.toml` thứ hai, crate không kế thừa `[workspace.lints]`.
- **File này không bị nới để cho pass**: hạ ngưỡng, xóa luật hay thêm ngoại lệ đều bị guard báo.

## 2. Ép bằng con số

Mỗi dòng ghi lệnh cho ra kết luận. Dòng nào có số mà không có lệnh thì chỉ là mong muốn, không phải ràng buộc. Cột "Phán bởi" trả lời câu hỏi: agent có thể làm cho kiểm tra này qua bằng code không chạy đúng không? *Ngoài* là không (luật do bên ngoài viết); *dự án* là luật do chủ dự án giữ; *bộ test* là test do chính dự án viết (vòng tròn duy nhất).

| ID | Chiều | Luật | Lệnh kiểm | Chạy lúc | Phán bởi | Vì sao con số này |
|---|---|---|---|---|---|---|
| C1 | Floor | 0 vi phạm §1 | `node tools/floor-guard.mjs` | edit, cuối task, CI | dự án | Các nước đi rẻ nhất để có màu xanh (§5) |
| C2 | Format | 0 khác biệt với rustfmt mặc định | `cargo fmt --all --check` | edit, cuối task, CI | ngoài | SPEC.md §5 |
| C3 | Lint Rust | 0 cảnh báo clippy trên mọi target, mức lint ở §3.2 | edit: `cargo clippy -p <crate đã đổi> --all-targets --all-features -- -D warnings`. Cuối task, CI: `cargo clippy --workspace --all-targets --all-features -- -D warnings` | edit, cuối task, CI | dự án | SPEC.md §5 |
| C4 | Luật cứng CLAUDE.md, ép bằng compiler | 0 lời gọi tới API bị cấm (§3.1) ngoài module được phép | Như C3. Danh sách nằm ở `crates/clippy.toml` | như C3 | dự án | CLAUDE.md (lớp chặn path, proxy tường minh), I6, D17, R11 |
| C5 | Test Rust | 0 test fail | `cargo llvm-cov --workspace --all-features --lcov --output-path target/lcov.info`: chạy test một lần, vừa kiểm vừa đo coverage | cuối task, CI | bộ test | SPEC.md §6 |
| C6 | Coverage dòng thay đổi | ≥ 80% số dòng Rust thay đổi được test chạy qua | `tools/.venv/bin/diff-cover target/lcov.info --compare-branch=<base> --include-untracked --fail-under=80` | cuối task, CI | bộ test | Mặc định của HANDOFF: đủ cao để buộc phải có test, đủ thấp để chừa chỗ cho dòng cấu hình |
| C7 | Lỗ hổng dependency | 0 advisory RustSec, mọi mức: lỗ hổng, unsound, không còn bảo trì. 0 bản bị yank | `cargo deny --all-features check -A unused-wrapper` (một lệnh cho C7–C9) | cuối task, CI | ngoài | Cây dependency có crypto. Chặn mọi mức rẻ hơn là phân loại từng advisory. Chặt hơn mặc định "từ high trở lên" của HANDOFF |
| C8 | License và nguồn | 0 crate có license ngoài danh sách ở §3.3. 0 registry hay git lạ. Không có `openssl`, `native-tls` | như C7 | cuối task, CI | dự án | ADR-004 §1 (TLS bằng rustls) |
| C9 | Ranh giới kiến trúc | 0 cạnh phụ thuộc ngoài CAPABILITY-MAP §3. `cpfs-sim-harness` chỉ nằm trong `[dev-dependencies]`. Không crate nào phụ thuộc vào `spikes/` | như C7 (`wrappers` trong `deny.toml`), và bước C9 của `tools/check.sh` (đọc `cargo metadata`) | cuối task, CI | dự án | D18. SPEC.md §4 |
| C10 | Secret | 0 phát hiện của gitleaks. Báo cáo luôn che giá trị. Thấy secret thì dừng ngay, không chạy kiểm tra nào khác | edit, cuối task: `gitleaks git --pre-commit --redact -v`, thêm `--staged`, và `gitleaks dir --redact -v` cho các file chưa track. CI: `gitleaks git --redact -v` trên cả lịch sử | edit, cuối task, CI | ngoài | CLAUDE.md. Không có `--redact` thì secret lọt vào transcript. rustfmt, clippy và test đều in lại dòng code, nên phải dừng trước chúng (C15 bắt được việc này) |
| C11 | Android lint | 0 lỗi lint (`abortOnError` để mặc định) | `(cd android && ./gradlew --no-daemon lint)` | cuối task có chạm `android/`, CI | ngoài | SPEC.md §5 |
| C12 | Android unit test | 0 test fail | `(cd android && ./gradlew --no-daemon testDebugUnitTest)` | cuối task có chạm `android/`, CI | bộ test | SPEC.md §6.5 |
| C13 | Property test sâu | 0 fail với PROPTEST_CASES=10000 | `PROPTEST_CASES=10000 cargo test --workspace --all-features --release` | CI | bộ test | SPEC.md §3 |
| C14 | Build đa nền tảng | 0 lỗi biên dịch cho Windows (`x86_64-pc-windows-gnu`) và Android (`aarch64-linux-android`) | `tools/cross-windows.sh check`; `cargo ndk -t arm64-v8a check --workspace` trên máy 26.04 | CI | ngoài | N5 |
| C17 | Vỏ Windows (.NET) | 0 cảnh báo build (`-warnaserror`), restore khóa theo `packages.lock.json`, 0 gói NuGet có lỗ hổng (kể cả gián tiếp) | `dotnet restore --locked-mode`; `dotnet build -c Release -warnaserror`; `dotnet list package --vulnerable --include-transitive` trong `apps/windows-shell` | cuối task có chạm `apps/windows-shell/`, CI | ngoài | SPEC-control-api CA4: phần .NET có cùng mức với `cargo deny` của Rust |
| C16 | Test script Web UI | 0 test fail | `node --test crates/agent-desktop/ui/` | edit có chạm `crates/agent-desktop/ui/`, cuối task, CI | bộ test | SPEC-control-api CA5: giao diện cục bộ không có thư viện ngoài, các hàm thuần được test riêng |
| C15 | Ca đối chứng của chính các kiểm tra | Mọi ca ra đúng kết quả: ca dương bị bắt, ca âm không bị báo. 0 log chứa token giả | `tools/selftest-constraints.sh` | cuối task có đổi file policy (§7), CI | dự án | SPEC.md §6.1: mọi bộ đếm "phải bằng 0" cần một ca đối chứng dương chứng minh nó đếm được |

**Một kiểm tra C1–C15 fail thì agent phải sửa cho qua trước khi được báo xong task hay commit** (D19). Các kiểm tra chạy theo giai đoạn ở §4, không có giai đoạn chỉ cảnh báo. Không commit khi `tools/check.sh task` còn fail, không dùng `--no-verify`, không sửa bài test cho khớp với code sai. Nếu không sửa được thì báo chủ dự án, kèm đề xuất một dòng ngoại lệ ở §6.

## 3. Cấu hình đi kèm

### 3.1 API bị cấm (`crates/clippy.toml`, lint `disallowed-methods`)

| Nhóm | Bị cấm | Chỉ được gọi ở | Lý do |
|---|---|---|---|
| Xóa, đổi tên, ghi đè | `std::fs::{remove_file, remove_dir, remove_dir_all, rename, copy, write}`, `File::create`, `OpenOptions::truncate`; `rustix::fs::{unlinkat, renameat, renameat_with}` (thêm 2026-10-15) | `crates/platform-adapters/src/guarded_fs/` (lớp chặn path) | CLAUDE.md, I6, ADR-003 §7 |
| Mạng | `TcpStream::connect`, `TcpStream::connect_timeout`, `UdpSocket::bind` của `std::net`; `TcpStream::connect`, `TcpSocket::connect`, `UdpSocket::bind` của `tokio::net` (thêm 2026-10-15 theo D27, có ca đối chứng) | `crates/channel/src/net/` | D17, proxy tường minh. Mạng công ty không có UDP (01) |
| Đồng hồ | `SystemTime::now`, `Instant::now` | `crates/core-types/src/time.rs` (`SystemClock`) | R11, SPEC.md §5 (crate thuần không đọc đồng hồ) |
| Biến môi trường | `std::env::var`, `std::env::var_os` | `crates/agent-desktop/src/main.rs`, chỉ để tìm thư mục config | D17: proxy chỉ lấy từ config, không lấy từ env |

Tại chỗ được phép phải viết đúng mẫu `#[allow(clippy::disallowed_methods, reason = "…")]`. Lint chỉ thấy lời gọi trực tiếp trong code của dự án, không thấy lời gọi bên trong dependency (vd `tokio::fs`, `reqwest`). Phần đó do review và các test của SPEC.md §6 (đếm `connect()`, marker rò rỉ) bắt.

Test được dùng `unwrap`, `expect`, `panic!`, `dbg!` và `print!` (các khóa `allow-*-in-tests`). Các khóa này chỉ áp dụng trong `#[test]` và dưới `#[cfg(test)]`. Helper của integration test vì vậy phải nằm trong file có `#![cfg(test)]` hoặc trong một `#[cfg(test)] mod`, không cần `allow`.

### 3.2 Mức lint chung (S0 chép nguyên khối này vào `Cargo.toml` ở root)

```toml
[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
unwrap_used = "deny"
expect_used = "deny"
panic = "deny"
todo = "deny"
unimplemented = "deny"
dbg_macro = "deny"
print_stdout = "deny"                  # log đi qua tracing và Redacted (SPEC.md §5)
print_stderr = "deny"
let_underscore_must_use = "deny"       # `let _ = f()` nuốt mất lỗi
unused_result_ok = "deny"              # `f().ok();` cũng vậy
allow_attributes_without_reason = "deny"
undocumented_unsafe_blocks = "deny"
disallowed_methods = "deny"
```

- Mọi crate ghi `[lints] workspace = true`.
- Riêng `platform-adapters` và `core-ffi` có bảng lint riêng. Bảng đó phải chứa mọi lint ở trên, với mức bằng hoặc chặt hơn, trừ `unsafe_code = "deny"`. Như vậy mỗi chỗ `unsafe` cần một `#[allow(unsafe_code, reason = "…")]` và một comment `// SAFETY:`.
- Guard kiểm các điều này mỗi khi một `Cargo.toml` của crate thay đổi.

### 3.3 `deny.toml`

- **Advisories:** chặn mọi mức (C7). Danh sách `ignore` rỗng.
- **License:** MIT, Apache-2.0, BSD-3-Clause, ISC, Unicode-3.0, CDLA-Permissive-2.0 (webpki-roots). Đây đúng là các license mà cây tokio + rustls dùng (đo trên spike `rust-proxy-ws`, đã xóa theo D42) (đo 2026-10-02). Crate của workspace có `publish = false` nên không cần khai license.
- **License của dev-dependency cũng phải kiểm:** `licenses.include-dev = true` trong `deny.toml`, vì mặc định cargo-deny 0.20.2 bỏ phần này. C15 có ca dev-only GPL bị chặn và MIT được nhận; fixture nằm ngoài workspace roots để không tạo đối chứng giả.
- **Bans:** cấm `openssl`, `openssl-sys` và `native-tls`. Mỗi crate của CAPABILITY-MAP có một danh sách `wrappers` liệt kê những crate được phụ thuộc trực tiếp vào nó. Đổi map thì sửa `deny.toml` trong cùng commit, sau khi map được duyệt.
- **Sources:** chỉ crates.io.
- Cờ `-A unused-wrapper` tắt một cảnh báo về chính cấu hình: `deny.toml` đã nêu tên mọi crate, mà phần lớn chưa được viết. Các chẩn đoán khác giữ nguyên mức.
- **Kiểm nguồn và chủ sở hữu crate (D23):** mỗi lần thêm/nâng dependency, ghi trong task URL crates.io và repository chính thức, bằng chứng chủ sở hữu/nhóm duy trì tương ứng, thay đổi lockfile và kết quả `cargo deny`. Nếu nguồn hay quyền sở hữu không xác minh được thì chưa dùng crate đó cho crypto hoặc thao tác file. Đây là bước review dependency, không thêm kiểm tra C tự động hay cài `cargo vet`.

### 3.4 `.constraintsignore`

Guard đọc file này **ở base**, nên một mục mới chỉ có hiệu lực sau khi được commit. Mục mới bị báo là `new-exception`. Hiện có:

- `spikes/**`: code bỏ đi của Phase 1, không thuộc sản phẩm.
- `tools/floor-guard.mjs` và `tools/selftest-constraints.sh`: chính guard và bộ ca đối chứng của nó chứa các mẫu mà guard đi tìm.
- Các mẫu một dòng: `#[allow(clippy::expect_used, reason = "…")]` trong `crates/**` (SPEC.md §5); `#[allow(clippy::disallowed_methods, reason = "…")]` ở 4 chỗ của §3.1; `#[allow(unsafe_code, reason = "…")]` trong `platform-adapters` và `core-ffi`.

## 4. Chạy lúc nào

`tools/check.sh` chạy đúng các dòng của §2 theo từng giai đoạn. File này là nguồn gốc; script chỉ phản chiếu nó, và khi hai bên khác nhau thì file này đúng. Base của diff là merge-base của `main` và HEAD. Trên `main` thì base chính là HEAD, tức chỉ xét phần chưa commit.

| Giai đoạn | Khi nào | Lệnh | Gồm | Ngân sách |
|---|---|---|---|---|
| Khi edit | Sau mỗi lần sửa file, trước khi sửa tiếp | `tools/check.sh fast` | C10 trên phần thay đổi (chạy trước tiên), C1, C2, C3 trên crate đã đổi | tối đa 15 s khi cache ấm |
| Cuối task | Trước khi báo xong, và trước mỗi commit | `tools/check.sh task` | C1–C10 (C3 trên cả workspace), C16. C11–C12 khi task chạm `android/`. C15 khi task đổi file policy | tối đa 90 s (D20) |
| CI / checkpoint | Chạy tay trên máy tiếp quản ở mỗi checkpoint của Phase 2 và 3; tạm chưa có CI tự động (D21) | `tools/check.sh checkpoint` | Toàn bộ C1–C15, với C10 trên cả lịch sử | không giới hạn |

Đo ngày 2026-10-02 trên host `test`, cache ấm. Workspace demo 5 crate: `fast` 1.7–1.9 s, `task` 4.7–4.9 s, `checkpoint` 7.4 s (chưa tính C15). Repo thật, chưa có workspace: `fast` 2.3 s; `task` 2.4 s, hoặc 39 s khi phần thay đổi có file policy (C15 chạy); `checkpoint` 42 s. Riêng `tools/selftest-constraints.sh` chạy khoảng 38 s.

- Kiểm tra nào không chạy được trên máy hiện tại thì in `SKIP` kèm lý do. Một thay đổi cần tới kiểm tra đó thì không được coi là qua. Ví dụ: task chạm `android/` trên máy không có Android SDK thì `task` fail, và phải chạy lại trên máy 26.04.
- Chạy kiểm tra trên máy tiếp quản; các kiểm tra cần môi trường nền tảng chuyên biệt theo SPEC.md §6.8. Proxy cho `cargo`, `gitleaks` và Gradle trên máy 26.04 phải đặt tường minh, vì shell ở đó không có biến proxy (CLAUDE.md).

## 5. Floor guard

`node tools/floor-guard.mjs [--base <ref>]` đọc diff giữa base và working tree, gồm cả file chưa track. Nó chỉ báo những nước đi **hạ** bar.

- **Exit code:** 0 là sạch; 1 là có vi phạm; 2 là guard không chạy được. Exit 2 không bao giờ được coi là sạch.
- **Báo cáo:** luật và vị trí `file:dòng`. Dòng có `gitleaks:allow` không bao giờ được in ra. Chuỗi dài lẫn chữ và số (dạng token hay khóa) được thay bằng `<masked>` trong phần in ra.
- **Bắt được:**
  - `silenced-checker`, `unfinished-work`, `test-made-easier`, `test-deleted`, `assertion-removed`: các nước đi ở §1. Số test và số assertion được đếm theo từng file, nên sửa một assertion không bị coi là xóa.
  - `unsafe-outside-allowed-crates`.
  - `lint-config-loosened`, `rule-removed`: so `deny.toml`, `clippy.toml`, `Cargo.toml`, `lint.xml`, `build.gradle(.kts)` và `.cargo/config.toml` với bản ở base. Một file mới thì đặt bar, chỉ bị xét theo các mẫu tuyệt đối (`"allow"`, `RUSTSEC-…`, `abortOnError false`…).
  - `threshold-loosened`, `threshold-removed`, `threshold-changed`, `rule-removed`, `new-exception` trong file này. Hiểu được từ chỉ chiều tiếng Việt (tối thiểu, tối đa, không giảm, không tăng…). Mã như D17, §3 hay ADR-005 không bị coi là ngưỡng.
  - `policy-file-deleted`; `guard-changed` (guard không tự phán được thay đổi của chính nó).
- **Không bắt được, phải review bằng mắt:**
  - một assertion bị viết lại cho yếu đi mà số lượng giữ nguyên;
  - test được sửa cho khớp với code sai;
  - thay đổi trong `tools/check.sh`. Guard chỉ in `note: policy files changed` cho mọi file policy đã đổi, và C15 chạy lại bộ ca đối chứng.

## 6. Ngoại lệ

Mỗi dòng có ID `E<n>`, luật bị nới, phạm vi path, lý do, chủ (chủ dự án) và hạn tối đa 90 ngày kể từ ngày duyệt. Guard báo `new-exception` cho mọi dòng mới, nên mỗi dòng phải được duyệt riêng. Hết hạn thì sửa code hoặc gia hạn có lý do mới.

| ID | Luật | Path | Lý do | Chủ | Hạn |
|---|---|---|---|---|---|

Chưa có ngoại lệ nào.

## 7. Đổi bar

- **Siết bar** thì tự do: tăng ngưỡng, thêm luật, bỏ một ngoại lệ, bỏ một mục `.constraintsignore`, cập nhật số đo ở §8 theo hướng tốt lên.
- **Nới bar** thì phải có chủ dự án duyệt trước (SPEC.md §7, *Ask first*). Thay đổi đó nằm ở commit riêng, không bao giờ chung commit với tính năng đang bị chặn.
- **File policy** cần review bằng mắt mỗi khi đổi: file này, `.constraintsignore`, `deny.toml`, `crates/clippy.toml`, `Cargo.toml` ở root, `rust-toolchain.toml`, `tools/floor-guard.mjs`, `tools/check.sh`, `tools/selftest-constraints.sh`. Đổi một file trong số này thì `tools/check.sh task` chạy cả C15.

## 8. Đo, chưa ép

Ghi số hiện tại và chiều được phép đi (ratchet). Mỗi lần đo so với số đã ghi ở đây, không so với một con số mong muốn. Số tốt lên thì cập nhật bảng. Số xấu đi chính là phát hiện cần xử lý.

| ID | Số đo | Hiện tại | Chiều | Lệnh |
|---|---|---|---|---|
| M1 | Coverage dòng của cả workspace Rust | chưa có (chưa có code; đo lần đầu ở S0) | không giảm, dung sai tối đa 0.5 điểm | `cargo llvm-cov report --summary-only` |
| M2 | Cảnh báo Android lint | 6 (2026-10-19, D57): `ScopedStorage` (quyền truy cập mọi tệp, chủ ý), `ChromeOsAbiSupport` (chỉ arm64-v8a, chủ ý), `SetJavaScriptEnabled` (Web UI cần JavaScript; `WebView` chỉ mở trang của agent trên 127.0.0.1), và 3 cảnh báo "có bản mới" (`OldTargetApi`, `GradleDependency`, `AndroidGradlePluginVersion`) do SPEC ghim phiên bản; nhóm sau tăng theo thời gian mà code không đổi | không tăng, trừ cảnh báo "có bản mới" | `./gradlew lint`, đọc `app/build/reports/lint-results-debug.xml` |
| M3 | Crate trùng phiên bản | chưa có. Spike `rust-proxy-ws` (đã xóa): 1 (`getrandom`) | không tăng | `cargo deny check bans`, cảnh báo `duplicate` |

## 9. Câu hỏi còn mở

Q1–Q4 đã được chủ dự án trả lời và ghi vào DECISIONS. Các chi tiết kỹ thuật còn lại được agent tự chốt theo D22–D23; chỉ hỏi qua `interview-me` khi cần quyền chưa được cấp hoặc thay đổi mục đích/phạm vi sử dụng.

| ID | Câu hỏi | Mặc định đang dùng |
|---|---|---|
| Q1 | Ngoài các kiểm tra đã nêu ở HANDOFF P1.6, có ép thêm (a) ranh giới kiến trúc (C9) và (b) mutation testing không? | **Đã trả lời (D18):** ép (a), không chọn (b) |
| Q2 | Kiểm tra fail giữa task thì chặn hay chỉ cảnh báo? | **Đã trả lời (D19): chọn (a), chặn mọi kiểm tra C1–C15. Agent phải sửa cho qua trước khi báo xong task hay commit.** |
| Q3 | Ngân sách thời gian của `tools/check.sh task`? | **Đã trả lời (D20): tối đa 90 s.** |
| Q4 | CI chạy ở đâu (Q5 của SPEC.md §9)? D11 không cho agent push | **Đã trả lời (D21): tạm chưa có CI tự động; chạy tay `tools/check.sh checkpoint` trên máy tiếp quản ở mỗi checkpoint của Phase 2 và 3.** |

**Chưa chạy được trên repo thật.** Các kiểm tra này đã chạy trên workspace demo của `tools/selftest-constraints.sh`, trừ C11, C12 và C14:
- C2–C9, C13: cần workspace Cargo, có từ S0.
- C11–C12: cần `android/` và Android SDK, nên chạy trên máy 26.04.
- C14: cần `tools/cross-windows.sh` (viết ở S0) và `cargo-ndk` (trên máy 26.04).
