#!/usr/bin/env python3
"""Compare the xi2-raw-motion SUM lines of an Xorg leg and a yserver leg.

xi2-raw-motion-compare.py <xorg-artifacts> <yserver-artifacts> [tolerance]
Fails unless both RESULTs are pass, both servers sent master-device RawMotion,
and per selection the raw_x/raw_y sums match within tolerance. When Xorg's
valuators differ from raw (acceleration), yserver's must on at least half as
large a share of events, with valuator sums within VAL_TOL of Xorg's.
"""
import re
import sys

# Valuator sums depend on event timing: three Xorg runs spread ~2%, so 5%.
VAL_TOL = 0.05
SUM = re.compile(r"^SUM sel=(\S+) dev=(\d+) src=(\d+) (.*)$")


def load(d):
    rows, props, result = [], {}, "?"
    try:
        for line in open(f"{d}/raw-motion.log"):
            m = SUM.match(line)
            if m:
                kv = dict(x.split("=") for x in m.group(4).split())
                rows.append((m.group(1), int(m.group(2)), int(m.group(3)),
                             {k: float(v) for k, v in kv.items()}))
    except OSError:
        pass
    try:
        for line in open(f"{d}/props.log"):
            if re.search(r"libinput Accel (Speed|Profile Enabled) \(", line):
                k, _, v = line.strip().partition(":")
                props[re.sub(r"\s*\(\d+\)", "", k)] = v.strip()
    except OSError:
        pass
    try:
        result = open(f"{d}/RESULT").readline().strip()
    except OSError:
        pass
    return rows, props, result


def report(label, d):
    rows, props, result = load(d)
    print(f"== {label}: {d}  RESULT={result}")
    for k in ("libinput Accel Profile Enabled", "libinput Accel Speed"):
        print(f"   {k}: {props.get(k, '?')}")
    for sel, dev, src, s in rows:
        n = int(s["n"])
        print(f"   sel={sel:6} dev={dev:<2} src={src:<2} n={n:<4}"
              f" raw=({s['raw_x']:.6f}, {s['raw_y']:.6f})"
              f" val=({s['val_x']:.6f}, {s['val_y']:.6f})"
              f" raw_fractional={'yes' if s['frac_raw'] else 'no'} ({int(s['frac_raw'])}/{n})"
              f" val_fractional={'yes' if s['frac_val'] else 'no'} ({int(s['frac_val'])}/{n})"
              f" raw==val {int(s['raw_eq_val'])}/{n}")
    return rows, props


def master(rows, sel):
    m = [r for r in rows if r[0] == sel and r[1] == 2]
    return m[0][3] if m else None


def main():
    if len(sys.argv) < 3:
        sys.exit(__doc__)
    tol = float(sys.argv[3]) if len(sys.argv) > 3 else 1e-3
    xd, yd = sys.argv[1], sys.argv[2]
    x, xp = report("Xorg", xd)
    y, yp = report("yserver", yd)
    ok = True
    for label, d in (("Xorg", xd), ("yserver", yd)):
        result = load(d)[2]
        if result != "pass":
            print(f"FAIL {label} RESULT={result}")
            ok = False
    if xp != yp:
        print("note: accel properties differ between the servers")
    for sel in ("master", "all"):
        a, b = master(x, sel), master(y, sel)
        if not a or not b or a["n"] == 0 or b["n"] == 0:
            print(f"FAIL sel={sel}: no master-device RawMotion on {'Xorg' if not a or a['n'] == 0 else 'yserver'}")
            ok = False
            continue
        for ax in ("raw_x", "raw_y"):
            if abs(a[ax] - b[ax]) > tol:
                print(f"FAIL sel={sel} {ax}: Xorg {a[ax]:.6f} yserver {b[ax]:.6f}")
                ok = False
        # When Xorg accelerates, yserver must too: a comparable share of
        # cooked != raw events, and valuator sums within VAL_TOL of Xorg's.
        x_accel = 1 - a["raw_eq_val"] / a["n"]
        y_accel = 1 - b["raw_eq_val"] / b["n"]
        if x_accel > 0:
            if y_accel < x_accel / 2:
                print(f"FAIL sel={sel}: valuators differ from raw on {y_accel:.0%} of yserver events,"
                      f" {x_accel:.0%} on Xorg")
                ok = False
            for ax in ("val_x", "val_y"):
                lim = VAL_TOL * max(abs(a[ax]), 1.0)
                if abs(a[ax] - b[ax]) > lim:
                    print(f"FAIL sel={sel} {ax}: Xorg {a[ax]:.6f} yserver {b[ax]:.6f} (limit {lim:.3f})")
                    ok = False
    print("PASS: raw sums, acceleration and RESULTs match" if ok else "FAIL")
    sys.exit(0 if ok else 1)


main()
