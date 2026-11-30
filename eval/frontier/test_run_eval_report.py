"""Reporting and fidelity contracts for the frontier harness (intent v2).

Provider-free: every function under test is pure. These tests pin the
vague-cell reporting contract in `run_eval.aggregate_report`, the
spelling-tolerant fidelity check, and the deterministic cell planner used
by the interleaved run order.
"""

import re
import unittest

import run_eval

# A README alias entry: a chain of backticked spellings separated by `/`,
# e.g. `cellranger`/`Cell Ranger`. Whitespace around the separator is
# tolerated so a wrapped line cannot silently hide an entry.
_ALIAS_CHAIN = re.compile(r"`([^`]+)`(?:\s*/\s*`([^`]+)`)+")


def _readme_alias_entries():
    """Map each README alias chain's first spelling to all its spellings."""
    readme = " ".join(
        (run_eval.HERE / "README.md").read_text().split()
    ).lower()
    entries: dict[str, set[str]] = {}
    for match in _ALIAS_CHAIN.finditer(readme):
        segments = [
            segment.strip().strip("`")
            for segment in re.split(r"`\s*/\s*`", match.group(0))
        ]
        entries.setdefault(segments[0], set()).update(segments)
    return entries


def _run(intent_id, tier, *, vague=False, success=None, gates=None,
         fidelity=None, guard=True, forbids=None, forbidden=None):
    if gates is None:
        gates = success if success is not None else True
    if fidelity is None:
        fidelity = success if success is not None else True
    if success is None:
        success = gates and fidelity and guard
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
            "validate": {"pass": gates},
            "dry-run": {"pass": gates},
            "lint": {"pass": gates},
        },
        "all_gates_pass": gates,
        "fidelity_pass": fidelity,
        "method_guard_pass": guard,
        "method_forbidden": forbidden or [],
        "forbids": forbids or [],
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
        # v3 spellings (independent v3 intent audit §4.C8 / §4.D2).
        "bwameth": {"bwa-meth"},
        "cellranger": {"cell ranger"},
        "sicer2": {"sicer"},
        "maxbin2": {"run_maxbin", "run_maxbin.pl"},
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
        entries = _readme_alias_entries()
        for canonical, aliases in self.EXPECTED_ALIASES.items():
            # Per-entry, not a raw substring: the `cellranger` entry cannot
            # be satisfied by the separate `cellranger-arc` chain, so
            # deleting an explicit entry fails this test.
            self.assertIn(canonical, entries,
                          f"README has no alias entry for {canonical!r}")
            documented = entries[canonical]
            for alias in aliases:
                self.assertTrue(
                    any(alias in segment for segment in documented),
                    f"{alias!r} is not documented under the {canonical!r} "
                    f"README entry: {sorted(documented)}",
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


class MethodGuardTests(unittest.TestCase):
    """The narrow, boundary-aware `forbids` guard (L3b of #1445)."""

    def test_forbidden_tool_matches_whole_tokens_and_separator_variants(self):
        for text in ("bwa mem ref.fa r1.fq r2.fq",
                     "bwa index ref.fa",
                     "bwa-mem2 mem ref.fa",
                     "BWA-MEM alignment",
                     "bwa_mem alignment"):
            self.assertEqual(
                run_eval.forbidden_methods_present(text, ["bwa"]), ["bwa"],
                text,
            )

    def test_guard_does_not_splice_a_longer_legitimate_tool_name(self):
        # `bwameth` is a bisulfite-aware aligner and a legitimate alternative;
        # splicing `bwa` out of it would over-constrain the corpus.
        self.assertEqual(
            run_eval.forbidden_methods_present(
                "bwameth.py --reference genome.fa reads.fq", ["bwa"]
            ),
            [],
        )
        self.assertEqual(
            run_eval.forbidden_methods_present("bt2 index", ["bowtie2"]), []
        )

    def test_guard_allows_the_documented_bwa_meth_package_spelling(self):
        # `bwa-meth` is the conda package name of the legitimate bisulfite
        # aligner whose executable is `bwameth.py`. It is a documented
        # compound exception, not the BWA aligner.
        for text in (
            "bwa-meth",
            "bwa meth",
            "bwa_meth",
            "bioconda::bwa-meth=0.2.7",
            "bwa-meth.py --reference genome.fa",
        ):
            self.assertEqual(
                run_eval.forbidden_methods_present(text, ["bwa"]), [], text
            )
        # The exception is narrow: another real BWA use in the same artifact
        # (or a longer non-excepted token) still fails the guard.
        self.assertEqual(
            run_eval.forbidden_methods_present(
                "bioconda::bwa-meth=0.2.7\nbwa mem genome.fa reads.fq", ["bwa"]
            ),
            ["bwa"],
        )
        self.assertEqual(
            run_eval.forbidden_methods_present("bwa-method", ["bwa"]), ["bwa"]
        )

    def test_forbids_expand_through_the_documented_aliases(self):
        # Fail-closed: naming any documented spelling of the forbidden tool
        # fails the cell, and an alias entry catches its canonical spelling.
        self.assertEqual(
            run_eval.forbidden_methods_present("subread-align -a genes.gtf",
                                               ["featurecounts"]),
            ["featurecounts"],
        )
        self.assertEqual(
            run_eval.forbidden_methods_present("bamCoverage -b reads.bam",
                                               ["deeptools"]),
            ["deeptools"],
        )
        self.assertEqual(
            run_eval.forbidden_methods_present("deepTools bamCoverage",
                                               ["bamcoverage"]),
            ["bamcoverage"],
        )

    def test_no_declared_forbids_is_always_a_pass(self):
        self.assertEqual(
            run_eval.forbidden_methods_present("bwa mem ref.fa", []), []
        )

    def test_guard_is_textual_presence_and_scans_comments(self):
        # Fail-closed by construction: a comment mentioning the forbidden
        # tool fails the cell. Documented in README ("Judging semantics").
        self.assertEqual(
            run_eval.forbidden_methods_present(
                "# do not use bwa here\nshell = \"echo ok\"", ["bwa"]
            ),
            ["bwa"],
        )

    def test_judge_workflow_is_cumulative(self):
        spec = {"requires": ["bismark"], "forbids": ["bwa"]}
        gates = {gate: {"pass": True} for gate in ("validate", "dry-run", "lint")}
        judgment = run_eval.judge_workflow(
            "bismark align plus bwa mem", spec, gates
        )
        self.assertTrue(judgment["gates_only_pass"])
        self.assertTrue(judgment["gates_fidelity_pass"])
        self.assertFalse(judgment["method_guard_pass"])
        self.assertFalse(judgment["success"])
        self.assertEqual(judgment["method_forbidden"], ["bwa"])

    def test_judge_metadata_records_the_declared_guard_scope(self):
        metadata = run_eval.judge_metadata([
            {"id": "wgbs-bismark", "forbids": ["bwa"]},
            {"id": "qc-fastqc", "requires": ["fastqc"]},
            {"id": "vague", "vague": True, "requires": []},
        ])
        self.assertEqual(metadata["version"], "v2")
        self.assertEqual(
            metadata["layers"],
            ["gates_only", "gates_fidelity", "gates_fidelity_method_guard"],
        )
        self.assertEqual(metadata["primary_layer"], "gates_fidelity_method_guard")
        self.assertEqual(metadata["method_guard"], {"wgbs-bismark": ["bwa"]})

    def test_judge_workflow_requires_the_gates_for_every_layer(self):
        spec = {"requires": ["fastqc"]}
        failed = {"lint": {"pass": False}}
        judgment = run_eval.judge_workflow("fastqc", spec, failed)
        self.assertFalse(judgment["gates_only_pass"])
        self.assertTrue(judgment["fidelity_pass"])  # the text check alone passes
        self.assertFalse(judgment["gates_fidelity_pass"])
        self.assertFalse(judgment["success"])


class AggregateReportDecompositionTests(unittest.TestCase):
    def test_reports_the_three_cumulative_layers_and_guard_isolation(self):
        runs = [
            _run("wgbs-bismark", "hard", guard=False, forbids=["bwa"],
                 forbidden=["bwa"]),
            _run("qc-fastqc", "easy", success=True),
        ]
        report = run_eval.aggregate_report(
            runs, profile="compact", stamp="test", binary="oxo-flow"
        )
        self.assertIn("(a) gates only 2/2", report)
        self.assertIn("(b) gates + fidelity 2/2", report)
        self.assertIn("(c) gates + fidelity + method guard 1/2", report)
        self.assertIn("Method guard: 1/2 pass; 1/2 cell(s) reach layer (b) "
                      "and fail only the guard", report)
        self.assertIn("forbidden:bwa", report)
        self.assertNotIn("| wgbs-bismark | hard | ✅ | ✅ | —", report)
        self.assertIn("| wgbs-bismark | hard | ✅ | ✅ | ❌ |", report)
        # Cells without a declaration show an explicit no-guard marker.
        self.assertIn("| qc-fastqc | easy | ✅ | ✅ | — |", report)

    def test_legacy_rows_state_that_no_method_guard_was_applied(self):
        legacy = _run("qc-fastqc", "easy", success=True)
        del legacy["method_guard_pass"]
        del legacy["forbids"]
        del legacy["method_forbidden"]
        report = run_eval.aggregate_report(
            [legacy], profile="compact", stamp="test", binary="oxo-flow"
        )
        self.assertIn("Legacy rows carry no explicit method-guard verdict", report)
        self.assertIn("judge v1: gates + fidelity", report)
        self.assertNotIn("No intent in this campaign declares", report)

    def test_new_run_without_any_declared_forbid_says_the_guard_is_a_noop(self):
        # e.g. the v1 fixture run under the new harness: the guard exists but
        # no intent declares one, so layer (c) equals layer (b) for every cell.
        runs = [_run("qc-fastqc", "easy", success=True)]
        report = run_eval.aggregate_report(
            runs, profile="compact", stamp="test", binary="oxo-flow"
        )
        self.assertIn(
            "No intent in this campaign declares a forbidden method", report
        )
        self.assertNotIn("Legacy rows carry no explicit method-guard verdict", report)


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
