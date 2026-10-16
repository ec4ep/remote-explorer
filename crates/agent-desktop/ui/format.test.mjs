// node --test crates/agent-desktop/ui/format.test.mjs (SPEC-control-api CA5)
import { test } from "node:test";
import assert from "node:assert/strict";
import {
  age,
  childPath,
  count,
  crumbs,
  deviceLine,
  formatSize,
  formatTime,
  joinLocal,
  kindLabel,
  listingLine,
  opMessage,
  shareMessage,
  sortEntries,
  stateLine,
  tokenFromHash,
} from "./format.js";

test("the token is taken only from an exact #token=<64 hex> fragment", () => {
  const token = "ab".repeat(32);
  assert.equal(tokenFromHash(`#token=${token}`), token);
  for (const bad of ["", "#", `#token=${token}x`, `#token=${token.toUpperCase()}`, "#token=abc", `#x=1&token=${token}`, null]) {
    assert.equal(tokenFromHash(bad), null, String(bad));
  }
});

test("devices read as kind, short id, and what they are to this machine", () => {
  assert.equal(kindLabel("windows"), "Windows");
  assert.equal(kindLabel("other"), "other");
  assert.equal(deviceLine({ kind: "ubuntu", device: "abcd1234", me: true, active: true }), "Ubuntu abcd1234 (máy này)");
  assert.equal(deviceLine({ kind: "android", device: "efgh5678", me: false, active: false }), "Android efgh5678 (đã thu hồi)");
});

test("the state line says what the user has to know first", () => {
  assert.match(stateLine(null), /Không kết nối/);
  assert.match(stateLine({ start_error: "trust head: stale" }), /chưa khởi động được: trust head: stale/);
  assert.match(stateLine({ agent: null }), /đang khởi động/);
  const agent = { items: [{ pending: 2 }, { pending: 1 }] };
  assert.match(stateLine({ agent, last_error: "channel.network" }), /lỗi: channel.network/);
  assert.equal(stateLine({ agent }), "Đang đồng bộ: 3 thay đổi chờ máy gốc xác nhận");
  assert.equal(stateLine({ agent: { items: [{ pending: 0 }] } }), "Đã đồng bộ");
});

test("counts read naturally", () => {
  assert.equal(count(0, "cảnh báo"), "không có cảnh báo");
  assert.equal(count(3, "cảnh báo"), "3 cảnh báo");
});

test("sizes read in the right unit", () => {
  assert.equal(formatSize(0), "0 B");
  assert.equal(formatSize(1023), "1023 B");
  assert.equal(formatSize(1536), "1,5 KB");
  assert.equal(formatSize(5 * 1024 * 1024 * 1024), "5,0 GB");
});

test("times are shown in this machine's zone, ages plainly", () => {
  process.env.TZ = "UTC";
  assert.equal(formatTime(Date.UTC(2026, 9, 16, 14, 3)), "16/10/2026 14:03");
  const now = Date.UTC(2026, 9, 16, 14, 0);
  assert.equal(age(now - 30_000, now), "vừa xong");
  assert.equal(age(now - 5 * 60_000, now), "5 phút trước");
  assert.equal(age(now - 2 * 3600_000, now), "2 giờ trước");
  assert.equal(age(now - 3 * 86400_000, now), "3 ngày trước");
  assert.equal(age(now + 60_000, now), "vừa xong");
});

test("folders come first, names as people read them", () => {
  const entries = [
    { name: "b.txt", kind: "file" },
    { name: "Ảnh", kind: "dir" },
    { name: "a.txt", kind: "file" },
    { name: "zeta", kind: "dir" },
    { name: "link", kind: "link" },
  ];
  assert.deepEqual(sortEntries(entries).map((e) => e.name), ["Ảnh", "zeta", "a.txt", "b.txt", "link"]);
  assert.equal(entries[0].name, "b.txt", "the input stays as it was");
});

test("paths and crumbs from the share's root", () => {
  assert.equal(childPath("", "a"), "a");
  assert.equal(childPath("a/b", "c"), "a/b/c");
  assert.deepEqual(crumbs("Tài liệu", ""), [{ label: "Tài liệu", dir: "" }]);
  assert.deepEqual(crumbs("Docs", "a/b"), [
    { label: "Docs", dir: "" },
    { label: "a", dir: "a" },
    { label: "b", dir: "a/b" },
  ]);
});

test("codes become sentences, unknown ones stay visible", () => {
  assert.match(opMessage("op.no_answer"), /không trả lời/);
  assert.match(opMessage("path.dot_segment"), /Tên không hợp lệ.*path\.dot_segment/);
  assert.equal(opMessage("x.y"), "Lỗi: x.y");
  assert.match(shareMessage("share.inside_state"), /khóa thiết bị/);
  assert.equal(shareMessage("x.y"), "Lỗi: x.y");
});

test("local folders join with the separator they already use", () => {
  assert.equal(joinLocal("/", "home"), "/home");
  assert.equal(joinLocal("/home/me", "Tài liệu"), "/home/me/Tài liệu");
  assert.equal(joinLocal("C:\\", "Users"), "C:\\Users");
  assert.equal(joinLocal("\\\\?\\C:\\Users", "me"), "\\\\?\\C:\\Users\\me");
});

test("a listing says when it was made and what it holds", () => {
  process.env.TZ = "UTC";
  const at_ms = Date.UTC(2026, 9, 16, 9, 5);
  assert.equal(
    listingLine({ at_ms, entries: [{}, {}], truncated: false, not_utf8: 0 }),
    "Cập nhật lúc 16/10/2026 09:05 · 2 mục",
  );
  assert.equal(
    listingLine({ at_ms, entries: [], truncated: true, not_utf8: 3 }),
    "Cập nhật lúc 16/10/2026 09:05 · 0 mục · chỉ hiện một phần (thư mục quá lớn) · 3 tên không đọc được",
  );
});
