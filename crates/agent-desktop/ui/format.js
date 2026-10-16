// Pure helpers of the local UI (SPEC-control-api CA3): no DOM, no network, tested by node --test.

const KINDS = { ubuntu: "Ubuntu", windows: "Windows", android: "Android" };

/** The device kind as shown to the user. */
export function kindLabel(kind) {
  return KINDS[kind] ?? String(kind);
}

/** A short device line: kind, short id, and whether it is this machine or revoked. */
export function deviceLine(device) {
  const parts = [kindLabel(device.kind), device.device];
  if (device.me) parts.push("(máy này)");
  if (!device.active) parts.push("(đã thu hồi)");
  return parts.join(" ");
}

/** The token from the address fragment `#token=<64 hex>`, or null. */
export function tokenFromHash(hash) {
  const match = /^#token=([0-9a-f]{64})$/.exec(hash ?? "");
  return match ? match[1] : null;
}

/** One line about the agent's state, for the header. */
export function stateLine(status) {
  if (!status) return "Không kết nối được với agent trên máy này.";
  if (status.start_error) return `Agent chưa khởi động được: ${status.start_error}`;
  if (!status.agent) return "Agent đang khởi động…";
  if (status.last_error) return `Lần đồng bộ gần nhất lỗi: ${status.last_error} (sẽ thử lại)`;
  const pending = status.agent.items.reduce((n, item) => n + item.pending, 0);
  return pending > 0 ? `Đang đồng bộ: ${pending} thay đổi chờ máy gốc xác nhận` : "Đã đồng bộ";
}

/** A count with its unit, Vietnamese style ("3 cảnh báo", "không có cảnh báo"). */
export function count(n, unit) {
  return n === 0 ? `không có ${unit}` : `${n} ${unit}`;
}
