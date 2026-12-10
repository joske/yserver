#!/bin/sh
# Run XIT's tests/server binary against yserver or the real Xorg.
# Exit 0: all tests passed. 1: gtest ran and wrote its XML, some tests
# failed. Anything else: the run itself broke (setup, no XML, timeout,
# crash).
set -eu
usage() { echo "usage: $0 yserver|xorg [gtest-filter]" >&2; exit 2; }
server=${1:-}
filter=${2:-*}
root=$(cd "$(dirname "$0")/../.." && pwd)
out=$root/target/xit
bin=$out/build/test-xserver
[ -x "$bin" ] || { echo "xit: no $bin; run tools/xit/build.sh" >&2; exit 3; }
case $server in
    yserver)
        export YSERVER_BIN="${YSERVER_BIN:-$root/target/release/yserver}"
        [ -x "$YSERVER_BIN" ] || { echo "xit: no $YSERVER_BIN" >&2; exit 3; }
        bindir=$root/tools/xit/bin
        ;;
    xorg)
        bindir=$out/xorg-bin
        mkdir -p "$bindir"
        # /usr/bin/Xorg is Xorg.wrap, which refuses non-console users.
        ln -sfn /usr/lib/Xorg "$bindir/Xorg"
        ;;
    *) usage ;;
esac
mkdir -p "$out/results" "$out/log"
# Every XIT server is :133: one run at a time.
exec 9>"$out/lock"
flock -n 9 || { echo "xit: another run holds $out/lock" >&2; exit 3; }
if xdpyinfo -display :133 >/dev/null 2>&1; then
    echo "xit: a server already answers on :133" >&2
    exit 3
fi
stamp=$server-$(date +%Y%m%dT%H%M%S)
# Short: socket paths must fit sun_path.
tmp=$(mktemp -d /tmp/xit.XXXXXX)
trap 'rm -rf "$tmp"' EXIT
find "$out/log" -mindepth 1 -delete
status=0
TMPDIR=$tmp PATH=$bindir:$PATH timeout "${XIT_TIMEOUT:-3600}" "$bin" \
    --gtest_filter="$filter" --gtest_output="xml:$out/results/$stamp.xml" || status=$?
# Logs of failed tests stay; keep them with the results.
mkdir -p "$out/results/$stamp.logs"
find "$out/log" -mindepth 1 -maxdepth 1 -exec mv {} "$out/results/$stamp.logs/" \;
xml=$out/results/$stamp.xml
if [ ! -s "$xml" ]; then
    echo "xit: harness error: gtest wrote no $xml (exit $status)" >&2
    exit 3
fi
case $status in
    0|1) echo "xit: $xml (exit $status)" ;;
    *) echo "xit: harness error: gtest exit $status ($xml)" >&2; exit 3 ;;
esac
exit "$status"
