// The local UI (SPEC-control-api CA3): talks only to the agent on this machine, with the access
// token taken from the address once and kept for this tab.
import { count, deviceLine, kindLabel, stateLine, tokenFromHash } from "./format.js";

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

async function api(path) {
  const response = await fetch(`/api/v1/${path}`, {
    headers: { Authorization: `Bearer ${token}` },
    cache: "no-store",
  });
  if (!response.ok) throw new Error(`${response.status}`);
  return response.json();
}

function el(tag, text, className) {
  const node = document.createElement(tag);
  if (text !== undefined) node.textContent = text;
  if (className) node.className = className;
  return node;
}

function renderStatus(status) {
  document.getElementById("state").textContent = stateLine(status);
  const me = document.getElementById("me");
  const items = document.getElementById("items");
  me.replaceChildren();
  items.replaceChildren();
  if (!status?.agent) return;
  const agent = status.agent;
  me.append(
    el("div", `${kindLabel(agent.kind)} · ${agent.device}${agent.root ? " · máy gốc" : ""}`),
    el("div", `Depot: ${agent.depot}`, "muted"),
    el("div", `Danh sách tin cậy số ${agent.trust_version} · ${status.rounds} vòng đồng bộ`, "muted"),
  );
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
  const list = document.getElementById("devices");
  list.replaceChildren(...data.devices.map((d) => el("li", deviceLine(d), d.active ? "" : "muted")));
}

async function refresh() {
  try {
    renderStatus(await api("status"));
    renderDevices(await api("devices"));
  } catch {
    renderStatus(null);
  }
}

if (!token) {
  document.getElementById("state").textContent =
    "Thiếu mã truy cập: mở giao diện bằng lệnh `cpfs-agent --config <file> ui` hoặc từ app trên Windows.";
} else {
  refresh();
  setInterval(refresh, 5000);
}
