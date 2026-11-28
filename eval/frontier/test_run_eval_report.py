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
    def test_separator_and_case_variants_match(self):
        # fastq_screen (executable) satisfies fastq-screen (package), and
        # Space Ranger satisfies spaceranger.
        self.assertEqual(
            run_eval.missing_required_tools("fastq_screen --conf panel.conf",
                                            ["fastq-screen"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("spaceranger count --id=visium",
                                            ["spaceranger"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("sequencing: FastQ Screen",
                                            ["fastq-screen"]),
            [],
        )

    def test_documented_aliases_match_in_both_directions(self):
        # featureCounts is the executable for the subread package.
        self.assertEqual(
            run_eval.missing_required_tools("subread FeatureCounts", ["featurecounts"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("featureCounts -a gtf", ["subread"]),
            [],
        )
        # deepTools bamCoverage and Krona ktImportTaxonomy are executables.
        self.assertEqual(
            run_eval.missing_required_tools("bamCoverage -b x.bam", ["deeptools"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("ktImportTaxonomy -t 5", ["krona"]),
            [],
        )
        # Packaged tool vs its distribution/executable name.
        self.assertEqual(
            run_eval.missing_required_tools(
                "configureStrelkaSomaticWorkflow.py --tumor t.bam", ["strelka2"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("configManta.py --normal n.bam", ["manta"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("sniffles --input aln.bam", ["sniffles2"]),
            [],
        )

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
