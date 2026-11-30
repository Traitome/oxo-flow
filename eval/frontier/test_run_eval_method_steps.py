"""Provider-free tests for the v3 method-contract judge layer (L4 of #1445).

Layer (d) = gates ∧ fidelity ∧ method guard ∧ every declared
`method_steps` entry has at least one of its `any_of` spellings named in
the artifact. The matching reuses the fidelity matcher (boundary-aware,
case/separator-flexible), so these tests also pin that the two layers
cannot drift apart.

Synthetic payloads only: no provider call, no engine binary, and the
frozen v1/v2 fixtures are not rewritten. The tests that matter most are
the cumulative-layer ones — a cell that passes (c) but misses a declared
step must fail (d), and a v2 spec must keep layer (d) equal to layer (c).
"""

import contextlib
import io
import json
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

import run_eval

GATES = {gate: {"pass": True} for gate in ("validate", "dry-run", "lint")}
FAILED_GATES = {"validate": {"pass": False}}

# The audited v3 fixture's `requires` union (independent v3 intent audit
# §4.D1/C3), derived read-only from intents-v3.json at the audited SHA-256
# b46218fd3b4e8320cce28e2c50b0b2657a8f86a6f303aeeb8745e5079a9b81d5 and
# re-verified unchanged (61 names, 33 unique recipes) against the author's
# in-progress edits. The fixture is owned by the v3 authoring task and is
# not part of this branch; pinning the derived union here keeps the
# canonical registry honest until the v3 contract test reads the fixture
# directly (audit D4).
V3_REQUIRED_TOOLS = frozenset({
    "amrfinder", "batchelor", "baysor", "bbduk", "bcftools", "bedtools",
    "bowtie", "bowtie2", "busco", "bwa", "bwameth", "cellranger",
    "centrifuge", "checkm", "chopper", "deeptools", "deepvariant",
    "diffbind", "fastp", "fastqc", "freebayes", "gatk", "genrich",
    "glimpse2", "hifiasm", "juicer", "kallisto", "macs3", "maxbin2",
    "megahit", "methyldackel", "methylkit", "minimap2", "mirdeep2",
    "mothur", "multiqc", "nanostat",
    "pbsv", "purge_dups", "quast", "rmats", "rsem", "samtools", "scanpy",
    "scater", "scdblfinder", "scran", "shapeit5", "sicer2", "sortmerna",
    "squidpy", "star", "star-fusion", "tobias", "trim-galore",
    "trimmomatic", "unicycler", "varscan", "vep", "vsearch", "whatshap",
})

# The frozen v2 fixture (owned by this branch) is the source of the v2
# canonical union; the registry test never retypes those spellings.
V2_FIXTURE = Path(__file__).resolve().parent / "intents-v2.json"


def _fixture_requires_union(path):
    """Every `|` alternative of every intent's `requires`, lowercased."""
    payload = json.loads(path.read_text())
    return frozenset(
        part.strip().lower()
        for row in payload["intents"]
        for group in row.get("requires", [])
        for part in group.split("|")
        if part.strip()
    )


def _step(step_id="trim-adapters", any_of=None,
          description="trim sequencing adapters",
          reason="reads carry adapter contamination"):
    return {
        "id": step_id,
        "description": description,
        "any_of": any_of if any_of is not None else ["trim galore", "cutadapt"],
        "reason": reason,
    }


def _payload(steps=None):
    row = {
        "id": "qc-fastqc", "tier": "easy", "domain": "qc",
        "intent": "quality control with fastqc after adapter trimming",
        "requires": ["fastqc"],
    }
    if steps is not None:
        row["method_steps"] = steps
    return {"intents": [row]}


def _vague_payload(steps=None):
    row = {
        "id": "qc-vague", "tier": "easy", "domain": "qc", "vague": True,
        "intent": "do something useful", "requires": [],
    }
    if steps is not None:
        row["method_steps"] = steps
    return {"intents": [row]}


def _v2_run(intent_id, tier, *, gates=True, fidelity=True, guard=True,
            vague=False):
    success = gates and fidelity and guard
    return {
        "intent_id": intent_id, "tier": tier, "vague": vague,
        "model": "m", "variant": "syntax-only", "generated": True,
        "input_tokens": 1, "output_tokens": 1, "est_cost_usd": 0.0,
        "wall_s": 1.0,
        "gates": {gate: {"pass": gates}
                  for gate in ("validate", "dry-run", "lint")},
        "all_gates_pass": gates,
        "fidelity_pass": fidelity,
        "method_guard_pass": guard,
        "method_forbidden": [],
        "forbids": [],
        "success": success,
        "missing_required_tools": [],
        "error": None,
    }


def _v3_run(intent_id, tier, *, steps, steps_pass, gates=True,
            fidelity=True, guard=True, vague=False):
    """A v3 row in the shape run_eval.main writes for a method-step fixture."""
    success = gates and fidelity and guard and steps_pass
    return {
        "intent_id": intent_id, "tier": tier, "vague": vague,
        "model": "m", "variant": "syntax-only", "generated": True,
        "input_tokens": 1, "output_tokens": 1, "est_cost_usd": 0.0,
        "wall_s": 1.0,
        "gates": {gate: {"pass": gates}
                  for gate in ("validate", "dry-run", "lint")},
        "all_gates_pass": gates,
        "fidelity_pass": fidelity,
        "method_guard_pass": guard,
        "method_forbidden": [],
        "forbids": [],
        "method_steps": steps,
        "method_steps_pass": steps_pass,
        "method_steps_missing": [] if steps_pass else [s["id"] for s in steps],
        "success": success,
        "missing_required_tools": [],
        "error": None,
    }


class MethodStepValidationTests(unittest.TestCase):
    """The v3 `method_steps` schema is enforced; v2 payloads still load."""

    def test_accepts_a_well_formed_method_steps_list(self):
        steps = [_step(), _step("fastqc", ["fastqc"])]
        rows = run_eval.validate_intents_payload(_payload(steps))
        self.assertEqual(rows[0]["method_steps"], steps)

    def test_accepts_a_step_id_reused_across_intents(self):
        # Uniqueness is scoped to the intent, not the fixture.
        payload = {
            "intents": [
                {"id": "one", "tier": "easy", "domain": "qc",
                 "intent": "qc with fastqc", "requires": ["fastqc"],
                 "method_steps": [_step()]},
                {"id": "two", "tier": "easy", "domain": "qc",
                 "intent": "trimming with cutadapt", "requires": ["cutadapt"],
                 "method_steps": [_step()]},
            ]
        }
        self.assertEqual(len(run_eval.validate_intents_payload(payload)), 2)

    def test_accepts_a_v2_payload_without_method_steps(self):
        rows = run_eval.validate_intents_payload(_payload())
        self.assertNotIn("method_steps", rows[0])

    def test_rejects_a_non_list_method_steps(self):
        with self.assertRaisesRegex(ValueError, "'method_steps' must be a list"):
            run_eval.validate_intents_payload(_payload("trim galore"))

    def test_rejects_a_non_object_step(self):
        with self.assertRaisesRegex(ValueError, "must be a JSON object"):
            run_eval.validate_intents_payload(_payload([["trim galore"]]))

    def test_rejects_an_empty_step_id(self):
        with self.assertRaisesRegex(ValueError, "missing or empty id"):
            run_eval.validate_intents_payload(_payload([_step("")]))

    def test_rejects_a_duplicate_step_id_within_one_intent(self):
        with self.assertRaisesRegex(ValueError, "duplicate step id"):
            run_eval.validate_intents_payload(
                _payload([_step(), _step(any_of=["fastqc"])])
            )

    def test_rejects_an_empty_description(self):
        with self.assertRaisesRegex(ValueError, "missing or empty description"):
            run_eval.validate_intents_payload(_payload([_step(description="")]))

    def test_rejects_an_empty_reason(self):
        with self.assertRaisesRegex(ValueError, "missing or empty reason"):
            run_eval.validate_intents_payload(_payload([_step(reason="  ")]))

    def test_rejects_an_empty_any_of(self):
        with self.assertRaisesRegex(ValueError,
                                    "'any_of' must be a non-empty list"):
            run_eval.validate_intents_payload(_payload([_step(any_of=[])]))

    def test_rejects_a_non_list_any_of(self):
        with self.assertRaisesRegex(ValueError,
                                    "'any_of' must be a non-empty list"):
            run_eval.validate_intents_payload(
                _payload([_step(any_of="trim galore")])
            )

    def test_rejects_method_steps_on_a_vague_intent(self):
        # A vague cell has no assay to judge, so a non-empty step list is a
        # fixture error — the same contract as non-empty requires/forbids.
        with self.assertRaisesRegex(ValueError, "empty method_steps list"):
            run_eval.validate_intents_payload(_vague_payload([_step()]))

    def test_accepts_an_empty_method_steps_list_on_a_vague_intent(self):
        rows = run_eval.validate_intents_payload(_vague_payload([]))
        self.assertEqual(rows[0]["method_steps"], [])

    def test_rejects_an_empty_any_of_entry(self):
        with self.assertRaisesRegex(ValueError, "invalid any_of entry"):
            run_eval.validate_intents_payload(_payload([_step(any_of=[""])]))


class MethodStepJudgeTests(unittest.TestCase):
    def test_layer_d_passes_when_every_step_is_named(self):
        spec = {"requires": ["fastqc"],
                "method_steps": [_step(any_of=["fastqc"]),
                                 _step("trim", ["trim galore"])]}
        judgment = run_eval.judge_workflow(
            "trim_galore --paired reads.fq\nfastqc trimmed.fq", spec, GATES
        )
        self.assertTrue(judgment["gates_fidelity_pass"])
        self.assertTrue(judgment["method_steps_pass"])
        self.assertEqual(judgment["method_steps_missing"], [])
        self.assertTrue(judgment["success"])

    def test_layer_d_fails_when_a_step_is_missing_but_layer_c_passes(self):
        # (c) = gates ∧ fidelity ∧ method guard. The declared step is the
        # only failing dimension, so the cell reaches (c) and fails (d).
        spec = {"requires": ["fastqc"],
                "method_steps": [_step("trim", ["trim galore"])]}
        judgment = run_eval.judge_workflow("fastqc reads.fq", spec, GATES)
        self.assertTrue(judgment["gates_only_pass"])
        self.assertTrue(judgment["fidelity_pass"])
        self.assertTrue(judgment["method_guard_pass"])
        self.assertTrue(judgment["gates_fidelity_pass"])
        self.assertFalse(judgment["method_steps_pass"])
        self.assertEqual(judgment["method_steps_missing"], ["trim"])
        self.assertFalse(judgment["success"])

    def test_any_of_alternatives_match_any_one(self):
        spec = {"requires": ["fastqc"],
                "method_steps": [_step(any_of=["trim galore", "cutadapt"])]}
        for text in ("cutadapt -a AGATCGGAAGAGC reads.fq",
                     "trim_galore --paired reads.fq",
                     "Trim Galore! --paired reads.fq"):
            judgment = run_eval.judge_workflow(text, spec, GATES)
            self.assertTrue(judgment["method_steps_pass"], text)
        judgment = run_eval.judge_workflow("fastqc reads.fq", spec, GATES)
        self.assertEqual(judgment["method_steps_missing"], ["trim-adapters"])

    def test_step_matching_is_boundary_aware(self):
        # The fidelity regression cases: separate alphanumeric tokens are
        # never spliced, and a shorter name does not match inside a longer
        # token. The step layer must inherit exactly this behavior.
        step = {"id": "s", "description": "d", "reason": "r",
                "any_of": ["star"]}
        self.assertEqual(
            run_eval.method_steps_missing("STARsolo --soloType CB_UMI_Simple",
                                          [step]),
            ["s"],
        )
        step = {"id": "s", "description": "d", "reason": "r",
                "any_of": ["fastp"]}
        self.assertEqual(
            run_eval.method_steps_missing("fast processing pipeline", [step]),
            ["s"],
        )
        # Inside one name, separators stay flexible (the positive control).
        step = {"id": "s", "description": "d", "reason": "r",
                "any_of": ["bismark"]}
        self.assertEqual(
            run_eval.method_steps_missing("bismark_genome_preparation", [step]),
            [],
        )

    def test_missing_steps_are_reported_in_declaration_order(self):
        # Ids deliberately NOT in alphabetical order: a sort() would flip
        # `["zeta", "alpha"]` to `["alpha", "zeta"]`.
        steps = [_step("zeta", ["gamma tool"]), _step("alpha", ["delta tool"])]
        self.assertEqual(
            run_eval.method_steps_missing("nothing relevant here", steps),
            ["zeta", "alpha"],
        )

    def test_text_presence_residual_comment_or_echo_satisfies_a_step(self):
        # Documented proxy limit (same as the fidelity/guard layers): a
        # comment or an echo that names the step's keyword passes. The judge
        # certifies named-step presence, not execution.
        spec = {"requires": ["fastqc"],
                "method_steps": [_step("trim", ["trim galore"])]}
        judgment = run_eval.judge_workflow(
            "# trim galore is expected to run upstream\necho fastqc\n"
            "shell = \"echo done\"",
            spec, GATES,
        )
        self.assertTrue(judgment["method_steps_pass"])
        self.assertTrue(judgment["success"])

    def test_v2_spec_keeps_layer_d_equal_to_layer_c_and_the_old_keys(self):
        spec = {"requires": ["fastqc"], "forbids": ["bwa"]}
        judgment = run_eval.judge_workflow("fastqc reads.fq", spec, GATES)
        self.assertEqual(
            judgment,
            {
                "gates_only_pass": True,
                "fidelity_pass": True,
                "method_guard_pass": True,
                "gates_fidelity_pass": True,
                "success": True,
                "missing_required_tools": [],
                "method_forbidden": [],
                # Layer (d) is vacuous without declared steps, so it equals
                # layer (c): additive keys, unchanged v2 verdicts.
                "method_steps_pass": True,
                "method_steps_missing": [],
            },
        )
        # A v2 guard failure keeps failing (c) and therefore (d).
        guarded = run_eval.judge_workflow(
            "fastqc reads.fq plus bwa mem", spec, GATES
        )
        self.assertFalse(guarded["success"])
        self.assertTrue(guarded["method_steps_pass"])

    def test_v3_success_is_cumulative_over_gates(self):
        spec = {"requires": ["fastqc"],
                "method_steps": [_step(any_of=["fastqc"])]}
        judgment = run_eval.judge_workflow("fastqc reads.fq", spec,
                                           FAILED_GATES)
        self.assertTrue(judgment["method_steps_pass"])
        self.assertFalse(judgment["gates_fidelity_pass"])
        self.assertFalse(judgment["success"])


class V3AliasAndCanonicalTests(unittest.TestCase):
    """Independent v3 intent audit §4.C8 / §4.D1-D2.

    Four documented spelling aliases and the canonical `requires` union.
    Each alias has a positive control (the canonical spelling and every
    documented alternative satisfy the entry) and a negative control (the
    plain `bwa` aligner or a superstring token does not).
    """

    def test_the_canonical_registry_is_exactly_the_v2_plus_v3_union(self):
        # Both directions: every v2 and v3 name is canonical, and no
        # invented name is admitted. The frozen v2 fixture supplies its
        # union, so a dropped or extra canonical name fails here.
        v2_union = _fixture_requires_union(V2_FIXTURE)
        self.assertEqual(len(V3_REQUIRED_TOOLS), 61)
        self.assertEqual(
            run_eval.CANONICAL_REQUIRED_TOOLS, v2_union | V3_REQUIRED_TOOLS
        )
        self.assertEqual(len(run_eval.CANONICAL_REQUIRED_TOOLS), 99)

    def test_correct_spellings_satisfy_each_alias(self):
        cases = {
            "bwameth": ("bwameth", "bwameth.py --reference genome.fa",
                        "bwa-meth --reference genome.fa",
                        "bwa meth --reference genome.fa",
                        "bwa_meth.py --reference genome.fa"),
            "cellranger": ("cellranger count", "Cell Ranger count",
                           "cell_ranger count"),
            "sicer2": ("sicer2 -w 200 -g 600", "sicer -w 200 -g 600",
                       "SICER -w 200 -g 600"),
            "maxbin2": ("maxbin2 -contig contigs.fa",
                        "run_MaxBin.pl -contig contigs.fa",
                        "run_maxbin -contig contigs.fa",
                        "run-maxbin -contig contigs.fa"),
        }
        for requirement, texts in cases.items():
            for text in texts:
                self.assertEqual(
                    run_eval.missing_required_tools(text, [requirement]), [],
                    f"{text!r} should satisfy {requirement!r}",
                )

    def test_wrong_or_compound_tokens_do_not_satisfy_an_alias(self):
        cases = (
            # The plain BWA aligner is NOT the bisulfite-aware package.
            ("bwameth", "bwa mem ref.fa reads.fq"),
            ("bwameth", "bwa index ref.fa"),
            ("bwameth", "bwamethx --reference genome.fa"),
            ("cellranger", "cellarc count"),
            ("cellranger", "cellrangerx count"),
            # The multiome ARC product is not the scRNA-seq Cell Ranger.
            ("cellranger", "cellranger-arc count --id=multiome"),
            ("cellranger", "Cell Ranger ARC count --id=multiome"),
            ("sicer2", "sicerx -w 200"),
            ("sicer2", "sicer2x -w 200"),
            ("maxbin2", "run_maxbinx -contig contigs.fa"),
            ("maxbin2", "maxbin3 -contig contigs.fa"),
        )
        for requirement, text in cases:
            self.assertEqual(
                run_eval.missing_required_tools(text, [requirement]),
                [requirement],
                f"{text!r} must not satisfy {requirement!r}",
            )

    def test_cellranger_arc_requirement_still_accepts_the_arc_product(self):
        # The documented exclusion is one-directional: the ARC tool keeps
        # its own canonical requirement and is not satisfied by plain
        # Cell Ranger.
        for text in ("cellranger-arc count --id=multiome",
                     "Cell Ranger ARC count --id=multiome"):
            self.assertEqual(
                run_eval.missing_required_tools(text, ["cellranger-arc"]), [],
                text,
            )
        self.assertEqual(
            run_eval.missing_required_tools("cellranger count", ["cellranger"]),
            [],
        )
        self.assertEqual(
            run_eval.missing_required_tools("cellranger count",
                                            ["cellranger-arc"]),
            ["cellranger-arc"],
        )

    def test_bwa_guard_keeps_the_bwameth_compound_exception(self):
        # The documented bisulfite spellings are not the `bwa` aligner; a
        # real bwa use (alone or beside bwa-meth) still trips the guard.
        for text in ("bwameth", "bwameth.py --reference genome.fa",
                     "bwa-meth", "bwa meth", "bwa_meth.py"):
            self.assertEqual(
                run_eval.forbidden_methods_present(text, ["bwa"]), [], text
            )
        self.assertEqual(
            run_eval.forbidden_methods_present("bwa mem ref.fa", ["bwa"]),
            ["bwa"],
        )
        self.assertEqual(
            run_eval.forbidden_methods_present(
                "bwa-meth --reference genome.fa\nbwa mem ref.fa", ["bwa"]
            ),
            ["bwa"],
        )

    def test_aliases_canonicalize_to_the_v3_tool(self):
        cases = (
            ("bwa-meth", "bwameth"),
            ("cell ranger", "cellranger"),
            ("sicer", "sicer2"),
            ("run_maxbin", "maxbin2"),
            ("run_maxbin.pl", "maxbin2"),
        )
        for spelling, canonical in cases:
            self.assertEqual(
                run_eval.requirement_group_key(spelling), canonical, spelling
            )


class JudgeMetadataTests(unittest.TestCase):
    def test_v3_metadata_declares_layer_d_and_the_step_scope(self):
        rows = [
            {"id": "a", "method_steps": [_step()], "forbids": ["bwa"]},
            {"id": "b", "requires": ["fastqc"]},
            {"id": "c", "method_steps": []},
        ]
        metadata = run_eval.judge_metadata(rows)
        self.assertEqual(metadata["version"], "v3")
        self.assertEqual(
            metadata["layers"],
            ["gates_only", "gates_fidelity", "gates_fidelity_method_guard",
             "gates_fidelity_method_steps_method_guard"],
        )
        self.assertEqual(metadata["primary_layer"],
                         "gates_fidelity_method_steps_method_guard")
        self.assertEqual(metadata["method_guard"], {"a": ["bwa"]})
        self.assertEqual(metadata["method_steps"], {"a": ["trim-adapters"]})

    def test_v2_metadata_is_unchanged(self):
        rows = [
            {"id": "wgbs-bismark", "forbids": ["bwa"]},
            {"id": "qc-fastqc", "requires": ["fastqc"]},
        ]
        self.assertEqual(
            run_eval.judge_metadata(rows),
            {
                "version": "v2",
                "layers": ["gates_only", "gates_fidelity",
                           "gates_fidelity_method_guard"],
                "primary_layer": "gates_fidelity_method_guard",
                "method_guard": {"wgbs-bismark": ["bwa"]},
            },
        )

    def test_the_fixture_level_flag_controls_the_version(self):
        # main() bases the judge version on the loaded fixture, so a filtered
        # v3 campaign still declares v3 even when no surviving row carries a
        # step.
        metadata = run_eval.judge_metadata(
            [{"id": "b", "requires": ["fastqc"]}],
            method_steps_declared=True,
        )
        self.assertEqual(metadata["version"], "v3")
        self.assertEqual(metadata["method_steps"], {})


class AggregateReportMethodStepsTests(unittest.TestCase):
    def _report(self, runs):
        return run_eval.aggregate_report(
            runs, profile="compact", stamp="test", binary="oxo-flow"
        )

    def test_v3_report_shows_the_four_layers_and_isolates_step_blocks(self):
        runs = [
            # Reaches (c), fails only the declared step.
            _v3_run("qc-fastqc", "easy",
                    steps=[_step("trim", ["trim galore"])], steps_pass=False),
            # Passes every layer.
            _v3_run("rnaseq-star", "easy",
                    steps=[_step("align", ["star"])], steps_pass=True),
            # v3 fixture row whose intent declares no step: (d) equals (c).
            _v3_run("qc-vague", "easy", steps=[], steps_pass=True, vague=True),
        ]
        report = self._report(runs)
        self.assertIn("the primary outcome is layer (d)", report)
        self.assertIn("Layer (d) certifies", report)
        self.assertIn("proxy, not execution or scientific proof", report)
        self.assertIn("success (gates ∧ fidelity ∧ method steps ∧ "
                      "method guard)", report)
        # (a)/(b) over the two specified rows, (c) = gates ∧ fidelity ∧
        # guard, (d) = (c) ∧ steps.
        self.assertIn("(a) gates only 2/2", report)
        self.assertIn("(b) gates + fidelity 2/2", report)
        self.assertIn("(c) gates + fidelity + method guard 2/2", report)
        self.assertIn("(d) gates + fidelity + method steps + method guard 1/2",
                      report)
        self.assertIn(
            "method steps: 2/3 pass; 1/3 cell(s) reach layer (c) and fail "
            "only the method steps", report,
        )
        self.assertIn("missing-steps:trim", report)
        self.assertIn("| qc-fastqc | easy | ✅ | ✅ | — | ❌ |", report)
        self.assertIn("| rnaseq-star | easy | ✅ | ✅ | — | ✅ |", report)
        self.assertIn("| qc-vague | easy | ✅ | ✅ | — | — |", report)
        # Tier success uses layer (d): the step-blocked specified cell fails.
        self.assertIn("| easy | 1/2 | 2 |", report)

    def test_v3_report_counts_guard_and_step_failures_separately(self):
        runs = [
            # Fails the guard AND a step: it never reaches (c), so it is not
            # a step-only block. The guard is evaluated before the steps, so
            # the v3 wording must say the steps were not evaluated.
            _v3_run("wgbs-bismark", "hard",
                    steps=[_step("bisulfite", ["bismark"])], steps_pass=False,
                    guard=False),
        ]
        report = self._report(runs)
        self.assertIn("(c) gates + fidelity + method guard 0/1", report)
        self.assertIn("(d) gates + fidelity + method steps + method guard 0/1",
                      report)
        self.assertIn("1/1 cell(s) reach layer (b) and fail the guard "
                      "(steps not evaluated)", report)
        self.assertNotIn("fail only the guard", report)
        self.assertIn("0/1 cell(s) reach layer (c) and fail only the method "
                      "steps", report)

    def test_v2_report_has_no_layer_d(self):
        runs = [
            _v2_run("qc-fastqc", "easy"),
            _v2_run("rnaseq-star", "easy"),
        ]
        report = self._report(runs)
        self.assertNotIn("(d)", report)
        self.assertNotIn("method steps", report)
        # Pin the v2 success label and tier header: a mutant that drops the
        # guard from the label (e.g. "gates ∧ fidelity") must fail here.
        self.assertIn("**success (gates ∧ fidelity ∧ method guard) 2/2**",
                      report)
        self.assertIn(
            "| tier (specified only) | success (gates ∧ fidelity ∧ "
            "method guard) | runs |", report,
        )
        self.assertIn("(c) gates + fidelity + method guard 2/2", report)
        self.assertIn("the primary outcome is layer (c)", report)
        self.assertIn("| intent | tier | gates | fidelity | method guard | "
                      "tok in | tok out | wall s | note |", report)

    def test_legacy_v2_rows_still_use_the_two_layer_note(self):
        legacy = _v2_run("qc-fastqc", "easy")
        for key in ("method_guard_pass", "forbids"):
            del legacy[key]
        report = self._report([legacy])
        self.assertIn("Legacy rows carry no explicit method-guard verdict",
                      report)
        self.assertNotIn("(d)", report)


class CampaignJudgeVersionTests(unittest.TestCase):
    """The judge version is a property of the LOADED fixture, pre-filter."""

    def _run_campaign(self, payload, keep):
        """Run main() over a synthetic fixture with every provider/engine
        interaction mocked; return (results.json payload, report.md text)."""

        def fake_generation(variant, intent, model, run_dir, creds, binary,
                            args):
            (run_dir / "workflow.oxoflow").write_text(
                "fastqc reads.fq\ncutadapt -a AGATCGGAAGAGC"
            )
            return {
                "generated": True, "input_tokens": 1, "output_tokens": 1,
                "tool_calls": None, "rounds": None, "error": None,
                "provider": "openai", "protocol": "engine",
                "requested_model": model, "reported_model": None,
                "generation_path": "engine", "generation_command": None,
                "contract_feedback": None, "wall_s": 0.0,
            }

        gates = {gate: {"exit": 0, "pass": True}
                 for gate in ("validate", "dry-run", "lint")}
        creds = {
            "provider": "openai", "api_key": "key",
            "api_url": "http://localhost/v1", "model": "m",
        }
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            fixture = root / "intents-v3-synthetic.json"
            fixture.write_text(json.dumps(payload))
            out_dir = root / "results"
            argv = [
                "run_eval.py", "--intents", str(fixture), "--filter", keep,
                "--variants", "syntax-only", "--models", "m",
                "--binary", sys.executable, "--out", str(out_dir),
                "--sleep", "0",
            ]
            with mock.patch.object(sys, "argv", argv), \
                    mock.patch.object(run_eval, "load_credentials",
                                      return_value=creds), \
                    mock.patch.object(run_eval, "run_generation",
                                      side_effect=fake_generation), \
                    mock.patch.object(run_eval, "run_gates",
                                      return_value=gates), \
                    contextlib.redirect_stdout(io.StringIO()):
                run_eval.main()
            return (json.loads((out_dir / "results.json").read_text()),
                    (out_dir / "report.md").read_text())

    def _payload(self):
        return {
            "intents": [
                {"id": "with-step", "tier": "easy", "domain": "qc",
                 "intent": "qc with fastqc and trimming",
                 "requires": ["fastqc"], "method_steps": [_step()]},
                {"id": "no-step", "tier": "easy", "domain": "qc",
                 "intent": "qc with cutadapt",
                 "requires": ["cutadapt"]},
            ]
        }

    def test_filtered_v3_campaign_still_declares_judge_v3(self):
        # Filtering to the step-less intent must NOT downgrade the judge:
        # the version is derived from the loaded fixture before --filter.
        campaign, report = self._run_campaign(self._payload(), keep="no-step")
        self.assertEqual([r["intent_id"] for r in campaign["runs"]],
                         ["no-step"])
        self.assertEqual(campaign["judge"]["version"], "v3")
        self.assertEqual(campaign["judge"]["primary_layer"],
                         "gates_fidelity_method_steps_method_guard")
        self.assertEqual(len(campaign["judge"]["layers"]), 4)
        # The surviving row carries the campaign-level (d) bookkeeping even
        # though its own intent declares no step (layer (d) == layer (c)).
        row = campaign["runs"][0]
        self.assertEqual(row["method_steps"], [])
        self.assertTrue(row["method_steps_pass"])
        self.assertEqual(row["method_steps_missing"], [])
        self.assertTrue(row["success"])
        self.assertIn("the primary outcome is layer (d)", report)

    def test_v2_fixture_campaign_omits_layer_d_bookkeeping(self):
        payload = {"intents": [{
            "id": "qc", "tier": "easy", "domain": "qc",
            "intent": "qc with fastqc", "requires": ["fastqc"],
        }]}
        campaign, report = self._run_campaign(payload, keep="qc")
        self.assertEqual(campaign["judge"]["version"], "v2")
        self.assertIn("the primary outcome is layer (c)", report)
        row = campaign["runs"][0]
        self.assertNotIn("method_steps", row)
        self.assertNotIn("method_steps_pass", row)
        self.assertNotIn("method_steps_missing", row)


if __name__ == "__main__":
    unittest.main()
