#!/usr/bin/env bash
# XI2 RawMotion A/B: boots the guest on Xorg, then on yserver, both reading
# the same uinput mouse script through libinput (xi2-raw-motion.sh), and
# compares the raw-value sums. Exits 1 if yserver's raw sums differ from
# Xorg's or either leg failed.
#
#   tools/vng-scenarios/xi2-raw-motion-host.sh [name] [vng-shot args...]
#   e.g. ... xi2-raw-motion --gpu none --binary target/release/yserver
#
# Artifacts: ${VNG_OUT:-target/vng}/<name>.xorg/ and <name>/ (raw-motion.log,
# props.log, uinput-setup.log). Guest env XI2_RAW_ACCEL_PROFILE (adaptive|flat)
# and XI2_RAW_ACCEL_SPEED pass through vng-shot --env.
set -euo pipefail
here=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
repo=$(cd -- "$here/../.." && pwd)
name=${1:-xi2-raw-motion}
shift || true
out=${VNG_OUT:-$repo/target/vng}
shot=("$repo/tools/vng-shot.sh" --dump none --root-hook "$here/xi2-raw-motion-root.sh"
    --scenario "$here/xi2-raw-motion.sh" --env "YSERVER_REPO=$repo")
rc=0
"${shot[@]}" --name "$name.xorg" --server xorg "$@" || rc=1
"${shot[@]}" --name "$name" "$@" || rc=1
python3 "$here/xi2-raw-motion-compare.py" "$out/$name.xorg" "$out/$name" || rc=1
exit "$rc"
