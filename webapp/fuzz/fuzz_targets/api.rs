//! The users' HTTP API: sequences of requests built from the route table and
//! the request types (omnibot_web::fuzz::api).
#![no_main]
libfuzzer_sys::fuzz_target!(|data: &[u8]| omnibot_web::fuzz::api(data));
