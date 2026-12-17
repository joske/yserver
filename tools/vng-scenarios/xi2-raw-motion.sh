# Sourced by tools/vng-shot.sh INSIDE the guest (DISPLAY=:7, cwd = artifacts).
# XI2 RawMotion from a uinput relative mouse (uinput-mouse.c, started by
# xi2-raw-motion-root.sh) read by the server through libinput. Sets the same
# libinput accel profile/speed on Xorg and yserver through XI properties,
# records them in props.log, and logs every RawMotion with its sums in
# raw-motion.log. Driven and compared by xi2-raw-motion-host.sh.
# shellcheck shell=sh
set -u
set +e
name=yserver-uinput-mouse
profile=${XI2_RAW_ACCEL_PROFILE:-adaptive}
speed=${XI2_RAW_ACCEL_SPEED:-0}
cc -O1 -o probe "${YSERVER_REPO:?}/tools/vng-scenarios/xi2-raw-motion-probe.c" -lXi -lX11 -lm > cc.log 2>&1
id=
for _ in $(seq 1 100); do
    id=$(xinput list --id-only "$name" 2> /dev/null | head -1)
    [ -n "$id" ] && break
    sleep 0.2
done
xinput list > devices.log 2>&1
if [ ! -x probe ]; then
    echo "fail: probe did not build (cc.log)" > RESULT
elif [ ! -e uinput-mouse.log ]; then
    echo "skip: no uinput in the guest (uinput-setup.log)" > RESULT
elif [ -z "$id" ]; then
    echo "fail: the server never listed $name (devices.log)" > RESULT
else
    # Profile flags: adaptive, flat[, custom]; the count follows the server's.
    n=$(xinput list-props "$id" | sed -n 's/.*libinput Accel Profiles Available ([0-9]*):\s*//p' | wc -w)
    [ "$n" -gt 0 ] || n=2
    case $profile in adaptive) flags="1 0";; flat) flags="0 1";; *) flags="1 0";; esac
    [ "$n" -lt 3 ] || flags="$flags 0"
    # shellcheck disable=SC2086
    xinput set-prop "$id" "libinput Accel Profile Enabled" $flags > props-set.log 2>&1
    xinput set-prop "$id" "libinput Accel Speed" "$speed" >> props-set.log 2>&1
    xinput list-props "$id" > props.log 2>&1
    ./probe PROBE-READY 3 90 > raw-motion.log 2> probe.err &
    probe=$!
    for _ in $(seq 1 50); do [ -e PROBE-READY ] && break; sleep 0.1; done
    touch MOUSE-GO
    wait $probe
    rc=$?
    if [ "$rc" -ne 0 ]; then echo "fail: probe exited $rc (probe.err)" > RESULT
    elif [ ! -e MOUSE-DONE ]; then echo "fail: the mouse script did not finish (uinput-mouse.log)" > RESULT
    else echo pass > RESULT; fi
    grep '^SUM' raw-motion.log
fi
