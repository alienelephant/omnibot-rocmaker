use super::*;
use std::sync::{Arc, Mutex};

const NET: u8 = 0x4F;
const GW: u16 = 0xFF01;
const BOT: u16 = 0x0001;
// provision.py --demo --net 4F 1
const KEY: [u8; 16] = [
    0xD1, 0x58, 0xB5, 0xF4, 0xB0, 0x78, 0xCE, 0x56, 0xDA, 0xFB, 0x6F, 0x3D, 0x64, 0xB0, 0x0E, 0xDF,
];

type Saved = Arc<Mutex<Vec<Vec<u8>>>>;

fn gateway() -> (Gateway, Saved) {
    let saved: Saved = Arc::default();
    let s = saved.clone();
    let mut gw = Gateway::new(NET, GW, 3600, 10, Box::new(move |b| {
        s.lock().unwrap().push(b.to_vec());
        true
    }))
    .unwrap();
    assert!(gw.enroll(BOT, &KEY, 0).unwrap());
    gw.start(42).unwrap();
    (gw, saved)
}

fn node(fcnt: u32) -> Node {
    Node::new(NET, BOT, GW, &KEY, 0, fcnt, 7).unwrap()
}

/// A full join; returns the gateway's JOIN_ACK.
fn join(gw: &mut Gateway, n: &mut Node) {
    let req = n.join().unwrap();
    let rx = gw.receive(&req, 0);
    assert_eq!(rx.kind(), RxKind::Join, "{rx:?}");
    assert!(rx.session_started());
    let ack = rx.reply().unwrap().to_vec();
    let nrx = n.receive(&ack);
    assert_eq!(nrx.kind(), RxKind::Join, "{nrx:?}");
    assert_eq!(nrx.lifetime_s(), 3600);
    assert!(n.session_active());
    assert!(gw.session_active(BOT));
}

#[test]
fn join_status_and_downlink() {
    let (mut gw, saved) = gateway();
    let mut n = node(5);
    join(&mut gw, &mut n);
    assert!(saved.lock().unwrap().len() >= 2); // the start's counter skip, and the JOIN_REQ's peer record

    // No downlink before the bot's first session DATA.
    assert!(gw.downlink(BOT, 0x20, &[0, 100, 0, 0], false, 1).unwrap_err().is_no_session());
    let status = n.data(0x22, &[1, 3, 0xC5, 0, 0, 80, 0, 0], false).unwrap();
    let rx = gw.receive(&status, 10);
    assert_eq!(rx.kind(), RxKind::Data);
    assert_eq!(rx.schema(), 0x22);
    assert_eq!(rx.payload(), &[1, 3, 0xC5, 0, 0, 80, 0, 0]);
    assert!(rx.reply().is_none());

    let drive = gw.downlink(BOT, 0x20, &[0, 100, 0, 0], false, 1).unwrap();
    let nrx = n.receive(&drive);
    assert_eq!(nrx.kind(), RxKind::Data);
    assert_eq!(nrx.payload(), &[0, 100, 0, 0]);

    // A replayed DRIVE is refused by the bot.
    assert_eq!(n.receive(&drive).kind(), RxKind::Drop);
}

#[test]
fn stop_with_ack() {
    let (mut gw, _) = gateway();
    let mut n = node(5);
    join(&mut gw, &mut n);
    let status = n.data(0x22, &[0; 8], false).unwrap();
    gw.receive(&status, 0);
    let stop = gw.downlink(BOT, 0x21, &[1], true, 9).unwrap();
    let nrx = n.receive(&stop);
    assert_eq!(nrx.kind(), RxKind::Data);
    let ack = nrx.reply().expect("the bot ACKs a STOP").to_vec();
    let rx = gw.receive(&ack, 5);
    assert_eq!(rx.kind(), RxKind::Ack);
    assert_eq!(rx.seq(), 9);
}

#[test]
fn unknown_and_forged_frames() {
    let (mut gw, _) = gateway();
    // Another node address: not enrolled.
    let mut other = Node::new(NET, 0x0009, GW, &KEY, 0, 1, 1).unwrap();
    let rx = gw.receive(&other.join().unwrap(), 0);
    assert_eq!(rx.kind(), RxKind::Drop);
    assert_eq!(rx.status(), E_NOT_ENROLLED);
    assert!(!rx.authentic());
    // A flipped bit.
    let mut n = node(5);
    let mut req = n.join().unwrap();
    let last = req.len() - 1;
    req[last] ^= 1;
    let rx = gw.receive(&req, 0);
    assert_eq!(rx.kind(), RxKind::Drop);
    assert!(!rx.authentic());
    assert!(!gw.session_active(BOT));
    // Too long for a frame.
    assert_eq!(gw.receive(&[0u8; 300], 0).kind(), RxKind::Drop);
}

#[test]
fn state_survives_restart_and_refuses_old_joins() {
    let (mut gw, saved) = gateway();
    let mut n = node(5);
    let old_req = n.join().unwrap();
    join(&mut gw, &mut n); // uses counter 6 (old_req took 5, unanswered)
    let state = saved.lock().unwrap().last().unwrap().clone();
    assert_eq!(state, gw.export());
    drop(gw);

    // A restarted gateway: state restored, enrolment doesn't roll the key back.
    let saved2: Saved = Arc::default();
    let s = saved2.clone();
    let mut gw2 = Gateway::new(NET, GW, 3600, 10, Box::new(move |b| {
        s.lock().unwrap().push(b.to_vec());
        true
    }))
    .unwrap();
    gw2.import(&state).unwrap();
    assert!(!gw2.enroll(BOT, &KEY, 0).unwrap());
    gw2.start(43).unwrap();
    assert!(!gw2.session_active(BOT)); // sessions are RAM only
    // The old JOIN_REQ is a replay.
    assert_eq!(gw2.receive(&old_req, 0).kind(), RxKind::Drop);
    // The bot's session data: no session here any more.
    let status = n.data(0x22, &[0; 8], false).unwrap();
    let rx = gw2.receive(&status, 0);
    assert_eq!(rx.status(), E_NO_SESSION);
    // It joins again.
    join(&mut gw2, &mut n);
}

#[test]
fn a_failed_save_answers_nothing() {
    let ok = Arc::new(Mutex::new(true));
    let o = ok.clone();
    let mut gw = Gateway::new(NET, GW, 3600, 10, Box::new(move |_| *o.lock().unwrap())).unwrap();
    gw.enroll(BOT, &KEY, 0).unwrap();
    gw.start(1).unwrap();
    *ok.lock().unwrap() = false;
    let mut n = node(5);
    let rx = gw.receive(&n.join().unwrap(), 0);
    assert_eq!(rx.kind(), RxKind::Drop);
    assert!(rx.reply().is_none());
    assert!(!gw.session_active(BOT));
}

#[test]
fn import_rejects_garbage() {
    let (mut gw, _) = gateway();
    assert!(gw.import(b"nope").is_err());
    let mut state = gw.export();
    state.push(0);
    assert!(gw.import(&state).is_err());
}
