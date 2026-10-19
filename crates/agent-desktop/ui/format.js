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

/** A size in bytes, Vietnamese style ("512 B", "1,5 KB", "2,3 GB"). */
export function formatSize(bytes) {
  const units = ["B", "KB", "MB", "GB", "TB"];
  let value = Number(bytes);
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  const text = unit === 0 ? String(value) : value.toFixed(1).replace(".", ",");
  return `${text} ${units[unit]}`;
}

function two(n) {
  return String(n).padStart(2, "0");
}

/** A time (Unix ms) in this machine's time zone, "16/10/2026 14:03". */
export function formatTime(ms) {
  const d = new Date(ms);
  return `${two(d.getDate())}/${two(d.getMonth() + 1)}/${d.getFullYear()} ${two(d.getHours())}:${two(d.getMinutes())}`;
}

/** How old something is, said plainly ("vừa xong", "5 phút trước", "2 giờ trước", "3 ngày trước"). */
export function age(atMs, nowMs) {
  const minutes = Math.floor(Math.max(0, nowMs - atMs) / 60000);
  if (minutes < 1) return "vừa xong";
  if (minutes < 60) return `${minutes} phút trước`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} giờ trước`;
  return `${Math.floor(hours / 24)} ngày trước`;
}

/** Folders first, then by name as people read it (case and accents set aside first). */
export function sortEntries(entries) {
  const rank = (e) => (e.kind === "dir" ? 0 : 1);
  return [...entries].sort(
    (a, b) => rank(a) - rank(b) || a.name.localeCompare(b.name, "vi", { sensitivity: "base" }) || (a.name < b.name ? -1 : 1),
  );
}

/** The path of `name` inside `dir` ("" is the share's root). */
export function childPath(dir, name) {
  return dir ? `${dir}/${name}` : name;
}

/** The steps from the share's root to `dir`: [{ label, dir }], the root first. */
export function crumbs(rootLabel, dir) {
  const steps = [{ label: rootLabel, dir: "" }];
  let path = "";
  for (const name of dir ? dir.split("/") : []) {
    path = childPath(path, name);
    steps.push({ label: name, dir: path });
  }
  return steps;
}

const OP_MESSAGES = {
  "op.no_answer": "Máy kia không trả lời (có thể đang tắt hoặc không có mạng).",
  "op.no_share": "Máy kia không còn chia sẻ thư mục này.",
  "op.expired": "Lệnh đã hết hạn trước khi gửi được.",
  "op.busy": "Máy kia đang có quá nhiều lệnh, thử lại sau.",
  "op.from_future": "Đồng hồ của hai máy lệch nhau quá nhiều.",
  "op.lifetime": "Đồng hồ của hai máy lệch nhau quá nhiều.",
  "fs.not_found": "Thư mục này không còn nữa.",
  "fs.nested_root": "Đây là gốc của một thư mục đồng bộ hay chia sẻ khác: mở nó từ chính nó.",
  "fs.symlink": "Đây là liên kết (symlink): không đi theo.",
  "fs.not_a_directory": "Đây không phải thư mục.",
  "fs.denied": "Máy kia không có quyền đọc thư mục này.",
  "fs.marker_missing": "Thư mục chia sẻ trên máy kia đã bị đổi hay mất dấu.",
  "fs.root_missing": "Thư mục chia sẻ trên máy kia không còn nữa.",
  "fs.mount_boundary": "Thư mục này nằm trên ổ khác: không đi qua.",
  "op.not_permitted": "Máy kia không cho phép sửa thư mục chia sẻ này.",
  "op.changed": "Mục này đã đổi trên máy kia từ lần xem trước: tải lại danh sách rồi thử lại.",
  "op.share_root": "Không đổi tên hay xóa chính thư mục chia sẻ từ xa.",
  "op.too_large": "File lớn hơn 256 MiB: hãy dùng thư mục đồng bộ.",
  "op.no_file": "File tải về không còn trên máy này (đã lưu hoặc quá hạn).",
  "op.abandoned": "Việc tải lên bị bỏ dở.",
  "op.offset": "Phần dữ liệu gửi lệch chỗ; hãy tải lên lại.",
  "op.part": "Phần dữ liệu không hợp lệ.",
  "fs.exists": "Đã có mục cùng tên ở đó: không ghi đè.",
  "fs.not_a_file": "Đây không phải file.",
  "fs.into_itself": "Không chuyển một thư mục vào chính nó.",
  "fs.no_space": "Máy kia hết chỗ trống.",
  "fs.busy": "File đang được chương trình khác mở; thử lại sau.",
};

/** What a refused or failed operation means for the user; the code itself when unknown. */
export function opMessage(code) {
  if (OP_MESSAGES[code]) return OP_MESSAGES[code];
  if (String(code).startsWith("path.")) return `Tên không hợp lệ trên máy kia (${code}).`;
  return `Lỗi: ${code}`;
}

const SHARE_MESSAGES = {
  "share.not_found": "Không tìm thấy thư mục này.",
  "share.not_utf8": "Đường dẫn có ký tự không đọc được.",
  "share.inside_sync_root": "Thư mục nằm bên trong thư mục đồng bộ: hãy chia sẻ chính thư mục đồng bộ.",
  "share.inside_state": "Đây là thư mục riêng của agent (chứa khóa thiết bị): không chia sẻ được.",
  "share.too_many": "Đã đủ 64 thư mục chia sẻ.",
  "share.label": "Tên hiển thị không hợp lệ.",
  "share.unknown": "Thư mục chia sẻ này không còn.",
  "fs.marker_mismatch": "Thư mục đã có dấu .cpfs-root của một mục khác.",
  "fs.denied": "Không có quyền ghi dấu .cpfs-root vào thư mục này.",
  "ui.not_ready": "Agent chưa khởi động xong.",
  "share.holds_state": "Thư mục chứa dữ liệu riêng của agent: chỉ cho xem, không cho sửa hay gắn.",
};

/** Why sharing a folder did not work. */
export function shareMessage(code) {
  return SHARE_MESSAGES[code] ?? `Lỗi: ${code}`;
}

/** `name` inside the local folder `dir`, with the separator that folder already uses. */
export function joinLocal(dir, name) {
  const separator = dir.includes("\\") ? "\\" : "/";
  return dir.endsWith(separator) ? `${dir}${name}` : `${dir}${separator}${name}`;
}

/** One line under a listing: when the other device made it and what it holds. */
export function listingLine(listing) {
  const parts = [`Cập nhật lúc ${formatTime(listing.at_ms)}`, `${listing.entries.length} mục`];
  if (listing.truncated) parts.push("chỉ hiện một phần (thư mục quá lớn)");
  if (listing.not_utf8) parts.push(`${listing.not_utf8} tên không đọc được`);
  return parts.join(" · ");
}

const OP_LABELS = {
  create_item: "Tạo thư mục đồng bộ",
  attach: "Gắn thư mục đồng bộ",
  list: "Liệt kê",
  download: "Tải về",
  upload: "Tải lên",
  mkdir: "Tạo thư mục",
  rename: "Đổi tên",
  delete: "Xóa vào thùng rác",
};

/** What kind of operation it is, for the user. */
export function opLabel(kind) {
  return OP_LABELS[kind] ?? String(kind);
}

/** A share of `done` in `total`, as a whole percentage. */
export function percent(done, total) {
  if (!total) return 100;
  return Math.min(100, Math.floor((Number(done) * 100) / Number(total)));
}

/** Where an operation of this machine stands, in one short sentence. */
export function opStateLine(op) {
  const progress = op.progress ?? {};
  switch (op.state) {
    case "queued":
      return "Đang chờ gửi";
    case "preparing":
      return `Đang đọc file ${percent(progress.done, progress.total)}%`;
    case "sending":
      return "Đang gửi nội dung lên depot";
    case "sent":
      return "Đã gửi, chờ máy kia";
    case "receiving":
      return `Đang nhận ${percent(progress.done, progress.total)}%`;
    case "ready":
      return "Đã nhận, đang lưu";
    case "listed":
    case "done":
      return "Xong";
    case "refused":
    case "failed":
      return opMessage(op.code);
    default:
      return String(op.state);
  }
}

/** Whether an operation is still on its way. */
export function opPending(op) {
  return ["queued", "preparing", "sending", "sent", "receiving"].includes(op.state);
}

/** A name a user typed for a new entry, or why it cannot be one. */
export function nameProblem(name) {
  if (!name || !name.trim()) return "Tên không được để trống.";
  if (name.includes("/") || name.includes("\\")) return "Tên không được chứa / hay \\.";
  if (name === "." || name === "..") return "Tên này không dùng được.";
  if (name.toLowerCase().startsWith(".cpfs")) return "Tên bắt đầu bằng .cpfs là của ứng dụng.";
  return null;
}

/** One line of this machine's log of what other devices did here. */
export function auditLine(entry) {
  const what = entry.to ? `${entry.path} → ${entry.to}` : entry.path || "(thư mục gốc)";
  const outcome = entry.outcome === "done" ? "xong" : opMessage(entry.outcome);
  return `${formatTime(entry.at_ms)} · máy ${entry.from} · ${opLabel(entry.op)} · ${entry.share}: ${what} · ${outcome}`;
}

const ITEM_MESSAGES = {
  "item.attached": "Mục này đã có thư mục trên máy này.",
  "item.not_attached": "Mục này chưa có thư mục trên máy này.",
  "item.unknown": "Máy này chưa biết mục này (chờ bản tóm tắt của máy gốc).",
  "item.overlaps_sync_root": "Thư mục nằm trong hay chứa một thư mục đồng bộ khác.",
  "item.holds_state": "Thư mục chứa dữ liệu riêng của agent: không đồng bộ được.",
  "item.is_share": "Thư mục này đang được chia sẻ; hãy chọn thư mục khác.",
  "item.too_many": "Đã đủ 64 thư mục đồng bộ.",
  "item.exists": "Mục này đã có.",
  "item.not_found": "Không tìm thấy thư mục này.",
  "op.not_root": "Chỉ máy gốc tạo được thư mục đồng bộ mới.",
  "item.android_folder": "Trên Android không đồng bộ thư mục trong Android/data, Android/obb hay cả bộ nhớ.",
};

/** Why something about a sync folder did not work. */
export function itemMessage(code) {
  return ITEM_MESSAGES[code] ?? shareMessage(code);
}

/** Unix ms of a trash date as the agent gives it ("2026-10-15 09:30:00", UTC); NaN if none. */
export function trashMs(deleted) {
  return deleted ? Date.parse(`${deleted.replace(" ", "T")}Z`) : NaN;
}

/** One line under an entry of the app's trash: when it went, and when it goes for good. */
export function trashLine(entry, keepDays) {
  const at = trashMs(entry.deleted);
  const size = entry.dir ? "thư mục" : formatSize(entry.size);
  if (Number.isNaN(at)) return `${size} · không rõ lúc xóa: không tự xóa hẳn`;
  const until = formatTime(at + keepDays * 86_400_000);
  return `${size} · xóa lúc ${formatTime(at)} · tự xóa hẳn từ ${until}`;
}

const TRASH_MESSAGES = {
  "trash.not_found": "Mục này không còn trong thùng rác.",
  "trash.no_origin": "Không rõ mục này ở đâu trước khi xóa: chép lại bằng trình quản lý tệp.",
  "trash.outside_roots": "Chỗ cũ không thuộc thư mục đồng bộ nào trên máy này.",
  "trash.no_free_name": "Không tìm được tên trống để khôi phục.",
  "trash.not_managed": "Máy này dùng thùng rác của hệ điều hành.",
  "fs.raced": "Mục vừa bị thay đổi; hãy tải lại danh sách.",
  "fs.mount_boundary": "Trong mục có một ổ khác gắn vào: để nguyên, không xóa.",
};

/** Why something about the trash did not work. */
export function trashMessage(code) {
  return TRASH_MESSAGES[code] ?? opMessage(code);
}

/** A name as a dialog may show it: control characters and direction marks as "?" (D58, L8). */
export function plainName(name) {
  return String(name).replace(/[\u0000-\u001f\u007f-\u009f\u200e\u200f\u202a-\u202e\u2066-\u2069]/g, "?");
}

const FINDINGS = {
  "name.unrepresentable":
    "Có file hoặc thư mục mang tên máy này không tạo được (ví dụ có dấu : hay ?): nó không có trên máy này. Đổi tên ở máy gốc của nó thì sẽ đồng bộ.",
  "disk.name": "Có tên không hợp lệ trên máy này.",
};

/** A finding of a sync folder, said for the user; the code itself when unknown. */
export function findingText(code) {
  return FINDINGS[code] ?? code;
}
