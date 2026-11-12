//! The drive page's WebSocket messages (omnibot_web::fuzz::ws).
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| omnibot_web::fuzz::ws(data));
