#!/usr/bin/env bash
# The feature `lab-delete` of engine-server (an engine that deletes titles while the version keeps that locked) is for the lab only.
#   scripts/check-lab-delete.sh               nothing that builds or ships an image asks for it, and it is in no default build
#   scripts/check-lab-delete.sh --files       the same without cargo
#   scripts/check-lab-delete.sh --binary <f>  this binary is not one of the lab
#   scripts/check-lab-delete.sh --self-test   the checks see what they are for
set -eu
root="$(cd "$(dirname "$0")/.." && pwd)"
word=swiftly-lab-delete

# Everything that builds or ships an image: none may name the feature, and none may switch on all of them.
files() { # files <root>
    local r="$1" f bad=0 cargo
    for f in "$r"/Dockerfile "$r"/compose*.y*ml "$r"/.github/workflows/*.yml "$r"/deploy/*/* "$r"/scripts/*.sh "$r"/scripts/lab/final-build.sh; do
        [ -f "$f" ] || continue
        case "$f" in */scripts/check-lab-delete.sh | */scripts/ci.sh) continue ;; esac
        if sed "s/$word//g" "$f" | grep -nE 'lab-delete|--all-features|engine-requests/testing' >&2; then
            echo "check-lab-delete: $f" >&2
            bad=1
        fi
    done
    # The image looks at its own binary before it takes it.
    grep -q "grep -qa $word " "$r/Dockerfile" || { echo "check-lab-delete: the Dockerfile does not look at the binary" >&2; bad=1; }
    grep -q "\"$word: " "$r/crates/engine-server/src/requests.rs" || { echo "check-lab-delete: the word is not in the code" >&2; bad=1; }
    # It opens deleting a title and nothing else: the older way with less checks stays shut in the lab as well.
    sed -n '/^fn lab_delete(/,/^}/p' "$r/crates/engine-server/src/requests.rs" | grep -q 'delete_title: true' || { echo "check-lab-delete: the lab does not open delete_title" >&2; bad=1; }
    if sed -n '/^fn lab_delete(/,/^}/p' "$r/crates/engine-server/src/requests.rs" | grep -nE 'with_files|after_watching' >&2; then
        echo "check-lab-delete: the lab opens more than delete_title" >&2
        bad=1
    fi
    for cargo in "$r"/crates/*/Cargo.toml; do
        if grep -nE '^default *=.*lab-delete' "$cargo" >&2; then
            echo "check-lab-delete: $cargo" >&2
            bad=1
        fi
    done
    return $bad
}
# What cargo really builds for the image: neither the switch nor the call it needs.
tree() { # tree <output of cargo tree -e normal,features>
    ! printf '%s\n' "$1" | grep -E 'lab-delete|engine-requests feature "testing"' >&2
}
binary() {
    [ -s "$1" ] || { echo "check-lab-delete: no binary at $1" >&2; return 2; }
    ! grep -qa "$word" "$1" || { echo "check-lab-delete: $1 is an engine of the lab" >&2; return 1; }
}
self_test() {
    local t bad=0
    t="$(mktemp -d)"
    expect() { local want="$1" what="$2" got=0; shift 2; "$@" 2>/dev/null || got=1; [ "$got" = "$want" ] || { echo "check-lab-delete self-test: $what" >&2; bad=1; }; }
    printf 'x swiftly-lab-delete: y' >"$t/lab"; printf 'x' >"$t/plain"
    expect 1 "a binary of the lab passes" binary "$t/lab"
    expect 0 "a plain binary fails" binary "$t/plain"
    expect 1 "a missing binary passes" binary "$t/none"
    expect 1 "the switch in the tree passes" tree 'engine-server feature "lab-delete"'
    expect 1 "the call in the tree passes" tree 'engine-requests feature "testing"'
    expect 0 "a plain tree fails" tree 'engine-requests feature "default"'
    mkdir -p "$t/r/crates/engine-server/src"
    printf 'grep -qa swiftly-lab-delete "x"\ncargo build -p engine-server\n' >"$t/r/Dockerfile"
    printf 'fn lab_delete() {\n"swiftly-lab-delete: x"\ndelete_title: true,\n}\n' >"$t/r/crates/engine-server/src/requests.rs"
    printf '[features]\nlab-delete = []\n' >"$t/r/crates/engine-server/Cargo.toml"
    expect 0 "a clean checkout fails" files "$t/r"
    printf 'fn lab_delete() {\n"swiftly-lab-delete: x"\ndelete_title: true,\nwith_files: true,\n}\n' >"$t/r/crates/engine-server/src/requests.rs"
    expect 1 "a lab that opens the older way passes" files "$t/r"
    printf 'fn lab_delete() {\n"swiftly-lab-delete: x"\n}\n' >"$t/r/crates/engine-server/src/requests.rs"
    expect 1 "a lab that opens nothing passes" files "$t/r"
    printf 'fn lab_delete() {\n"swiftly-lab-delete: x"\ndelete_title: true,\n}\n' >"$t/r/crates/engine-server/src/requests.rs"
    printf 'grep -qa swiftly-lab-delete "x"\ncargo build --features lab-delete\n' >"$t/r/Dockerfile"
    expect 1 "a Dockerfile with the switch passes" files "$t/r"
    printf 'cargo build -p engine-server\n' >"$t/r/Dockerfile"
    expect 1 "a Dockerfile that does not look passes" files "$t/r"
    printf 'grep -qa swiftly-lab-delete "x"\n' >"$t/r/Dockerfile"
    printf '[features]\ndefault = ["lab-delete"]\n' >"$t/r/crates/engine-server/Cargo.toml"
    expect 1 "the switch in the default build passes" files "$t/r"
    rm -f "$t/lab" "$t/plain" "$t/r/Dockerfile" "$t/r/crates/engine-server/src/requests.rs" "$t/r/crates/engine-server/Cargo.toml"
    rmdir "$t/r/crates/engine-server/src" "$t/r/crates/engine-server" "$t/r/crates" "$t/r" "$t"
    return $bad
}

case "${1:-}" in
    --self-test) self_test ;;
    --binary) binary "${2:?binary}" ;;
    --files) files "$root" ;;
    "")
        files "$root"
        cd "$root"
        for more in "" "--target x86_64-unknown-linux-gnu" "--target aarch64-unknown-linux-gnu"; do
            # shellcheck disable=SC2086
            out="$(cargo tree --locked -e normal,features -p engine-server $more)"
            tree "$out"
        done
        ;;
    *) sed -n 2,6p "$0"; exit 2 ;;
esac
