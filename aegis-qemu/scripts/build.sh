#!/bin/sh
set -eu
export PATH="$HOME/.cargo/bin:$PATH"
cargo build --release --offline
cargo build --profile dist --offline || true
if rustup target list --installed 2>/dev/null | grep -q aarch64-unknown-linux-musl; then
  cargo build --release --offline --target aarch64-unknown-linux-musl
fi
ls -l target/release/aegis-qemu target/aarch64-unknown-linux-musl/release/aegis-qemu 2>/dev/null || true
sha256sum target/release/aegis-qemu target/aarch64-unknown-linux-musl/release/aegis-qemu 2>/dev/null || true
