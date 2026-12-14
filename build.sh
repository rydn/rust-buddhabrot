#!/usr/bin/env sh
# Builds the wasm module into web/. Uses the rustup toolchain explicitly, since
# a Homebrew `cargo` earlier on PATH has no wasm32 standard library.
set -eu
cd "$(dirname "$0")"
rustup target add wasm32-unknown-unknown >/dev/null 2>&1 || true
CARGO="$(rustup which cargo)"
RUSTC="$(rustup which rustc)" "$CARGO" build --release --lib --target wasm32-unknown-unknown
cp target/wasm32-unknown-unknown/release/buddhabrot.wasm web/buddhabrot.wasm
if command -v wasm-opt >/dev/null 2>&1; then
  wasm-opt -O3 --enable-simd web/buddhabrot.wasm -o web/buddhabrot.wasm
fi
ls -l web/buddhabrot.wasm
