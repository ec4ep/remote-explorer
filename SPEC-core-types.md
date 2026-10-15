# SPEC-core-types — kiểu dữ liệu dùng chung

> **Trạng thái: đang triển khai và kiểm chứng theo quyền D22, hợp đồng bổ sung D24.** Lập ngày 2026-10-02 ở bước P1.4. Persona `test-engineer` đã review phần Testing Strategy; review checkpoint tiếp theo theo HANDOFF. Các mục Ask first về lựa chọn kỹ thuật được D22 ủy quyền, quyền thao tác bên ngoài vẫn theo CLAUDE.md.
>
> | | |
> |---|---|
> | Module id | `core-types` (CAPABILITY-MAP, thứ tự build 1) |
> | Crate | `crates/core-types/`, package `cpfs-core-types` |
> | Phụ thuộc | Không có |
> | Được dùng bởi | Mọi module khác |
>
> Phần áp dụng chung (lệnh, code style, chiến lược test, ranh giới) nằm ở [SPEC.md](SPEC.md). File này chỉ ghi phần riêng của module.

## 1. Objective

### 1.1 Mục tiêu

`core-types` là chỗ duy nhất định nghĩa những kiểu mà nhiều module cùng dùng, để mọi module nói cùng một ngôn ngữ về:
- thiết bị và sync item;
- thời gian;
- lỗi;
- cách che dữ liệu nhạy cảm trong log.

Module này **không** chứa logic nghiệp vụ.

Có hai yêu cầu quan trọng nhất. Cả hai đều được thực thi bằng **hệ thống kiểu**, để lỗi bị chặn ngay lúc biên dịch:
- Không ai so sánh được thời gian của máy khác (R11).
- Không ai in được tên file ra log (CLAUDE.md).

### 1.2 Yêu cầu

| ID | Yêu cầu | Nguồn |
|---|---|---|
| CT1 | `DeviceKind` có đúng 3 giá trị `Ubuntu`, `Windows`, `Android`, kèm nhãn ổn định `ubuntu`, `windows`, `android`. Nhãn dùng trong tên file conflict, log và UI. Thứ tự ưu tiên khi xung đột thật là Ubuntu > Windows > Android, và **chỉ** truy cập được qua `outranks(other)`. `DeviceKind` không cài `Ord`/`PartialOrd`, để không ai vô tình dùng thứ tự khai báo làm luật ưu tiên.<br>Hai thiết bị cùng loại có thể cùng tồn tại một lúc, ví dụ Android cài lại app trước khi thiết bị cũ bị thu hồi. Khi đó `outranks` trả `false` cả hai chiều, và `sync-engine` phải phá hòa một cách tất định (OQ-CT5) | D3 |
| CT2 | `DeviceId` là định danh mờ của một thiết bị: chuỗi byte độ dài cố định (mặc định 32 byte, chốt ở ADR-005). core-types chỉ định nghĩa kiểu, phép so sánh bằng, cách hiển thị (base32 chữ thường, không padding; `short()` lấy 8 ký tự đầu cho UI và log) và hàm parse có kiểm tra. Việc suy ra `DeviceId` từ khóa của thiết bị thuộc `identity-crypto` | A1, CAPABILITY-MAP |
| CT3 | `SyncItemId` (16 byte) và `CorrelationId` (8 byte) được tạo **từ byte do bên gọi truyền vào**. Bộ sinh số ngẫu nhiên nằm ở `identity-crypto`. Cả hai có hiển thị và parse. `CorrelationId` đi kèm thông điệp giữa các máy (ADR-004), để nối được log của cùng một thao tác trên nhiều máy | D8, HANDOFF 5.1 |
| CT4 | Thời gian gồm ba kiểu, cùng trait `Clock`:<br>• `WallTime`: mốc UTC (mili-giây từ Unix epoch), kèm độ lệch múi giờ địa phương tại lúc đọc. Chỉ dùng cho việc của **chính máy đó**: hiển thị, tên file conflict, hạn 30 ngày của thùng rác app.<br>• `MonoTime`: đồng hồ đơn điệu, chỉ so sánh được trong cùng một process. Dùng cho timeout và backoff, không lưu xuống đĩa.<br>• `PeerWallTime`: thời gian nhận từ máy khác hoặc từ Drive.<br>• `Clock` có hai hàm `wall()` và `mono()`. `SystemClock` nhận hàm tính độ lệch múi giờ từ nền tảng lúc khởi tạo (không có giá trị mặc định, để không âm thầm dùng UTC). `FakeClock` dùng cho test | R11, D15, D16 |
| CT5 | `PeerWallTime` **không** so sánh thứ tự được, không cộng trừ được, và không đổi sang `WallTime` được. Kiểu này chỉ có hai việc: hiển thị, và `approx_age(now: WallTime)` cho UI (vd "cập nhật lúc …" của snapshot, D16). Kết quả âm (đồng hồ máy kia chạy nhanh hơn) thì trả `None` | R11, D3, D15 |
| CT6 | `WallTime::to_local_civil()` trả năm, tháng, ngày, giờ, phút, giây theo độ lệch múi giờ đã lưu. Hàm thuần, không cần cơ sở dữ liệu múi giờ, hỗ trợ năm 1970–9999. Dùng cho phần `yyyymmdd-hhmmss` trong tên file conflict | D3 |
| CT7 | **Phân loại lỗi.** Mỗi crate có enum lỗi riêng, cài trait `Classify` gồm `class() -> ErrorClass` và `code() -> &'static str`. `ErrorClass` có 4 giá trị:<br>• `Retryable`: thử lại có backoff.<br>• `NeedsUser`: dừng sync item và báo lên UI (đăng nhập lại, hết chỗ đĩa, thiếu quyền).<br>• `Rejected`: dữ liệu hoặc yêu cầu không hợp lệ; bỏ qua đúng mục đó và báo cáo.<br>• `Invariant`: phát hiện vi phạm bất biến; dừng sync item ngay (stop-the-line).<br>Mã lỗi có dạng `<module>.<tên>` (vd `path.windows_reserved_name`), chỉ được thêm mới, không được đổi tên | HANDOFF 5.1 (`api-and-interface-design`) |
| CT8 | **Che dữ liệu trong log.** Kiểu nào chứa tên, path hay nội dung thì cài trait `Sensitive`, và được bọc bằng `Redacted<T>` khi đưa vào log.<br>• `Display` và `Debug` của `Redacted` chỉ in `«redacted»` hoặc `«redacted:xxxxxxxx»` (8 ký tự hex của một keyed hash). Nhờ vậy log của một máy vẫn nối được các dòng về cùng một file, mà không ai suy ngược ra được tên.<br>• `core-runtime` cài hàm hash đúng một lần lúc khởi động. Bản cài đặt nằm ở `identity-crypto`, dùng khóa ngẫu nhiên riêng của từng máy.<br>• Chưa cài hàm hash thì chỉ in `«redacted»` | CLAUDE.md |
| CT9 | Không IO, không `unsafe`, không sinh số ngẫu nhiên, **không có dependency nào ngoài `std`** (dev-dependency cho test thì được). Chỉ `SystemClock` được đọc đồng hồ hệ thống | CAPABILITY-MAP, SPEC.md §5 |

### 1.3 Không thuộc module này

- **Kiểu phiên bản** (version vector hoặc tương đương): sẽ đặt ở đây sau khi ADR-003 được Accepted. Khi đó spec này được cập nhật (OQ-CT1).
- Sinh khóa, sinh ID ngẫu nhiên, cài đặt keyed hash: thuộc `identity-crypto`.
- Tên file và path: thuộc `path-model`.
- Serialization (serde hay cách khác): thêm khi ADR-004 và ADR-008 chốt định dạng (OQ-CT2).
- Logging subscriber và định dạng log JSON: thuộc `core-runtime`.
- Phá hòa ưu tiên giữa hai thiết bị cùng loại: thuộc `sync-engine` (ADR-003).

## 2. Commands

```bash
cargo test -p cpfs-core-types                        # unit + doctest, kể cả compile_fail
cargo clippy -p cpfs-core-types --all-targets -- -D warnings
PROPTEST_CASES=10000 cargo test -p cpfs-core-types --release
cargo tree -p cpfs-core-types -e normal              # kết quả chỉ được có đúng crate này
cargo check -p cpfs-core-types --target x86_64-pc-windows-gnu    # crate thuần: check không cần linker
cargo check -p cpfs-core-types --target aarch64-linux-android
```

Hai lệnh `--target` cần cài target trước: `rustup target add x86_64-pc-windows-gnu aarch64-linux-android`.

## 3. Project Structure

```
crates/core-types/
├── Cargo.toml          [features] testing = []   (bật FakeClock; chỉ bật từ [dev-dependencies] của crate khác)
├── src/
│   ├── lib.rs          #![forbid(unsafe_code)], re-export
│   ├── device.rs       DeviceKind, DeviceId
│   ├── ids.rs          SyncItemId, CorrelationId
│   ├── time.rs         WallTime, MonoTime, PeerWallTime, CivilDateTime, Clock, SystemClock
│   ├── fake_clock.rs   FakeClock (#[cfg(feature = "testing")])
│   ├── error.rs        ErrorClass, Classify
│   └── redact.rs       Sensitive, Redacted, install_redaction_hasher
└── tests/
    ├── prop_types.rs            property test cho ID và thời gian
    ├── redact_uninstalled.rs    Redacted khi chưa cài hàm hash (binary test riêng)
    ├── redact_installed.rs      Redacted khi đã cài hàm hash (binary test riêng)
    └── fixtures/civil.txt       bảng đối chiếu lịch dân sự, sinh một lần bằng Python `datetime`
```

Hàm hash của `Redacted` là trạng thái toàn cục, chỉ cài được một lần và không gỡ được. Vì vậy hai trạng thái "chưa cài" và "đã cài" phải nằm ở hai binary test riêng, nếu không kết quả sẽ phụ thuộc thứ tự chạy test. Mỗi file trong `tests/` là một binary riêng.

D24 chốt chữ ký `Clock::wall() -> Result<WallTime, TimeError>`, provider timezone nhận Unix milliseconds và có thể trả lỗi. Offset tính theo giây, nằm trong `-86399..=86399`, không âm thầm thay bằng UTC. `CivilDateTime` được kiểm năm/tháng/ngày/giờ trước khi tạo; đổi sang WallTime cần offset tường minh. Các input timestamp i64 ngoài khoảng lịch vẫn dùng được cho snapshot age nhưng `to_local_civil()` báo lỗi.

Compiler contracts nằm trong `tests/type_contracts.rs`, gồm ca hợp lệ và ca bị cấm so toàn bộ diagnostic `.stderr` của Rust 1.99.0. Ca đối chứng sửa mã mong đợi E0369 thành E0000 đã bị trybuild bắt (exit 101), sau đó snapshot đúng được khôi phục. Không dùng annotation của rustdoc để thay kiểm này.

## 4. Code Style

Theo SPEC.md §5, cộng thêm:
- Kiểu nhỏ, `Copy` khi có thể. ID chỉ tạo được qua `from_bytes` hoặc `parse`, và **không** có `Default`, để không có ID toàn số 0 vô tình.
- Mỗi kiểu public có doc comment nêu hợp đồng của nó và nguồn (D3, R11…).
- Những gì **không được** làm thì viết thành doctest `compile_fail`.

```rust
/// Device roles from D3. Declaration order is NOT the priority:
/// [`DeviceKind::outranks`] is the only place the rule lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DeviceKind {
    Ubuntu,
    Windows,
    Android,
}

impl DeviceKind {
    /// Conflict priority from D3: Ubuntu > Windows > Android.
    pub fn outranks(self, other: DeviceKind) -> bool {
        self.rank() > other.rank()
    }

    fn rank(self) -> u8 {
        match self {
            DeviceKind::Ubuntu => 3,
            DeviceKind::Windows => 2,
            DeviceKind::Android => 1,
        }
    }

    /// Stable label used in conflict file names (D3) and logs. Never change it.
    pub fn label(self) -> &'static str {
        match self {
            DeviceKind::Ubuntu => "ubuntu",
            DeviceKind::Windows => "windows",
            DeviceKind::Android => "android",
        }
    }
}

/// Wall-clock time reported by another device or by Drive.
///
/// The three clocks disagree (the Ubuntu machine ran 55 s behind, R11), so this
/// type has no ordering and no arithmetic. It can be shown to the user; it can
/// never decide which version wins.
///
/// ```compile_fail
/// use cpfs_core_types::PeerWallTime;
/// fn newer(a: PeerWallTime, b: PeerWallTime) -> bool { a > b }
/// ```
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PeerWallTime {
    unix_ms: i64,
}
```

## 5. Testing Strategy

Module không có IO nên không có integration test. Mọi thứ là unit, property và kiểm lúc biên dịch.

**Unit**
- `DeviceKind`: kiểm cả 6 cặp có thứ tự với `outranks`, và kiểm `x.outranks(x) == false`. Nhãn đúng từng ký tự.
- `DeviceId`, `SyncItemId`, `CorrelationId`: hiển thị và parse với fixture cố định. Từ chối sai độ dài, sai ký tự, chuỗi rỗng, chữ hoa lẫn chữ thường không hợp lệ.
- `to_local_civil()` với fixture đã biết trước:
  - `1970-01-01 00:00:00` UTC;
  - ví dụ của D3, `2026-10-01 21:30:45` ở UTC+7, tức `2026-10-01T14:30:45Z`;
  - năm nhuận `2028-02-29`; `2100-02-28`, vì 2100 không nhuận; `2400-02-29`;
  - độ lệch âm, và một giây trước nửa đêm khi độ lệch đẩy sang ngày hôm sau;
  - biên năm 9999.
- Đối chiếu `to_local_civil()` với bảng `tests/fixtures/civil.txt`. Bảng gồm vài nghìn mốc ngẫu nhiên, sinh **một lần** bằng `datetime` của Python rồi commit. Đây là nguồn tham chiếu độc lập: phép đổi qua lại do chính code tự kiểm thì chỉ chứng minh hai hàm khớp nhau, không chứng minh cả hai đúng.
- `FakeClock`: `advance` tăng cả wall lẫn mono; đặt wall nhảy lùi thì mono vẫn không giảm; hai `FakeClock` cùng kịch bản cho ra cùng chuỗi giá trị.
- `PeerWallTime::approx_age`: kết quả dương; trả `None` khi đồng hồ máy kia chạy nhanh hơn.
- `Redacted`, mỗi trạng thái trong một binary test riêng (mục 3): chưa cài hàm hash thì in `«redacted»`; đã cài thì in `«redacted:` + 8 hex + `»`. Cài lần thứ hai thì báo lỗi và giữ hàm cũ.

**Property (`proptest`)**
- `parse(display(x)) == x` với mọi giá trị byte ngẫu nhiên, cho cả 3 loại ID.
- **Dạng chuẩn duy nhất:** mọi chuỗi `s` mà `parse` chấp nhận đều thỏa `display(parse(s)) == s`. Base32 có thể có nhiều chuỗi cùng giải ra một giá trị byte (bit thừa ở ký tự cuối, chữ hoa); các chuỗi không ở dạng chuẩn phải bị từ chối.
- `parse` với chuỗi bất kỳ không bao giờ panic.
- `approx_age` không bao giờ panic với mọi cặp giá trị `i64`, kể cả hai đầu mút.
- `Redacted` với input ngẫu nhiên (cả tên tiếng Việt, emoji, byte nhị phân): output của `Display` và `Debug` **luôn** khớp `^«redacted(:[0-9a-f]{8})?»$`. Vì output có dạng cố định nên nó không thể chứa input.
- Phép đổi qua lại giữa lịch dân sự và Unix là nghịch đảo của nhau, trong khoảng 1970–9999 (cắt tới giây).

**Kiểm lúc biên dịch**
- `PeerWallTime`: không dùng được `<`, `>`, `.max()`, `.sort()`, không cộng trừ được, không đổi sang `WallTime` được.
- `DeviceKind`: không dùng được `<`, `.sort()`.
- `assert` tĩnh rằng mọi kiểu public là `Send + Sync`.
- Một doctest `compile_fail` trơn **qua với bất kỳ lỗi biên dịch nào**, kể cả lỗi gõ nhầm trong chính đoạn test. Vì vậy mỗi ca phải chỉ rõ mã lỗi mong đợi, vd ` ```compile_fail,E0369 ` cho `a > b`, hay `E0277` cho `.sort()`. Nếu rustdoc trên kênh stable không kiểm mã lỗi thì dùng `trybuild` có so stderr (dev-dependency, *Ask first*). Xác minh điểm này ở task đầu tiên của module.

**Đa nền tảng:** `cargo check` cho `x86_64-pc-windows-gnu` và `aarch64-linux-android` (mục 2).

**Coverage:** ngưỡng chung chốt ở CONSTRAINTS (P1.6). Riêng crate này, vì là hàm thuần, agent đề xuất line coverage ≥ 90% *(đề xuất)*.

## 6. Boundaries

**Always**
- Giữ crate không IO và không có dependency thường.
- Viết doctest `compile_fail` cho mọi ràng buộc kiểu (CT1, CT5).
- Một kiểu chỉ được đặt ở đây khi có ít nhất 2 module dùng. Kiểu chỉ một module dùng thì đặt ở module đó.

**Ask first**
- Thêm dependency, kể cả serde, hoặc thêm dev-dependency mới.
- Đổi nhãn của `DeviceKind`, đổi định dạng hiển thị ID, đổi hoặc xóa mã lỗi. Log, UI và test đều dựa vào chúng (Hyrum's Law).
- Thêm kiểu phiên bản trước khi ADR-003 được Accepted.

**Never**
- Đổi thứ tự ưu tiên D3. Muốn đổi phải có quyết định mới trong DECISIONS.
- Cài `Ord`, `PartialOrd`, `Add` hay `Sub` cho `PeerWallTime`, hoặc `Ord` cho `DeviceKind`.
- In giá trị bên trong `Redacted` ở bất cứ đâu, kể cả trong `Debug`.
- Đưa logic sync, IO hay khóa bí mật vào crate này.

## 7. Success Criteria

| ID | Tiêu chí | Kiểm bằng |
|---|---|---|
| SC-CT1 | `cargo test -p cpfs-core-types` xanh trên Linux. `cargo check` cho Windows và Android xanh | Lệnh ở mục 2 |
| SC-CT2 | Crate có 0 dependency thường | `cargo tree -p cpfs-core-types -e normal` chỉ in đúng một dòng |
| SC-CT3 | Round-trip của ID đúng, và `parse` không panic, với 10 000 case ở lần chạy sâu | `PROPTEST_CASES=10000 …` |
| SC-CT4 | So sánh thứ tự `PeerWallTime` hay `DeviceKind` đều không biên dịch được, **với đúng mã lỗi mong đợi** | Doctest `compile_fail,E…` hoặc `trybuild`, có trong suite và đang chạy |
| SC-CT5 | Output của `Redacted` luôn khớp dạng cố định, cả khi đã cài lẫn chưa cài hàm hash | Property test |
| SC-CT6 | `outranks` đúng thứ tự Ubuntu > Windows > Android cho cả 6 cặp; nhãn là `ubuntu`, `windows`, `android` | Unit test |
| SC-CT7 | Ví dụ D3 đổi ra đúng phần `20261001-213045` | Unit test |
| SC-CT8 | Mã lỗi của mọi crate khớp `^[a-z][a-z0-9_]*\.[a-z][a-z0-9_]*$` và không trùng nhau trong toàn workspace | Test ở `core-runtime` (có khi module đó được viết) |
| SC-CT9 | `to_local_civil()` khớp 100% bảng tham chiếu do Python sinh | `tests/fixtures/civil.txt` |
| SC-CT10 | Mỗi ID chỉ có một dạng chuỗi được chấp nhận; `approx_age` không panic với mọi `i64` | Property test |

## 8. Open Questions

| ID | Câu hỏi | Phỏng đoán của agent | Chốt ở |
|---|---|---|---|
| OQ-CT1 | Kiểu phiên bản dùng chung giữa `index` và `sync-engine` có dạng nào: version vector, dotted version vector, hay số thứ tự do hub cấp? | Chưa đoán. Đây là quyết định chính của ADR-003. Dạng nào thì cũng phải phân loại được quan hệ giữa hai phiên bản: bằng nhau, trước, sau, hoặc đồng thời | ADR-003 |
| OQ-CT2 | Định dạng serialize cho thông điệp và index | Thêm `serde` derive sau một feature flag, khi ADR-004 và ADR-008 chốt định dạng | ADR-004, ADR-008 |
| OQ-CT3 | Độ dài `DeviceId` và cách hiển thị khi pairing (chuỗi gõ tay, có checksum, hay mã QR) | 32 byte (SHA-256 của khóa công khai). Log dùng base32 chữ thường; pairing dùng cách ADR-005 chọn | ADR-005 |
| OQ-CT4 | ID trong log của `Redacted` có cần giống nhau giữa các máy không? | **Không.** Mỗi máy một khóa riêng, khóa không rời khỏi máy. Muốn nối log giữa các máy thì dùng `CorrelationId` và ID mờ của sync item | ADR-005 |
| OQ-CT5 | Hai thiết bị cùng loại cùng sửa một file (vd Android cũ chưa bị thu hồi và Android mới sau khi cài lại) thì bản nào thắng? | Phá hòa bằng `DeviceId` theo thứ tự byte. Cách này tất định nhưng tùy ý. Cách đúng hơn là không để tình huống xảy ra: thiết bị mới chỉ được tham gia sau khi thiết bị cũ cùng loại đã bị thu hồi | ADR-003, ADR-005 |
