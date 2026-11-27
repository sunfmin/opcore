#!/bin/sh
# The fast gate (factorium.toml): fmt;
# clippy native and for Windows with no C compiler; then slimfit runs the tests once and
# checks them against .slimfit/baseline.json (tests/no_c.rs keeps C out, ADR 0001); truefit; docfit.
set -eu
cd "$(dirname "$0")"
[ -d "$HOME/.cargo/bin" ] && PATH="$HOME/.cargo/bin:$PATH"

cargo fmt --check
CC=false cargo clippy --all-targets --quiet -- -D warnings
CC=false cargo clippy --all-targets --target x86_64-pc-windows-msvc --quiet -- -D warnings
slimfit check
truefit contract
docfit check
echo "gate: ok"
