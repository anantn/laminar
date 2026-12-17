#!/bin/bash
set -eu
cd "$(dirname "$0")/.."
cargo test --locked --profile fuzz -p laminar-live -p laminar-laminar -p laminar-locked --lib --no-run
cargo test --locked --profile fuzz -p laminar-laminar --lib "fuzz::${1:-}" -- --ignored --nocapture --test-threads=2 &
engine=$!
cargo test --locked --profile fuzz -p laminar-live --lib "fuzz::${1:-}" -- --ignored --nocapture --test-threads=7 >/dev/null &
live=$!
cargo test --locked --profile fuzz -p laminar-locked --lib "fuzz::${1:-}" -- --ignored --nocapture --test-threads=5 >/dev/null &
locked=$!
status=0
wait "$engine" || status=1
wait "$live" || status=1
wait "$locked" || status=1
exit "$status"
