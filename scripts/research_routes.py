"""Export the research table or check its term-to-page links against a local guide graph."""

import argparse
import json
import re
import sys
import xml.etree.ElementTree as ET
from pathlib import Path
from urllib.parse import quote

TABLE = Path(__file__).resolve().parents[1] / "docs/research/vocabulary.md"
GUIDE = "https://github.com/guykisel/game-production-engineering/blob/"
ISSUES = "https://github.com/guykisel/lintpile/issues/"
NS = "{http://www.gexf.net/1.2draft}"
LIMIT = 8 * 1024 * 1024


def routes(text: str) -> list[dict[str, str]]:
    """Read only the five-column table, not arbitrary Markdown links."""
    pins = set(re.findall(re.escape(GUIDE) + r"([^/]+)/", text))
    if len(pins) != 1 or not re.fullmatch("[0-9a-f]{40}", next(iter(pins))):
        raise ValueError("expected one full guide revision")
    prefix = GUIDE + pins.pop() + "/docs/"
    rows = []
    seen = set()
    table = [line for line in text.splitlines() if "|" in line]
    if len(table) < 3 or table[1] != "| --- | --- | --- | --- | --- |":
        raise ValueError("expected a five-column table")
    for line in table[2:]:
        fields = [field.strip() for field in line.split("|")[1:-1]]
        if (
            not line.startswith("|")
            or not line.endswith("|")
            or len(fields) != 5
            or not all(fields)
        ):
            raise ValueError("expected five nonempty cells")
        symptom, guide, queries, issue, control = fields
        link = re.fullmatch(r"\[([^\]]+)\]\(" + re.escape(prefix) + r"([a-z0-9/-]+\.md)\)", guide)
        ticket = re.fullmatch(r"\[.+ #([1-9][0-9]*)\]\(" + re.escape(ISSUES) + r"\1\)", issue)
        if not link or not ticket or ticket[1] in seen:
            raise ValueError("check guide and issue links for errors or duplicate issues")
        seen.add(ticket[1])
        rows.append(
            dict(
                symptom=symptom,
                term=link[1],
                guide=prefix + link[2],
                queries=queries,
                issue=ISSUES + ticket[1],
                control=control,
            )
        )
    return rows


def missing(rows: list[dict[str, str]], data: bytes) -> list[str]:
    """Compare exact defines edges. Never follow graph links or print graph text."""
    if len(data) > LIMIT or b"<!" in data or b"\0" in data:
        raise ValueError("unsupported graph")
    root = ET.fromstring(data.decode("utf-8"))
    definitions = {
        (edge.get("source"), edge.get("target"))
        for edge in root.findall(f"{NS}graph/{NS}edges/{NS}edge")
        if edge.get("label") == "defines"
    }
    return [
        row["issue"]
        for row in rows
        if (row["guide"].partition("/docs/")[2], "term:" + quote(row["term"], safe=""))
        not in definitions
    ]


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--graph", type=Path, help="check a full guide.gexf instead of exporting JSON"
    )
    args = parser.parse_args()
    rows = routes(TABLE.read_text(encoding="utf-8"))
    if not args.graph:
        print(json.dumps(rows, indent=2))
        return 0
    try:
        with args.graph.open("rb") as stream:
            gaps = missing(rows, stream.read(LIMIT + 1))
    except (OSError, ValueError, ET.ParseError):
        sys.exit("Cannot read a supported UTF-8 guide graph")
    for issue in gaps:
        print(f"Missing guide definition for {issue}")
    return int(bool(gaps))


if __name__ == "__main__":
    sys.exit(main())
