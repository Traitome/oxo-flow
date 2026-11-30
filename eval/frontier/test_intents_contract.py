"""Contract checks for the frontier intent fixtures (v1/v2/v3).

The intent set is the fixture the frontier benchmark scores against; the
README states its size, domain coverage, and tier split so readers can size
a campaign without opening the JSON. Those numbers are contract statements,
not commentary: they must be derived from the fixture, never hand-copied
(the audit's "reuse, never retype" invariant).

`intents.json` is the **frozen v1 fixture** used by the 2026-11-28 campaign;
its bytes and SHA-256 are historical evidence and must not change.
`intents-v2.json` is the corrected development set the 2026-11-29/30 campaign
ran on. `intents-v3.json` is the **held-out** set for the L4 multi-model
campaign; its fixture hash, the v3 judge metadata, the v3 pre-registration
note, and the held-out properties (no reused id or normalized recipe) are
pinned here. The v3 campaign is selected with `--intents`, so no harness
registry change is involved.
"""

import hashlib
import json
import unittest
from collections import Counter
from pathlib import Path

import run_eval

HERE = Path(__file__).resolve().parent
V1 = HERE / "intents.json"
V2 = HERE / "intents-v2.json"
V3 = HERE / "intents-v3.json"
README = HERE / "README.md"
PRE_REGISTRATION_V2 = (
    HERE / "GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V2_2026-11-29.md"
)
PRE_REGISTRATION_V3 = (
    HERE / "GOVERNED_CAMPAIGN_PRE_REGISTRATION_INTENTS_V3_2026-11-30.md"
)

# The v1 fixture is evidence: the 2026-11-28 pre-registration and the
# provenance manifest both pin this digest.
FROZEN_V1_SHA256 = (
    "76136532e308464bed29827e001b6d894840c5d2e7bdd8925f24361bde75bd51"
)

# V2 is frozen before the planned campaign; the pre-registration note and
# this test pin the same bytes. L3b of #1445 added the `forbids` method
# guard and re-froze the fixture before any campaign cell (pre-data).
FROZEN_V2_SHA256 = (
    "11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2"
)

# V3 is the held-out set (L4 of #1445); the fixture hash, the design note,
# and the v3 pre-registration pin these bytes.
FROZEN_V3_SHA256 = (
    "5c7d882ab1a14f857214d72859542af973b4a986241339591c39b6e0f3cda954"
)

# Every intent the independent audit flagged, by verdict.
AUDIT_VERDICTS = {
    "FLAWED": {"wgbs-bismark"},
    "AMBIGUOUS": {
        "trim-cutadapt", "scrna-starsolo", "germline-gatk",
        "somatic-tumor-normal", "variant-annotate", "amplicon-dada2",
        "metag-assembly", "metagenome-humann-pathways",
        "longread-structural-variants", "cutandtag-epigenomics",
    },
    "GATE-UNFAIR": {
        "qc-fastq-screen", "rnaseq-de-deseq2", "cnv-cnvkit", "hic-cooler",
        "gatk-cohort-joint-genotyping", "rnaseq-star-salmon-quant",
    },
    "DUPLICATE": {"chipseq-broad"},
}


def _load(path):
    return json.loads(path.read_text())


def _rows(payload):
    return payload["intents"]


def _by_id(rows):
    return {row["id"]: row for row in rows}


def _minimal_payload():
    return {
        "intents": [
            {
                "id": "one", "tier": "easy", "domain": "qc",
                "intent": "quality control with fastqc",
                "requires": ["fastqc"],
            },
            {
                "id": "two", "tier": "medium", "domain": "qc",
                "intent": "trimming with cutadapt",
                "requires": ["cutadapt"],
            },
            {
                "id": "three-vague", "tier": "easy", "domain": "qc",
                "vague": True, "intent": "do something", "requires": [],
            },
        ]
    }


class V1FixtureFreezeTests(unittest.TestCase):
    def test_v1_fixture_bytes_are_frozen(self):
        digest = hashlib.sha256(V1.read_bytes()).hexdigest()
        self.assertEqual(
            digest, FROZEN_V1_SHA256,
            "intents.json is the frozen v1 evidence fixture; do not rewrite it",
        )

    def test_v1_still_passes_shape_validation(self):
        rows = run_eval.validate_intents_payload(_load(V1))
        self.assertEqual(len(rows), 36)
        # v1 deliberately carries the chipseq duplicate; the strict recipe
        # check belongs to v2 and later.
        self.assertEqual(sum(1 for row in rows if row.get("vague")), 3)


class V2StructureTests(unittest.TestCase):
    def setUp(self):
        self.payload = _load(V2)
        self.rows = _rows(self.payload)

    def test_v2_fixture_bytes_are_frozen_and_the_execution_is_recorded(self):
        digest = hashlib.sha256(V2.read_bytes()).hexdigest()
        self.assertEqual(
            digest, FROZEN_V2_SHA256,
            "intents-v2.json is frozen for the planned campaign; a pre-data "
            "amendment must update this constant and the pre-registration note",
        )
        note = PRE_REGISTRATION_V2.read_text()
        self.assertIn(digest, note)
        self.assertIn("the v2 campaign has been executed", note.lower())
        self.assertIn("§15 records all attempts", note)
        self.assertIn("PR-05 remains pending", note)

    def test_v2_passes_shape_and_duplicate_recipe_validation(self):
        validated = run_eval.validate_intents_payload(
            self.payload, forbid_duplicate_recipes=True
        )
        self.assertEqual(len(validated), 36)

    def test_counts_tiers_domains_and_vague(self):
        self.assertEqual(self.payload["intent_set"], "v2")
        self.assertEqual(self.payload["supersedes"], "intents.json")
        self.assertEqual(len(self.rows), 36)
        self.assertEqual(len({row["domain"] for row in self.rows}), 12)
        tiers = Counter(row["tier"] for row in self.rows)
        self.assertEqual(dict(tiers), {"easy": 5, "medium": 14, "hard": 17})
        vague = [row for row in self.rows if row.get("vague")]
        self.assertEqual(
            {row["id"] for row in vague},
            {"qc-vague", "rnaseq-vague", "variant-vague"},
        )
        for row in vague:
            self.assertEqual(row["requires"], [])

    def test_ids_and_specified_recipes_are_unique(self):
        ids = [row["id"] for row in self.rows]
        self.assertEqual(len(ids), len(set(ids)))
        recipes = [
            tuple(sorted(group.lower() for group in row["requires"]))
            for row in self.rows if not row.get("vague")
        ]
        self.assertEqual(len(recipes), len(set(recipes)))

    def test_v1_and_v2_share_ids_tiers_and_domains(self):
        # A correction may rewrite the text/requires, never shift an id onto
        # another assay or tier.
        v1 = _by_id(_rows(_load(V1)))
        v2 = _by_id(self.rows)
        self.assertEqual(set(v1), set(v2))
        for intent_id in v1:
            self.assertEqual(
                (v1[intent_id]["tier"], v1[intent_id]["domain"]),
                (v2[intent_id]["tier"], v2[intent_id]["domain"]),
                intent_id,
            )


class V2AuditCorrectionTests(unittest.TestCase):
    def setUp(self):
        self.payload = _load(V2)
        self.rows = _by_id(_rows(self.payload))

    def test_every_audit_finding_is_recorded_once(self):
        corrections = self.payload["audit_corrections"]
        ids = [entry["id"] for entry in corrections]
        self.assertEqual(len(ids), len(set(ids)))
        found = Counter(entry["verdict"] for entry in corrections)
        expected = {verdict: len(want) for verdict, want in AUDIT_VERDICTS.items()}
        self.assertEqual(dict(found), expected)
        for verdict, wanted in AUDIT_VERDICTS.items():
            got = {entry["id"] for entry in corrections if entry["verdict"] == verdict}
            self.assertEqual(got, wanted, verdict)
            for intent_id in wanted:
                self.assertIn(intent_id, self.rows)
        self.assertEqual(set(ids), set().union(*AUDIT_VERDICTS.values()))

    def test_requires_are_canonical_and_named_in_the_intent_text(self):
        errors = run_eval.validate_requires_alignment(list(self.rows.values()))
        self.assertEqual(errors, [])
        for row in self.rows.values():
            if row.get("vague"):
                continue
            for group in row["requires"]:
                for alternative in group.split("|"):
                    self.assertIn(
                        alternative.strip().lower(),
                        run_eval.CANONICAL_REQUIRED_TOOLS,
                        f"{row['id']}: {alternative}",
                    )

    def test_flawed_wgbs_uses_the_bisulfite_aware_bismark_path(self):
        row = self.rows["wgbs-bismark"]
        self.assertNotIn("bwa", row["intent"].lower())
        self.assertNotIn("bwa", row["requires"])
        self.assertIn("bismark", row["requires"])
        self.assertIn("bowtie2", row["requires"])
        self.assertIn("bisulfite-aware", row["intent"])

    def test_gate_unfair_requires_match_their_text(self):
        self.assertIn("multiqc", self.rows["rnaseq-de-deseq2"]["requires"])
        self.assertIn("picard|gatk", self.rows["cnv-cnvkit"]["requires"])
        self.assertIn("pairix", self.rows["hic-cooler"]["requires"])
        self.assertIn("pairtools", self.rows["hic-cooler"]["requires"])
        self.assertEqual(
            self.rows["gatk-cohort-joint-genotyping"]["requires"], ["gatk"]
        )
        self.assertIn("featurecounts", self.rows["rnaseq-star-salmon-quant"]["requires"])
        self.assertNotIn("subread", self.rows["rnaseq-star-salmon-quant"]["requires"])

    def test_only_the_flawed_intent_declares_a_forbidden_method(self):
        # The guard is narrow by contract: only the audit's single FLAWED
        # finding (bwa-mem for bisulfite alignment) declares a forbid.
        declaring = {
            row["id"]: row["forbids"]
            for row in self.rows.values() if row.get("forbids")
        }
        self.assertEqual(declaring, {"wgbs-bismark": ["bwa"]})

    def test_forbids_are_canonical_and_disjoint_from_requires(self):
        self.assertEqual(
            run_eval.validate_forbidden_methods(list(self.rows.values())), []
        )
        for row in self.rows.values():
            if row.get("vague"):
                self.assertFalse(row.get("forbids"), row["id"])
                continue
            for entry in row.get("forbids", []):
                self.assertIn(
                    entry, run_eval.CANONICAL_REQUIRED_TOOLS, row["id"]
                )

    def test_duplicate_assay_is_differentiated(self):
        macs2 = tuple(sorted(self.rows["chipseq-macs2"]["requires"]))
        broad = tuple(sorted(self.rows["chipseq-broad"]["requires"]))
        self.assertNotEqual(macs2, broad)
        self.assertIn("broad", self.rows["chipseq-broad"]["intent"].lower())
        self.assertIn("control", self.rows["chipseq-broad"]["intent"].lower())

    def test_ambiguous_intents_gained_method_specifics(self):
        checks = {
            "trim-cutadapt": ("adapter", "18 nt", "20"),
            "scrna-starsolo": ("r2", "v3", "3m-february-2018"),
            "germline-gatk": ("baserecalibrator", "genomicsdbimport"),
            "somatic-tumor-normal": ("manta", "indel"),
            "variant-annotate": ("qual >= 30", "bcftools stats"),
            "amplicon-dada2": ("515f", "trunclen", "silva"),
            "metag-assembly": ("per-sample", "grch38"),
            "metagenome-humann-pathways": ("metaphlan",),
            "longread-structural-variants": ("ont", "map-ont", "clair3"),
            "cutandtag-epigenomics": ("spike-in", "0.01", "mm10"),
        }
        for intent_id, needles in checks.items():
            text = self.rows[intent_id]["intent"].lower()
            for needle in needles:
                self.assertIn(needle, text, f"{intent_id}: {needle}")


class IntentSelectionTests(unittest.TestCase):
    def test_v2_is_the_default_and_v1_stays_selectable(self):
        self.assertEqual(run_eval.DEFAULT_INTENT_VERSION, "v2")
        self.assertEqual(run_eval.INTENT_SETS["v1"].name, "intents.json")
        self.assertEqual(run_eval.INTENT_SETS["v2"].name, "intents-v2.json")
        self.assertTrue(run_eval.INTENT_SETS["v2"].is_file())

    def test_readme_counts_are_derived_from_v2(self):
        rows = _rows(_load(V2))
        domains = {row["domain"] for row in rows}
        tiers = Counter(row["tier"] for row in rows)
        vague = sum(1 for row in rows if row.get("vague"))
        # Markdown wraps; compare on normalized whitespace so prose can stay
        # readable without weakening the count contract.
        readme = " ".join(README.read_text().split())

        variants = ",".join(run_eval.ARMS)
        self.assertIn(f"all {len(rows)} intents x {variants}", readme)
        self.assertIn(f"spans {len(domains)} domains", readme)
        self.assertIn(f"Intent set is {len(rows)}", readme)
        self.assertIn(f"{vague} of them deliberately vague", readme)
        self.assertIn(
            f"{tiers['easy']} easy / {tiers['medium']} medium / {tiers['hard']} hard",
            readme,
        )
        self.assertIn("intents-v2.json", readme)
        self.assertIn("intents.json", readme)
        self.assertIn("default for new campaigns", readme)

    def test_readme_documents_the_judge_layers_and_the_method_guard(self):
        readme = " ".join(README.read_text().split()).lower()
        for needle in ("judging semantics", "method guard", "forbids",
                       "gates + fidelity", "negative_controls"):
            self.assertIn(needle, readme)


class NegativeIntentTests(unittest.TestCase):
    """Each validator branch must be proven to fail, not just to exist."""

    def test_rejects_a_missing_required_field(self):
        payload = _minimal_payload()
        del payload["intents"][0]["domain"]
        with self.assertRaisesRegex(ValueError, "missing or empty domain"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_an_unknown_tier(self):
        payload = _minimal_payload()
        payload["intents"][0]["tier"] = "impossible"
        with self.assertRaisesRegex(ValueError, "not one of"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_duplicate_ids(self):
        payload = _minimal_payload()
        payload["intents"][1]["id"] = "one"
        with self.assertRaisesRegex(ValueError, "duplicate id"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_duplicate_recipes(self):
        payload = _minimal_payload()
        payload["intents"][1]["requires"] = ["fastqc"]
        with self.assertRaisesRegex(ValueError, "duplicate tool recipe"):
            run_eval.validate_intents_payload(
                payload, forbid_duplicate_recipes=True
            )

    def test_rejects_duplicate_recipes_through_an_alias(self):
        # `subread` is the packaged name for the featureCounts executable;
        # the two recipes are the same pipeline.
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["fastp", "featurecounts"]
        payload["intents"][1]["requires"] = ["fastp", "subread"]
        with self.assertRaisesRegex(ValueError, "duplicate tool recipe"):
            run_eval.validate_intents_payload(
                payload, forbid_duplicate_recipes=True
            )

    def test_rejects_duplicate_recipes_with_reordered_alternates(self):
        # `picard|gatk` and `gatk|picard` are the same alternate group.
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["picard|gatk"]
        payload["intents"][1]["requires"] = ["gatk|picard"]
        with self.assertRaisesRegex(ValueError, "duplicate tool recipe"):
            run_eval.validate_intents_payload(
                payload, forbid_duplicate_recipes=True
            )

    def test_requirement_group_key_collapses_aliases_and_order(self):
        self.assertEqual(
            run_eval.requirement_group_key("subread"),
            run_eval.requirement_group_key("featurecounts"),
        )
        self.assertEqual(
            run_eval.requirement_group_key("picard|gatk"),
            run_eval.requirement_group_key("gatk|picard"),
        )

    def test_rejects_a_vague_intent_with_requirements(self):
        payload = _minimal_payload()
        payload["intents"][2]["requires"] = ["fastqc"]
        with self.assertRaisesRegex(ValueError, "empty requires"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_a_specified_intent_without_requirements(self):
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = []
        with self.assertRaisesRegex(ValueError, "at least one required tool"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_a_non_list_requires(self):
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = "fastqc"
        with self.assertRaisesRegex(ValueError, "'requires' must be a list"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_a_shifted_requires_list(self):
        # `fastqc`'s row carrying MACS2's tool list is exactly the
        # "shifted intents" failure the alignment check must catch.
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["macs2"]
        errors = run_eval.validate_requires_alignment(payload["intents"])
        self.assertTrue(any("not named in the intent text" in e for e in errors), errors)

    def test_rejects_a_package_spelling_drift(self):
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["subread"]
        payload["intents"][0]["intent"] = "counting with subread featureCounts"
        errors = run_eval.validate_requires_alignment(payload["intents"])
        self.assertTrue(any("not a canonical v2 tool name" in e for e in errors), errors)

    def test_rejects_a_payload_without_intents(self):
        with self.assertRaisesRegex(ValueError, "non-empty 'intents' array"):
            run_eval.validate_intents_payload({"version": 2})

    def test_rejects_a_non_object_payload(self):
        with self.assertRaisesRegex(ValueError, "must be a JSON object"):
            run_eval.validate_intents_payload([])

    def test_rejects_a_non_boolean_vague_flag(self):
        payload = _minimal_payload()
        payload["intents"][2]["vague"] = "yes"
        with self.assertRaisesRegex(ValueError, "must be a boolean"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_a_non_list_forbids(self):
        payload = _minimal_payload()
        payload["intents"][0]["forbids"] = "bwa"
        with self.assertRaisesRegex(ValueError, "'forbids' must be a list"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_an_empty_forbids_entry(self):
        payload = _minimal_payload()
        payload["intents"][0]["forbids"] = [""]
        with self.assertRaisesRegex(ValueError, "invalid forbids entry"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_forbids_on_a_vague_intent(self):
        payload = _minimal_payload()
        payload["intents"][2]["forbids"] = ["bwa"]
        with self.assertRaisesRegex(ValueError, "empty forbids list"):
            run_eval.validate_intents_payload(payload)

    def test_rejects_a_non_canonical_forbid(self):
        payload = _minimal_payload()
        payload["intents"][0]["forbids"] = ["bwa-mem"]
        errors = run_eval.validate_forbidden_methods(payload["intents"])
        self.assertTrue(
            any("not a canonical v2 tool name" in error for error in errors),
            errors,
        )

    def test_rejects_a_forbid_that_is_also_required(self):
        payload = _minimal_payload()
        payload["intents"][0]["forbids"] = ["fastqc"]
        errors = run_eval.validate_forbidden_methods(payload["intents"])
        self.assertTrue(
            any("is also required" in error for error in errors), errors
        )

    def test_rejects_a_forbid_overlapping_through_an_alias(self):
        # `subread` is the packaged spelling of featureCounts; requiring one
        # and forbidding the other is a contradictory contract.
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["featurecounts"]
        payload["intents"][0]["intent"] = "counting with featureCounts"
        payload["intents"][0]["forbids"] = ["subread"]
        errors = run_eval.validate_forbidden_methods(payload["intents"])
        self.assertTrue(
            any("is also required" in error for error in errors), errors
        )

    def test_rejects_a_forbid_that_the_guard_matches_in_a_requirement(self):
        # `bwa` and `bwa-mem2` are not aliases, but the guard matcher treats
        # `bwa-mem2` as the BWA aligner, so requiring it while forbidding
        # `bwa` is an unsatisfiable contract. The overlap check must use the
        # guard's boundary matcher, not a spelling-set intersection.
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["bwa-mem2"]
        payload["intents"][0]["intent"] = "alignment with bwa-mem2"
        payload["intents"][0]["forbids"] = ["bwa"]
        errors = run_eval.validate_forbidden_methods(payload["intents"])
        self.assertTrue(
            any("is also required" in error and "bwa-mem2" in error
                for error in errors),
            errors,
        )

    def test_allows_a_forbid_next_to_the_documented_bwa_meth_exception(self):
        # `bwa-meth` is a legitimate bisulfite aligner, not the BWA aligner,
        # so forbidding `bwa` does not conflict with a `bwa-meth` requirement.
        payload = _minimal_payload()
        payload["intents"][0]["requires"] = ["bwa-meth"]
        payload["intents"][0]["intent"] = "bisulfite alignment with bwa-meth"
        payload["intents"][0]["forbids"] = ["bwa"]
        errors = run_eval.validate_forbidden_methods(payload["intents"])
        self.assertFalse(
            any("is also required" in error for error in errors), errors
        )


class V3FixtureTests(unittest.TestCase):
    """The held-out v3 fixture (L4 of #1445) and its deterministic contract."""

    def setUp(self):
        self.payload = _load(V3)
        self.rows = _rows(self.payload)

    def test_v3_fixture_bytes_are_frozen(self):
        digest = hashlib.sha256(V3.read_bytes()).hexdigest()
        self.assertEqual(
            digest, FROZEN_V3_SHA256,
            "intents-v3.json is the held-out fixture; any edit voids the "
            "held-out claim and requires a pre-data amendment + re-freeze",
        )

    def test_v3_identity_fields_and_counts(self):
        self.assertEqual(self.payload["version"], 3)
        self.assertEqual(self.payload["intent_set"], "v3")
        self.assertEqual(self.payload["supersedes"], "intents-v2.json")
        self.assertEqual(len(self.rows), 36)
        self.assertEqual(len({row["domain"] for row in self.rows}), 12)
        tiers = Counter(row["tier"] for row in self.rows)
        self.assertEqual(dict(tiers), {"easy": 5, "medium": 14, "hard": 17})
        vague = [row for row in self.rows if row.get("vague")]
        self.assertEqual(
            {row["id"] for row in vague},
            {"vague-qc-basic", "vague-rnaseq-de", "vague-variant-exome"},
        )

    def test_v3_is_held_out_against_v1_and_v2(self):
        v1 = _rows(_load(V1))
        v2 = _rows(_load(V2))
        v3_ids = {row["id"] for row in self.rows}
        self.assertFalse(v3_ids & {row["id"] for row in v1})
        self.assertFalse(v3_ids & {row["id"] for row in v2})

        def recipes(rows):
            return {
                tuple(sorted(run_eval.requirement_group_key(group)
                              for group in row["requires"]))
                for row in rows if not row.get("vague")
            }

        self.assertEqual(recipes(v2) & recipes(self.rows), set())
        self.assertEqual(recipes(v1) & recipes(self.rows), set())

    def test_v3_passes_shape_recipe_alignment_and_guard_validation(self):
        validated = run_eval.validate_intents_payload(
            self.payload, forbid_duplicate_recipes=True
        )
        self.assertEqual(len(validated), 36)
        self.assertEqual(
            run_eval.validate_requires_alignment(self.rows), []
        )
        self.assertEqual(
            run_eval.validate_forbidden_methods(self.rows), []
        )

    def test_every_specified_intent_declares_at_least_two_method_steps(self):
        total_steps = 0
        for row in self.rows:
            if row.get("vague"):
                self.assertEqual(row.get("method_steps"), [], row["id"])
                continue
            steps = row.get("method_steps")
            self.assertIsInstance(steps, list, row["id"])
            self.assertGreaterEqual(len(steps), 2, row["id"])
            total_steps += len(steps)
            ids = [step["id"] for step in steps]
            self.assertEqual(len(ids), len(set(ids)), row["id"])
            for step in steps:
                self.assertTrue(step["description"].strip(), row["id"])
                self.assertTrue(step["reason"].strip(), row["id"])
                self.assertTrue(step["any_of"], row["id"])
                self.assertTrue(all(
                    isinstance(entry, str) and entry.strip()
                    for entry in step["any_of"]
                ), row["id"])
        # The audited fixture's 125 steps (design §5) are part of the freeze.
        self.assertEqual(total_steps, 125)

    def test_no_method_step_is_a_restated_required_tool(self):
        # The method contract encodes how/where a tool is used; a step whose
        # any_of is exactly a `requires` spelling would duplicate fidelity.
        for row in self.rows:
            if row.get("vague"):
                continue
            keys = {run_eval.requirement_group_key(group)
                    for group in row["requires"]}
            alternatives = set()
            for group in row["requires"]:
                alternatives |= run_eval.requirement_alternatives(group)
            for step in row["method_steps"]:
                for entry in step["any_of"]:
                    self.assertNotIn(
                        run_eval.requirement_group_key(entry), keys,
                        f"{row['id']}/{step['id']}: {entry!r} restates requires",
                    )
                    self.assertNotIn(
                        entry.lower(), alternatives,
                        f"{row['id']}/{step['id']}: {entry!r} restates requires",
                    )

    def test_only_the_bisulfite_intent_declares_a_forbidden_method(self):
        declaring = {
            row["id"]: row["forbids"]
            for row in self.rows if row.get("forbids")
        }
        self.assertEqual(declaring, {"meth-bwameth-methylkit": ["bwa"]})

    def test_vague_intents_carry_no_requirements_or_forbids(self):
        for row in self.rows:
            if not row.get("vague"):
                continue
            self.assertEqual(row["requires"], [], row["id"])
            self.assertFalse(row.get("forbids"), row["id"])
            self.assertEqual(row.get("method_steps"), [], row["id"])

    def test_judge_metadata_is_v3_with_layer_d_primary(self):
        metadata = run_eval.judge_metadata(
            self.rows, method_steps_declared=True
        )
        self.assertEqual(metadata["version"], "v3")
        self.assertEqual(
            metadata["primary_layer"],
            "gates_fidelity_method_steps_method_guard",
        )
        self.assertEqual(metadata["layers"], [
            "gates_only", "gates_fidelity", "gates_fidelity_method_guard",
            "gates_fidelity_method_steps_method_guard",
        ])
        self.assertEqual(
            set(metadata["method_steps"]),
            {row["id"] for row in self.rows if not row.get("vague")},
        )
        self.assertEqual(
            metadata["method_guard"], {"meth-bwameth-methylkit": ["bwa"]}
        )

    def test_layer_d_flips_on_a_missing_declared_step(self):
        row = next(row for row in self.rows
                   if row["id"] == "qc-trimmomatic-pe")
        # An artifact naming every requirement and every step passes (d).
        steps = [entry for step in row["method_steps"]
                 for entry in step["any_of"]]
        text = "\n".join(
            list(row["requires"]) + steps
        )
        gates = {"validate": {"pass": True}, "dry-run": {"pass": True},
                 "lint": {"pass": True}}
        passed = run_eval.judge_workflow(text, row, gates)
        self.assertTrue(passed["method_steps_pass"])
        self.assertTrue(passed["success"])
        # Dropping one step's alternative set alone fails layer (d) only.
        missing_step = row["method_steps"][0]
        trimmed = "\n".join(
            [entry for entry in list(row["requires"]) + steps
             if entry not in missing_step["any_of"]]
        )
        failed = run_eval.judge_workflow(trimmed, row, gates)
        self.assertFalse(failed["method_steps_pass"])
        self.assertIn(missing_step["id"], failed["method_steps_missing"])
        self.assertTrue(failed["method_guard_pass"])
        self.assertTrue(failed["gates_fidelity_pass"])
        self.assertFalse(failed["success"])


class V3PreRegistrationTests(unittest.TestCase):
    """The v3 pre-registration note is the frozen campaign contract."""

    def setUp(self):
        self.note = PRE_REGISTRATION_V3.read_text()
        self.note_flat = " ".join(self.note.split())

    def test_note_exists_and_pins_the_fixture_harness_and_instrument(self):
        self.assertTrue(PRE_REGISTRATION_V3.is_file())
        self.assertIn(FROZEN_V3_SHA256, self.note)
        self.assertIn(
            "abd7b27afa08f6433e9945b54262de211e59cf6bfc378683037833b9db6d5edb",
            self.note,
        )
        instrument = HERE / "statistical_report.py"
        instrument_sha = hashlib.sha256(instrument.read_bytes()).hexdigest()
        self.assertIn(instrument_sha, self.note,
                      "the note's analysis-instrument pin drifted from the "
                      "instrument bytes; re-freeze the note")
        self.assertIn("intents-v3.json", self.note)

    def test_note_freezes_the_campaign_command(self):
        for needle in (
            "--intents eval/frontier/intents-v3.json",
            '--models "DeepSeek,GLM,Qwen"',
            "--seeds 2",
            "--order interleaved",
            "--variants unconstrained,syntax-only,full-contract",
            "--creds-from config",
        ):
            self.assertIn(needle, self.note_flat)

    def test_note_freezes_the_pilot_fixture_and_command(self):
        # The pilot intent is not in the v3 fixture; the pilot is pinned to
        # the v2 fixture so it can actually run and does not expose v3.
        self.assertIn(
            "11d4686e79689882e62382fa187617bdb3c125fabc7ae1798db7e8aad2cd4fe2",
            self.note,
        )
        for needle in (
            "--intents eval/frontier/intents-v2.json",
            "--filter qc-fastp-multiqc",
            '--models "DeepSeek,GLM,Qwen"',
            "--seeds 1",
            "governed-v3-pilot-<stamp>",
            "judge is **v2**",
            "instrument is NOT applied to the pilot",
        ):
            self.assertIn(needle, self.note_flat)
        self.assertIn("excluded from the primary dataset", self.note_flat)

    def test_note_pins_the_routing_check_conditions(self):
        for needle in (
            "(a) **MANDATORY identity evidence:**",
            "(b) **MANDATORY identity evidence:**",
            'recorded as **"not available"**',
            "**NEVER** causes a block",
            "(GLM→`DeepSeek`)",
        ):
            self.assertIn(needle, self.note_flat)

    def test_note_states_the_three_provider_family_and_the_response_quirk(self):
        for provider in ("DeepSeek", "GLM", "Qwen"):
            self.assertIn(provider, self.note_flat)
        self.assertIn("not a reliable identity discriminator", self.note_flat)
        self.assertIn("GLM", self.note_flat)
        self.assertIn("requested alias", self.note_flat)
        self.assertIn("648", self.note_flat)
        self.assertIn("R = 2", self.note_flat)

    def test_note_states_the_free_cost_basis_and_resource_measures(self):
        self.assertIn("actual cash cost", self.note_flat.lower())
        self.assertIn("$0", self.note_flat)
        self.assertIn("free", self.note_flat.lower())
        self.assertIn("nominal", self.note_flat.lower())
        self.assertIn("wall time", self.note_flat.lower())

    def test_note_labels_the_campaign_held_out_and_not_confirmatory(self):
        lowered = self.note_flat.lower()
        self.assertIn("held-out", lowered)
        self.assertIn("not confirmatory", lowered)
        self.assertIn("pr-05", lowered)
        self.assertIn("pre-registered", lowered)
        self.assertIn("rubric", lowered)
        self.assertIn("sensitivity", lowered)

    def test_campaign_is_selected_through_the_explicit_intents_path(self):
        # The frozen command passes --intents, so the harness registry is
        # unchanged; adding v3 to INTENT_SETS would change the recorded
        # intents_version and require an instrument/pre-reg re-freeze.
        self.assertEqual(sorted(run_eval.INTENT_SETS), ["v1", "v2"])
        self.assertIn("intents_version = \"custom\"", self.note_flat)


if __name__ == "__main__":
    unittest.main()
