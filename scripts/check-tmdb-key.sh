#!/bin/sh
# Can this be the TMDB key of a release? An empty value or a placeholder would build an image whose search finds nothing.
# Usage: scripts/check-tmdb-key.sh < <file>   the first line counts, as in the Dockerfile. It comes on stdin so that it stands in no
# process list, and no message repeats it. Exit 0: it has the form of a real key (TMDB itself is not asked). Exit 1: one line says why not.
set -eu
key="$(head -n 1 | tr -d '[:space:]')"
no() { echo "the TMDB key $1; a release without a working key has no title search, no pictures and no requests" >&2; exit 1; }
# How many different characters a text has: filler like xxxx or abcabc has few, a real key many.
kinds() { printf '%s' "$1" | fold -w 1 | LC_ALL=C sort -u | grep -c .; }
filler="looks like a placeholder"

[ -n "$key" ] || no "is missing or empty"
case "$key" in
    eyJ*.*.*.*) no "is not a whole read access token (three parts with dots between them)" ;;
    eyJ*.*.*)
        # The API Read Access Token (v4): three parts in base64url, signed.
        rest="${key#*.}"; head="${key%%.*}"; body="${rest%%.*}"; sign="${rest#*.}"
        case "$head$body$sign" in *[!A-Za-z0-9_-]*) no "$filler" ;; esac
        if [ "${#head}" -lt 16 ] || [ "${#body}" -lt 40 ] || [ "${#sign}" -lt 40 ]; then no "is too short for a read access token"; fi
        if [ "$(kinds "$body")" -lt 16 ] || [ "$(kinds "$sign")" -lt 16 ]; then no "$filler"; fi
        ;;
    *)
        # The API key (v3): 32 lower-case hex characters.
        case "$key" in *[!0-9a-f]*) no "has neither form TMDB gives out (32 hex characters, or a read access token that starts with eyJ)" ;; esac
        [ "${#key}" -eq 32 ] || no "has not the 32 characters of a TMDB API key"
        case "$key" in *01234567* | *12345678* | *abcdef* | *fedcba* | *76543210* | *deadbeef*) no "$filler" ;; esac
        [ "$(kinds "$key")" -ge 8 ] || no "$filler"
        ;;
esac
