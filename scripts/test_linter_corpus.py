"""Offline controls; no upstream code or network access."""

import unittest

import linter_corpus as lc


class LinterCorpusTests(unittest.TestCase):
    def test_unreviewed_grouping_is_refused(self):
        for path in (lc.RUFF, lc.PYLINT):
            with self.assertRaises(ValueError):
                lc.groups(path, b"```py\nbreakpoint()\n```\n")
        with self.assertRaises(ValueError):
            lc.sites({7: "call()\n"})

    def test_separate_sections_keep_shared_imports_but_not_snapshots(self):
        # Fill reviewed fence positions with unique synthetic lines. No fixture download.
        lines = [f"# {i}\n" for i in range(1, 172)]
        lines[50] = "from pdb import set_trace as st  # snapshot: debugger\n"
        lines[51] = "st()  # snapshot: debugger\n"
        lines[119] = "safe()  # ok\n"
        lines[135] = "    hook()  # snapshot: debugger\n"
        lines[132] = "def scope():\n"
        lines[143] = "duplicate()  # snapshot: debugger\n"
        groups = lc.ruff_sections(lines)
        self.assertEqual(groups["calls"][51], lines[50])
        self.assertEqual(
            [(s["line"], s["expected"]) for s in lc.sites(groups["calls"])],
            [(52, True), (120, False)],
        )
        self.assertEqual([s["line"] for s in lc.sites(groups["hooks"])], [136])

    def test_byte_offsets_and_duplicate_or_shifted_diagnostics(self):
        rows = lc.sites({6: "# café\n", 38: "stop()  # [forgotten-debug-statement]\n"})
        self.assertEqual(rows[0]["probe_span"], {"start": 8, "end": 14})
        self.assertEqual(rows[0]["line"], 38)
        hit = {"rule_id": "smells/python-breakpoint", "location": {"span": rows[0]["probe_span"]}}
        alias = {**hit, "rule_id": "smells/python-debugger-call"}
        shifted = {**hit, "location": {"span": {"start": 7, "end": 13}}}
        result = lc.compare(rows, [shifted, alias, hit])
        self.assertEqual(result["sites"][0]["observed"], alias)
        self.assertEqual(result["unmatched"], [shifted, hit])

    def test_workspace_and_implementation_are_not_fixtures(self):
        self.assertEqual(lc.role("ruff", "."), "workspace")
        self.assertEqual(lc.role("ruff", r"crates\linter\src\main.rs"), "implementation-like")
        self.assertEqual(lc.role("ruff", "crates/linter/src/snapshots/test.snap"), "test-like")
        self.assertEqual(lc.role("pylint", "doc/example.py"), "other")
