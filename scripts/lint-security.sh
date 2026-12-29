#!/usr/bin/env bash
# Security greps of the threat model (SECURITY.md). Called by scripts/ci.sh; `--self-test` proves each grep trips.
#   SEC-26: no handler takes a path-like request value (Path<PathBuf>, Path<String>, a Query/Json field named path/file).
#   SEC-55: no format!() result goes to prepare / prepare_cached / execute / query_row outside crates/engine-db/src/query/.
# A line that is reviewed and safe carries `// lint-security: allow SEC-26` (or SEC-55) and a reason,
# on the line itself or as the first line inside the call (rustfmt moves a trailing comment there).
set -eu

# Reads grep -n hits (file:line:text) and drops those whose next line carries the allow for $1.
allowed_next() {
    local f n rest
    while IFS=: read -r f n rest; do
        sed -n "$((n + 1))p" "$f" | grep -q "lint-security: allow $1" || printf '%s:%s:%s\n' "$f" "$n" "$rest"
    done
}

# $1 = root to scan (default: the repo). Prints findings; returns 1 when there are any.
sec26() {
    local root="$1" files hits=""
    files="$(grep -rl --include='*.rs' -e 'axum' "$root" 2>/dev/null || true)"
    [ -n "$files" ] || return 0
    # shellcheck disable=SC2086
    hits="$(echo "$files" | tr '\n' '\0' | xargs -0 grep -nE \
        -e 'Path<[^>]*(PathBuf|String)' \
        -e '^[[:space:]]*(pub(\([a-z]+\))?[[:space:]]+)?(path|file|filename|file_name|file_path)[[:space:]]*:[[:space:]]*(Option<)?(String|PathBuf|&str)' \
        2>/dev/null | grep -v 'lint-security: allow SEC-26' || true)"
    if [ -n "$hits" ]; then
        echo "$hits" >&2
        echo "lint-security: SEC-26 violated: a handler takes a path-like request value (Path<PathBuf>/Path<String>, or a Query/Json field named path/file). Files are served only via DB ids; see SECURITY.md 2.5." >&2
        return 1
    fi
}

sec55() {
    local root="$1" hits=""
    hits="$(grep -rnE --include='*.rs' \
        -e '\.(prepare|prepare_cached|execute|query_row)[[:space:]]*\([[:space:]]*&?[[:space:]]*format!' \
        -e 'let[[:space:]]+(mut[[:space:]]+)?(sql|query|stmt|q)[[:space:]]*(:[^=]*)?=[[:space:]]*format!' \
        "$root" 2>/dev/null | grep -v '/engine-db/src/query/' | grep -v 'lint-security: allow SEC-55' | allowed_next SEC-55 || true)"
    if [ -n "$hits" ]; then
        echo "$hits" >&2
        echo "lint-security: SEC-55 violated: a format!() string reaches SQL outside crates/engine-db/src/query/. Use the query builder with bound parameters; see SECURITY.md 2.8." >&2
        return 1
    fi
}

self_test() {
    local rc
    d="$(mktemp -d)"
    trap 'rm -rf "${d:-}"' EXIT
    mkdir -p "$d/clean" "$d/a" "$d/b" "$d/c" "$d/d" "$d/q/engine-db/src/query"
    printf 'use axum::extract::Path;\nasync fn h(Path(id): Path<u64>) {}\n' >"$d/clean/ok.rs"
    printf 'use axum::extract::Path;\nasync fn h(Path(p): Path<PathBuf>) {}\n' >"$d/a/x.rs"
    printf 'use axum::extract::Path;\nasync fn h(Path(p): Path<String>) {}\n' >"$d/b/x.rs"
    printf 'use axum::Json;\nstruct Body {\n    pub file: String,\n}\n' >"$d/c/x.rs"
    printf 'fn f(c: &C) { c.execute(&format!("DELETE FROM t WHERE id={}", 1)); }\n' >"$d/d/x.rs"
    printf 'fn f(c: &C) { let sql = format!("SELECT {}", 1); c.prepare(&sql); }\n' >"$d/d/y.rs"
    printf 'fn f(c: &C) { c.execute(&format!("SELECT {}", 1)); }\n' >"$d/q/engine-db/src/query/b.rs"
    mkdir -p "$d/e"
    printf 'fn f(c: &C) {\n    c.prepare(&format!(\n        // lint-security: allow SEC-55 (test)\n        "SELECT {}", 1));\n}\n' >"$d/e/ok.rs"
    rc=0
    sec26 "$d/clean" 2>/dev/null || { echo "self-test: SEC-26 flagged clean code" >&2; rc=1; }
    sec55 "$d/clean" 2>/dev/null || { echo "self-test: SEC-55 flagged clean code" >&2; rc=1; }
    for f in a b c; do
        if sec26 "$d/$f" 2>/dev/null; then echo "self-test: SEC-26 missed fixture $f" >&2; rc=1; fi
    done
    if sec55 "$d/d" 2>/dev/null; then echo "self-test: SEC-55 missed fixture d" >&2; rc=1; fi
    sec55 "$d/q" 2>/dev/null || { echo "self-test: SEC-55 flagged the builder module" >&2; rc=1; }
    sec55 "$d/e" 2>/dev/null || { echo "self-test: SEC-55 ignored an allow on the next line" >&2; rc=1; }
    [ "$rc" = 0 ] && echo "lint-security: self-test ok"
    return "$rc"
}

if [ "${1:-}" = "--self-test" ]; then
    self_test
    exit $?
fi

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
rc=0
sec26 "$ROOT/crates" || rc=1
sec55 "$ROOT/crates" || rc=1
[ "$rc" = 0 ] && echo "lint-security: SEC-26 and SEC-55 clean"
exit "$rc"
