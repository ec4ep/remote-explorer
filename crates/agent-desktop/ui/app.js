// The local UI (SPEC-control-api CA3): talks only to the agent on this machine, with the access
// token taken from the address once and kept for this tab.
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
  for (const id of ["overview", "shares", "browse"]) byId(`tab-${id}`).hidden = id !== name;
  if (name === "shares") {
    loadShares();
    pick(picker.path);
  }
  if (name === "browse") loadTree();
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
    for (const finding of item.findings) card.append(el("div", finding, "warn"));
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
  const toggle = share.shared
    ? button("Bỏ chia sẻ", () => change(() => api(`shares/${share.id}`, "DELETE"), card))
    : button("Chia sẻ lại", () =>
        change(() => api("shares", "POST", { path: share.path, label: share.label, modify: share.modify }), card),
      );
  card.append(
    el("div", share.path, "path"),
    el("div", share.shared ? "Đang chia sẻ" : "Đã bỏ chia sẻ", share.shared ? "" : "muted"),
    row(label, button("Đổi tên", () => change(() => api(`shares/${share.id}`, "PATCH", { label: label.value }), card))),
    row(allow, toggle),
  );
  return card;
}

// ---- Choosing a folder of this machine

const picker = { path: "", parent: null };

async function pick(path) {
  const message = byId("pick-message");
  message.textContent = "";
  try {
    const data = await api(`local/dirs?path=${encodeURIComponent(path)}`);
    picker.path = data.path;
    picker.parent = data.parent;
    byId("pick-path").textContent = data.path || "Chọn ổ đĩa hay thư mục gốc";
    byId("pick-up").disabled = !data.path;
    byId("pick-share").disabled = !data.path;
    const items = data.dirs.map((name) => {
      const li = el("li");
      li.append(button(name, () => pick(data.path ? joinLocal(data.path, name) : name), "link"));
      return li;
    });
    if (data.truncated) items.push(el("li", "… và nhiều thư mục nữa", "muted"));
    if (!items.length) items.push(el("li", "Không có thư mục con.", "muted"));
    byId("pick-dirs").replaceChildren(...items);
  } catch (e) {
    message.textContent = codeOf(e) === "local.not_found" ? "Không mở được thư mục này." : `Lỗi: ${codeOf(e)}`;
  }
}

byId("pick-up").addEventListener("click", () => pick(picker.parent ?? ""));
byId("pick-share").addEventListener("click", async () => {
  const message = byId("pick-message");
  try {
    await api("shares", "POST", {
      path: picker.path,
      label: byId("pick-label").value,
      modify: byId("pick-modify").checked,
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
        button(s.label, () => open({ device, share: s.id, label: s.label, dir: "" }), `link share${current ? " current" : ""}`),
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
      tr.append(name, el("td", entry.kind === "file" ? formatSize(entry.size) : "", "num"), el("td", formatTime(entry.mtime_ms), "muted"));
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
  const who = `${kindLabel(target.device.kind)} ${target.device.device}`;
  setState(`Đang hỏi ${who}…`);
  let asked;
  try {
    asked = await api(`remote/${target.device.id}/${target.share}/list`, "POST", { dir: target.dir });
  } catch (e) {
    renderEntries(null);
    setState(opMessage(codeOf(e)), true);
    return;
  }
  renderEntries(asked.cached);
  if (asked.cached) setState(`Bản đã lưu lúc ${formatTime(asked.cached.at_ms)} · đang hỏi lại ${who}…`);
  for (let tries = 0; mine === generation; tries += 1) {
    await sleep(tries < 10 ? 1000 : 3000);
    if (mine !== generation) return;
    let op;
    try {
      op = await api(`ops/${asked.op}`);
    } catch (e) {
      setState(opMessage(codeOf(e)), true);
      return;
    }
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

if (!token) {
  byId("state").textContent =
    "Thiếu mã truy cập: mở giao diện bằng lệnh `cpfs-agent --config <file> ui` hoặc từ app trên Windows.";
} else {
  refresh();
  setInterval(refresh, 5000);
}
