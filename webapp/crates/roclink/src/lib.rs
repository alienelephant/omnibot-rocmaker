//! roclink session mode for omnibot, through the C shim in `shim/`.
//!
//! The shim owns all roclink state behind opaque handles and takes only
//! integers and byte buffers, so the only layout mirrored here is [`RawRx`],
//! checked against C at construction. Everything `unsafe` in omnibot is in
//! this file.
//!
//! - [`Gateway`]: the omnibot-cmd side, in enrolled mode (no master key).
//! - [`Node`]: a simulated bot, for tests and tools.

use std::ffi::{c_int, c_void, CStr};
use std::fmt;
use std::os::raw::c_char;
use std::panic::{catch_unwind, AssertUnwindSafe};

mod aes;

pub const FRAME_MAX: usize = 255;
pub const PAYLOAD_MAX: usize = 64;

/// roclink status codes this crate's users act on.
pub const E_NO_SESSION: i32 = -25;
pub const E_NOT_ENROLLED: i32 = -23;

/// A roclink status (a negative `roclink_status_t`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Error(pub i32);

impl Error {
    pub fn is_no_session(self) -> bool {
        self.0 == E_NO_SESSION
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(status_str(self.0))
    }
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Error({}: {})", self.0, status_str(self.0))
    }
}

impl std::error::Error for Error {}

/// roclink's text for a status code.
pub fn status_str(status: i32) -> &'static str {
    // SAFETY: roclink_status_str returns a pointer to a static string literal
    // for every input.
    unsafe { CStr::from_ptr(omni_status_str(status)) }.to_str().unwrap_or("?")
}

fn check(r: c_int) -> Result<c_int, Error> {
    if r < 0 {
        Err(Error(r))
    } else {
        Ok(r)
    }
}

// ------------------------------------------------------------------ FFI

#[repr(C)]
#[derive(Clone)]
struct RawRx {
    status: i32,
    kind: u8,
    schema: u8,
    seq: u8,
    payload_len: u8,
    node: u16,
    session_started: u8,
    authentic: u8,
    lifetime_s: u32,
    reply_len: u16,
    payload: [u8; PAYLOAD_MAX],
    reply: [u8; FRAME_MAX],
}

impl RawRx {
    fn zeroed() -> Self {
        RawRx {
            status: 0,
            kind: 0,
            schema: 0,
            seq: 0,
            payload_len: 0,
            node: 0,
            session_started: 0,
            authentic: 0,
            lifetime_s: 0,
            reply_len: 0,
            payload: [0; PAYLOAD_MAX],
            reply: [0; FRAME_MAX],
        }
    }
}

#[repr(C)]
struct OmniGw {
    _private: [u8; 0],
}
#[repr(C)]
struct OmniNode {
    _private: [u8; 0],
}

type SaveFn = extern "C" fn(*mut c_void) -> c_int;

extern "C" {
    fn omni_gw_new(net: u8, addr: u16, lifetime_s: u32, heartbeat_s: u16, save: SaveFn, ctx: *mut c_void) -> *mut OmniGw;
    fn omni_gw_free(gw: *mut OmniGw);
    fn omni_gw_state_len(gw: *const OmniGw) -> usize;
    fn omni_gw_export(gw: *const OmniGw, out: *mut u8, cap: usize) -> c_int;
    fn omni_gw_import(gw: *mut OmniGw, input: *const u8, len: usize) -> c_int;
    fn omni_gw_enroll(gw: *mut OmniGw, node: u16, key: *const u8, epoch: u32) -> c_int;
    fn omni_gw_start(gw: *mut OmniGw, seed: u32) -> c_int;
    fn omni_gw_receive(gw: *mut OmniGw, frame: *mut u8, len: usize, now_ms: u32, rx: *mut RawRx);
    fn omni_gw_downlink(
        gw: *mut OmniGw, node: u16, schema: u8, data: *const u8, len: usize, ack_req: c_int, seq: u8,
        out: *mut u8, cap: usize,
    ) -> c_int;
    fn omni_gw_session_active(gw: *const OmniGw, node: u16) -> c_int;
    fn omni_gw_session_end(gw: *mut OmniGw, node: u16);

    fn omni_node_new(net: u8, node: u16, gateway: u16, key: *const u8, epoch: u32, fcnt: u32, first_seq: u8) -> *mut OmniNode;
    fn omni_node_free(n: *mut OmniNode);
    fn omni_node_join(n: *mut OmniNode, out: *mut u8, cap: usize) -> c_int;
    fn omni_node_data(n: *mut OmniNode, schema: u8, data: *const u8, len: usize, ack_req: c_int, out: *mut u8, cap: usize) -> c_int;
    fn omni_node_receive(n: *mut OmniNode, frame: *mut u8, len: usize, rx: *mut RawRx);
    fn omni_node_session_active(n: *const OmniNode) -> c_int;
    fn omni_node_fcnt(n: *const OmniNode) -> u32;

    fn omni_status_str(status: c_int) -> *const c_char;
    fn omni_rx_size() -> usize;
}

fn layout_ok() -> bool {
    // SAFETY: a pure function returning sizeof(omni_rx).
    unsafe { omni_rx_size() == std::mem::size_of::<RawRx>() }
}

// --------------------------------------------------------------- receive

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RxKind {
    /// Refused or dropped: see [`Rx::status`].
    Drop,
    /// New DATA: [`Rx::schema`] and [`Rx::payload`].
    Data,
    /// A retransmission: not to be acted on again.
    Duplicate,
    /// A PING.
    Control,
    /// An ACK of [`Rx::seq`].
    Ack,
    /// Gateway: a JOIN_REQ (the reply is its JOIN_ACK). Node: the session is up.
    Join,
}

/// One received frame, interpreted.
#[derive(Clone)]
pub struct Rx(RawRx);

impl Rx {
    pub fn kind(&self) -> RxKind {
        match self.0.kind {
            1 => RxKind::Data,
            2 => RxKind::Duplicate,
            3 => RxKind::Control,
            4 => RxKind::Ack,
            5 => RxKind::Join,
            _ => RxKind::Drop,
        }
    }
    /// Why it was dropped (0 otherwise).
    pub fn status(&self) -> i32 {
        self.0.status
    }
    /// The frame verified: it really is from `node()`, whatever happened next.
    pub fn authentic(&self) -> bool {
        self.0.authentic != 0
    }
    pub fn node(&self) -> u16 {
        self.0.node
    }
    pub fn schema(&self) -> u8 {
        self.0.schema
    }
    pub fn seq(&self) -> u8 {
        self.0.seq
    }
    pub fn payload(&self) -> &[u8] {
        &self.0.payload[..(self.0.payload_len as usize).min(PAYLOAD_MAX)]
    }
    /// A new session started (gateway: not a repeated JOIN_REQ; node: joined).
    pub fn session_started(&self) -> bool {
        self.0.session_started != 0
    }
    /// Node: the session lifetime from the JOIN_ACK.
    pub fn lifetime_s(&self) -> u32 {
        self.0.lifetime_s
    }
    /// A frame to send straight back to the sender (JOIN_ACK or ACK).
    pub fn reply(&self) -> Option<&[u8]> {
        let n = (self.0.reply_len as usize).min(FRAME_MAX);
        (n > 0).then(|| &self.0.reply[..n])
    }
}

impl fmt::Debug for Rx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Rx")
            .field("kind", &self.kind())
            .field("status", &status_str(self.status()))
            .field("node", &format_args!("{:04X}", self.node()))
            .field("schema", &self.schema())
            .field("seq", &self.seq())
            .field("payload", &self.payload())
            .finish()
    }
}

fn copy_frame(frame: &[u8]) -> Option<[u8; FRAME_MAX]> {
    if frame.len() > FRAME_MAX {
        return None;
    }
    let mut buf = [0u8; FRAME_MAX];
    buf[..frame.len()].copy_from_slice(frame);
    Some(buf)
}

fn too_long() -> Rx {
    let mut r = RawRx::zeroed();
    r.status = -3; // ROCLINK_E_TOO_LONG
    Rx(r)
}

// --------------------------------------------------------------- gateway

/// Stores the gateway's persistent state; returns whether it was stored durably.
pub type SaveCallback = Box<dyn FnMut(&[u8]) -> bool + Send>;

struct SaveCtx {
    gw: *const OmniGw,
    save: SaveCallback,
}

extern "C" fn save_trampoline(ctx: *mut c_void) -> c_int {
    // SAFETY: ctx is the Box<SaveCtx> the Gateway owns; the shim only calls
    // this from inside a Gateway method, while that Box is alive, and its gw
    // pointer is set before any such call.
    let ctx = unsafe { &mut *(ctx as *mut SaveCtx) };
    // SAFETY: gw is the live handle; export only reads it.
    let len = unsafe { omni_gw_state_len(ctx.gw) };
    let mut buf = vec![0u8; len];
    if unsafe { omni_gw_export(ctx.gw, buf.as_mut_ptr(), buf.len()) } < 0 {
        return -1;
    }
    // Never unwind into C.
    match catch_unwind(AssertUnwindSafe(|| (ctx.save)(&buf))) {
        Ok(true) => 0,
        _ => -1,
    }
}

/// A roclink session-mode gateway in enrolled mode: it holds only each bot's
/// current chain key, never the master.
pub struct Gateway {
    raw: *mut OmniGw,
    ctx: Box<SaveCtx>,
}

// SAFETY: the handle is exclusively owned and the shim keeps no thread-local
// or global state; access goes through &mut self.
unsafe impl Send for Gateway {}

impl Gateway {
    /// `save` is called whenever the state must be stored before the gateway
    /// goes on (a new counter reservation, or a JOIN_REQ that moved a bot's key).
    pub fn new(net: u8, addr: u16, lifetime_s: u32, heartbeat_s: u16, save: SaveCallback) -> Result<Self, Error> {
        if !layout_ok() {
            panic!("omni_rx layout mismatch between C and Rust");
        }
        let mut ctx = Box::new(SaveCtx { gw: std::ptr::null(), save });
        let ctx_ptr = &mut *ctx as *mut SaveCtx as *mut c_void;
        // SAFETY: ctx_ptr stays valid for the Gateway's lifetime (the Box
        // never moves its contents).
        let raw = unsafe { omni_gw_new(net, addr, lifetime_s, heartbeat_s, save_trampoline, ctx_ptr) };
        if raw.is_null() {
            return Err(Error(-17)); // ROCLINK_E_CRYPTO: AES self-test, or no memory
        }
        ctx.gw = raw;
        Ok(Gateway { raw, ctx })
    }

    /// Restores saved state. Call before [`enroll`](Self::enroll) and [`start`](Self::start).
    pub fn import(&mut self, state: &[u8]) -> Result<(), Error> {
        // SAFETY: valid handle and slice.
        check(unsafe { omni_gw_import(self.raw, state.as_ptr(), state.len()) }).map(|_| ())
    }

    /// The current persistent state.
    pub fn export(&self) -> Vec<u8> {
        // SAFETY: valid handle; buffer sized by omni_gw_state_len.
        let len = unsafe { omni_gw_state_len(self.raw) };
        let mut buf = vec![0u8; len];
        let n = unsafe { omni_gw_export(self.raw, buf.as_mut_ptr(), buf.len()) };
        buf.truncate(n.max(0) as usize);
        buf
    }

    /// Adds a bot with its provisioned chain key, unless the restored state
    /// already has it (with a key that has moved on). True if added.
    pub fn enroll(&mut self, node: u16, key: &[u8; 16], epoch: u32) -> Result<bool, Error> {
        // SAFETY: valid handle; key is 16 bytes.
        check(unsafe { omni_gw_enroll(self.raw, node, key.as_ptr(), epoch) }).map(|r| r == 1)
    }

    /// Skips the gateway's counter forward and stores it. Call once, after
    /// import and enrolment.
    pub fn start(&mut self, seed: u32) -> Result<(), Error> {
        // SAFETY: valid handle.
        check(unsafe { omni_gw_start(self.raw, seed) }).map(|_| ())
    }

    /// One received datagram.
    pub fn receive(&mut self, frame: &[u8], now_ms: u32) -> Rx {
        let Some(mut buf) = copy_frame(frame) else { return too_long() };
        let mut rx = RawRx::zeroed();
        // SAFETY: valid handle; buf holds frame.len() bytes; rx is a valid omni_rx.
        unsafe { omni_gw_receive(self.raw, buf.as_mut_ptr(), frame.len(), now_ms, &mut rx) };
        Rx(rx)
    }

    /// Unsolicited session downlink to `node`, bound to its latest session DATA.
    pub fn downlink(&mut self, node: u16, schema: u8, data: &[u8], ack_req: bool, seq: u8) -> Result<Vec<u8>, Error> {
        let mut out = [0u8; FRAME_MAX];
        // SAFETY: valid handle and buffers.
        let n = check(unsafe {
            omni_gw_downlink(self.raw, node, schema, data.as_ptr(), data.len(), ack_req as c_int, seq, out.as_mut_ptr(), out.len())
        })?;
        Ok(out[..n as usize].to_vec())
    }

    pub fn session_active(&self, node: u16) -> bool {
        // SAFETY: valid handle.
        unsafe { omni_gw_session_active(self.raw, node) != 0 }
    }

    /// Ends and erases a bot's session (expired, or gone quiet).
    pub fn session_end(&mut self, node: u16) {
        // SAFETY: valid handle.
        unsafe { omni_gw_session_end(self.raw, node) }
    }
}

impl Drop for Gateway {
    fn drop(&mut self) {
        // SAFETY: the handle came from omni_gw_new and is freed once.
        unsafe { omni_gw_free(self.raw) };
        let _ = &self.ctx; // the context outlives the handle
    }
}

// ------------------------------------------------------------------ node

/// A simulated bot: a session-mode, always-listening roclink node.
pub struct Node {
    raw: *mut OmniNode,
}

// SAFETY: exclusively owned handle; no shared state in the shim.
unsafe impl Send for Node {}

impl Node {
    /// `fcnt` is the next chain counter: continue from [`fcnt`](Self::fcnt)
    /// of the last run, or the gateway refuses the JOIN_REQ as a replay.
    pub fn new(net: u8, node: u16, gateway: u16, key: &[u8; 16], epoch: u32, fcnt: u32, first_seq: u8) -> Result<Self, Error> {
        if !layout_ok() {
            panic!("omni_rx layout mismatch between C and Rust");
        }
        // SAFETY: key is 16 bytes.
        let raw = unsafe { omni_node_new(net, node, gateway, key.as_ptr(), epoch, fcnt, first_seq) };
        if raw.is_null() {
            return Err(Error(-1));
        }
        Ok(Node { raw })
    }

    pub fn join(&mut self) -> Result<Vec<u8>, Error> {
        let mut out = [0u8; FRAME_MAX];
        // SAFETY: valid handle and buffer.
        let n = check(unsafe { omni_node_join(self.raw, out.as_mut_ptr(), out.len()) })?;
        Ok(out[..n as usize].to_vec())
    }

    pub fn data(&mut self, schema: u8, data: &[u8], ack_req: bool) -> Result<Vec<u8>, Error> {
        let mut out = [0u8; FRAME_MAX];
        // SAFETY: valid handle and buffers.
        let n = check(unsafe {
            omni_node_data(self.raw, schema, data.as_ptr(), data.len(), ack_req as c_int, out.as_mut_ptr(), out.len())
        })?;
        Ok(out[..n as usize].to_vec())
    }

    pub fn receive(&mut self, frame: &[u8]) -> Rx {
        let Some(mut buf) = copy_frame(frame) else { return too_long() };
        let mut rx = RawRx::zeroed();
        // SAFETY: valid handle, buffer and rx.
        unsafe { omni_node_receive(self.raw, buf.as_mut_ptr(), frame.len(), &mut rx) };
        Rx(rx)
    }

    pub fn session_active(&self) -> bool {
        // SAFETY: valid handle.
        unsafe { omni_node_session_active(self.raw) != 0 }
    }

    pub fn fcnt(&self) -> u32 {
        // SAFETY: valid handle.
        unsafe { omni_node_fcnt(self.raw) }
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        // SAFETY: from omni_node_new, freed once.
        unsafe { omni_node_free(self.raw) };
    }
}

#[cfg(test)]
mod tests;
