#!/bin/sh
# Builds omnibot-cmd and omnibot-web for the Pi in a Docker container (see
# Dockerfile), for a machine without a Rust toolchain.
#
#   webapp/docker/build.sh              build both services for the Pi
#   webapp/docker/build.sh cargo test   any other command, in webapp/
#   webapp/docker/build.sh cargo run --release -p omnibot-web -- hash-password
#
# The Pi's binaries land in webapp/target/aarch64-unknown-linux-gnu/release/,
# where the playbook picks them up:
#   cd pi && ansible-playbook site.yml -K --tags omnibot -e omnibot_build=false
#
# The image is built the first time, and again when the Dockerfile changes.
# Downloaded crates are kept in a Docker volume (omnibot-cargo), so a rebuild
# doesn't download them again.
set -eu

here=$(cd "$(dirname "$0")" && pwd)
webapp=$(dirname "$here")
repo=$(dirname "$webapp")
parent=$(dirname "$repo")   # holds omnibot-rocmaker and rocbotnet
name=$(basename "$repo")

if ! docker info >/dev/null 2>&1; then
    echo "Docker isn't running: start Docker Desktop (open -a Docker) and try again" >&2
    exit 1
fi
if [ ! -f "$parent/rocbotnet/protocol/roclink-rfc/src/roclink_secure.h" ]; then
    echo "rocbotnet not found next to $name ($parent/rocbotnet): clone it there first" >&2
    exit 1
fi

# The image's tag carries the Dockerfile's hash: a changed Dockerfile builds a new one.
hash=$(shasum "$here/Dockerfile" | cut -c1-12)
image="omnibot-build:$hash"
if ! docker image inspect "$image" >/dev/null 2>&1; then
    echo "building the build image ($image), once..."
    docker build -t "$image" "$here"
fi

tty=""
[ -t 0 ] && [ -t 1 ] && tty="-it"   # hash-password prompts for the password

# shellcheck disable=SC2086
exec docker run --rm $tty \
    -v "$repo:/src/$name" \
    -v "$parent/rocbotnet:/src/rocbotnet:ro" \
    -v omnibot-cargo:/usr/local/cargo/registry \
    -w "/src/$name/webapp" \
    "$image" "$@"
