#!/usr/bin/env bash
# The engine's CI: format, clippy, security greps, dependency audit (cargo deny), tests (including the dependency-rule test over `cargo metadata`).
# Heavy: run it on a machine with enough cores.
# `--snapshot` also builds the exported public snapshot and compiles its tests standalone (scripts/check-snapshot.sh, slow).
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
python3 scripts/check-test-mods.py
echo "== a release stops without a usable TMDB key"
bash scripts/tests/check-tmdb-key.sh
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
echo "== fuzz smoke (only when cargo-fuzz and a nightly toolchain exist)"
if command -v cargo-fuzz >/dev/null 2>&1 && rustup toolchain list 2>/dev/null | grep -q nightly; then
    for crate in crates/engine-media crates/swiftly-naming; do
        target="$(ls "$crate"/fuzz/fuzz_targets | head -1 | sed 's/\.rs$//')"
        (cd "$crate" && cargo +nightly fuzz run "$target" -- -max_total_time=20 -runs=100000)
    done
else
    echo "ci.sh: cargo-fuzz or nightly is not installed, skipping the fuzz smoke step"
fi
echo "== test"
# The real ffmpeg tests fail instead of skipping when it is missing.
export ENGINE_TEST_FFMPEG=required
if command -v cargo-nextest >/dev/null 2>&1; then
    cargo nextest run --workspace --locked
    cargo test --doc --workspace --locked
else
    echo "ci.sh: cargo-nextest is not installed, falling back to cargo test"
    cargo test --workspace --locked
fi
echo "== dependency rules"
cargo test -p engine-testkit --test it dependency_rules
echo "== test-peer stays out of the release build"
if cargo tree -e normal,features -p engine-server | grep -q 'test-peer'; then
    echo "ci.sh: the test-peer feature is enabled in the release build of engine-server" >&2
    exit 1
fi
echo "== the lab's switch for deleting titles stays out of the release build"
bash scripts/check-lab-delete.sh --self-test
bash scripts/check-lab-delete.sh
if [ "$snapshot" = 1 ]; then
    echo "== public snapshot builds standalone"
    ./scripts/check-snapshot.sh
fi
echo "ci.sh: all green"
