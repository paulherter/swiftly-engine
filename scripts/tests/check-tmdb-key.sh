#!/usr/bin/env bash
# A release stops without a usable TMDB key, a build of your own does not. Runs scripts/check-tmdb-key.sh and the key step of the
# Dockerfile as it stands there, with made-up values only; builds nothing.
set -u
root="$(cd "$(dirname "$0")/../.." && pwd)"; T="$(mktemp -d)"; bad=0
trap 'rm -f "$T/key" "$T/step" "$T/out"; rmdir "$T"' EXIT
say() { if [ "$2" = "$3" ]; then echo "ok $1"; else echo "FAIL $1: $2, not $3"; bad=1; fi; }
# Values in the form of real ones, computed here so that nothing in the repository looks like a key.
made_up() {
    python3 - "$1" <<'PY'
import base64, hashlib, sys
text = lambda raw: base64.urlsafe_b64encode(raw).decode().rstrip("=")
if sys.argv[1] == "v3":
    print(hashlib.md5(b"made up").hexdigest())
else:
    print(".".join([text(b'{"alg":"HS256"}'), text(b'{"aud":"made up","sub":"nobody at all","scopes":["api_read"]}'), text(hashlib.sha256(b"made up").digest())]))
PY
}
v3="$(made_up v3)"; v4="$(made_up v4)"

check() { printf '%s\n' "$2" | sh "$root/scripts/check-tmdb-key.sh" >"$T/out" 2>&1; say "$1" $? "$3"; }
check "a key of 32 characters" "$v3" 0
check "a read access token" "$v4" 0
check "spaces around it do not matter" "  $v3 " 0
check "empty" "" 1
check "only spaces" "   " 1
for word in changeme placeholder your-tmdb-key-here TODO '<TMDB_KEY>' '${TMDB_KEY}' dummy xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx \
    00000000000000000000000000000000 0123456789abcdef0123456789abcdef deadbeefdeadbeefdeadbeefdeadbeef a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1 \
    eyJ eyJ... eyJhbGciOiJIUzI1NiJ9.payload.signature "${v3%?}" "${v3}0" "$v4.more" "${v4%.*}" "${v4%.*}.$(printf 'x%.0s' {1..43})"; do
    check "refused: $(printf %.24s "$word")" "$word" 1
    [ "${#word}" -lt 20 ] || ! grep -qF -- "$word" "$T/out"; say "  and not repeated" $? 0
    say "  in one line" "$(grep -c . "$T/out")" 1
done

# The step of the Dockerfile, from the secret to the last word about the key.
sed -n '/if \[ -s \/run\/secrets\/tmdb_key \]/,/if \[ -n "\${REPO_OWNER}" \]/p' "$root/Dockerfile" | sed '$d' |
    sed -e 's/\\$//' -e "s#/run/secrets/tmdb_key#$T/key#g" >"$T/step"
grep -q 'check-tmdb-key.sh' "$T/step"; say "the Dockerfile asks the same check" $? 0
build() { printf '%s\n' "$2" >"$T/key"; (cd "$root" && REQUIRE_TMDB_KEY="$3" sh -euc "$(cat "$T/step") echo BUILDS" >"$T/out" 2>&1); say "$1" $? "$4"; }
build "release, good key" "$v3" 1 0
build "release, no key" "" 1 1;                grep -q '^ERROR: ' "$T/out"; say "  says so" $? 0
build "release, placeholder" "changeme" 1 1;   grep -q '^ERROR: ' "$T/out"; say "  says so" $? 0
build "own build, no key" "" "" 0;             grep -q '^WARNING: ' "$T/out"; say "  says so" $? 0
build "own build, placeholder" "changeme" "" 0; grep -q '^WARNING: ' "$T/out"; say "  says so" $? 0
build "own build, good key" "$v3" "" 0;        say "  says nothing" "$(cat "$T/out")" BUILDS

# The workflow asks it before the first build, and every image a tag builds insists on the key.
flow="$root/.github/workflows/release.yml"
sed -n '/^  ready:/,/^  image:/p' "$flow" | grep -q 'sh scripts/check-tmdb-key.sh'; say "the workflow asks it first" $? 0
say "every image of a tag insists on it" "$(grep -c 'REQUIRE_TMDB_KEY=' "$flow")" "$(grep -c 'uses: docker/build-push-action' "$flow")"
exit $bad
