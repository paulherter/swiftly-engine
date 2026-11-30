#!/usr/bin/env bash
# Copies swiftly-rules, swiftly-atomic and swiftly-net from the player checkout into vendor/.
# vendor/ is only ever written by this script (changes to these crates go to the player branch first).
# Per crate: copy, rewrite Cargo.toml to standalone (no workspace-hack, nothing inherited from the
# player workspace), apply scripts/patches/<crate>.patch if present, write vendor/SOURCE.
set -eu

# Path of a checkout of the player repository (set it in the environment).
PLAYER="${PLAYER_REPO:?set PLAYER_REPO to a checkout of the player repository}"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
VENDOR="$ROOT/vendor"
CRATES="swiftly-rules swiftly-atomic swiftly-net"

[ -d "$PLAYER/crates" ] || { echo "player crates not found: $PLAYER/crates" >&2; exit 1; }
[ -d "$VENDOR" ] || { echo "vendor dir missing: $VENDOR" >&2; exit 1; }

COMMIT="$(git -C "$PLAYER" rev-parse HEAD)"
BRANCH="$(git -C "$PLAYER" rev-parse --abbrev-ref HEAD)"
DIRTY=""

for c in $CRATES; do
  src="$PLAYER/crates/$c"
  dst="$VENDOR/$c"
  [ -d "$src" ] || { echo "missing player crate: $src" >&2; exit 1; }
  if [ -n "$(git -C "$PLAYER" status --porcelain -- "crates/$c")" ]; then DIRTY="$DIRTY $c"; fi

  # Only ever delete a crate folder directly under vendor/.
  case "$dst" in "$VENDOR"/swiftly-*) ;; *) echo "refusing to delete $dst" >&2; exit 1 ;; esac
  rm -rf "${dst:?}"
  mkdir -p "$dst"
  (cd "$src" && tar -cf - --exclude=target .) | (cd "$dst" && tar -xf -)

  # Standalone manifest: drop workspace-hack, replace inherited package fields by literal values.
  perl -ni -e '
    next if /workspace-hack/;
    s/^version\.workspace = true/version = "0.1.0"/;
    s/^edition\.workspace = true/edition = "2024"/;
    s/^rust-version\.workspace = true/rust-version = "1.99"/;
    s/^license\.workspace = true/license = "MPL-2.0"/;
    s/^publish\.workspace = true/publish = false/;
    print;
  ' "$dst/Cargo.toml"
  if grep -q 'workspace = true' "$dst/Cargo.toml" && grep -q '\.workspace' "$dst/Cargo.toml"; then
    echo "$c: Cargo.toml still inherits from the player workspace" >&2; exit 1
  fi

  case "$c" in
    swiftly-rules)
      # ICU collation behind a feature (default on, the server builds without it).
      perl -0pi -e '
        s/icu_collator = "2"/icu_collator = { version = "2", optional = true }/ or die "icu_collator line";
        s/icu_locale_core = "2"/icu_locale_core = { version = "2", optional = true }/ or die "icu_locale_core line";
        s/\[dependencies\]/[features]\ndefault = ["icu"]\n# ICU4X collation: NaturalCollator, StandardCollator, NaturalOrder::before and ::sorted.\nicu = ["dep:icu_collator", "dep:icu_locale_core"]\n\n[dependencies]/ or die "dependencies header";
      ' "$dst/Cargo.toml"
      ;;
    swiftly-net)
      # `cargo build --workspace` must not pull reqwest/rustls: the server uses the types only.
      perl -0pi -e '
        s/default = \["reqwest"\]/default = []/ or die "net default feature";
      ' "$dst/Cargo.toml"
      ;;
  esac

  if [ -f "$ROOT/scripts/patches/$c.patch" ]; then
    patch -p1 -s -d "$dst" < "$ROOT/scripts/patches/$c.patch"
  fi
done

{
  echo "branch: $BRANCH"
  echo "commit: $COMMIT"
  if [ -n "$DIRTY" ]; then echo "uncommitted changes in:$DIRTY"; else echo "uncommitted changes in: none"; fi
  echo "crates: $CRATES"
  echo "written by scripts/sync-player-crates.sh; do not edit by hand"
} > "$VENDOR/SOURCE"
echo "vendored $CRATES from $BRANCH $COMMIT"
