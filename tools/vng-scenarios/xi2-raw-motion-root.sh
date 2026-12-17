# Sourced by tools/vng-shot.sh as guest root once :7 listens (xi2-raw-motion).
# Loads uinput, tags the virtual mouse MOUSE_DPI=1600 through a udev rule
# (raw values stay whole device counts; the hint only changes the accelerated
# valuators), then starts uinput-mouse in the background; it plays its script
# once the client scenario touches MOUSE-GO.
# guest.sh runs under set -e: every command here must not fail.
# shellcheck shell=sh
modprobe uinput > uinput-setup.log 2>&1 || true
echo 'ACTION=="add|change", SUBSYSTEM=="input", ATTRS{name}=="yserver-uinput-mouse", ENV{MOUSE_DPI}="1600@1000"' \
    > /etc/udev/rules.d/90-yserver-uinput-mouse.rules 2>> uinput-setup.log || true
udevadm control --reload >> uinput-setup.log 2>&1 || true
cc -O1 -o uinput-mouse "${YSERVER_REPO:-}/tools/vng-scenarios/uinput-mouse.c" >> uinput-setup.log 2>&1 || true
if [ -w /dev/uinput ] && [ -x uinput-mouse ]; then
    ./uinput-mouse yserver-uinput-mouse MOUSE-GO MOUSE-DONE > uinput-mouse.log 2>&1 &
    sleep 1
    for n in /sys/class/input/event*; do
        grep -qx yserver-uinput-mouse "$n/device/name" 2> /dev/null || continue
        udevadm settle -t 5 2> /dev/null || true
        udevadm info "/dev/input/${n##*/}" >> uinput-setup.log 2>&1 || true
    done
else
    echo "no /dev/uinput or uinput-mouse did not build" >> uinput-setup.log
fi
