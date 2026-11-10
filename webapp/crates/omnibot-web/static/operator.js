// The operator page: codes, leases, and STOP ALL. Polls once a second.
"use strict";

const rows = document.getElementById("rows");
const err = document.getElementById("err");

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

async function post(path, body) {
  try {
    const res = await fetch(path, { method: "POST", credentials: "same-origin",
      headers: { "Content-Type": "application/json" }, body: JSON.stringify(body || {}) });
    if (!res.ok) err.textContent = "Request failed: " + res.status;
  } catch (e) { err.textContent = "No connection."; }
  refresh();
}

function button(label, cls, fn) {
  const b = el("button", cls, label);
  b.addEventListener("click", fn);
  return b;
}

function render(bots) {
  rows.replaceChildren();
  for (const b of bots) {
    const tr = el("tr", b.online ? "" : "offline");
    tr.append(el("td", "name", `${b.id} ${b.name}`));
    const robot = b.online ? `${b.state || "online"}${b.rssi != null ? `, ${b.rssi} dBm` : ""}` : "offline";
    tr.append(el("td", "", robot));
    const code = el("td", "code");
    if (b.leased) code.textContent = "in use";
    else {
      code.append(el("span", "big", b.code));
      code.append(el("span", "dim", ` ${b.code_expires_s}s`));
    }
    if (b.locked_s > 0) code.append(el("span", "pill bad", `locked ${b.locked_s}s`));
    tr.append(code);
    const driver = b.leased
      ? `driving, idle ${b.lease_idle_s}s${b.lease_left_s != null ? `, ${b.lease_left_s}s left` : ""}`
      : "-";
    tr.append(el("td", "", driver));
    const actions = el("td", "actions");
    if (b.leased) actions.append(button("End turn", "secondary", () => post("/api/op/end", { bot: b.id })));
    else actions.append(button("New code", "secondary", () => post("/api/op/regenerate", { bot: b.id })));
    if (b.locked_s > 0) actions.append(button("Unlock", "secondary", () => post("/api/op/unlock", { bot: b.id })));
    tr.append(actions);
    rows.append(tr);
  }
}

async function refresh() {
  try {
    const res = await fetch("/api/op/bots", { credentials: "same-origin" });
    if (res.ok) { err.textContent = ""; render(await res.json()); }
    else err.textContent = "Error " + res.status;
  } catch (e) { err.textContent = "No connection."; }
}

document.getElementById("stop-all").addEventListener("click", () => post("/api/op/stop_all"));
refresh();
setInterval(refresh, 1000);
