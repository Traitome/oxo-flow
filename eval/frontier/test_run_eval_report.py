"""Reporting and fidelity contracts for the frontier harness (intent v2).

Provider-free: every function under test is pure. These tests pin the
vague-cell reporting contract in `run_eval.aggregate_report`, the
spelling-tolerant fidelity check, and the deterministic cell planner used
by the interleaved run order.
"""

import unittest

import run_eval


def _run(intent_id, tier, *, vague=False, success=True):
    return {
        "intent_id": intent_id,
        "tier": tier,
        "vague": vague,
        "model": "m",
        "variant": "syntax-only",
        "generated": True,
        "input_tokens": 1,
        "output_tokens": 1,
        "est_cost_usd": 0.0,
        "wall_s": 1.0,
        "gates": {
            "validate": {"pass": success},
            "dry-run": {"pass": success},
            "lint": {"pass": success},
        },
        "all_gates_pass": success,
        "fidelity_pass": True,
        "success": success,
        "missing_required_tools": [],
        "error": None,
    }


class AggregateReportVagueTests(unittest.TestCase):
    def test_vague_rows_are_not_counted_in_their_base_tier(self):
        # One specified easy intent (fails) + one vague easy intent (passes):
        # the easy tier must be 0/1, not 1/2.
        runs = [
            _run("qc-fastqc", "easy", success=False),
            _run("qc-vague", "easy", vague=True, success=True),
        ]
        report = run_eval.aggregate_report(
            runs, profile="compact", stamp="test", binary="oxo-flow"
        )
        self.assertIn("| easy | 0/1 | 1 |", report)
        self.assertIn("| vague (separate; not compared to tiers) | 1/1 | 1 |", report)
        self.assertIn("runs: 2 (specified 1 + vague 1)", report)

    def test_specified_and_all_cells_lines_are_both_reported(self):
        runs = [
            _run("qc-fastqc", "easy", success=True),
            _run("qc-vague", "easy", vague=True, success=False),
        ]
        report = run_eval.aggregate_report(
            runs, profile="compact", stamp="test", binary="oxo-flow"
        )
        self.assertIn("gate pass@1 (specified intents; vague excluded)", report)
        self.assertIn("**all-gates 1/1**", report)
        self.assertIn("gate pass@1 (all cells incl. vague)", report)
        self.assertIn("**all-gates 1/2**", report)


class FidelityMatchingTests(unittest.TestCase):
    # The closed alias registry. If this changes, the README's alias list
    # and the tests below must change with it.
    EXPECTED_ALIASES = {
        "featurecounts": {"subread"},
        "deeptools": {"bamcoverage"},
        "krona": {"ktimporttaxonomy"},
        "rctd": {"spacexr"},
        "strelka2": {"strelka", "configurestrelkasomaticworkflow"},
        "manta": {"configmanta"},
        "sniffles2": {"sniffles"},
        "star": {"starsolo"},
        "humann": {"humann3"},
        "metaphlan": {"metaphlan4"},
        "spaceranger": {"space ranger"},
        "cellranger-arc": {"cell ranger arc"},
    }

    def test_case_and_separator_variants_match_within_a_name(self):
        # fastq_screen (executable) satisfies fastq-screen (package), and
        # FastQ Screen satisfies it too. Separators inside a tool name are
        # flexible; separate words are not spliced (see the negative test).
        for text in ("fastq_screen --conf panel.conf",
                     "sequencing: FastQ Screen"):
            self.assertEqual(
                run_eval.missing_required_tools(text, ["fastq-screen"]), []
            )
        self.assertEqual(
            run_eval.missing_required_tools("bismark_genome_preparation", ["bismark"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("bwa-mem alignment", ["bwa"]),
            [],
        )

    def test_boundaries_do_not_splice_separate_words(self):
        # Regression: dropping every non-alphanumeric let "fast processing"
        # satisfy fastp and "first array" satisfy star, so a workflow that
        # never named the tool passed fidelity.
        self.assertEqual(
            run_eval.missing_required_tools("fast processing pipeline", ["fastp"]),
            ["fastp"],
        )
        self.assertEqual(
            run_eval.missing_required_tools("first array of values", ["star"]),
            ["star"],
        )
        self.assertEqual(
            run_eval.missing_required_tools("the start of the run", ["star"]),
            ["star"],
        )

    def test_every_documented_alias_is_accepted(self):
        cases = [
            ("subread align", "featurecounts"),
            ("bamCoverage -b x.bam", "deeptools"),
            ("ktImportTaxonomy -t 5", "krona"),
            ("library(spacexr)", "rctd"),
            ("strelka --tumor", "strelka2"),
            ("configureStrelkaSomaticWorkflow.py --tumor t.bam", "strelka2"),
            ("configManta.py --normal n.bam", "manta"),
            ("sniffles --input aln.bam", "sniffles2"),
            ("STARsolo --soloType CB_UMI_Simple", "star"),
            ("HUMAnN3 --input demo", "humann"),
            ("MetaPhlAn4 profile", "metaphlan"),
            ("Space Ranger count --id=visium", "spaceranger"),
            ("Cell Ranger ARC count", "cellranger-arc"),
        ]
        for text, requirement in cases:
            self.assertEqual(
                run_eval.missing_required_tools(text, [requirement]), [],
                f"{text!r} should satisfy {requirement!r}",
            )

    def test_alias_registry_is_closed_and_documented(self):
        registry = {key: set(value) for key, value in run_eval.TOOL_ALIASES.items()}
        self.assertEqual(registry, self.EXPECTED_ALIASES)
        readme = " ".join(
            (run_eval.HERE / "README.md").read_text().split()
        ).lower()
        for canonical, aliases in self.EXPECTED_ALIASES.items():
            self.assertIn(canonical, readme)
            for alias in aliases:
                self.assertIn(alias, readme)

    def test_alternates_or_into_one_requirement(self):
        self.assertEqual(
            run_eval.missing_required_tools("gatk MarkDuplicates", ["picard|gatk"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("picard MarkDuplicates", ["picard|gatk"]),
            [],
        )

    def test_missing_tool_is_still_reported(self):
        self.assertEqual(
            run_eval.missing_required_tools("fastp --in1 a.fq", ["fastp", "multiqc"]),
            ["multiqc"],
        )


class CellPlanTests(unittest.TestCase):
    INTENTS = [{"id": "i1"}, {"id": "i2"}]

    def test_serial_plan_matches_the_historical_order(self):
        cells = run_eval.planned_cells(
            ["m"], ["a", "b"], self.INTENTS, 2, order="serial"
        )
        self.assertEqual(
            [(v, i["id"], s) for _m, v, i, s in cells],
            [
                ("a", "i1", 1), ("a", "i1", 2),
                ("a", "i2", 1), ("a", "i2", 2),
                ("b", "i1", 1), ("b", "i1", 2),
                ("b", "i2", 1), ("b", "i2", 2),
            ],
        )

    def test_interleaved_plan_keeps_arms_adjacent_per_intent_seed(self):
        cells = run_eval.planned_cells(
            ["m"], ["a", "b"], self.INTENTS, 2, order="interleaved"
        )
        self.assertEqual(
            [(v, i["id"], s) for _m, v, i, s in cells],
            [
                ("a", "i1", 1), ("b", "i1", 1),
                ("a", "i1", 2), ("b", "i1", 2),
                ("a", "i2", 1), ("b", "i2", 1),
                ("a", "i2", 2), ("b", "i2", 2),
            ],
        )

    def test_plan_digest_is_stable_and_order_sensitive(self):
        serial = run_eval.planned_cells(["m"], ["a", "b"], self.INTENTS, 1)
        interleaved = run_eval.planned_cells(
            ["m"], ["a", "b"], self.INTENTS, 1, order="interleaved"
        )
        self.assertEqual(
            run_eval.cell_plan_digest(serial), run_eval.cell_plan_digest(serial)
        )
        self.assertNotEqual(
            run_eval.cell_plan_digest(serial),
            run_eval.cell_plan_digest(interleaved),
        )
        self.assertTrue(run_eval.cell_plan_digest(serial).startswith("sha256:"))

    def test_unknown_order_fails_closed(self):
        with self.assertRaisesRegex(ValueError, "unknown run order"):
            run_eval.planned_cells(["m"], ["a"], self.INTENTS, 1, order="random")


if __name__ == "__main__":
    unittest.main()
