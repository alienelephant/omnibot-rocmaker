// Compiles roclink (from rocbotnet, checked out next to omnibot-rocmaker) and
// the shim. ROCLINK_SRC overrides where roclink's src/ is.
//
// AES comes from Rust (src/aes.rs, roclink's ROCLINK_CRYPTO_CUSTOM hook), not
// OpenSSL: no system library to link, so the binaries cross-compile for the
// Pi with nothing but a C cross-compiler.
use std::env;
use std::path::PathBuf;

fn main() {
    let manifest = PathBuf::from(env::var("CARGO_MANIFEST_DIR").unwrap());
    let src = env::var("ROCLINK_SRC")
        .map(PathBuf::from)
        .unwrap_or_else(|_| manifest.join("../../../../rocbotnet/protocol/roclink-rfc/src"));
    if !src.join("roclink_secure.h").exists() {
        panic!(
            "roclink not found at {} (clone rocbotnet next to omnibot-rocmaker, or set ROCLINK_SRC)",
            src.display()
        );
    }
    let files = ["roclink.c", "roclink_secure.c", "roclink_aes.c"];
    let mut b = cc::Build::new();
    b.include(&src)
        .include(manifest.join("shim"))
        .define("ROCLINK_CRYPTO_CUSTOM", None)
        .flag_if_supported("-std=c99")
        .warnings(true)
        .extra_warnings(true)
        .warnings_into_errors(true);
    for f in files {
        b.file(src.join(f));
        println!("cargo:rerun-if-changed={}", src.join(f).display());
    }
    for h in ["roclink.h", "roclink_secure.h"] {
        println!("cargo:rerun-if-changed={}", src.join(h).display());
    }
    b.file(manifest.join("shim/omni_shim.c"));
    println!("cargo:rerun-if-changed=shim/omni_shim.c");
    println!("cargo:rerun-if-changed=shim/omni_shim.h");
    println!("cargo:rerun-if-env-changed=ROCLINK_SRC");
    b.compile("roclink");
}
