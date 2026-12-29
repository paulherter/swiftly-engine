#!/usr/bin/env bash
# Starts Swiftly Engine from this checkout, with its web interface and one small test film:
#
#     ./dev run
#
# It writes to target, web/node_modules and crates/engine-web/dist. The index.html there shows up as changed: leave it out of a commit.
# SWIFTLY_PORT=8097 uses another port. SWIFTLY_MEDIA_DIR=/your/films shows your own films; they are only read.
set -euo pipefail
cd "$(dirname "$0")/../.."

port="${SWIFTLY_PORT:-8096}"
dev="$PWD/target/dev"

# What is missing, all at once, with the way to get it.
missing=0
need() { # <program> <what it is for and how to get it>
    command -v "$1" >/dev/null 2>&1 && return
    echo "missing: $1. $2" >&2
    missing=1
}
need cargo "./dev doctor says how to get it."
need cc "Install a C compiler: gcc on Linux, xcode-select --install on a Mac."
need npm "Install Node.js 24, ./dev doctor says how."
need ffmpeg "Install ffmpeg with the package manager of your system."
need ffprobe "It comes with ffmpeg."
if command -v node >/dev/null 2>&1 && ! node -e '
    const [a, b, c] = process.versions.node.split(".").map(Number);
    process.exit(a === 22 && (b > 22 || (b === 22 && c >= 2)) || a === 24 && b >= 15 || a >= 26 ? 0 : 1)'; then
    echo "Node.js $(node --version) is too old. Node.js 24 works, ./dev doctor says how." >&2
    missing=1
fi
[ "$missing" = 0 ] || exit 1
if (exec 3<>"/dev/tcp/127.0.0.1/$port") 2>/dev/null; then
    echo "Port $port is in use, maybe by another server on this computer. Use another one: SWIFTLY_PORT=8097 ./dev run" >&2
    exit 1
fi

# One minute of a test picture. Fedora's own ffmpeg has no H.264 encoder, VP9 plays in every browser too.
film="$dev/media/Movies/Test Film (2020)/Test Film (2020).mp4"
if [ -z "${SWIFTLY_MEDIA_DIR:-}" ] && [ ! -f "$film" ]; then
    echo "== the test film"
    mkdir -p "$(dirname "$film")"
    make_film() {
        ffmpeg -nostdin -loglevel error -y -f lavfi -i testsrc=duration=60:size=1280x720:rate=25 -f lavfi -i sine=duration=60 \
            "$@" -pix_fmt yuv420p -c:a aac -f mp4 "$dev/film.part"
    }
    make_film -c:v libx264 2>/dev/null || make_film -c:v libvpx-vp9 -deadline realtime -cpu-used 8
    mv "$dev/film.part" "$film"
fi

echo "== the web interface"
(
    cd web
    [ node_modules/.package-lock.json -nt package-lock.json ] || npm ci --no-fund --no-audit
    npm run build >"$dev/web-build.log" 2>&1 || { cat "$dev/web-build.log" >&2; exit 1; }
)

echo "== the server (the first build takes several minutes)"
cargo build -p engine-server

export SWIFTLY_PORT="$port" SWIFTLY_MEDIA_DIR="${SWIFTLY_MEDIA_DIR:-$dev/media}"
export SWIFTLY_CONFIG_DIR="$dev/config" SWIFTLY_CACHE_DIR="$dev/cache"
export SWIFTLY_FFMPEG="$(command -v ffmpeg)" SWIFTLY_FFPROBE="$(command -v ffprobe)"
export SWIFTLY_ADMIN_USER=dev SWIFTLY_ADMIN_PASSWORD=only-for-testing
export SWIFTLY_DISCOVERY=false SWIFTLY_PUBLISHED_URL=http://localhost:5173
echo
echo "   When the log says \"is ready\", open http://localhost:$port"
echo "   User: dev   Password: only-for-testing   Stop: Ctrl+C"
echo
exec cargo run -q -p engine-server
