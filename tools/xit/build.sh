#!/bin/sh
# Build xorg-integration-tests (the yserver branch) out of tree into target/xit/build.
set -eu
root=$(cd "$(dirname "$0")/../.." && pwd)
src=${XIT_SRC:-$root/../xorg-integration-tests}
out=$root/target/xit
if [ -n "$(git -C "$src" status --porcelain)" ]; then
    echo "xit: $src has local changes; commit them on the yserver branch first" >&2
    exit 1
fi
branch=$(git -C "$src" rev-parse --abbrev-ref HEAD)
[ "$branch" = yserver ] || echo "xit: warning: $src is on $branch, not yserver" >&2
mkdir -p "$out/log"
configured=$(python3 -c 'import json,sys; print(json.load(open(sys.argv[1]))["directories"]["source"])' "$out/build/meson-info/meson-info.json" 2>/dev/null || true)
if [ -f "$out/build/build.ninja" ] && [ -n "$configured" ] && [ "$(realpath "$configured")" != "$(realpath "$src")" ]; then
    echo "xit: $out/build was configured for $configured, not $src; remove it to switch" >&2
    exit 1
fi
if [ -f "$out/build/build.ninja" ]; then
    meson configure "$out/build" -Dlogpath="$out/log"
else
    meson setup "$out/build" "$src" -Dlogpath="$out/log"
fi
ninja -C "$out/build" test-xserver
git -C "$src" rev-parse --short HEAD > "$out/commit"
echo "xit: built $branch at $(cat "$out/commit")"
