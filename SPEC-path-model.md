# SPEC-path-model — chuẩn hóa và kiểm tra tên file đa nền tảng

> **Trạng thái: BẢN NHÁP, chờ chủ dự án duyệt (G1.4).** Lập ngày 2026-10-02 ở bước P1.4. Persona `test-engineer` đã review phần Testing Strategy, và các góp ý đã được gộp vào.
>
> | | |
> |---|---|
> | Module id | `path-model` (CAPABILITY-MAP, thứ tự build 1) |
> | Crate | `crates/path-model/`, package `cpfs-path-model` |
> | Phụ thuộc | `core-types` |
> | Được dùng bởi | `index`, `platform-adapters`, `scanner`, `sync-engine`, `browse`, `sim-harness` |
>
> Phần áp dụng chung nằm ở [SPEC.md](SPEC.md). File này chỉ ghi phần riêng của module.

## 1. Objective

### 1.1 Mục tiêu

`path-model` giúp chuyển tên file và đường dẫn tương đối giữa ba hệ file mà **không làm mất dữ liệu**. Spike P1.2 cho thấy đây là chỗ dễ mất dữ liệu nhất:
- **Android** coi `A.txt` và `a.txt` là một file. Hai cách viết NFC và NFD của `Báo.txt` cũng là một file, và file ghi sau **ghi đè** file ghi trước (04 §2.1, ca e1 và e2).
- **Android** báo đổi tên chỉ khác hoa/thường là thành công, nhưng tên trên đĩa không đổi (e1).
- **Ubuntu:** tên tiếng Việt dài 254 byte làm hỏng việc tạo `.trashinfo`, vì vượt giới hạn 255 byte (04 §1, ca T6).
- **Windows** cấm một số ký tự và tên dành riêng. `a:b.txt` có thể âm thầm tạo ra một alternate data stream (B4, ca W6).
- **Bộ nhớ chung Android** từ chối các ký tự bị cấm trên FAT, cả khi app có quyền All files access (mục 1.3).

`path-model` là **thư viện hàm thuần**: nhận tên, trả về khóa so sánh, kết quả kiểm tra và tên file conflict. Việc thực thi trên đĩa thuộc `platform-adapters`.

### 1.2 Yêu cầu

| ID | Yêu cầu | Nguồn |
|---|---|---|
| PM1 | **`Name`** là một thành phần của path, phải là chuỗi Unicode hợp lệ.<br>• `Name::parse(&str)` từ chối: chuỗi rỗng, `.`, `..`, tên chứa `/` hoặc NUL, tên dài hơn 1 024 byte. Giới hạn 1 024 byte là để chống DoS khi xử lý dữ liệu không tin cậy, không phải luật của hệ file nào.<br>• `Name` giữ nguyên **cách viết gốc**, đúng từng code point.<br>• Tên không phải Unicode hợp lệ (byte tùy ý trên Linux, UTF-16 lẻ cặp trên Windows) cho lỗi `NotUnicode`. Bên gọi bỏ qua file đó và báo cáo | B6, 04 §1 |
| PM2 | **`RelPath`** là dãy từ 1 đến 256 `Name`, tổng tối đa 32 KiB, dạng chuẩn ngăn cách bằng `/`.<br>• Mọi path đến từ Drive hay từ máy khác đều phải qua `RelPath::parse`. Hàm này từ chối path tuyệt đối, `/` ở đầu hoặc ở cuối, thành phần rỗng, `.` và `..`.<br>• Dấu `\` và `:` là ký tự hợp lệ trong tên trên Linux, nên chúng thuộc về `Name`. Vì vậy một `RelPath` thô vẫn **chưa an toàn** để nối vào path của Windows: `..\x` nằm gọn trong một `Name`. Chỉ `ValidPath` (PM12) mới nối được vào root.<br>• Scanner trên Windows dựng `RelPath` từ từng thành phần, không tách chuỗi theo `\`.<br>• Có các hàm `join`, `parent`, `file_name` và `names()` | CLAUDE.md, I6 |
| PM3 | **`PathKey`** là khóa so sánh dùng chung cho cả 3 máy.<br>• Khóa của một tên là `NFC(gộp_bổ_sung(toCasefold(NFD(tên))))`. Bỏ bước gộp bổ sung đi thì quan hệ bằng nhau của khóa chính là "canonical caseless match", định nghĩa D145 của Unicode.<br>• Bảng gộp bổ sung lúc đầu có hai luật **thận trọng**. Cả hai đều chưa được xác minh, và chỉ làm khóa gộp nhiều hơn:<br>&nbsp;&nbsp;(a) bỏ mọi code point có thuộc tính `Default_Ignorable_Code_Point` (vd U+200B, U+200D, U+FE0F, U+00AD, U+FEFF). Lý do: casefolding của kernel Linux từng bỏ qua các ký tự này, và kernel GKI của Android có thể vẫn làm vậy, nên `❤️.txt` và `❤.txt` có thể là một file trên Android (UNVERIFIED);<br>&nbsp;&nbsp;(b) `ı` (i không chấm) → `i`, vì bảng upcase của NTFS có thể đưa nó về `I` (UNVERIFIED).<br>• Khi oracle (mục 5.3) tìm ra thêm cặp tên mà một hệ file coi là một file nhưng khóa coi là khác, cặp đó được thêm vào bảng gộp.<br>• Khóa của một path là khóa của từng thành phần, nối bằng `/`.<br>• **Yêu cầu cứng (soundness):** hai tên mà **bất kỳ** hệ file đích nào coi là cùng một file thì phải có cùng khóa. Chiều ngược lại không bắt buộc: khóa gộp thừa chỉ sinh ra xung đột giả, không làm mất dữ liệu | HANDOFF 3.2, B6, [Unicode 18.0 §3.13 D145](https://www.unicode.org/versions/Unicode18.0.0/core-spec/chapter-3/) |
| PM4 | **Phân loại đổi tên:** `classify_rename(old, new)` trả về một trong ba giá trị:<br>• `Same`;<br>• `SpellingOnly`: cùng khóa nhưng khác cách viết (hoa/thường, hoặc NFC/NFD);<br>• `Different`.<br>`platform-adapters` dùng `SpellingOnly` để đổi tên qua một tên tạm trên hệ file không phân biệt hoa/thường | 04 e1, B6 |
| PM5 | **Kiểm tra theo đích:** `validate(target, path, root_len) -> Verdict`, với `TargetFs` là `Linux`, `Windows`, `Android` hoặc `Strictest`.<br>• `Strictest` là hợp của luật cả ba đích.<br>• `Verdict` gồm `errors` (không tạo được trên đích, hoặc tạo ra sẽ thành tên khác) và `warnings` (tạo được nhưng có rủi ro). Mỗi mục có mã ổn định (CT7). Luật lấy từ bảng ở mục 1.3.<br>• Luật áp cho mọi đích: tên dành riêng cho app (PM8).<br>• `root_len` là độ dài root trên máy đích, tính bằng byte hoặc đơn vị UTF-16 tùy đích, dùng để tính giới hạn độ dài path.<br>• **Profile được chọn theo từng root, không theo hệ điều hành.** `platform-adapters` dò hành vi của root lúc tạo sync item: có phân biệt hoa/thường không, có chuẩn hóa Unicode không, ký tự nào bị cấm. Root không khớp profile nào thì dùng `Strictest`, vd root trên vfat, exFAT hay ntfs3 dưới Linux, hoặc thư mục NTFS bật phân biệt hoa/thường.<br>• Máy nhận **bắt buộc** chạy kiểm tra, vì dữ liệu từ máy khác là không tin cậy. Máy gửi có thể chạy sớm để báo trước cho người dùng | B4, B6, CLAUDE.md |
| PM6 | **Nhóm trùng khóa:**<br>• `collision_groups(names)` tìm, trong một thư mục, các nhóm tên có cùng khóa.<br>• `collides(existing_keys, name)` kiểm một tên mới với các tên đã có.<br>Dùng để phát hiện `A.txt` và `a.txt` cùng nằm trên Ubuntu trước khi đưa sang Windows hay Android. Không bao giờ "chọn đại" một tên trong nhóm. Chính sách xử lý chốt ở ADR-006 | HANDOFF 3.2 |
| PM7 | **Tên file conflict:** `conflict_name(original, loser: DeviceKind, at: CivilDateTime, is_taken) -> Name`.<br>• **Dạng tên:** `<stem>.conflict-<nhãn>-<yyyymmdd>-<hhmmss><.ext>`, trong đó `.ext` là phần sau dấu chấm cuối cùng. Dấu chấm ở đầu tên không tính, và phần đuôi phải khác rỗng. Ví dụ: `baocao.docx` → `baocao.conflict-windows-20261001-213045.docx` (ví dụ của D3); `archive.tar.gz` → `archive.tar.conflict-windows-…gz`; `Makefile` → `Makefile.conflict-ubuntu-…`; `.bashrc` → `.bashrc.conflict-android-…`.<br>• **Trùng tên:** khi tên đã có (`is_taken` kiểm theo khóa) thì thêm `-2`, `-3`… ngay trước `.ext`.<br>• **Ký tự:** phần thêm vào chỉ gồm chữ ASCII thường, chữ số, `.` và `-`, nên không sinh ra ký tự cấm ở đích nào. Tên gốc hợp lệ ở cả 3 đích thì tên conflict cũng hợp lệ ở cả 3.<br>• **Độ dài:** kết quả ≤ 255 byte UTF-8 và ≤ 255 đơn vị UTF-16. Quá dài thì cắt bớt `stem` ở ranh giới ký tự, không cắt phần thêm vào và phần đuôi. Nếu chỉ riêng phần thêm vào cộng phần đuôi đã quá dài thì bỏ việc giữ đuôi.<br>• **Tất định:** cùng đầu vào cho cùng kết quả, trên mọi máy. Khóa của kết quả khác khóa của tên gốc. Tên gốc không bị ignore thì tên conflict cũng không bị ignore | D3 |
| PM8 | **Ignore mặc định.** So khớp theo khóa, tức là không phân biệt hoa/thường, trên từng thành phần của path. Một thành phần bị ignore thì cả cây con bên dưới cũng bị ignore.<br>• **Theo HANDOFF 3.2 và B6:** `desktop.ini`, `Thumbs.db`, `.DS_Store`, `~$*`, `.pending-*`, `.trashed-*`, `*.crdownload`, `*.part`, `*.tmp`.<br>• **Đề xuất thêm:** `.~lock.*#` (file khóa của LibreOffice), `.Trash` và `.Trash-*` (thùng rác freedesktop ở đầu mount, 04 T2), `$RECYCLE.BIN`, `System Volume Information`.<br>• **Dành riêng cho app:** mọi tên có khóa bắt đầu bằng `.cpfs`. Vùng này dùng cho file tạm khi ghi nguyên tử, thư mục thùng rác của app trên Android (D14) và marker. Tên như vậy không bao giờ được sync.<br>• Path nhận từ máy khác mà có thành phần bị ignore thì bị **từ chối** (`Rejected`), vì một máy làm đúng sẽ không bao giờ gửi path như vậy. Nhờ đó máy khác không ghi được vào vùng riêng của app.<br>• **Hệ quả cần nhớ:** tên tạm `.cpfs*` bị ignore, nên nếu process chết giữa hai bước của một lần đổi tên qua tên tạm, file sẽ "biến mất" khỏi góc nhìn của scanner. `platform-adapters` phải ghi ý định trước khi làm (journal), rồi hoàn tất hoặc hoàn tác khi khởi động lại. Điều này được kiểm ở tầng failpoint (SPEC.md §6.1).<br>Danh sách cố định trong MVP, người dùng chưa tự thêm được (SPEC.md §1.4) | HANDOFF 3.2, B6, D14 |
| PM9 | **Cắt tên:** `truncate_name(name, max_utf8, max_utf16)` cắt ở ranh giới ký tự và giữ phần đuôi. PM7 dùng hàm này. `platform-adapters` cũng có thể dùng để rút ngắn tên trong thùng rác (ADR-007, phương án a ở 04 §1) | 04 §1 |
| PM10 | **Thuần và toàn phần:** không IO, không đọc đồng hồ, không sinh số ngẫu nhiên, không `unsafe`. Mọi hàm public trả kết quả với mọi đầu vào, không panic. Kết quả chỉ phụ thuộc vào đầu vào | SPEC.md §5 |
| PM11 | **Khóa phải ổn định.** Khóa được lưu trong index (ADR-008), nên phiên bản bảng Unicode và bảng gộp bổ sung là một phần của định dạng dữ liệu.<br>• Hằng `KEY_TABLES_VERSION` ghi lại phiên bản đó.<br>• Đổi phiên bản (vd nâng crate Unicode, thêm một luật gộp) là thay đổi định dạng, phải có migration và phải *Ask first*.<br>• Một golden test cố định khóa cho bộ fixture, và sẽ fail nếu khóa thay đổi | HANDOFF 2.6 (tương thích ngược) |
| PM12 | **`ValidPath` là đường duy nhất để chạm tới đĩa.**<br>• `Verdict::into_valid()` trả về `ValidPath` cho đúng một `TargetFs`, và chỉ khi không có `error` nào.<br>• API ghi, xóa, di chuyển của `platform-adapters` chỉ nhận `ValidPath` của profile ứng với root đó.<br>• Không có hàm public nào nối một `RelPath` thô vào path của hệ điều hành.<br>Nhờ vậy việc quên gọi `validate` trước khi nối path là lỗi biên dịch, không phải lỗi bảo mật | I6, test-engineer review |
| PM13 | **Không lộ tên qua `Debug`.**<br>• `Debug` và `Display` của `Name`, `RelPath`, `ValidPath`, `NameKey` và `PathKey` chỉ in dạng `Redacted` (CT8). Muốn lấy chuỗi thì phải gọi tường minh `as_str()`.<br>• Test so sánh bằng `as_str()`.<br>Nhờ vậy `tracing::info!(?path)` không thể làm lộ tên file | CLAUDE.md, CT8 |

### 1.3 Luật theo hệ file đích

| Luật | Linux (Ubuntu) | Windows (NTFS) | Android (bộ nhớ chung) |
|---|---|---|---|
| Phân biệt hoa/thường | Có | Không. Giữ nguyên cách viết; so sánh theo bảng upcase của NTFS, không theo Unicode case folding | Không (04 e1) |
| Chuẩn hóa Unicode | Không: byte nào giữ byte đó | Không (B4; W7 sẽ kiểm) | NFC và NFD là cùng một file (04 e2) |
| Ký tự cấm | `/`, NUL | `< > : " / \ \| ? *` và mã 0–31 | `" * / : < > ? \ \|`, mã 0–31 và 0x7F |
| Tên dành riêng | — | `CON PRN AUX NUL COM1`–`COM9 COM¹ COM² COM³ LPT1`–`LPT9 LPT¹ LPT² LPT³`, không phân biệt hoa/thường, kể cả khi có đuôi (`NUL.txt`, `NUL.tar.gz`) | `.` và `..` |
| Ký tự cuối tên | — | Không được là dấu cách hoặc dấu chấm | — |
| Độ dài tên | ≤ 255 byte UTF-8 | ≤ 255 đơn vị UTF-16 (giá trị thường gặp của `lpMaximumComponentLength`) | ≤ 255 byte UTF-8 |
| Độ dài path, kể cả root | Lỗi khi > 4 095 byte (PATH_MAX 4 096 tính cả NUL) | Lỗi khi > 32 000 đơn vị UTF-16 *(đề xuất, vì giới hạn 32 767 của Windows chỉ là gần đúng)*. Cảnh báo khi > 259, vì nhiều ứng dụng (Explorer, Office) có thể không mở được | Lỗi khi > 4 095 byte |
| Bí danh 8.3 | — | Cảnh báo `MayAliasShortName` cho tên có dạng `XXXXXX~N.EXT`, vì tên đó có thể trùng bí danh 8.3 của một file khác. `platform-adapters` phải kiểm file-id trước khi ghi | — |

Bảng này mô tả hệ file **mặc định** của từng hệ điều hành. Root nằm trên hệ file khác thì dùng `Strictest` (PM5).

**Nguồn:**
- Windows:
  - [Naming Files, Paths, and Namespaces](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file): ký tự cấm, tên dành riêng (gồm cả `COM¹`…`LPT³`), luật dấu cách/dấu chấm cuối tên, bí danh 8.3.
  - [Maximum Path Length Limitation](https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation): 255 cho mỗi thành phần, khoảng 32 767 khi có `longPathAware` + `LongPathsEnabled`.
  - Agent đọc nguyên văn hai trang này qua proxy ngày 2026-10-02.
- Android:
  - Mã nguồn AOSP MediaProvider, nhánh `main`, đọc ngày 2026-10-02.
  - Khi tạo file hoặc đổi tên qua FUSE, `insertFileIfNecessaryForFuse` và nhánh rename trả `EPERM` ("File name contains invalid characters") cho mọi path khác với `FileUtils.getAbsoluteSanitizedPath(path)`. Kiểm tra này đứng **trước** nhánh miễn trừ dành cho app có All files access.
  - Hàm sanitize thay ký tự không qua được `isValidFatFilenameChar` (mã 0x00–0x1F, `"*/:<>?\|`, 0x7F) và cắt tên dài hơn `MAX_FILENAME_BYTES = 255`.
  - Link: [FileUtils.java](https://android.googlesource.com/platform/packages/providers/MediaProvider/+/refs/heads/main/src/com/android/providers/media/util/FileUtils.java).
  - MediaProvider là module Mainline, nên bản trên ColorOS 16 có thể khác bản `main`: **UNVERIFIED trên CPH2743**. Oracle ở mục 5.3 sẽ kiểm.
- Linux: NAME_MAX = 255 và PATH_MAX = 4 096 (`<linux/limits.h>`). Đã thấy `ENAMETOOLONG` thật ở 04 T6.

### 1.4 Không thuộc module này

- Thực thi trên đĩa: đổi tên hai bước kèm journal, ghi nguyên tử, kiểm file-id, thùng rác, dò hành vi của root. Thuộc `platform-adapters`.
- **Chính sách** khi một tên không hợp lệ ở máy đích (bỏ qua hay escape), và khi có nhóm trùng khóa ở máy nguồn: chốt ở ADR-006 (OQ-PM1, OQ-PM2). `path-model` chỉ phát hiện và phân loại.
- Chọn đồng hồ và múi giờ cho timestamp trong tên conflict: chốt ở ADR-003 (OQ-PM3). `path-model` chỉ nhận `CivilDateTime` đã tính sẵn.
- Kiểm tra root của sync item (vd không cho root nằm trong `Android/data`, B3): thuộc `platform-adapters` và `core-runtime`.
- Symlink và file đặc biệt: scanner phát hiện và báo cáo, không đi qua `path-model`.

## 2. Commands

```bash
cargo test -p cpfs-path-model
PROPTEST_CASES=10000 cargo test -p cpfs-path-model --release
cargo clippy -p cpfs-path-model --all-targets -- -D warnings

# Oracle trên hệ file thật (mục 5.3, D41): crate riêng tools/fs-oracle, ngoài workspace.
# --dir phải chưa tồn tại: oracle tự tạo và tự xóa khi xong. Mã thoát 1 khi có vi phạm hoặc bỏ sót.
cargo run --release --manifest-path tools/fs-oracle/Cargo.toml -- \
    --mode families --target linux --dir "$(mktemp -u)" --out target/oracle-linux.txt

# Windows: agent build gói zip, chủ dự án chạy run.cmd bằng user thường (D30)
tools/build-windows-bundle.sh                     # tạo target/windows-bundle/cpfs-windows-test.zip

# Android: chạy trên máy 26.04, với emulator API 36 hoặc CPH2743 (CPH2743 cần chủ dự án đồng ý)
cargo ndk -t arm64-v8a build --release --manifest-path tools/fs-oracle/Cargo.toml
adb push tools/fs-oracle/target/aarch64-linux-android/release/fs-oracle /data/local/tmp/
adb shell /data/local/tmp/fs-oracle --mode sweep --target android \
    --dir /storage/emulated/0/CpfsSpike/oracle --out /data/local/tmp/oracle-android.txt
adb pull /data/local/tmp/oracle-android.txt target/

# Đối chiếu khóa với Python (mục 5.4), chạy một lần mỗi khi đổi KEY_TABLES_VERSION
python3 tools/key-reference.py --out crates/path-model/tests/fixtures/keys.reference
```

Cú pháp `cargo ndk … build --manifest-path` được xác minh ở task đầu tiên dùng tới nó (`source-driven-development`). Trên Android, oracle còn phải chạy trong process của app có All files access (mục 5.3); lệnh cho việc đó có khi có `android-app` hoặc app probe.

## 3. Project Structure

```
crates/path-model/
├── Cargo.toml
├── src/
│   ├── lib.rs           #![forbid(unsafe_code)]
│   ├── name.rs          Name, RelPath (parse và các giới hạn)
│   ├── key.rs           NameKey, PathKey, KEY_TABLES_VERSION, bảng gộp bổ sung
│   ├── target.rs        TargetFs, validate, Verdict, ValidPath, Problem (mỗi luật một hàm, kèm URL nguồn)
│   ├── collide.rs       collision_groups, collides, classify_rename
│   ├── conflict.rs      conflict_name, truncate_name
│   └── ignore.rs        danh sách ignore mặc định, vùng dành riêng `.cpfs*`
├── tests/
│   ├── fixtures/names.txt          bộ tên khó (dữ liệu giả), dùng chung với các module khác
│   ├── fixtures/keys.golden        khóa cố định cho golden test (PM11)
│   ├── fixtures/keys.reference     khóa do Python tính độc lập (mục 5.4)
│   ├── fixtures/fs-equivalence/    kết quả sweep của oracle cho từng hệ file: lớp tên trùng nhau, ký tự bị từ chối
│   ├── rules.rs                    test theo bảng cho từng luật ở mục 1.3
│   └── prop_names.rs               property test P1–P7
tools/fs-oracle/                    oracle trên hệ file thật: có IO, ngoài workspace (D41)
```

- `names.txt` có định dạng đơn giản để không cần thêm dependency:
  - mỗi dòng là một nhóm biến thể của cùng một tên, ngăn cách bằng TAB;
  - ký tự đặc biệt viết dạng `\u{…}`;
  - dòng bắt đầu bằng `#` là chú thích.
- `fs-equivalence/` là **dữ liệu đo được**, được commit vào repo.
  - Mô hình hệ file trong property test P3 và FS giả của `sim-harness` đọc từ đây.
  - Không mô hình nào được gọi lại code của `path-model` (SPEC.md §6.3).

## 4. Code Style

Theo SPEC.md §5, cộng thêm:
- **Mỗi luật một hàm.** Doc comment của hàm trích URL nguồn và ghi rõ luật đã đo trên máy thật (04 e1…) hay mới chỉ đọc từ tài liệu.
- Mã của `Problem` là hợp đồng ổn định (dạng `path.<tên>`), có bảng liệt kê trong rustdoc.
- Không tự cài đặt chuẩn hóa hay case folding Unicode: dùng crate đã được duyệt (OQ-PM6).

```rust
/// Comparison key shared by all three devices (HANDOFF 3.2, B6).
///
/// Soundness: two names that ANY target filesystem treats as the same file
/// must get the same key. The reverse is allowed: a coarser key only costs a
/// spurious collision, never lost data.
///
/// Base rule: Unicode canonical caseless match, D145 (Unicode 18.0, §3.13),
/// NFD(toCasefold(NFD(X))), stored in NFC. `extra_folds` makes the key coarser
/// still: it drops default-ignorable code points and maps U+0131 to `i`
/// (both UNVERIFIED, kept until fs_oracle proves them unnecessary on all
/// three filesystems).
pub fn key_of(name: &Name) -> NameKey {
    let folded = to_casefold(&to_nfd(name.as_str()));
    NameKey::new(to_nfc(&extra_folds(&folded)))
}
```

## 5. Testing Strategy

Đây là module có rủi ro mất dữ liệu cao nhất trong nhóm hàm thuần. Bằng chứng quan trọng nhất là **oracle trên hệ file thật** (mục 5.3), vì unit test và property test chỉ chứng minh được rằng code khớp với mô hình mà ta *nghĩ* là đúng.

### 5.1 Unit (test theo bảng)

- Mỗi ô trong bảng ở mục 1.3 có ít nhất một ca chấp nhận và một ca từ chối, ở cả hai biên. Ví dụ biên độ dài: 255 và 256 byte; 255 và 256 đơn vị UTF-16.
- **Tên dành riêng của Windows:** đủ cả danh sách trong tài liệu, cộng các biến thể chữ thường, có đuôi, có dấu cách trước đuôi (`AUX .txt`), và chỉ số mũ (`COM¹`). Ca đối chứng không phải tên dành riêng: `CONSOLE.txt`, `COM10`, `.con`.
- **Các ca đã đo ở spike:**
  - `A.txt` và `a.txt` (e1);
  - `Báo.txt` dạng NFC và NFD (e2);
  - `đ`×125 + `.txt`, dài 254 byte (T6);
  - tên có dấu cách (T6);
  - `a:b.txt` (W6).
- **Các nhóm tên mà review chỉ ra là còn thiếu:**
  - Ký tự default-ignorable: `❤️.txt` và `❤.txt` (khác nhau ở U+FE0F); tên chứa ZWJ, ZWSP, soft hyphen, BOM.
  - Tiếng Việt gõ kiểu tổ hợp lẫn lộn, như một số bộ gõ trên Windows sinh ra: `ấ` dựng sẵn, `â` + U+0301, và `a` + U+0302 + U+0301.
  - Hai dấu kết hợp đảo thứ tự: U+0323 + U+0302, và U+0302 + U+0323.
  - Hai tên dài hơn 255 byte có chung 255 byte đầu.
  - Bí danh 8.3: `LONGFI~1.TXT` cạnh `longfilename.txt`.
- **Tên conflict:**
  - ví dụ của D3 đúng từng ký tự;
  - `archive.tar.gz`, `Makefile`, `.bashrc`, tên chỉ có đuôi (`.txt`), tên kết thúc bằng dấu chấm;
  - tên 254 byte;
  - tên có emoji gần biên 255 đơn vị UTF-16;
  - `is_taken` trả `true` 3 lần liên tiếp, kết quả phải là `-4`.
- **`RelPath::parse`** từ chối mọi path trong bộ path độc:
  - `..`, `a/../b`, `/etc/passwd`, `a//b`, `a/./b`, `a/`;
  - path chứa NUL;
  - path vượt 256 thành phần hoặc 32 KiB;
  - `.cpfs-trash/x`.
- **`validate` theo đích Windows** từ chối `C:\Windows`, `C:x`, `..\x` và `\\?\C:\x` (mỗi cái nằm gọn trong một `Name`).
- **Ignore:** mỗi mẫu trong PM8 có ca khớp, ca khớp khi khác hoa/thường, và ca gần giống nhưng không khớp (`thumbs.db.bak`, `my~$file`).
- **`ValidPath` (PM12):** doctest `compile_fail` kèm mã lỗi (như CT ở SPEC-core-types §5) chứng minh không truyền được `RelPath` vào chỗ cần `ValidPath`, và không dùng được `ValidPath` của profile này cho profile khác.

### 5.2 Property (`proptest`)

Bộ sinh tên gồm:
- chữ Việt dạng NFC, NFD và dạng tổ hợp lẫn lộn;
- ký tự có biến thể hoa/thường đặc biệt (`ß` và `ẞ`, `ς`/`σ`/`Σ`, `ǅ`, `ﬁ`, `K` của Kelvin, `ı`, `İ`);
- ký tự default-ignorable, ký tự cấm, emoji, dấu cách và dấu chấm ở cuối.

| ID | Thuộc tính |
|---|---|
| P1 | `RelPath::parse` không panic với mọi chuỗi. Kết quả `Ok` thì `parse(p.to_string()) == p`, không thành phần nào là `.` hay `..`, và nối với root thì vẫn nằm trong root (so theo từng thành phần) |
| P2 | Khóa idempotent và không phụ thuộc dạng chuẩn hóa: `key(NFD(s)) == key(NFC(s)) == key(s)`, và khóa tính từ chính chuỗi khóa thì không đổi |
| P3 | **Soundness so với mô hình đo được.** Mô hình của từng hệ file đọc từ `tests/fixtures/fs-equivalence/`. Mô hình nói `s ≡ t` thì `key(s) == key(t)`. Trước khi có lần sweep đầu tiên thì dùng mô hình viết tay (NTFS: upcase từng ký tự, không chuẩn hóa; Android: NFD + casefold). Mô hình **không** gọi lại hàm của `path-model` |
| P4 | Tên conflict, với mọi tên hợp lệ ở cả 3 đích:<br>• kết quả cũng hợp lệ ở cả 3 đích;<br>• ≤ 255 byte và ≤ 255 đơn vị UTF-16;<br>• giữ phần đuôi khi đủ chỗ;<br>• tất định;<br>• khóa khác khóa tên gốc;<br>• không bị ignore |
| P5 | `validate` không panic. Tên dành riêng bị nhận ra với mọi cách viết hoa/thường. `into_valid()` chỉ trả `Some` khi `errors` rỗng |
| P6 | Tên có khóa bắt đầu bằng `.cpfs` luôn bị từ chối. Một thành phần bị ignore thì mọi path con của nó cũng bị ignore |
| P7 | `classify_rename(a, b) == SpellingOnly` khi và chỉ khi `key(a) == key(b)` và `a != b`. `Debug`/`Display` của mọi kiểu ở PM13 luôn khớp dạng `Redacted` cố định |

### 5.3 Oracle trên hệ file thật

`tools/fs-oracle` (D41) đem tên thật thử trên một hệ file thật, rồi so với dự đoán của `path-model`. Thiết kế dưới đây được viết để tránh các kiểu "tự tin giả" mà review đã chỉ ra.

**Nguyên tắc:**
- **Mọi tên của một lần chạy nằm trong cùng một thư mục**, để phát hiện được cả trùng nhau giữa các nhóm mà người viết fixture không nghĩ tới. Mỗi tên được tạo bằng `create_new`, với nội dung riêng (số thứ tự của tên đó).
  - Gặp lỗi "already exists" thì mở file bằng cách viết đang thử, đọc nội dung, và biết ngay nó trùng với tên nào trước đó.
- **Chỉ tính là thành công khi đọc lại thư mục (`readdir`) thấy đúng từng byte của tên.** Ba trường hợp sau đều được tính là "tên bị biến đổi", tức là bị từ chối:
  - `NUL.txt` mở ra thiết bị và không tạo file nào;
  - `a:b.txt` tạo stream trên file `a`;
  - `a.` bị cắt thành `a`.

  Nếu không làm vậy, cả ba sẽ bị ghi nhầm là "hệ file chấp nhận", và người đọc báo cáo sẽ bị gợi ý nới luật.
- **Không chỉ thử thao tác tạo file.** Oracle còn thử:
  - đổi tên chỉ khác hoa/thường và chỉ khác NFC/NFD, kiểu e1;
  - đổi tên sang một tên tương đương với một file đang có. Thao tác này có thể **thay thế** file đó, tức là mất dữ liệu;
  - `RENAME_NOREPLACE` ở những nơi có (Linux `renameat2`), kể cả qua FUSE của Android;
  - xóa và mở file bằng một cách viết khác: xóa `a.txt` có xóa mất `A.txt` không?
  - làm lại tất cả với thư mục.
- **Windows:** chạy hai lần, một lần với path Win32 thường, một lần với path dạng `\\?\`. Hai đường này xử lý dấu chấm cuối tên và tên dành riêng khác nhau.
- **Android:**
  - chạy dưới `adb shell` và trong process của app có All files access, vì UID của shell có thể được MediaProvider đối xử khác;
  - chạy ở một thư mục cấp cao do MediaProvider quản lý (`Music/`, `Download/`) và ở một thư mục thường (`CpfsSpike/`).

**Định dạng báo cáo (D41, v2):** text, mỗi dòng một bản ghi, các cột ngăn bằng TAB, tên viết theo cách thoát của `names.txt`. Loại dòng: `same` (hệ file coi hai tên là một, kèm thao tác; `create-group` là hai tên cùng trùng vào một entry), `violation`, `rejected`, `miss`, `cautious`, `e1` (kết quả đổi tên chỉ khác cách viết: `renamed`, `kept`…), `error`, `blind` (thao tác không qua đối chứng nên không được dùng), `unknown`, `stray`, `skipped`. Hai dòng đầu là header (gồm độ phủ của sweep) và số đếm. Mã thoát 1 khi có vi phạm hoặc bỏ sót, 3 khi có bằng chứng không kết luận được trên cặp tên có ý nghĩa.

**Đã đo (2026-10-15):**
- btrfs và tmpfs (Fedora, kernel 7.1): `families` 0 vi phạm, 0 bỏ sót. Chỉ các tên dài hơn 255 byte bị từ chối, và `validate` cũng từ chối chúng.
- tmpfs casefold (kernel 7.1): `families` 540 cặp trùng; `sweep` 179 854 tên (BMP, mọi code point ngoài BMP đã gán trừ vùng riêng, dạng NFD của mọi ký tự phân rã được) 15 046 cặp trùng; cả hai 0 vi phạm, 0 không kết luận. Kết quả sweep ở `fixtures/fs-equivalence/linux-casefold-tmpfs.txt`.
  - Kernel này **vẫn bỏ qua** ký tự default-ignorable (`❤️≡❤`, `a\u{200b}b≡ab`, cả khối tag và variation selector), nên luật gộp (a) là cần thiết với casefold của Linux.
  - **Đổi tên chỉ khác hoa/thường bằng `rename(2)` không có tác dụng** trên thư mục casefold (108 `kept`, 6 `renamed` là các cặp khác nhau cả sau casefold, vd `ß`/`ss`). Adapter Linux/Android phải đổi tên qua tên tạm cho e1 (§5.5).
- Android (FUSE, MediaProvider) và NTFS vẫn phải đo riêng. Kết quả NTFS chờ gói thử Windows (D30).

**Hai chế độ chạy:**
- `--mode families`: chạy bộ `names.txt`. Chạy mỗi khi bảng luật hoặc bảng gộp thay đổi.
- `--mode sweep`: quét toàn bộ code point. Chỉ đo file; các thao tác trên thư mục chạy ở `families` (D41).
  - **NTFS:** mỗi đơn vị UTF-16 trong BMP (U+0000–U+FFFF, trừ surrogate) được đặt vào khuôn `a<c>.txt`. NTFS upcase **từng đơn vị UTF-16 một**, nên khoảng 65 000 tên này mô tả **đầy đủ** quan hệ hoa/thường của NTFS. Thêm một mẫu ký tự ngoài BMP.
  - **Android:** mọi code point đã được gán trong Unicode, cộng dạng NFD của mỗi ký tự dựng sẵn, và các cặp hoa/thường.
    `tools/fs-oracle` làm đúng như vậy cho `--target linux|android` (D41). Riêng cặp hoa/thường gồm nhiều ký tự (vd `ß`/`SS` dạng chuỗi) chỉ có trong `names.txt`.
  - Kết quả ghi vào `tests/fixtures/fs-equivalence/<fs>.txt`: các lớp tên bị coi là một, và các ký tự bị từ chối. File này được commit, rồi dùng cho P3 và cho FS giả của `sim-harness`.
  - Sweep trên CPH2743 tạo rồi xóa khoảng 150 000 file test trong `CpfsSpike/oracle`, nên **cần chủ dự án đồng ý trước**.

**Báo cáo** có ba danh sách:
- **vi phạm soundness:** hệ file coi là một (ở bất kỳ thao tác nào) nhưng khóa khác nhau;
- **bỏ sót:** hệ file từ chối hoặc biến đổi tên nhưng `validate` cho qua;
- **thận trọng thừa:** `validate` từ chối nhưng hệ file giữ đúng tên. Danh sách này để chủ dự án xem lại; đây không phải lỗi.

Oracle thoát với mã khác 0 khi có vi phạm soundness hoặc có bỏ sót.

**Chạy ở đâu:**

| Môi trường | Ai chạy | Ghi chú |
|---|---|---|
| ext4 trên máy 26.04 | Agent | Dữ liệu giả trong thư mục tạm. Chỉ cần `families`, vì ext4 so từng byte |
| NTFS trên Windows 11 của chủ dự án | Chủ dự án chạy file `.exe` do agent build | Chạy trong `%TEMP%\cpfs-oracle`, bằng user thường, cả `families` lẫn `sweep` |
| Bộ nhớ chung của emulator API 36 | Agent, trên máy 26.04 | Cả hai chế độ |
| Bộ nhớ chung của CPH2743 | Agent qua adb, **cần chủ dự án đồng ý** | Trong `CpfsSpike/oracle` và một thư mục cấp cao |

Emulator không thay được máy thật. Casefold của bộ nhớ chung phụ thuộc vào kernel và MediaProvider của ColorOS.

### 5.4 Golden test cho khóa

- `tests/fixtures/keys.golden` ghi khóa của toàn bộ `names.txt`, cộng một **dấu vân tay**: SHA-256 của `key(c)` cho mọi code point. Test so khớp từng dòng.
- Khi nâng crate Unicode mà khóa đổi, test fail, và việc nâng cấp trở thành một thay đổi định dạng có migration (PM11). Đây là golden test có chủ đích: mỗi lần nó đổi đều phải được xem lại.
- Golden do chính code sinh ra thì chỉ bắt được *thay đổi*, không bắt được *sai*. Vì vậy có thêm `keys.reference`:
  - do `tools/key-reference.py` tính **độc lập**, bằng `unicodedata.normalize` và `str.casefold()` của Python, cộng các luật gộp bổ sung;
  - Rust phải khớp 100% với file này.
  - Nếu phiên bản Unicode của Python khác của crate thì chỉ so các code point đã được gán ở cả hai, và ghi rõ hai phiên bản trong file.

### 5.5 Không kiểm ở đây

Việc thực thi trên đĩa thuộc `platform-adapters`, và được kiểm ở module đó (SPEC.md §6.5):
- đổi tên chỉ khác hoa/thường qua tên tạm kèm journal;
- `ReplaceFileW`;
- tên dài khi đưa vào thùng rác;
- dò hành vi của root.

`sim-harness` dùng `path-model` để tính khóa, nhưng FS giả của nó đọc mô hình trùng tên từ `fs-equivalence/`, không từ code của `path-model` (SPEC.md §6.3).

## 6. Boundaries

**Always**
- Mỗi luật mới phải có nguồn: URL docs chính thức, hoặc kết quả đo trên máy thật. Không có nguồn thì ghi UNVERIFIED và thêm ca vào `names.txt` để oracle kiểm.
- Khi phân vân, chọn luật **thận trọng hơn**: gộp khóa nhiều hơn, từ chối nhiều hơn. Thận trọng thừa chỉ sinh báo cáo; thận trọng thiếu thì làm mất dữ liệu.
- Chạy lại oracle (`families`) trên Windows và Android mỗi khi bảng luật hoặc bảng gộp thay đổi.

**Ask first**
- Thêm dependency, gồm cả crate chuẩn hóa Unicode và crate case folding (OQ-PM6).
- Đổi `KEY_TABLES_VERSION` hay bảng gộp bổ sung: đây là thay đổi định dạng index (PM11).
- Thêm, bớt mẫu trong danh sách ignore, hoặc đổi dạng tên conflict (D3).
- Chạy oracle trên CPH2743 hoặc trên máy Windows, nhất là chế độ `sweep` (khoảng 150 000 file test).

**Never**
- Thêm IO, đồng hồ hay số ngẫu nhiên vào `src/`.
- Nới một luật (cho qua tên mà trước đó bị từ chối, hoặc tách hai tên đang chung khóa, kể cả bỏ một luật gộp bổ sung) khi chưa có oracle chứng minh trên **cả ba** hệ file đích.
- Âm thầm sửa tên. Mọi tên không hợp lệ đều phải đi kèm `Problem` để bên gọi báo cáo.
- Thêm một hàm public nối `RelPath` thô vào path của hệ điều hành (PM12).

## 7. Success Criteria

| ID | Tiêu chí | Kiểm bằng |
|---|---|---|
| SC-PM1 | Mọi unit test và property test xanh. Lần chạy sâu 10 000 case cho mỗi thuộc tính cũng xanh | Lệnh ở mục 2 |
| SC-PM2 | **Soundness: 0 vi phạm**, ở mọi thao tác của mục 5.3 (tạo, đổi tên, xóa, mở bằng cách viết khác, với cả file lẫn thư mục), trên cả 4 môi trường: ext4 (máy 26.04), NTFS (Windows 11), bộ nhớ chung CPH2743, bộ nhớ chung emulator API 36 | Báo cáo của `fs_oracle`, cả `families` lẫn `sweep` |
| SC-PM3 | **Completeness: 0 bỏ sót.** Mọi tên mà hệ file thật từ chối hoặc biến đổi (kiểm bằng `readdir`) đều là `error` trong `validate` cho đích đó | Báo cáo của `fs_oracle` |
| SC-PM4 | Ví dụ D3 cho đúng `baocao.conflict-windows-20261001-213045.docx`. Các ca `archive.tar.gz`, `Makefile`, `.bashrc` cho đúng dạng ở PM7 | Unit test |
| SC-PM5 | Tên 254 byte của ca T6 cho tên conflict ≤ 255 byte và ≤ 255 đơn vị UTF-16, hợp lệ ở cả 3 đích, vẫn giữ `.txt` | Unit test |
| SC-PM6 | `RelPath::parse` từ chối 100% bộ path độc ở mục 5.1. `validate(Windows)` từ chối mọi `Name` chứa `\` hay `:`. Thuộc tính P1 xanh | Unit + property |
| SC-PM7 | Thuần: normal dependency chỉ gồm `cpfs-core-types` và ICU4X normalizer/casemap/properties cùng bản 2.3.0 (D22/D25, evidence ở docs/dependencies.md); có `#![forbid(unsafe_code)]`; không có lời gọi IO/clock trong src | `cargo tree`, review |
| SC-PM8 | Có hằng `KEY_TABLES_VERSION`. Golden test của khóa xanh. Khóa của Rust khớp 100% `keys.reference` do Python tính | Test |
| SC-PM9 | Mọi mã `Problem` có trong bảng rustdoc, đúng định dạng `path.<tên>` (CT7) | Test liệt kê enum |
| SC-PM10 | Không truyền được `RelPath` thô vào chỗ cần `ValidPath`, và `ValidPath` của profile này không dùng được cho profile khác | Doctest `compile_fail` kèm mã lỗi |
| SC-PM11 | `Debug`/`Display` của các kiểu ở PM13 không bao giờ chứa tên | Property P7 |
| SC-PM12 | `fs-equivalence/` có kết quả sweep của NTFS và của bộ nhớ chung Android, và đang được P3 cùng FS giả của `sim-harness` dùng | Kiểm khi review, và test đọc file |

## 8. Open Questions

| ID | Câu hỏi | Phỏng đoán của agent | Chốt ở |
|---|---|---|---|
| OQ-PM1 | Một tên không hợp lệ ở máy đích (vd `a:b.txt` từ Ubuntu sang Windows) thì xử lý thế nào? | **Bỏ qua file đó ở máy đích**, và báo trên UI của cả hai máy. Không escape: muốn escape đảo ngược được thì cần một ký tự thoát không bao giờ xuất hiện tự nhiên, mà điều đó không đảm bảo được, nên có rủi ro hai tên khác nhau bị map về một | ADR-006 |
| OQ-PM2 | Máy nguồn có nhóm trùng khóa (vd Ubuntu có cả `A.txt` lẫn `a.txt`) thì sao? | Không đưa tên nào trong nhóm sang máy không phân biệt hoa/thường, báo cáo, giữ nguyên trên Ubuntu. Người dùng tự đổi tên một file. Không bao giờ chọn đại một file | ADR-006 |
| OQ-PM3 | Timestamp trong tên conflict lấy giờ của máy nào, múi giờ nào? | Giờ địa phương (UTC+7) của máy tạo bản conflict, tại lúc tạo. Tên được tính một lần rồi lan đi như một file bình thường, nên mọi máy thấy cùng một tên | ADR-003 |
| OQ-PM4 | Có đồng ý các mẫu ignore đề xuất thêm ở PM8 không (`.~lock.*#`, `.Trash*`, `$RECYCLE.BIN`, `System Volume Information`, vùng dành riêng `.cpfs*`)? | Đồng ý cả. Đó là file tạm hoặc thư mục hệ thống, sync chúng chỉ gây rác và xung đột giả | G1.4 |
| OQ-PM5 | Luật Android (ký tự kiểu FAT, 255 byte) mới đọc từ AOSP `main`. Luật Windows còn chờ kết quả windows-probe W5–W7 | Luật đúng như mục 1.3. Oracle (SC-PM2, SC-PM3) là bằng chứng cuối cùng | G1.2 và oracle |
| OQ-PM6 | Dùng crate nào cho chuẩn hóa và case folding? | Ứng viên `unicode-normalization`; cho case folding là `caseless` hoặc ICU4X `icu_casemap`. Chưa đánh giá. Tiêu chí: Unicode ≥ 15, còn được bảo trì, có full case folding (trạng thái C+F trong CaseFolding.txt), có thuộc tính `Default_Ignorable_Code_Point`, không dùng `unsafe` khi không cần | Task đầu tiên của module (*Ask first*) |
| OQ-PM7 | Có đồng ý hai luật gộp bổ sung mặc định ở PM3 không (bỏ ký tự default-ignorable; `ı` → `i`)? Hệ quả: hai tên chỉ khác nhau ở một ký tự vô hình bị coi là trùng nhau, nên không sang được Windows và Android (OQ-PM2) | Đồng ý. Theo luật "thận trọng hơn" ở mục 6, và rất hiếm gặp với tên tiếng Việt | G1.4 |
