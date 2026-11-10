// The drive page (docs/ARCHITECTURE.md section 3.5).
//
// Left: the direction dial; only its angle counts and it stays put (tap the
// middle to face forward). Right: the pad; up/down is throttle, left/right
// rotate, and it springs back to zero when released, so lifting your thumb
// stops the bot. Sent as vx = t*sin(theta), vy = t*cos(theta), w = r.
//
// WebSocket, binary only. Up: [vx, vy, w] (int8, -100..100) about 30 times a
// second while the pad is held, one zero frame on release; [0x01] = STOP.
// Down: 0x91 hello, 0x81 status, 0x82 online, 0x83 offline, 0x90 lease ended.
"use strict";

const SEND_MS = 33;
const dial = document.getElementById("dial");
const arrow = document.getElementById("dial-arrow");
const pad = document.getElementById("pad");
const knob = document.getElementById("knob");
const connEl = document.getElementById("conn");
const stateEl = document.getElementById("state");
const rssiEl = document.getElementById("rssi");
const msgEl = document.getElementById("msg");
const duty = [0, 1, 2].map((i) => document.getElementById("d" + i));
const STATES = ["booting", "joining", "idle", "driving", "deadman", "fault"];

let theta = 0;            // radians, 0 = the bot's front, clockwise positive
let throttle = 0, rotate = 0;
let padPointer = null, dialPointer = null, dialMoved = false;
let ws = null, leaseEnded = false, failures = 0;

// ------------------------------------------------------------------ dial

function dialAngle(ev) {
  const r = dial.getBoundingClientRect();
  const dx = ev.clientX - (r.left + r.width / 2);
  const dy = ev.clientY - (r.top + r.height / 2);
  return { a: Math.atan2(dx, -dy), d: Math.hypot(dx, dy) / (r.width / 2) };
}

function drawDial() { arrow.style.transform = `rotate(${theta}rad)`; }

dial.addEventListener("pointerdown", (ev) => {
  dial.setPointerCapture(ev.pointerId);
  dialPointer = ev.pointerId;
  const { a, d } = dialAngle(ev);
  dialMoved = d > 0.25;
  if (dialMoved) { theta = a; drawDial(); }
});
dial.addEventListener("pointermove", (ev) => {
  if (ev.pointerId !== dialPointer) return;
  const { a, d } = dialAngle(ev);
  if (d > 0.25) { dialMoved = true; theta = a; drawDial(); }
});
function dialUp(ev) {
  if (ev.pointerId !== dialPointer) return;
  dialPointer = null;
  if (!dialMoved) { theta = 0; drawDial(); } // a tap in the middle: forward again
}
dial.addEventListener("pointerup", dialUp);
dial.addEventListener("pointercancel", dialUp);

// ------------------------------------------------------------------- pad

function padSet(ev) {
  const r = pad.getBoundingClientRect();
  let x = (ev.clientX - (r.left + r.width / 2)) / (r.width / 2);
  let y = (ev.clientY - (r.top + r.height / 2)) / (r.height / 2);
  x = Math.max(-1, Math.min(1, x));
  y = Math.max(-1, Math.min(1, y));
  throttle = Math.round(-y * 100);
  rotate = Math.round(x * 100);
  knob.style.transform = `translate(${x * (r.width / 2 - 28)}px, ${y * (r.height / 2 - 28)}px)`;
}

function padRelease() {
  padPointer = null;
  throttle = 0;
  rotate = 0;
  knob.style.transform = "translate(0, 0)";
  sendDrive(); // one zero frame now
}

pad.addEventListener("pointerdown", (ev) => {
  pad.setPointerCapture(ev.pointerId);
  padPointer = ev.pointerId;
  padSet(ev);
  sendDrive();
});
pad.addEventListener("pointermove", (ev) => { if (ev.pointerId === padPointer) padSet(ev); });
pad.addEventListener("pointerup", (ev) => { if (ev.pointerId === padPointer) padRelease(); });
pad.addEventListener("pointercancel", (ev) => { if (ev.pointerId === padPointer) padRelease(); });

// Losing the page or focus lets go of the pad.
document.addEventListener("visibilitychange", () => { if (document.hidden && padPointer !== null) padRelease(); });
window.addEventListener("blur", () => { if (padPointer !== null) padRelease(); });

// --------------------------------------------------------------- sending

function clamp100(v) { return Math.max(-100, Math.min(100, Math.round(v))); }

function sendDrive() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  const f = new Int8Array([
    clamp100(throttle * Math.sin(theta)),
    clamp100(throttle * Math.cos(theta)),
    clamp100(rotate),
  ]);
  ws.send(f.buffer);
}

setInterval(() => { if (padPointer !== null) sendDrive(); }, SEND_MS);

document.getElementById("stop").addEventListener("click", () => {
  if (padPointer !== null) padRelease();
  if (ws && ws.readyState === WebSocket.OPEN) ws.send(new Uint8Array([0x01]).buffer);
});

document.getElementById("leave").addEventListener("click", async () => {
  leaseEnded = true;
  try {
    await fetch("/api/release", { method: "POST", credentials: "same-origin",
      headers: { "Content-Type": "application/json" }, body: "{}" });
  } catch (e) { /* the lease times out anyway */ }
  location.href = "/";
});

// ------------------------------------------------------------- receiving

function setConn(text, cls) { connEl.textContent = text; connEl.className = "pill " + (cls || ""); }

function onMessage(ev) {
  const m = new Uint8Array(ev.data);
  switch (m[0]) {
    case 0x91: break; // hello: which bot
    case 0x82: setConn("online", "ok"); break;
    case 0x83: setConn("robot offline", "bad"); stateEl.textContent = ""; break;
    case 0x81: {
      if (m.length !== 10) break;
      setConn("online", "ok");
      const state = STATES[m[3]] || "?";
      stateEl.textContent = state;
      stateEl.className = "pill " + (state === "fault" || state === "deadman" ? "bad" : "");
      rssiEl.textContent = (m[4] << 24 >> 24) + " dBm";
      for (let i = 0; i < 3; i++) {
        const d = m[7 + i] << 24 >> 24;
        duty[i].style.width = Math.abs(d) / 2 + "%";
        duty[i].style.marginLeft = d < 0 ? (50 - Math.abs(d) / 2) + "%" : "50%";
      }
      msgEl.textContent = (m[6] & 1) ? "Motor fault: the drivers cut out. Check for a stuck wheel." : "";
      break;
    }
    case 0x90:
      leaseEnded = true;
      msgEl.textContent = "Your turn is over.";
      setTimeout(() => { location.href = "/"; }, 2000);
      break;
  }
}

function connect() {
  ws = new WebSocket(`ws://${location.host}/ws/drive`);
  ws.binaryType = "arraybuffer";
  ws.onopen = () => { failures = 0; setConn("connected", "ok"); };
  ws.onmessage = onMessage;
  ws.onclose = () => {
    if (leaseEnded) return;
    setConn("reconnecting", "bad");
    if (++failures > 5) { location.href = "/"; return; } // no lease any more
    setTimeout(connect, 1000);
  };
}

async function showName() {
  try {
    const bots = await (await fetch("/api/bots", { credentials: "same-origin" })).json();
    const mine = bots.find((b) => b.mine);
    if (!mine) { location.href = "/"; return; }
    document.getElementById("bot-name").textContent = mine.name;
  } catch (e) { /* keep the default */ }
}

drawDial();
showName();
connect();
