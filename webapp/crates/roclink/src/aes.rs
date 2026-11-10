//! roclink's one cryptographic primitive, AES-128 encryption of a block, from
//! RustCrypto's `aes` (constant-time software on CPUs without AES
//! instructions, such as the Pi 3's). roclink checks it at start-up against a
//! known answer (roclink_crypto_selftest), so a wrong provider fails at once.

use aes::cipher::{generic_array::GenericArray, BlockEncrypt, KeyInit};
use std::ffi::c_int;

/// `int roclink_aes128_encrypt(const uint8_t key[16], const uint8_t in[16], uint8_t out[16])`:
/// `out` may equal `in`. The key schedule is zeroized when dropped.
#[no_mangle]
pub extern "C" fn roclink_aes128_encrypt(key: *const u8, input: *const u8, out: *mut u8) -> c_int {
    if key.is_null() || input.is_null() || out.is_null() {
        return -1;
    }
    // SAFETY: roclink passes three 16-byte buffers (in and out may alias, so
    // the input is copied before anything is written).
    let (key, block) = unsafe { (std::slice::from_raw_parts(key, 16), std::slice::from_raw_parts(input, 16)) };
    let cipher = aes::Aes128::new(GenericArray::from_slice(key));
    let mut b = GenericArray::clone_from_slice(block);
    cipher.encrypt_block(&mut b);
    // SAFETY: out is 16 writable bytes.
    unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), out, 16) };
    0
}

/// Keeps the symbol in the link: only C code calls it.
#[used]
static KEEP: extern "C" fn(*const u8, *const u8, *mut u8) -> c_int = roclink_aes128_encrypt;
