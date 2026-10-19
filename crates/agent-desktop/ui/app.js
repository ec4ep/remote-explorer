// The local UI (SPEC-control-api CA3): talks only to the agent on this machine, with the access
// token taken from the address once and kept for this tab.
import {
  age,
  auditLine,
  childPath,
  count,
  crumbs,
  deviceLine,
  formatSize,
  findingText,
  formatTime,
  itemMessage,
  joinLocal,
  kindLabel,
  listingLine,
  nameProblem,
  opLabel,
  opMessage,
  opPending,
  opStateLine,
  plainName,
  shareMessage,
  sortEntries,
  stateLine,
  tokenFromHash,
  trashLine,
  trashMessage,
} from "./format.js";

const TOKEN_KEY = "cpfs-ui-token";

function takeToken() {
  const fromHash = tokenFromHash(window.location.hash);
  if (fromHash) {
    sessionStorage.setItem(TOKEN_KEY, fromHash);
    // The token leaves the address bar (and the history) at once.
    history.replaceState(null, "", window.location.pathname);
  }
  return sessionStorage.getItem(TOKEN_KEY);
}

const token = takeToken();

/** An error the agent answered with: its code (`share.*`, `op.*`, `ui.*`…). */
class ApiError extends Error {
  constructor(code) {
    super(code);
    this.code = code;
  }
}

async function api(path, method = "GET", body) {
  const init = { method, headers: { Authorization: `Bearer ${token}` }, cache: "no-store" };
  if (body !== undefined) {
    init.headers["Content-Type"] = "application/json";
    init.body = JSON.stringify(body);
  }
  const response = await fetch(`/api/v1/${path}`, init);
  const data = await response.json().catch(() => ({}));
  if (!response.ok) throw new ApiError(data.error ?? `http.${response.status}`);
  return data;
}

const codeOf = (error) => error?.code ?? "ui.unreachable";
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function button(text, onClick, className) {
  const node = el("button", text, className);
  node.type = "button";
  node.addEventListener("click", onClick);
  return node;
}

function row(...children) {
  const node = el("div", undefined, "row");
  node.append(...children);
  return node;
}

const byId = (id) => document.getElementById(id);

// ---- Tabs

let tab = "overview";

function show(name) {
  tab = name;
  for (const b of document.querySelectorAll(".tab")) b.classList.toggle("active", b.dataset.tab === name);
  for (const id of ["overview", "items", "shares", "browse", "audit", "trash"]) byId(`tab-${id}`).hidden = id !== name;
  if (name === "shares") {
    loadShares();
    pick(picker.path);
  }
  if (name === "browse") loadTree();
  if (name === "audit") loadAudit();
  if (name === "trash") loadTrash();
  if (name === "items") {
    loadItems();
    itemPicker.go(itemPicker.state.path);
  }
}

for (const b of document.querySelectorAll(".tab")) b.addEventListener("click", () => show(b.dataset.tab));

// ---- Overview

let devices = [];

function renderStatus(status) {
  byId("state").textContent = stateLine(status);
  const me = byId("me");
  const items = byId("items");
  me.replaceChildren();
  items.replaceChildren();
  if (!status?.agent) return;
  const agent = status.agent;
  document.querySelector('[data-tab="trash"]').hidden = !agent.app_trash;
  if (agent.trash_error) me.append(el("div", `Dọn thùng rác: ${agent.trash_error} (sẽ thử lại)`, "warn"));
  me.append(
    el("div", `${kindLabel(agent.kind)} · ${agent.device}${agent.root ? " · máy gốc" : ""}`),
    el("div", `Depot: ${agent.depot}`, "muted"),
    el("div", `Danh sách tin cậy số ${agent.trust_version} · ${status.rounds} vòng đồng bộ`, "muted"),
  );
  if (status.remote) {
    const r = status.remote;
    const parts = [`Chia sẻ ${r.shared} thư mục`, r.following ? "đang nhận lệnh từ máy khác" : "chưa theo dõi được depot"];
    if (r.waiting) parts.push(`${r.waiting} lệnh đang chờ trả lời`);
    if (r.refused) parts.push(`đã từ chối ${r.refused} object lạ`);
    me.append(el("div", parts.join(" · "), "muted"));
  }
  if (status.remote_error) me.append(el("div", `Tính năng từ xa đang lỗi: ${status.remote_error} (sẽ thử lại)`, "warn"));
  for (const item of agent.items) {
    const card = el("div", undefined, "card");
    card.append(
      el("div", item.path, "path"),
      el("div", `${count(item.pending, "thay đổi đang chờ")} · ${count(item.findings.length, "cảnh báo")}`, "muted"),
    );
    for (const finding of item.findings) card.append(el("div", findingText(finding), "warn"));
    items.append(card);
  }
}

function renderDevices(data) {
  byId("devices").replaceChildren(...data.devices.map((d) => el("li", deviceLine(d), d.active ? "" : "muted")));
}

let ticks = 0;

async function refresh() {
  ticks += 1;
  try {
    renderStatus(await api("status"));
    const data = await api("devices");
    devices = data.devices;
    renderDevices(data);
  } catch {
    renderStatus(null);
  }
  if (tab === "browse" && ticks % 6 === 0) loadTree();
}

// ---- Shares of this machine

async function loadShares() {
  const list = byId("share-list");
  try {
    const { shares } = await api("shares");
    list.replaceChildren(...(shares.length ? shares.map(shareCard) : [el("p", "Chưa chia sẻ thư mục nào.", "muted")]));
  } catch (e) {
    list.replaceChildren(el("p", shareMessage(codeOf(e)), "warn"));
  }
}

async function change(action, card) {
  try {
    await action();
    await loadShares();
  } catch (e) {
    card.append(el("p", shareMessage(codeOf(e)), "warn"));
  }
}

function shareCard(share) {
  const card = el("div", undefined, "card");
  const label = el("input");
  label.type = "text";
  label.maxLength = 200;
  label.value = share.label;
  const modify = el("input");
  modify.type = "checkbox";
  modify.checked = share.modify;
  modify.addEventListener("change", () =>
    change(() => api(`shares/${share.id}`, "PATCH", { modify: modify.checked }), card),
  );
  const allow = el("label");
  allow.append(modify, " Cho phép sửa");
  const attach = el("input");
  attach.type = "checkbox";
  attach.checked = share.attach;
  attach.addEventListener("change", () =>
    change(() => api(`shares/${share.id}`, "PATCH", { attach: attach.checked }), card),
  );
  const allowAttach = el("label");
  allowAttach.append(attach, " Cho phép gắn thư mục đồng bộ");
  const toggle = share.shared
    ? button("Bỏ chia sẻ", () => change(() => api(`shares/${share.id}`, "DELETE"), card))
    : button("Chia sẻ lại", () =>
        change(
          () => api("shares", "POST", { path: share.path, label: share.label, modify: share.modify, attach: share.attach }),
          card,
        ),
      );
  card.append(
    el("div", share.path, "path"),
    el("div", share.shared ? "Đang chia sẻ" : "Đã bỏ chia sẻ", share.shared ? "" : "muted"),
    row(label, button("Đổi tên", () => change(() => api(`shares/${share.id}`, "PATCH", { label: label.value }), card))),
    row(allow, allowAttach, toggle),
  );
  return card;
}

// ---- Choosing a folder of this machine

/** A folder picker over the elements `<prefix>-up`, `-path`, `-dirs`, `-message`, and the
 * button `choose` that acts on the folder shown. */
function makePicker(prefix, choose) {
  const state = { path: "", parent: null };
  async function go(path) {
    const message = byId(`${prefix}-message`);
    message.textContent = "";
    try {
      const data = await api(`local/dirs?path=${encodeURIComponent(path)}`);
      state.path = data.path;
      state.parent = data.parent;
      byId(`${prefix}-path`).textContent = data.path || "Chọn ổ đĩa hay thư mục gốc";
      byId(`${prefix}-up`).disabled = !data.path;
      byId(choose).disabled = !data.path;
      const items = data.dirs.map((name) => {
        const li = el("li");
        li.append(button(name, () => go(data.path ? joinLocal(data.path, name) : name), "link"));
        return li;
      });
      if (data.truncated) items.push(el("li", "… và nhiều thư mục nữa", "muted"));
      if (!items.length) items.push(el("li", "Không có thư mục con.", "muted"));
      byId(`${prefix}-dirs`).replaceChildren(...items);
    } catch (e) {
      message.textContent = codeOf(e) === "local.not_found" ? "Không mở được thư mục này." : `Lỗi: ${codeOf(e)}`;
    }
  }
  byId(`${prefix}-up`).addEventListener("click", () => go(state.parent ?? ""));
  return { state, go };
}

const sharePicker = makePicker("pick", "pick-share");
const picker = sharePicker.state;
const pick = sharePicker.go;
byId("pick-share").addEventListener("click", async () => {
  const message = byId("pick-message");
  try {
    await api("shares", "POST", {
      path: picker.path,
      label: byId("pick-label").value,
      modify: byId("pick-modify").checked,
      attach: byId("pick-attach").checked,
    });
    message.textContent = "";
    byId("pick-label").value = "";
    await loadShares();
  } catch (e) {
    message.textContent = shareMessage(codeOf(e));
  }
});

// ---- Browsing another device

/** What the right pane shows: { device, share, label, dir }. */
let view = null;
/** Each navigation counts up; an older one that is still waiting stops. */
let generation = 0;

async function loadTree() {
  const tree = byId("tree");
  try {
    if (!devices.length) devices = (await api("devices")).devices;
  } catch {
    tree.replaceChildren(el("p", "Không kết nối được với agent.", "warn"));
    return;
  }
  const others = devices.filter((d) => !d.me && d.active);
  if (!others.length) {
    tree.replaceChildren(el("p", "Chưa có máy nào khác trong nhóm.", "muted"));
    return;
  }
  const blocks = await Promise.all(others.map(deviceBlock));
  tree.replaceChildren(...blocks);
}

async function deviceBlock(device) {
  const block = el("div", undefined, "device");
  block.append(el("div", `${kindLabel(device.kind)} ${device.device}`, "device-name"));
  try {
    const { summary } = await api(`remote/${device.id}/summary`);
    if (!summary) {
      block.append(el("div", "Chưa nhận được danh sách chia sẻ của máy này.", "muted"));
      return block;
    }
    block.append(el("div", `Cập nhật ${age(summary.at_ms, Date.now())}`, "muted"));
    if (!summary.shares.length) block.append(el("div", "Không chia sẻ thư mục nào.", "muted"));
    for (const s of summary.shares) {
      const current = view?.device.id === device.id && view?.share === s.id;
      block.append(
        button(
          s.label,
          () => open({ device, share: s.id, label: s.label, modify: s.modify, attach: s.attach, dir: "" }),
          `link share${current ? " current" : ""}`,
        ),
      );
    }
  } catch (e) {
    block.append(el("div", opMessage(codeOf(e)), "warn"));
  }
  return block;
}

function setState(text, warn) {
  const state = byId("browse-state");
  state.className = warn ? "warn" : "muted";
  state.textContent = text;
}

function renderCrumbs() {
  const parts = [el("span", `${kindLabel(view.device.kind)} ${view.device.device} › `, "muted")];
  const steps = crumbs(view.label, view.dir);
  steps.forEach((step, i) => {
    if (i > 0) parts.push(el("span", " / ", "muted"));
    parts.push(i === steps.length - 1 ? el("strong", step.label) : button(step.label, () => open({ ...view, dir: step.dir }), "link"));
  });
  byId("crumbs").replaceChildren(...parts);
}

/** The actions on one entry: download a file; rename or delete when the share allows it. */
function entryActions(entry) {
  const cell = el("td", undefined, "actions");
  if (entry.kind === "file") cell.append(button("Tải về", () => downloadEntry(entry), "small"));
  if (view.modify && (entry.kind === "file" || entry.kind === "dir")) {
    cell.append(button("Đổi tên", () => renameEntry(entry), "small"), button("Xóa", () => deleteEntry(entry), "small"));
  }
  return cell;
}

function renderEntries(listing) {
  const table = byId("entries");
  const body = table.querySelector("tbody");
  if (!listing) {
    table.hidden = true;
    body.replaceChildren();
    return;
  }
  table.hidden = false;
  body.replaceChildren(
    ...sortEntries(listing.entries).map((entry) => {
      const name = el("td");
      if (entry.kind === "dir") {
        name.append(button(`📁 ${entry.name}`, () => open({ ...view, dir: childPath(view.dir, entry.name) }), "link"));
      } else {
        name.append(el("span", entry.kind === "link" ? `↪ ${entry.name}` : entry.name, entry.kind === "file" ? "" : "muted"));
      }
      const tr = el("tr");
      tr.append(
        name,
        el("td", entry.kind === "file" ? formatSize(entry.size) : "", "num"),
        el("td", formatTime(entry.mtime_ms), "muted"),
        entryActions(entry),
      );
      return tr;
    }),
  );
}

/** Shows a folder of another device: the last listing at once if there is one, then the new one
 * when the other device answers (D16: what is cached first, asked again every time). */
async function open(target) {
  view = target;
  const mine = ++generation;
  renderCrumbs();
  byId("toolbar").hidden = false;
  byId("new-folder").hidden = !target.modify;
  byId("upload").hidden = !target.modify;
  byId("attach-box").hidden = !(target.attach && target.dir);
  if (target.attach && target.dir) fillAttachChoices();
  const who = `${kindLabel(target.device.kind)} ${target.device.device}`;
  setState(`Đang hỏi ${who}…`);
  let asked;
  try {
    asked = await api(`remote/${target.device.id}/${target.share}/list`, "POST", { dir: target.dir });
  } catch (e) {
    if (mine !== generation) return;
    renderEntries(null);
    setState(opMessage(codeOf(e)), true);
    return;
  }
  // The user went elsewhere meanwhile: this answer is for a folder no longer shown.
  if (mine !== generation) return;
  renderEntries(asked.cached);
  if (asked.cached) setState(`Bản đã lưu lúc ${formatTime(asked.cached.at_ms)} · đang hỏi lại ${who}…`);
  for (let tries = 0; mine === generation; tries += 1) {
    await sleep(tries < 10 ? 1000 : 3000);
    if (mine !== generation) return;
    let op;
    try {
      op = await api(`ops/${asked.op}`);
    } catch (e) {
      if (mine === generation) setState(opMessage(codeOf(e)), true);
      return;
    }
    if (mine !== generation) return;
    if (op.state === "listed") {
      renderEntries(op.listing);
      setState(op.listing ? listingLine(op.listing) : "");
      return;
    }
    if (op.state === "refused" || op.state === "failed") {
      setState(opMessage(op.code), true);
      return;
    }
    if (op.state === "sent" && !asked.cached) setState(`Đang chờ ${who} trả lời (máy đó cần đang chạy)…`);
  }
}

// ---- Operations on another device's files

/** Operations of this page, newest first: what the activity panel shows. */
const activity = [];

function renderActivity() {
  byId("activity-box").hidden = activity.length === 0;
  byId("activity").replaceChildren(
    ...activity.slice(0, 20).map((a) => el("li", `${opLabel(a.kind)} ${a.name}: ${a.line}`, a.warn ? "warn" : "")),
  );
}

async function shareApi(path, body) {
  return api(`remote/${view.device.id}/${view.share}/${path}`, "POST", body);
}

/** Follows an operation until it ends; a download is saved, a change shows in the listing. */
async function track(op, kind, name, place) {
  const item = { kind, name, line: "Đang chờ gửi", warn: false };
  activity.unshift(item);
  renderActivity();
  for (let tries = 0; ; tries += 1) {
    await sleep(tries < 10 ? 1000 : 3000);
    let state;
    try {
      state = await api(`ops/${op}`);
    } catch (e) {
      Object.assign(item, { line: opMessage(codeOf(e)), warn: true });
      break;
    }
    item.line = opStateLine(state);
    item.warn = state.state === "refused" || state.state === "failed";
    renderActivity();
    if (state.state === "ready") {
      try {
        if (window.CpfsAndroid) {
          await saveOnAndroid(op, name, state.progress.size);
          item.line = "Đã lưu (Download/CPFS)";
        } else {
          await saveFile(op, name, state.progress.size);
          item.line = "Đã lưu (thư mục Tải xuống)";
        }
      } catch (e) {
        Object.assign(item, { line: opMessage(codeOf(e)), warn: true });
      }
      break;
    }
    if (!opPending(state)) {
      if (state.state === "done" && view && view.device.id === place.device && view.share === place.share) {
        open({ ...view });
      }
      break;
    }
  }
  renderActivity();
}

/** Reads a downloaded file from the agent part by part and hands it to the browser to save. */
async function saveFile(op, name, size) {
  const parts = [];
  let got = 0;
  for (let part = 0; part === 0 || got < size; part += 1) {
    const response = await fetch(`/api/v1/ops/${op}/file?part=${part}`, {
      headers: { Authorization: `Bearer ${token}` },
      cache: "no-store",
    });
    if (!response.ok) {
      const data = await response.json().catch(() => ({}));
      throw new ApiError(data.error ?? `http.${response.status}`);
    }
    const blob = await response.blob();
    parts.push(blob);
    got += blob.size;
    if (blob.size === 0) break;
  }
  const url = URL.createObjectURL(new Blob(parts));
  const link = el("a");
  link.href = url;
  link.download = name;
  document.body.append(link);
  link.click();
  link.remove();
  setTimeout(() => URL.revokeObjectURL(url), 60_000);
  await api(`ops/${op}/file`, "DELETE");
}

/** Downloads waiting for the Android app to save them, by operation (D58). */
const androidSaves = new Map();

/** The Android app reads the file from the agent itself and saves it under Download/CPFS. */
function saveOnAndroid(op, name, size) {
  return new Promise((resolve, reject) => {
    androidSaves.set(op, { resolve, reject });
    window.CpfsAndroid.save(op, name, size);
  });
}

/** Called by the Android app when a save ends: an empty code means it was saved. */
window.cpfsAndroidSaved = (op, code) => {
  const waiting = androidSaves.get(op);
  if (!waiting) return;
  androidSaves.delete(op);
  if (code) waiting.reject(new ApiError(code));
  else waiting.resolve();
};

function here() {
  return { device: view.device.id, share: view.share };
}

async function run(kind, name, body) {
  const place = here();
  try {
    const { op } = await shareApi("ops", body);
    track(op, kind, name, place);
  } catch (e) {
    activity.unshift({ kind, name, line: opMessage(codeOf(e)), warn: true });
    renderActivity();
  }
}

function downloadEntry(entry) {
  run("download", entry.name, { op: "download", path: childPath(view.dir, entry.name), stamp: entry.stamp });
}

function renameEntry(entry) {
  const to = window.prompt(`Đổi tên "${entry.name}" thành:`, entry.name);
  if (to === null || to === entry.name) return;
  const problem = nameProblem(to);
  if (problem) {
    window.alert(problem);
    return;
  }
  run("rename", entry.name, {
    op: "rename",
    path: childPath(view.dir, entry.name),
    stamp: entry.stamp,
    to_dir: view.dir,
    to_name: to,
  });
}

function deleteEntry(entry) {
  const what = entry.kind === "dir" ? "thư mục" : "file";
  if (!window.confirm(`Chuyển ${what} "${plainName(entry.name)}" vào thùng rác của máy kia?`)) return;
  run("delete", entry.name, { op: "delete", path: childPath(view.dir, entry.name), stamp: entry.stamp });
}

byId("new-folder").addEventListener("click", () => {
  const name = window.prompt("Tên thư mục mới:", "");
  if (name === null) return;
  const problem = nameProblem(name);
  if (problem) {
    window.alert(problem);
    return;
  }
  run("mkdir", name, { op: "mkdir", dir: view.dir, name });
});

/** Bytes of a file sent to the agent at once (its limit for one part). */
const PART = 4 * 1024 * 1024;

async function uploadFile(file) {
  const place = here();
  const item = { kind: "upload", name: file.name, line: "Đang bắt đầu", warn: false };
  let op;
  try {
    ({ op } = await shareApi("upload", { dir: view.dir, name: file.name, size: file.size }));
    for (let offset = 0; offset < file.size; offset += PART) {
      const response = await fetch(`/api/v1/ops/${op}/part?offset=${offset}`, {
        method: "PUT",
        headers: { Authorization: `Bearer ${token}` },
        body: file.slice(offset, offset + PART),
      });
      if (!response.ok) {
        const data = await response.json().catch(() => ({}));
        throw new ApiError(data.error ?? `http.${response.status}`);
      }
    }
  } catch (e) {
    Object.assign(item, { line: opMessage(codeOf(e)), warn: true });
    activity.unshift(item);
    renderActivity();
    return;
  }
  track(op, "upload", file.name, place);
}

byId("upload").addEventListener("click", () => byId("upload-files").click());
byId("upload-files").addEventListener("change", async (event) => {
  const files = [...event.target.files];
  event.target.value = "";
  for (const file of files) await uploadFile(file);
});
byId("refresh").addEventListener("click", () => view && open({ ...view }));

// ---- Sync folders of the fleet

/** The item a folder is being chosen for, from its card. */
let attaching = null;
let items = [];

async function loadItems() {
  const list = byId("item-list");
  try {
    ({ items } = await api("items"));
    list.replaceChildren(...(items.length ? items.map(itemCard) : [el("p", "Chưa có thư mục đồng bộ nào.", "muted")]));
  } catch (e) {
    list.replaceChildren(el("p", itemMessage(codeOf(e)), "warn"));
  }
}

function itemCard(item) {
  const card = el("div", undefined, "card");
  card.append(el("div", item.label + (item.primary ? " (thư mục chính trong cấu hình)" : ""), "item-label"));
  card.append(el("div", item.path ? `Máy này: ${item.path}` : "Chưa gắn trên máy này", item.path ? "path" : "muted"));
  const holders = item.holders.map((h) => `${kindLabel(h.kind ?? "")} ${h.device}`.trim());
  card.append(el("div", holders.length ? `Đang đồng bộ trên: ${holders.join(", ")}` : "Chưa máy nào đồng bộ", "muted"));
  if (!item.primary) {
    if (item.path) {
      card.append(
        row(
          button("Ngừng đồng bộ trên máy này", async () => {
            try {
              await api(`items/${item.id}/attach`, "DELETE");
              await loadItems();
            } catch (e) {
              card.append(el("p", itemMessage(codeOf(e)), "warn"));
            }
          }),
        ),
      );
    } else {
      card.append(
        row(
          button("Chọn thư mục trên máy này…", () => {
            attaching = item;
            byId("item-attach-title").textContent = `Chọn thư mục trên máy này cho "${item.label}"`;
            byId("item-attach-box").hidden = false;
          }),
        ),
      );
    }
  }
  return card;
}

const itemPicker = makePicker("ipick", "ipick-choose");

byId("ipick-choose").addEventListener("click", async () => {
  if (!attaching) return;
  const message = byId("ipick-message");
  try {
    await api(`items/${attaching.id}/attach`, "POST", { path: itemPicker.state.path });
    attaching = null;
    byId("item-attach-box").hidden = true;
    await loadItems();
  } catch (e) {
    message.textContent = itemMessage(codeOf(e));
  }
});

byId("item-create").addEventListener("click", async () => {
  const message = byId("item-create-message");
  const label = byId("item-label").value;
  try {
    const made = await api("items", "POST", { label });
    byId("item-label").value = "";
    message.className = "muted";
    message.textContent = made.op
      ? "Đã gửi yêu cầu tới máy gốc; thư mục mới hiện ở đây khi máy gốc tạo xong."
      : "Đã tạo. Chọn thư mục trên máy này cho nó ở danh sách bên trái.";
    await loadItems();
  } catch (e) {
    message.className = "warn";
    message.textContent = itemMessage(codeOf(e));
  }
});

/** Attaches a sync item to the folder of another device's share shown now (its owner allows). */
async function attachHere() {
  const select = byId("attach-item");
  const item = select.value;
  if (!item || !view) return;
  const label = select.selectedOptions[0]?.textContent ?? "";
  if (!window.confirm(`Đồng bộ thư mục "${plainName(view.dir)}" của máy kia với "${plainName(label)}"?`)) return;
  run("attach", view.dir, { op: "attach", item, path: view.dir });
}

byId("attach-here").addEventListener("click", attachHere);

/** The sync items for the explorer's "attach here" choice. */
async function fillAttachChoices() {
  try {
    ({ items } = await api("items"));
  } catch {
    return;
  }
  const select = byId("attach-item");
  select.replaceChildren(
    ...items.map((i) => {
      const option = el("option", i.label);
      option.value = i.id;
      return option;
    }),
  );
}

// ---- What other devices did here

async function loadAudit() {
  const list = byId("audit");
  try {
    const { audit } = await api("audit");
    list.replaceChildren(
      ...(audit.length
        ? audit.map((entry) => el("li", auditLine(entry), entry.outcome === "done" ? "" : "warn"))
        : [el("li", "Chưa có máy nào thao tác trên máy này.", "muted")]),
    );
  } catch (e) {
    list.replaceChildren(el("li", opMessage(codeOf(e)), "warn"));
  }
}

if (!token) {
  byId("state").textContent =
    "Thiếu mã truy cập: mở giao diện bằng lệnh `cpfs-agent --config <file> ui` hoặc từ app trên Windows.";
} else {
  refresh();
  setInterval(refresh, 5000);
}

// ---- The app's trash (Android, D58)

async function loadTrash() {
  const list = byId("trash-list");
  byId("trash-message").textContent = "";
  try {
    const data = await api("trash");
    byId("trash-note").textContent =
      `Những gì đồng bộ xóa trên máy này nằm ở đây ${data.keep_days} ngày rồi tự xóa hẳn. ` +
      "Khôi phục đưa mục về chỗ cũ, không ghi đè file nào; rồi nó được đồng bộ lại như file mới.";
    const cards = data.entries.map((entry) => trashCard(entry, data.keep_days));
    if (data.more) cards.push(el("p", "Còn nữa: dọn bớt rồi tải lại để xem tiếp.", "muted"));
    list.replaceChildren(...(cards.length ? cards : [el("p", "Thùng rác trống.", "muted")]));
  } catch (e) {
    list.replaceChildren(el("p", trashMessage(codeOf(e)), "warn"));
  }
}

function trashCard(entry, keepDays) {
  const card = el("div", undefined, "card");
  const restore = button("Khôi phục", async () => {
    try {
      const { restored } = await api("trash/restore", "POST", { name: entry.name });
      byId("trash-message").textContent = "";
      card.replaceChildren(el("div", `Đã khôi phục: ${restored}`, "muted"));
    } catch (e) {
      card.append(el("p", trashMessage(codeOf(e)), "warn"));
    }
  }, "small");
  const purge = button("Xóa hẳn…", async () => {
    if (!window.confirm(`Xóa hẳn "${plainName(entry.name)}"? Không lấy lại được.`)) return;
    try {
      await api("trash/purge", "POST", { name: entry.name });
      card.remove();
    } catch (e) {
      card.append(el("p", trashMessage(codeOf(e)), "warn"));
    }
  }, "small");
  card.append(
    el("div", entry.name),
    el("div", entry.path ?? "(không rõ chỗ cũ)", "path"),
    el("div", trashLine(entry, keepDays), "muted"),
    row(restore, purge),
  );
  return card;
}

byId("trash-reload").addEventListener("click", loadTrash);
byId("trash-empty").addEventListener("click", async () => {
  if (!window.confirm("Xóa hẳn mọi thứ trong thùng rác của app? Không lấy lại được.")) return;
  try {
    const { purged, left } = await api("trash/purge", "POST", { all: true });
    await loadTrash();
    byId("trash-message").textContent = left ? `Đã xóa ${purged} mục; ${left} mục để lại (đang thay đổi hoặc chứa ổ khác).` : "";
  } catch (e) {
    byId("trash-message").textContent = trashMessage(codeOf(e));
  }
});
