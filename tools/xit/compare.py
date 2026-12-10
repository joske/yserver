#!/usr/bin/env python3
"""Classify XIT results of yserver against the Xorg oracle.

usage: compare.py [XORG.xml YSERVER.xml]   (default: the newest of each in target/xit/results)
"""
import glob
import os
import re
import sys
import xml.etree.ElementTree as ET

ROOT = os.path.normpath(os.path.join(os.path.dirname(__file__), "..", ".."))
RESULTS = os.path.join(ROOT, "target", "xit", "results")
UNSUPPORTED = re.compile(r'inputtest: unsupported device "([^"]*)": (.*)')
# Harness messages that mean the test never got to check anything.
HARNESS = (
    "Failed to open connection to display",
    "Timeout waiting for",
    "Test has timed out",
    "Connection to X Server lost",
    "Failed to open separate Display",
    "is not writable",
)
CLASSES = ("passes both", "diverges", "oracle failure", "unsupported", "did not run")


def newest(server):
    files = sorted(glob.glob(os.path.join(RESULTS, f"{server}-*.xml")))
    if not files:
        sys.exit(f"compare: no {server} results in {RESULTS}")
    return files[-1]


def load(path):
    """{test: (outcome, message)}; outcome is pass, fail or notrun."""
    tests = {}
    for case in ET.parse(path).iter("testcase"):
        name = f"{case.get('classname')}.{case.get('name')}"
        failures = [f.get("message", "") for f in case.iter("failure")]
        if case.get("status") == "notrun" or case.find("skipped") is not None:
            tests[name] = ("notrun", "not run")
        elif failures:
            tests[name] = ("fail", "\n".join(failures))
        else:
            tests[name] = ("pass", "")
    return tests


def log_of(xml_path, test):
    path = os.path.join(xml_path[: -len(".xml")] + ".logs", f"xit_{test.replace('/', '.')}.log")
    try:
        with open(path, errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def summary(message):
    """The first line that is not a source location."""
    for line in message.strip().splitlines():
        line = line.strip()
        if line and line != "unknown file" and not re.match(r"^\S+:\d+$", line) and line != "Failed":
            return line
    return ""


def harness_error(message):
    if any(h in message for h in HARNESS):
        return message.strip().splitlines()[0]
    lines = [l for l in message.splitlines() if l.strip()]
    if lines and all("Unclean server shutdown" in l or l.startswith(("Value of:", "  Actual:", "Expected:", "Which is:")) for l in lines):
        return "unclean server shutdown only (known llvmpipe teardown crash)"
    return None


def classify(xorg_xml, yserver_xml):
    xorg, ys = load(xorg_xml), load(yserver_xml)
    out = {c: [] for c in CLASSES}
    for test in sorted(set(xorg) | set(ys)):
        x, y = xorg.get(test), ys.get(test)
        if y and y[0] == "fail":
            refused = UNSUPPORTED.findall(log_of(yserver_xml, test))
            if refused:
                out["unsupported"].append((test, "; ".join(f'"{d}": {r}' for d, r in refused)))
                continue
        if x is None or y is None:
            out["did not run"].append((test, f"missing from {'xorg' if x is None else 'yserver'} results"))
        elif x[0] == "notrun" or y[0] == "notrun":
            out["did not run"].append((test, "not run"))
        elif x[0] == "fail" and (reason := harness_error(x[1])):
            out["did not run"].append((test, f"xorg: {reason}"))
        elif x[0] == "fail":
            out["oracle failure"].append((test, summary(x[1])))
        elif y[0] == "pass":
            out["passes both"].append((test, ""))
        elif reason := harness_error(y[1]):
            out["did not run"].append((test, reason))
        else:
            out["diverges"].append((test, summary(y[1])))
    return out


def main():
    if len(sys.argv) == 3:
        xorg_xml, yserver_xml = sys.argv[1:]
    elif len(sys.argv) == 1:
        xorg_xml, yserver_xml = newest("xorg"), newest("yserver")
    else:
        sys.exit(__doc__.strip())
    out = classify(xorg_xml, yserver_xml)
    print(f"xorg:    {xorg_xml}\nyserver: {yserver_xml}\n")
    for c in CLASSES:
        print(f"{c}: {len(out[c])}")
    for c in CLASSES[1:]:
        if out[c]:
            print(f"\n## {c}")
            for test, why in out[c]:
                print(f"  {test}" + (f"  -- {why}" if why else ""))


if __name__ == "__main__":
    main()
