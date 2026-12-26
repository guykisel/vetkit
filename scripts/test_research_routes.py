"""Keep research links usable without a companion checkout."""

import unittest

from research_routes import TABLE, missing, routes

TEXT = TABLE.read_text(encoding="utf-8")


class ResearchRoutesTests(unittest.TestCase):
    def test_distinguish_build_failures(self):
        index = {row["issue"].split("/")[-1]: row["term"] for row in routes(TEXT)}
        self.assertEqual(index["533"], "stale content")
        self.assertEqual(index["537"], "generated code")
        self.assertEqual(index["481"], "cache key")
        self.assertEqual(index["614"], "timestamp")

    def test_reject_drift(self):
        row = next(line for line in TEXT.splitlines() if "#533]" in line)
        for change in [
            row + "\n" + row,
            row[1:],
            row.replace("/issues/533", "/issues/534"),
            row.replace("/blob/", "/blob/main/"),
            row.replace(" | ", " ", 1),
        ]:
            with self.assertRaises(ValueError):
                routes(TEXT.replace(row, change))

    def test_exact_edge_not_neighbor_or_related_link(self):
        rows = [row for row in routes(TEXT) if row["term"] in {"cache key", "timestamp"}]
        graph = b"""<gexf xmlns="http://www.gexf.net/1.2draft"><graph><edges>
        <edge source="terms/invalidation.md" label="defines" target="term:cache%20key"/>
        <edge source="terms/invalidation.md" label="links" target="term:timestamp"/>
        <edge source="terms/other.md" label="defines" target="term:timestamp"/>
        </edges></graph></gexf>"""
        self.assertEqual(missing(rows, graph), ["https://github.com/guykisel/lintpile/issues/614"])
        self.assertEqual(missing(rows, graph.replace(b'"links"', b'"defines"')), [])
        with self.assertRaises(ValueError):
            missing(rows, b"<!DOCTYPE gexf>" + graph)
