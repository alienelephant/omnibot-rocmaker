// The operator page: requests, open bots, leases, STOP ALL, and the motor self-test.
// Polls once a second, faster while a bot is testing.
"use strict";

const WHEEL = ["front right", "front left", "back"]; // motor 0, 1, 2
const POLL_MS = 1000, POLL_TESTING_MS = 250;

const rows = document.getElementById("rows");
const err = document.getElementById("err");

// An error stays up for a few seconds, through the refreshes after it.
let errAt = 0;
function showError(msg) { err.textContent = msg; errAt = Date.now(); }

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
    if (!res.ok) {
      let why = "";
      try { why = (await res.json()).error || ""; } catch (e) { /* not JSON */ }
      showError(why ? `Not done: ${why}.` : "Request failed: " + res.status);
    }
  } catch (e) { showError("No connection."); }
  refresh();
}

// ---------------------------------------------------------------- self-test

const WHEEL_DEG = [30, 150, 270]; // where each wheel sits, anticlockwise from the bot's right
const SVG = "http://www.w3.org/2000/svg";

function svg(tag, attrs) {
  const e = document.createElementNS(SVG, tag);
  for (const k in attrs) e.setAttribute(k, attrs[k]);
  return e;
}

// The bot from above, front up: the wheel that should be turning lit, with an
// arrow for its direction (forward turns the bot anticlockwise).
function wheelMap(duty) {
  const m = duty.findIndex((x) => x !== 0);
  const g = svg("svg", { viewBox: "-60 -60 120 120", class: "wheels", role: "img",
    "aria-label": m < 0 ? "no wheel turning" : `${WHEEL[m]} wheel ${duty[m] > 0 ? "forward" : "reverse"}` });
  g.append(svg("circle", { cx: 0, cy: 0, r: 30, class: "body" }));
  g.append(svg("path", { d: "M0,-38 l-6,9 h12 z", class: "front" })); // the front
  for (let i = 0; i < 3; i++) {
    const a = WHEEL_DEG[i] * Math.PI / 180;
    const x = 38 * Math.cos(a), y = -38 * Math.sin(a);   // screen y points down
    const tx = -Math.sin(a), ty = -Math.cos(a);          // forward: anticlockwise on screen
    const deg = Math.atan2(ty, tx) * 180 / Math.PI;
    g.append(svg("rect", { x: -10, y: -4.5, width: 20, height: 9, rx: 2,
      transform: `translate(${x.toFixed(1)} ${y.toFixed(1)}) rotate(${deg.toFixed(1)})`,
      class: "wheel" + (i === m ? " on" : "") }));
    g.append(svg("text", { x: (17 * Math.cos(a)).toFixed(1), y: (-17 * Math.sin(a) + 4).toFixed(1),
      class: "label" + (i === m ? " on" : "") }));
    g.lastChild.textContent = i;
    if (i === m) {
      const s = duty[i] > 0 ? 1 : -1, ox = 52 * Math.cos(a), oy = -52 * Math.sin(a);
      const x1 = ox - s * tx * 11, y1 = oy - s * ty * 11, x2 = ox + s * tx * 11, y2 = oy + s * ty * 11;
      g.append(svg("line", { x1: x1.toFixed(1), y1: y1.toFixed(1), x2: x2.toFixed(1), y2: y2.toFixed(1),
        class: "arrow", "marker-end": "url(#tip)" }));
    }
  }
  const defs = svg("defs", {});
  const tip = svg("marker", { id: "tip", viewBox: "0 0 10 10", refX: 5, refY: 5, markerWidth: 4,
    markerHeight: 4, orient: "auto-start-reverse" });
  tip.append(svg("path", { d: "M0,0 L10,5 L0,10 z", class: "tip" }));
  defs.append(tip);
  g.prepend(defs);
  return g;
}

function stepName(m, forward) { return `M${m} ${WHEEL[m]} ${forward ? "fwd" : "rev"}`; }

// The last result: [text, css class, hover hint].
function resultText(t) {
  const ago = ` · ${t.age_s}s`;
  switch (t.outcome) {
    case "passed":
      if (t.only != null) return [`✓ ${stepName(t.only >> 1, (t.only & 1) === 0)} ran` + ago, "ok",
        "Only that wheel should have turned, for 2 s. Forward turns the bot anticlockwise."];
      return ["✓ ran" + ago, "ok", "Each wheel should have turned forward, then reverse, one at a time. " +
        "Forward turns the bot anticlockwise; a wheel that turned it clockwise needs invert[] in bot_config.h."];
    case "pin_fault": {
      const bad = [];
      for (let i = 0; i < 6; i++) if (t.pins & (1 << i)) bad.push(`M${i >> 1} IN${(i & 1) + 1}`);
      if (t.pins & 0x40) bad.push("FAULT");
      return [`✗ pins: ${bad.join(", ")}` + ago, "bad",
        "No motor was run. A pin is shorted, bridged or tied high: check the XIAO-to-driver wiring."];
    }
    case "driver_fault":
      return [`✗ driver fault: ${stepName(t.step >> 1, (t.step & 1) === 0)}` + ago, "bad",
        "FAULT went low: overcurrent (stalled or shorted motor), overheating, or low battery."];
    case "aborted":
      return [`stopped: ${{ stop: "STOP", session_lost: "connection lost", drive: "driven" }[t.why] || t.why}` + ago, "", ""];
    case "refused":
      return [`not run: ${{ busy: "moving", fault: "driver fault", not_authorized: "not connected" }[t.why] || t.why}` + ago, "bad", ""];
    case "no_answer":
      return ["✗ no answer", "bad", "The bot never confirmed the test. Old firmware, or the connection dropped."];
    default:
      return [t.outcome, "", ""];
  }
}

function testCell(b) {
  const td = el("td", "test");
  if (b.testing) {
    const d = b.duty || [0, 0, 0];
    const m = d.findIndex((x) => x !== 0);
    td.append(wheelMap(d));
    td.append(el("span", "step", b.state !== "Testing" ? "starting" : m < 0 ? "…" : stepName(m, d[m] > 0)));
  } else if (b.test) {
    const [text, cls, hint] = resultText(b.test);
    const span = el("span", cls, text);
    if (hint) span.title = hint;
    td.append(span);
  } else {
    td.append(el("span", "dim", "-"));
  }
  return td;
}

function selfTest(b) {
  if (confirm(`Spin each wheel of ${b.name} in turn (about 10 s)?`)) post("/api/op/selftest", { bot: b.id });
}

// One wheel, one direction, for 2 s: to find which wheel or direction misbehaves.
function runWheel(b, step) { post("/api/op/selftest", { bot: b.id, step }); }

// Bots whose wheel buttons are open; kept across the once-a-second redraw.
const wheelsOpen = new Set();

function wheelRow(b) {
  const tr = el("tr", "wheel-row");
  const td = el("td", "");
  td.colSpan = 6;
  const can = b.online && !b.leased && !b.testing;
  for (let m = 0; m < 3; m++) {
    const g = el("span", "wheel-btns");
    g.append(el("span", "dim", `M${m} ${WHEEL[m]}`));
    for (const fwd of [true, false]) {
      const btn = button(fwd ? "fwd" : "rev", "secondary small", () => runWheel(b, m * 2 + (fwd ? 0 : 1)));
      btn.disabled = !can;
      btn.title = `Run M${m} (${WHEEL[m]}) ${fwd ? "forward" : "in reverse"} for 2 s`;
      g.append(btn);
    }
    td.append(g);
  }
  td.append(el("span", "dim hint", "2 s each, 40%. Forward turns the bot anticlockwise."));
  tr.append(td);
  return tr;
}

function button(label, cls, fn) {
  const b = el("button", cls, label);
  b.addEventListener("click", fn);
  return b;
}

// Who may drive: the Open switch, and a waiting request with Allow / Deny.
function accessCell(b) {
  const td = el("td", "access");
  const label = el("label", "open");
  const box = el("input");
  box.type = "checkbox";
  box.checked = b.open;
  box.addEventListener("change", () => post("/api/op/open", { bot: b.id, open: box.checked }));
  label.append(box, " open");
  td.append(label);
  if (b.request) {
    const r = el("div", "request");
    r.append(el("span", "", `#${b.request.ticket} asking · ${b.request.age_s}s`));
    r.append(button("Allow", "small", () => post("/api/op/allow", { bot: b.id })));
    r.append(button("Deny", "secondary small", () => post("/api/op/deny", { bot: b.id })));
    td.append(r);
  }
  return td;
}

function render(bots) {
  rows.replaceChildren();
  for (const b of bots) {
    const tr = el("tr", b.online ? "" : "offline");
    tr.append(el("td", "name", `${b.id} ${b.name}`));
    const robot = el("td", "", b.online ? `${b.state || "online"}${b.rssi != null ? `, ${b.rssi} dBm` : ""}` : "offline");
    if (b.fault) robot.append(" ", el("span", "pill bad", "driver fault"));
    tr.append(robot);
    tr.append(accessCell(b));
    const driver = b.leased
      ? `driving, idle ${b.lease_idle_s}s${b.lease_left_s != null ? `, ${b.lease_left_s}s left` : ""}`
      : "-";
    tr.append(el("td", "", driver));
    tr.append(testCell(b));
    const actions = el("td", "actions");
    if (b.leased) actions.append(button("End turn", "secondary", () => post("/api/op/end", { bot: b.id })));
    if (b.online && !b.leased && !b.testing) actions.append(button("Self-test", "secondary", () => selfTest(b)));
    if (b.online) {
      const open = wheelsOpen.has(b.id);
      actions.append(button(open ? "Wheels ▴" : "Wheels ▾", "secondary", () => {
        if (open) wheelsOpen.delete(b.id); else wheelsOpen.add(b.id);
        refresh();
      }));
    }
    tr.append(actions);
    rows.append(tr);
    if (b.online && wheelsOpen.has(b.id)) rows.append(wheelRow(b));
  }
}

let testing = false;
async function refresh() {
  try {
    const res = await fetch("/api/op/bots", { credentials: "same-origin" });
    if (res.ok) {
      if (Date.now() - errAt > 5000) err.textContent = "";
      const bots = await res.json();
      testing = bots.some((b) => b.testing);
      render(bots);
    } else showError("Error " + res.status);
  } catch (e) { showError("No connection."); }
}

async function poll() {
  await refresh();
  setTimeout(poll, testing ? POLL_TESTING_MS : POLL_MS);
}

document.getElementById("stop-all").addEventListener("click", () => post("/api/op/stop_all"));
poll();
