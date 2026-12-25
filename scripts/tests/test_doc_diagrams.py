#!/usr/bin/env python3
"""Unit tests for the docs diagram drift gate (scripts/check_doc_diagrams.py).

Run: python3 -I -m unittest discover -s scripts/tests -p 'test_doc_diagrams.py'
"""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

SCRIPTS = Path(__file__).resolve().parent.parent
if str(SCRIPTS) not in sys.path:
    sys.path.insert(0, str(SCRIPTS))

import check_doc_diagrams as cdd  # noqa: E402


ENGINE = """graph LR
    n0["fastp"]
    n1["bwa_align"]
    n2["fastqc"]
    n0 --> n1
"""


class ParseFlowchartTests(unittest.TestCase):
    def test_parses_edges_labels_subgraphs_and_standalone_nodes(self) -> None:
        source = """graph TD
    subgraph WGS Branch
        A1[wgs_align] --> A2[wgs_call_variants]
    end
    A2 --> D[integrate_omics]
    Q["download_data<br/>(system)"]
    E[x] -->|dedup_bam| D
    P[q] --> R[r] --> A2
"""
        nodes, edges = cdd.parse_flowchart(source)
        self.assertEqual(nodes["A1"], "wgs_align")
        self.assertEqual(nodes["A2"], "wgs_call_variants")
        self.assertEqual(nodes["Q"], "download_data<br/>(system)")
        self.assertEqual(nodes["P"], "q")
        self.assertEqual(
            [(e.src, e.dst, e.label) for e in edges],
            [
                ("A1", "A2", ""),
                ("A2", "D", ""),
                ("E", "D", "dedup_bam"),
                ("P", "R", ""),
                ("R", "A2", ""),
            ],
        )

    def test_rejects_unsupported_statement(self) -> None:
        with self.assertRaises(cdd.DiagramParseError):
            cdd.parse_flowchart("graph TD\n    A --> B\n    note this is not mermaid\n")

    def test_rejects_relabelled_node(self) -> None:
        with self.assertRaises(cdd.DiagramParseError):
            cdd.parse_flowchart("graph TD\n    A[one] --> B[two]\n    A[three] --> B\n")

    def test_rejects_non_flowchart_diagram(self) -> None:
        with self.assertRaises(cdd.DiagramParseError):
            cdd.parse_flowchart("sequenceDiagram\n    A->>B: hi\n")

    def test_first_label_drops_br_annotation(self) -> None:
        self.assertEqual(cdd.first_label("download_data<br/>(system)"), "download_data")
        self.assertEqual(cdd.first_label('"align<br/>sample"'), "align")
        self.assertEqual(cdd.first_label("fastqc"), "fastqc")


class CompareDiagramTests(unittest.TestCase):
    def test_identical_diagram_passes(self) -> None:
        page = "graph TD\n    A[fastp] --> B[bwa_align]\n    Q[fastqc]\n"
        self.assertEqual(cdd.compare_diagram(page, ENGINE), [])

    def test_missing_edge_is_reported(self) -> None:
        page = "graph TD\n    A[fastp] --> B[bwa_align]\n    Q[fastqc]\n"
        engine = ENGINE + "    n0 --> n2\n"
        problems = cdd.compare_diagram(page, engine)
        self.assertTrue(
            any("missing edge fastp -> fastqc" in p for p in problems), problems
        )

    def test_extra_edge_is_reported(self) -> None:
        page = "graph TD\n    A[fastp] --> B[bwa_align]\n    A --> Q[fastqc]\n"
        problems = cdd.compare_diagram(page, ENGINE)
        self.assertTrue(
            any("unexpected edge fastp -> fastqc" in p for p in problems), problems
        )

    def test_missing_and_extra_nodes_are_reported(self) -> None:
        page = "graph TD\n    A[fastp] --> B[wrong_name]\n"
        problems = cdd.compare_diagram(page, ENGINE)
        self.assertTrue(any("missing node" in p for p in problems), problems)
        self.assertTrue(any("unknown node" in p for p in problems), problems)

    def test_omitted_isolated_rule_is_allowed_with_prefix(self) -> None:
        engine = ENGINE + '    n3["parallel_qc_chr1"]\n'
        page = "graph TD\n    A[fastp] --> B[bwa_align]\n    Q[fastqc]\n"
        self.assertEqual(
            cdd.compare_diagram(page, engine, omitted_prefixes=("parallel_qc",)), []
        )

    def test_omission_requires_configured_prefix(self) -> None:
        engine = ENGINE + '    n3["parallel_qc_chr1"]\n'
        page = "graph TD\n    A[fastp] --> B[bwa_align]\n    Q[fastqc]\n"
        problems = cdd.compare_diagram(page, engine)
        self.assertTrue(any("missing node parallel_qc_chr1" in p for p in problems), problems)

    def test_omitting_a_connected_rule_is_an_error(self) -> None:
        engine = ENGINE + '    n0 --> n3["parallel_qc_chr1"]\n'
        page = "graph TD\n    A[fastp] --> B[bwa_align]\n    Q[fastqc]\n"
        problems = cdd.compare_diagram(page, engine, omitted_prefixes=("parallel_qc",))
        self.assertTrue(any("omitted rule parallel_qc_chr1" in p for p in problems), problems)

    def test_edge_labels_are_ignored_for_the_dag_but_kept_in_parse(self) -> None:
        page = "graph TD\n    A[fastp] -->|trimmed_reads| B[bwa_align]\n    Q[fastqc]\n"
        self.assertEqual(cdd.compare_diagram(page, ENGINE), [])


class RepositoryConfigTests(unittest.TestCase):
    def test_configured_pages_are_unique_names(self) -> None:
        self.assertEqual(len(cdd.EXPANDED_PAGES), len(set(cdd.EXPANDED_PAGES)))
        for page, prefixes in cdd.OMITTED_RULE_PREFIXES.items():
            self.assertTrue(page.endswith(".md"), page)
            self.assertTrue(prefixes, page)

    def test_expanded_and_omitted_pages_exist_in_the_docs_tree(self) -> None:
        docs = cdd.ROOT / cdd.DOCS_ROOT / "gallery"
        for page in tuple(cdd.EXPANDED_PAGES) + tuple(cdd.OMITTED_RULE_PREFIXES):
            self.assertTrue((docs / page).is_file(), f"stale diagram config: {page}")

    def test_configured_page_without_include_is_an_error(self) -> None:
        # A page listed in EXPANDED_PAGES / OMITTED_RULE_PREFIXES must be
        # compared, never silently skipped when its include disappears.
        page_name = next(iter(tuple(cdd.EXPANDED_PAGES) + tuple(cdd.OMITTED_RULE_PREFIXES)))
        with tempfile.TemporaryDirectory() as tmp:
            gallery = Path(tmp) / cdd.DOCS_ROOT / "gallery"
            gallery.mkdir(parents=True)
            (gallery / page_name).write_text(
                "```mermaid\ngraph TD\n    A[x]\n```\n", encoding="utf-8"
            )
            with mock.patch.object(cdd, "ROOT", Path(tmp)):
                with self.assertRaises(cdd.DiagramParseError) as ctx:
                    cdd.discover_targets({}, Path(tmp))
        self.assertIn("no examples/gallery include", str(ctx.exception))


if __name__ == "__main__":
    unittest.main()
