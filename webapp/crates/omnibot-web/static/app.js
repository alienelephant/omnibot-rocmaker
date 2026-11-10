// The bot list and code entry. Builds the DOM with textContent only.
"use strict";

const list = document.getElementById("bots");
const form = document.getElementById("claim");
const title = document.getElementById("claim-title");
const codeInput = document.getElementById("code");
const errorText = document.getElementById("claim-error");
let chosen = null;

function el(tag, cls, text) {
  const e = document.createElement(tag);
  if (cls) e.className = cls;
  if (text !== undefined) e.textContent = text;
  return e;
}

function render(bots) {
  list.replaceChildren();
  for (const b of bots) {
    const li = el("li", "bot" + (b.online ? "" : " offline"));
    li.append(el("span", "name", b.name));
    let label, action = null;
    if (b.mine) { label = "Yours"; action = () => { location.href = "/drive"; }; }
    else if (!b.online) label = "Offline";
    else if (!b.free) label = "In use";
    else { label = "Free"; action = () => choose(b); }
    li.append(el("span", "pill " + label.toLowerCase().replace(" ", "-"), label));
    if (action) {
      const btn = el("button", "", b.mine ? "Drive" : "Join");
      btn.addEventListener("click", action);
      li.append(btn);
    }
    list.append(li);
  }
}

function choose(b) {
  chosen = b;
  title.textContent = "Drive " + b.name;
  errorText.textContent = "";
  codeInput.value = "";
  form.hidden = false;
  codeInput.focus();
}

document.getElementById("cancel").addEventListener("click", () => { form.hidden = true; chosen = null; });

form.addEventListener("submit", async (ev) => {
  ev.preventDefault();
  const code = codeInput.value.trim();
  if (!/^[0-9]{6}$/.test(code)) { errorText.textContent = "The code is 6 digits."; return; }
  try {
    const res = await fetch("/api/claim", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ bot: chosen.id, code }),
      credentials: "same-origin",
    });
    if (res.ok) { location.href = "/drive"; return; }
    const body = await res.json().catch(() => ({}));
    errorText.textContent = body.error || "That didn't work.";
  } catch (e) {
    errorText.textContent = "No connection to the robot server.";
  }
});

async function refresh() {
  try {
    const res = await fetch("/api/bots", { credentials: "same-origin" });
    if (res.ok) render(await res.json());
  } catch (e) { /* keep the last list */ }
}

refresh();
setInterval(refresh, 2000);
