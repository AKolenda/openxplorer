#!/bin/sh
# SPDX-License-Identifier: AGPL-3.0-only
# The distribution tests need only the minimum Rust version in native/Cargo.toml.
# The default also installs rustfmt and Clippy for full checks and stable for Arch.
set -eu

case "$#:${1-}" in
    0:|1:--tests-only) ;;
    *) echo "Usage: $0 [--tests-only]" >&2; exit 2 ;;
esac

if ! command -v rustup >/dev/null 2>&1; then
    curl --proto '=https' --tlsv1.2 -sSf --retry 5 --retry-all-errors https://sh.rustup.rs \
        | sh -s -- -y --profile minimal --default-toolchain none --no-modify-path
fi
export PATH="$HOME/.cargo/bin:$PATH"
if [ "${1-}" = --tests-only ]; then
    rustup toolchain install 1.95.0 --profile minimal
else
    rustup toolchain install 1.95.0 --profile minimal --component rustfmt --component clippy
    rustup toolchain install stable --profile minimal
fi
rustup default 1.95.0
