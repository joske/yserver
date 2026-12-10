#!/usr/bin/env python3
"""Tests of compare.py's classification and --expect check.

usage: python3 tools/xit/test_compare.py
"""
import os
import sys
import tempfile
import unittest
from xml.sax.saxutils import quoteattr

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import compare  # noqa: E402

OPEN_FAILED = "Failed to open connection to display"


def report(dir, name, tests, logs=None):
    """Write a gtest XML report of `tests` ({"Suite.Case": None | failure
    message}) and yserver-style per-test logs; return its path."""
    cases = []
    for test, failure in tests.items():
        suite, case = test.rsplit(".", 1)
        body = "" if failure is None else f"<failure message={quoteattr(failure)}/>"
        cases.append(f'<testcase classname="{suite}" name="{case}" status="run">{body}</testcase>')
    path = os.path.join(dir, f"{name}.xml")
    with open(path, "w") as f:
        f.write(f'<testsuites>{"".join(cases)}</testsuites>')
    logs_dir = path[: -len(".xml")] + ".logs"
    os.makedirs(logs_dir)
    for test, text in (logs or {}).items():
        with open(os.path.join(logs_dir, f"xit_{test}.log"), "w") as f:
            f.write(text)
    return path


class Check(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)

    def run_check(self, xorg_tests, ys_tests, expected=(), logs=None):
        xorg_xml = report(self.tmp.name, "xorg", xorg_tests)
        ys_xml = report(self.tmp.name, "yserver", ys_tests, logs)
        xorg, ys = compare.load(xorg_xml), compare.load(ys_xml)
        out = compare.classify(xorg, ys, ys_xml)
        failures, _ = compare.check(xorg, ys, out, set(expected))
        return out, failures

    def test_a_listed_divergence_passes(self):
        out, failures = self.run_check(
            {"A.ok": None, "A.bad": None}, {"A.ok": None, "A.bad": "Expected equality"}, ["A.bad"]
        )
        self.assertEqual(failures, [])
        self.assertEqual([t for t, _ in out["diverges"]], ["A.bad"])

    def test_a_new_divergence_fails(self):
        _, failures = self.run_check({"A.bad": None}, {"A.bad": "Expected equality"})
        self.assertTrue(any(f.startswith("new divergence: A.bad") for f in failures), failures)

    def test_empty_reports_fail(self):
        _, failures = self.run_check({}, {})
        self.assertIn("xorg report has no tests", failures)
        self.assertIn("yserver report has no tests", failures)

    def test_an_oracle_that_never_opened_the_display_fails(self):
        out, failures = self.run_check(
            {"A.one": OPEN_FAILED, "A.two": OPEN_FAILED}, {"A.one": None, "A.two": None}
        )
        self.assertEqual(len(out["did not run"]), 2)
        self.assertIn("xorg passed no test: the oracle did not run", failures)
        self.assertTrue(any(f.startswith("did not run: A.one  -- xorg:") for f in failures), failures)

    def test_one_xorg_harness_error_fails(self):
        _, failures = self.run_check({"A.one": None, "A.two": OPEN_FAILED}, {"A.one": None, "A.two": None})
        self.assertEqual(len(failures), 1, failures)
        self.assertTrue(failures[0].startswith("did not run: A.two  -- xorg:"), failures)

    def test_a_test_missing_from_one_report_fails(self):
        _, failures = self.run_check({"A.one": None, "A.two": None}, {"A.one": None})
        self.assertEqual(failures, ["did not run: A.two  -- missing from yserver results"])

    def test_an_oracle_failure_is_informational(self):
        out, failures = self.run_check({"A.ok": None, "A.x": "Expected equality"}, {"A.ok": None, "A.x": None})
        self.assertEqual(failures, [])
        self.assertEqual([t for t, _ in out["oracle failure"]], ["A.x"])

    def test_a_config_refusal_is_unsupported(self):
        out, failures = self.run_check(
            {"A.ok": None, "A.abs": None},
            {"A.ok": None, "A.abs": "Timeout waiting for device"},
            logs={"A.abs": 'inputtest: unsupported device "--device--": DeviceType "PointerAbsolute"\n'},
        )
        self.assertEqual(failures, [])
        self.assertEqual(out["unsupported"], [("A.abs", '"--device--": DeviceType "PointerAbsolute"')])

    def test_a_runtime_refusal_is_unsupported(self):
        refusal = 'inputtest: unsupported input on "--device--": valuators past x/y have no mapping\n'
        out, failures = self.run_check(
            {"A.ok": None, "A.scroll": None},
            {"A.ok": None, "A.scroll": "Expected equality"},
            logs={"A.scroll": refusal * 2},
        )
        self.assertEqual(failures, [])
        self.assertEqual(
            out["unsupported"], [("A.scroll", 'input on "--device--": valuators past x/y have no mapping')]
        )

    def test_a_refusal_does_not_hide_a_missing_oracle_result(self):
        refusal = 'inputtest: unsupported input on "--device--": valuators past x/y have no mapping\n'
        out, failures = self.run_check(
            {"A.ok": None},
            {"A.ok": None, "A.scroll": "Expected equality"},
            logs={"A.scroll": refusal},
        )
        self.assertEqual(out["unsupported"], [])
        self.assertEqual(failures, ["did not run: A.scroll  -- missing from xorg results"])

    def test_a_pass_that_dropped_input_is_unsupported(self):
        refusal = 'inputtest: unsupported input on "--device--": valuators past x/y have no mapping\n'
        out, failures = self.run_check(
            {"A.ok": None, "A.scroll": None},
            {"A.ok": None, "A.scroll": None},
            logs={"A.scroll": refusal},
        )
        self.assertEqual(failures, [])
        self.assertEqual([t for t, _ in out["passes both"]], ["A.ok"])
        self.assertEqual([t for t, _ in out["unsupported"]], ["A.scroll"])


if __name__ == "__main__":
    unittest.main()
