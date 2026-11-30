#!/usr/bin/env bash
# The engine's CI: format, clippy, security greps, dependency audit (cargo deny), tests (including the dependency-rule test over `cargo metadata`).
# Heavy: run it on a machine with enough cores.
# `--snapshot` also builds the exported public snapshot standalone (scripts/check-snapshot.sh, slow).
set -eu
cd "$(dirname "$0")/.."

snapshot=0
for arg in "$@"; do
    case "$arg" in
        --snapshot) snapshot=1 ;;
        *) echo "usage: scripts/ci.sh [--snapshot]" >&2; exit 2 ;;
    esac
done

echo "== fmt"
cargo fmt --all -- --check
echo "== clippy"
cargo clippy --workspace --all-targets -- -D warnings
echo "== security greps (SEC-26, SEC-55)"
./scripts/lint-security.sh --self-test
./scripts/lint-security.sh
echo "== dependency audit (SEC-75)"
cargo deny check
if command -v cargo-audit >/dev/null 2>&1; then
    cargo audit
else
    echo "ci.sh: cargo-audit is not installed, skipping it (cargo deny above is the mandatory audit)"
fi
echo "== no-default-features builds (the server uses vendor crates without ICU / reqwest)"
cargo check -p swiftly-rules --no-default-features
cargo check -p swiftly-net --no-default-features
cargo check -p swiftly-proto --features ts
echo "== test"
cargo test --workspace
echo "== dependency rules"
cargo test -p engine-testkit --test dependency_rules
if [ "$snapshot" = 1 ]; then
    echo "== public snapshot builds standalone"
    ./scripts/check-snapshot.sh
fi
echo "ci.sh: all green"
