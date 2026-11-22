# A Linux build container for omnibot-cmd and omnibot-web, for machines that
# can't run the Rust toolchain themselves (an old macOS or Xcode). Use it
# through docker/build.sh, which mounts the code; nothing is copied in here.
#
# Debian 12 (Bookworm), like the Pi's 64-bit Raspberry Pi OS: binaries linked
# against Bookworm's glibc (2.36) run on a Bookworm Pi or anything newer. A
# newer base (Trixie) would link a newer glibc and fail to start on Bookworm.
#
# It cross-compiles for the Pi 3 with Debian's aarch64 gcc, the linker
# webapp/.cargo/config.toml names, and also builds natively (x86_64 Linux) for
# `cargo test` and `hash-password`.
ARG RUST_VERSION=1
FROM rust:${RUST_VERSION}-slim-bookworm

RUN apt-get update \
 && apt-get install -y --no-install-recommends \
      gcc libc6-dev \
      gcc-aarch64-linux-gnu libc6-dev-arm64-cross \
 && rm -rf /var/lib/apt/lists/*

RUN rustup target add aarch64-unknown-linux-gnu

# build.sh mounts omnibot-rocmaker and rocbotnet (read-only) side by side in /src.
WORKDIR /src/omnibot-rocmaker/webapp
CMD ["cargo", "build", "--release", "--target", "aarch64-unknown-linux-gnu", "-p", "omnibot-cmd", "-p", "omnibot-web"]
