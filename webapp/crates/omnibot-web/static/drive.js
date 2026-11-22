// The drive page (docs/ARCHITECTURE.md section 3.5).
//
// The ball (right thumb): drag it the way the bot should go, measured from the
// bot's front (up is forward, right slides right). How far it's dragged is
// the speed. Forward and back run the front wheels (M0, M1); sideways is
// mostly the back wheel (M2). Letting go springs it back and stops the bot.
// The turn buttons (left thumb): hold to turn, with the back wheel (M2) only.
// They work with the ball, so the bot can move and turn at once.
//
// WebSocket, binary only. Up: [vx, vy, w] (int8, -100..100) about 30 times a
// second while anything is held, one zero frame when it's all let go;
// [0x01] = STOP. The bot's mixing turns these into wheel speeds (§6).
// Down: 0x91 hello, 0x81 status, 0x82 online, 0x83 offline, 0x90 lease ended.
"use strict";

const SEND_MS = 33;
const DEADZONE = 0.08;  // of the ball's travel: a resting thumb doesn't creep
const TURN = 100;       // turning: the bot scales it to the back wheel (rotate_gain)

const stickEl = document.getElementById("stick");
const ball = document.getElementById("ball");
const turnEls = [document.getElementById("turn-l"), document.getElementById("turn-r")];
const connEl = document.getElementById("conn");
const stateEl = document.getElementById("state");
const rssiEl = document.getElementById("rssi");
const msgEl = document.getElementById("msg");
const duty = [0, 1, 2].map((i) => document.getElementById("d" + i));
const STATES = ["booting", "joining", "idle", "driving", "deadman", "fault", "testing"];

let vx = 0, vy = 0, w = 0;      // -100..100 each; vx > 0 slides right, w > 0 turns clockwise
let stickPointer = null, turnPointer = null;
let ws = null, leaseEnded = false, failures = 0;

function held() { return stickPointer !== null || turnPointer !== null; }

// 0 inside the deadzone, then 0..1 over the rest of the travel.
function dead(m) { return m <= DEADZONE ? 0 : (m - DEADZONE) / (1 - DEADZONE); }

// The ball follows the thumb, staying inside the circle.
function setFrom(ev) {
  const r = stickEl.getBoundingClientRect();
  const travel = r.width / 2 - ball.offsetWidth / 2;
  let x = (ev.clientX - (r.left + r.width / 2)) / travel;
  let y = (ev.clientY - (r.top + r.height / 2)) / travel;
  const m = Math.hypot(x, y);
  if (m > 1) { x /= m; y /= m; }
  const k = m > 0 ? dead(Math.min(m, 1)) / Math.min(m, 1) : 0;
  vx = Math.round(x * k * 100);   // right is +vx
  vy = Math.round(-y * k * 100);  // up the screen is forward, +vy
  ball.style.transform = `translate(${x * travel}px, ${y * travel}px)`;
  stickEl.classList.toggle("on", k > 0);
}

function releaseStick() {
  if (stickPointer === null) return;
  stickPointer = null;
  vx = vy = 0;
  ball.style.transform = "";
  stickEl.classList.remove("on");
  sendDrive(); // now, with what's left: a zero frame if nothing else is held
}

stickEl.addEventListener("pointerdown", (ev) => {
  if (stickPointer !== null) return; // one thumb
  stickEl.setPointerCapture(ev.pointerId);
  stickPointer = ev.pointerId;
  setFrom(ev);
  sendDrive();
});
stickEl.addEventListener("pointermove", (ev) => { if (ev.pointerId === stickPointer) setFrom(ev); });
stickEl.addEventListener("pointerup", (ev) => { if (ev.pointerId === stickPointer) releaseStick(); });
stickEl.addEventListener("pointercancel", (ev) => { if (ev.pointerId === stickPointer) releaseStick(); });

// The turn buttons: hold one to turn (left anticlockwise, right clockwise), on the back wheel.
function releaseTurn() {
  if (turnPointer === null) return;
  turnPointer = null;
  w = 0;
  for (const t of turnEls) t.classList.remove("on");
  sendDrive();
}
turnEls.forEach((el, i) => {
  el.addEventListener("pointerdown", (ev) => {
    if (turnPointer !== null) return;
    el.setPointerCapture(ev.pointerId);
    turnPointer = ev.pointerId;
    w = i === 0 ? -TURN : TURN;
    el.classList.add("on");
    sendDrive();
  });
  el.addEventListener("pointerup", (ev) => { if (ev.pointerId === turnPointer) releaseTurn(); });
  el.addEventListener("pointercancel", (ev) => { if (ev.pointerId === turnPointer) releaseTurn(); });
});

// Losing the page or focus lets go of everything.
function releaseAll() { releaseStick(); releaseTurn(); }
document.addEventListener("visibilitychange", () => { if (document.hidden) releaseAll(); });
window.addEventListener("blur", releaseAll);

// --------------------------------------------------------------- sending

function clamp100(v) { return Math.max(-100, Math.min(100, Math.round(v))); }

function sendDrive() {
  if (!ws || ws.readyState !== WebSocket.OPEN) return;
  ws.send(new Int8Array([clamp100(vx), clamp100(vy), clamp100(w)]).buffer);
}

setInterval(() => { if (held()) sendDrive(); }, SEND_MS);

document.getElementById("stop").addEventListener("click", () => {
  releaseAll();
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

showName();
connect();
