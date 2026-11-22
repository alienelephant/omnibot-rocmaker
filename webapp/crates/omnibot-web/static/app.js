// The bot list: ask for a bot, wait for the operator, then drive.
// Builds the DOM with textContent only.
"use strict";

const list = document.getElementById("bots");
const errorText = document.getElementById("error");
const POLL_MS = 2000, POLL_WAITING_MS = 1000;
let waiting = false;

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function button(label, cls, fn) {
  const b = el("button", cls, label);
  b.addEventListener("click", fn);
  return b;
}

async function post(path, body) {
  errorText.textContent = "";
  try {
    const res = await fetch(path, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body || {}),
      credentials: "same-origin",
    });
    const data = await res.json().catch(() => ({}));
    if (!res.ok) errorText.textContent = data.error ? data.error[0].toUpperCase() + data.error.slice(1) + "." : "That didn't work.";
    return res.ok ? data : null;
  } catch (e) {
    errorText.textContent = "No connection to the robot server.";
    return null;
  }
}

async function ask(b) {
  const r = await post("/api/request", { bot: b.id });
  if (r && r.driving) { location.href = "/drive"; return; }
  refresh();
}

function render(bots) {
  list.replaceChildren();
  waiting = false;
  for (const b of bots) {
    if (b.mine && sessionStorageGet("asked") === String(b.id)) {
      sessionStorageSet("asked", "");
      location.href = "/drive"; // the operator said yes
      return;
    }
    const li = el("li", "bot" + (b.online ? "" : " offline"));
    li.append(el("span", "name", b.name));
    if (b.mine) {
      li.append(el("span", "pill yours", "Yours"));
      li.append(button("Drive", "", () => { location.href = "/drive"; }));
    } else if (b.ticket != null) {
      waiting = true;
      sessionStorageSet("asked", String(b.id));
      li.append(el("span", "pill waiting", `Requesting… #${b.ticket}`));
      li.append(button("Cancel", "secondary", async () => { await post("/api/cancel"); refresh(); }));
    } else if (!b.online) {
      li.append(el("span", "pill offline", "Offline"));
    } else if (!b.free) {
      li.append(el("span", "pill in-use", "In use"));
    } else {
      li.append(el("span", "pill free", b.open ? "Open" : "Free"));
      li.append(button(b.open ? "Drive" : "Request", "", () => ask(b)));
    }
    if (b.answer) {
      li.append(el("span", "note", b.answer === "denied" ? "The operator said no." : "No answer from the operator. Try again."));
    }
    list.append(li);
  }
}

// Which bot this tab asked for, so a yes takes it straight to driving.
function sessionStorageGet(k) { try { return sessionStorage.getItem(k); } catch (e) { return null; } }
function sessionStorageSet(k, v) { try { sessionStorage.setItem(k, v); } catch (e) { /* private mode */ } }

async function refresh() {
  try {
    const res = await fetch("/api/bots", { credentials: "same-origin" });
    if (res.ok) render(await res.json());
  } catch (e) { /* keep the last list */ }
}

async function poll() {
  await refresh();
  setTimeout(poll, waiting ? POLL_WAITING_MS : POLL_MS);
}

poll();
