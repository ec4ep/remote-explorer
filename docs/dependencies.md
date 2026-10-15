# Dependency review

Theo D23, chỉ thêm crate sau khi xác minh nguồn và người duy trì. Lockfile được giữ để tái lập build; `cargo deny --all-features check -A unused-wrapper` kiểm advisory, yank, license và nguồn. Không có ngoại lệ policy mới.

## core-types — 2026-10-09

Không có dependency thường. Hai dependency dưới đây chỉ dùng cho test:

| Crate / pin | Nguồn chính thức và owners đo từ crates.io API | Vai trò |
|---|---|---|
| proptest 1.11.0, MIT OR Apache-2.0, MSRV 1.85 | [crates.io](https://crates.io/crates/proptest/1.11.0), [repository](https://github.com/proptest-rs/proptest); owners `Centril`, `AltSysrq`, `github:proptest-rs:publish` | Property test ID/time/redaction. `default-features=false`, chỉ bật `std`; không dùng fork/timeout. [API đúng bản](https://docs.rs/proptest/1.11.0/proptest/) |
| trybuild 1.0.122, MIT OR Apache-2.0, MSRV 1.88 | [crates.io](https://crates.io/crates/trybuild/1.0.122), [repository](https://github.com/dtolnay/trybuild); owner `dtolnay` | So đúng diagnostic của các phép toán kiểu bị cấm, cùng ca hợp lệ. Docs đọc từ `src/lib.rs` trong chính crate 1.0.122 tải qua Cargo |

Evidence owners: `GET https://crates.io/api/v1/crates/<crate>/owners`, metadata từ `/api/v1/crates/<crate>`, qua proxy cấu hình sẵn. Đây là đối chiếu nguồn/maintainers tại thời điểm chọn; không thay thế audit mã crypto.

K1 checkpoint qua cả hai dependency và compiler diagnostic controls. License bao gồm dev-dependency (`include-dev=true`); C15 dev-only GPL bị chặn và MIT qua.
