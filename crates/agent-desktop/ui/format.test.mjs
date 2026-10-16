// node --test crates/agent-desktop/ui/format.test.mjs (SPEC-control-api CA5)
import { test } from "node:test";
import assert from "node:assert/strict";
import { count, deviceLine, kindLabel, stateLine, tokenFromHash } from "./format.js";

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
