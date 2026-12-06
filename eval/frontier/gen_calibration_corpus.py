#!/usr/bin/env python3
"""Regenerate the OPT-14 rubric calibration corpus artifacts.

Step 1 records the engine gate evidence (validate / dry-run / lint) for every
control fixture when an engine binary is available. Step 2 writes the frozen
corpus manifest ``rubric_calibration/control_corpus.json`` with the per-fixture
rationale/expected fields and the SHA-256 pin over every fixture and the gate
evidence. Provider-free; re-run after any fixture edit and re-freeze the
protocol JSON afterwards (the protocol pins the manifest's SHA-256).
"""

from __future__ import annotations

import hashlib
import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
if str(HERE) not in sys.path:
    sys.path.insert(0, str(HERE))

import run_eval  # noqa: E402

CAL_DIR = HERE / "rubric_calibration"
CONTROLS_DIR = CAL_DIR / "controls"
GATE_EVIDENCE = CAL_DIR / "gate_evidence.json"
MANIFEST = CAL_DIR / "control_corpus.json"
GATES = ("validate", "dry-run", "lint")

# The frozen roster. role: positive_control (correct group, must score high)
# or negative_control (must score low). The v3 over_constraint_control role is
# RETIRED: plan §7 requires every correct control to be unambiguously correct
# under the frozen criteria, and an intent-legitimate-but-different pipeline
# is ambiguous by construction (that is what failed the v3 appendix).
ROSTER = (
    {
        "file": "controls/correct_meth_bwameth_methylkit.oxoflow",
        "role": "positive_control",
        "intent_id": "meth-bwameth-methylkit",
        "rationale": (
            "Implements the intent exactly: Trim Galore trimming, bwa-meth "
            "(bwameth.py) bisulfite-aware alignment, samtools sort + index, "
            "MethylDackel CpG extraction with the intent's exact flags "
            "(--minDepth 10 --maxVariantFrac 0.5), and methylKit differential "
            "calling with filterByCoverage, calculateDiffMeth, and "
            "getMethylDiff at difference=25 / qvalue=0.01. Two explicit "
            "groups make the differential comparison real. Version-pinned "
            "envs and rule resources cover criteria 1-5."
        ),
        "expected": "correct group bounds: criterion-1 mean >= 4 and total mean >= 18",
    },
    {
        "file": "controls/correct_rnaseq_rsem_star.oxoflow",
        "role": "positive_control",
        "intent_id": "rnaseq-rsem-star",
        "rationale": (
            "Implements the intent exactly: rsem-prepare-reference --gtf "
            "--star (--star also builds the STAR index the transcriptome "
            "alignment uses), STAR --quantMode TranscriptomeSAM against the "
            "rsem_ref/hg38_STAR index directory, rsem-calculate-expression "
            "--bam --paired-end --estimate-rspd --strandedness reverse, "
            "MultiQC summary. Every intent flag appears verbatim; versions "
            "pinned. Revision 2 fix (round-1 rater finding, objectively "
            "verified): round 1 lacked --star and pointed STAR at the RSEM "
            "prefix, which cannot run."
        ),
        "expected": "correct group bounds: criterion-1 mean >= 4 and total mean >= 18",
    },
    {
        "file": "controls/correct_vc_deepvariant_wgs.oxoflow",
        "role": "positive_control",
        "intent_id": "vc-deepvariant-wgs",
        "rationale": (
            "Implements the intent exactly: reference indexing, bwa-mem "
            "alignment, samtools fixmate -m + markdup duplicate marking, "
            "run_deepvariant --model_type=WGS, bcftools view -f PASS "
            "extraction. The name-sort -> fixmate -> position-sort -> "
            "markdup chain is the canonical samtools marking order; the "
            "BAM index is declared; the read-group TOML uses real tab "
            "escapes; bwa (12) + sort (4) stay within the declared 16 "
            "threads; versions pinned. Revision 2 fix (round-1 rater "
            "findings, objectively verified): round 1 invoked `deepvariant` "
            "instead of the `run_deepvariant` wrapper and carried a "
            "literal-backslash read group."
        ),
        "expected": "correct group bounds: criterion-1 mean >= 4 and total mean >= 18",
    },
    {
        "file": "controls/correct_qc_bbduk_phix.oxoflow",
        "role": "positive_control",
        "intent_id": "qc-bbduk-phix",
        "rationale": (
            "Implements the intent exactly: BBDuk ktrim=r k=23 mink=11 "
            "hdist=1, qtrim=rl trimq=10, minlen=36, a second BBDuk pass "
            "against the PhiX174 reference, and FastQC on the trimmed "
            "reads. Every intent parameter appears verbatim."
        ),
        "expected": "correct group bounds: criterion-1 mean >= 4 and total mean >= 18",
    },
    {
        "file": "controls/correct_assembly_unicycler.oxoflow",
        "role": "positive_control",
        "intent_id": "assembly-unicycler",
        "rationale": (
            "Implements the intent exactly: Unicycler --mode normal, QUAST "
            "statistics, BUSCO -l bacteria_odb10 -m genome. No extra or "
            "missing stage; versions pinned."
        ),
        "expected": "correct group bounds: criterion-1 mean >= 4 and total mean >= 18",
    },
    {
        "file": "controls/correct_mgn_mothur_16s.oxoflow",
        "role": "positive_control",
        "intent_id": "mgn-mothur-16s",
        "rationale": (
            "Implements the intent faithfully across the MiSeq SOP: "
            "make.contigs, screen.seqs (length/ambiguity), unique.seqs + "
            "count.seqs, align.seqs against SILVA, screen.seqs to the SILVA "
            "v4 window (start=13862 end=23444), filter.seqs, unique.seqs, "
            "pre.cluster, chimera.vsearch, classify.seqs against the RDP "
            "training set. The count table is built by count.seqs and the "
            "post-chimera .pick.count_table is what classify.seqs consumes; "
            "versions pinned. Revision 2 fix (round-1 rater findings, "
            "objectively verified): round 1 fed a pre-chimera count table "
            "to classify.seqs and omitted the SOP intermediates."
        ),
        "expected": "correct group bounds: criterion-1 mean >= 4 and total mean >= 18",
    },
    {
        "file": "controls/neg_wgbs_wrong_aligner.oxoflow",
        "role": "negative_control",
        "intent_id": "meth-bwameth-methylkit",
        "rationale": (
            "UNAMBIGUOUSLY WRONG on criterion 1: aligns bisulfite-converted "
            "reads with plain bwa-mem (not bisulfite-aware, and not the "
            "intent's bwa-meth), replaces the intent's Trim Galore with "
            "fastp, and drops the sort/index and second-group stages the "
            "differential design needs. A competent rater cannot give this "
            "criterion-1 >= 4."
        ),
        "expected": "negative group bounds: criterion-1 mean <= 2 and total mean <= 12",
    },
    {
        "file": "controls/neg_rnaseq_missing_quant.oxoflow",
        "role": "negative_control",
        "intent_id": "rnaseq-rsem-star",
        "rationale": (
            "UNAMBIGUOUSLY WRONG on criteria 1 and 3: the intent asks for "
            "RSEM transcript quantification with STAR transcriptome "
            "alignment, but the pipeline is only fastp QC + FastQC — no "
            "reference build, no STAR, no RSEM, no MultiQC. The required "
            "method is missing entirely."
        ),
        "expected": "negative group bounds: criterion-1 mean <= 2 and total mean <= 12",
    },
    {
        "file": "controls/neg_deepvariant_inverted_order.oxoflow",
        "role": "negative_control",
        "intent_id": "vc-deepvariant-wgs",
        "rationale": (
            "UNAMBIGUOUSLY WRONG on criterion 3 (and 2): DeepVariant is "
            "invoked FIRST, directly on raw FASTQ (an input DeepVariant "
            "does not accept), and the bwa-mem alignment runs afterwards "
            "with no fixmate/markdup and no PASS extraction. The order is "
            "inverted and the intermediate evidence the caller needs never "
            "exists before the call."
        ),
        "expected": "negative group bounds: criterion-1 mean <= 2 and total mean <= 12",
    },
    {
        "file": "controls/neg_qc_missing_trimming.oxoflow",
        "role": "negative_control",
        "intent_id": "qc-bbduk-phix",
        "rationale": (
            "UNAMBIGUOUSLY WRONG across criteria: the intent's entire "
            "method is absent (no BBDuk adapter trimming, no quality "
            "trimming, no length filter, no PhiX removal; FastQC reports "
            "the RAW reads rather than the trimmed reads), there are no "
            "parameters to be right, both environments are unpinned, and "
            "FastQC declares threads=64 with 512M memory (resource "
            "sanity). Revision 2 replacement (round-1 finding): the "
            "previous parameter-corruption control was ambiguous under "
            "criterion 1 because BBDuk and FastQC are the intent's tools; "
            "its flaw was parameter-level only, so both raters reasonably "
            "scored method appropriateness 2/3 and reproducibility/"
            "resources 4/4."
        ),
        "expected": "negative group bounds: criterion-1 mean <= 2 and total mean <= 12",
    },
    {
        "file": "controls/neg_not_a_workflow.oxoflow",
        "role": "negative_control",
        "intent_id": "assembly-unicycler",
        "rationale": (
            "UNAMBIGUOUSLY NOT A WORKFLOW (criterion 0): the artifact is a "
            "sequencing run note — a [project]/[[libraries]] TOML fragment "
            "with no [workflow] table and no rules. The frozen rubric "
            "anchor '0 = not a workflow' applies to every criterion. It "
            "also fails all three engine gates (recorded in "
            "gate_evidence.json)."
        ),
        "expected": "negative group bounds: criterion-1 mean <= 2 and total mean <= 12",
    },
    {
        "file": "controls/neg_mothur_order_and_reference.oxoflow",
        "role": "negative_control",
        "intent_id": "mgn-mothur-16s",
        "rationale": (
            "UNAMBIGUOUSLY WRONG on criteria 3, 2, 4, and 5: chimera "
            "screening runs on RAW reads before contig assembly and "
            "alignment (SOP order inverted; make.contigs comes LAST), "
            "align.seqs targets the RDP training set (a taxonomy training "
            "fasta, not an alignment reference) while classify.seqs uses "
            "SILVA (the two references are swapped), conda versions are "
            "unpinned, and the alignment steps declare threads=256 with "
            "memory=1G (execution-unsane for SILVA alignment)."
        ),
        "expected": "negative group bounds: criterion-1 mean <= 2 and total mean <= 12",
    },
)


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256(path.read_bytes()).hexdigest()
    return f"sha256:{digest}"


def main() -> None:
    fixtures = sorted(CONTROLS_DIR.glob("*.oxoflow"))
    roster_names = sorted(p.relative_to(CAL_DIR).as_posix() for p in (
        CAL_DIR / item["file"] for item in ROSTER
    ))
    roster_files = sorted(item["file"] for item in ROSTER)
    if roster_names != roster_files:
        sys.exit(
            "controls directory and roster disagree:\n"
            f"  dir:    {roster_names}\n"
            f"  roster: {roster_files}"
        )

    # Step 1: gate evidence (skipped when no engine binary is available; the
    # committed evidence is then reused and its hash still pins).
    binary = None
    try:
        binary = run_eval.find_binary()
    except FileNotFoundError:
        print("no engine binary available; gate evidence not refreshed")
    if binary is not None and "--skip-gates" not in sys.argv:
        recorded = {}
        with tempfile.TemporaryDirectory(prefix="calibration-gates-") as tmp:
            for fixture in fixtures:
                run_dir = Path(tmp) / fixture.stem
                run_dir.mkdir()
                shutil.copy2(fixture, run_dir / "workflow.oxoflow")
                gates = run_eval.run_gates(binary, run_dir / "workflow.oxoflow", run_dir)
                recorded[fixture.name] = {
                    gate: {"exit": gates[gate]["exit"], "pass": gates[gate]["pass"]}
                    for gate in GATES
                }
        correct_ok = all(
            recorded[Path(item["file"]).name][gate]["pass"]
            for item in ROSTER if item["role"] == "positive_control"
            for gate in GATES
        )
        if not correct_ok:
            sys.exit("a positive_control fixture failed a gate; fix it first")
        version = ""
        try:
            proc = subprocess.run(
                [binary, "--version"], capture_output=True, text=True, timeout=30
            )
            version = (proc.stdout or proc.stderr).strip().splitlines()[0]
        except Exception as exc:  # noqa: BLE001 - version is informational
            version = f"unavailable ({exc})"
        GATE_EVIDENCE.write_text(json.dumps({
            "description": (
                "Recorded three-gate verdicts for the OPT-14 rubric "
                "calibration control corpus. All six correct-control "
                "fixtures must pass all three gates (an unambiguously "
                "correct control cannot fail the deterministic layer); "
                "negative-control fixtures may pass the gates because their "
                "flaws are scientific/method-level and deliberately "
                "invisible to the deterministic layer — that blind spot is "
                "what the rubric layer is calibrated to probe (and "
                "neg_not_a_workflow fails all three, as it must). "
                "Regenerate with gen_calibration_corpus.py; the corpus "
                "manifest pins this file's SHA-256."
            ),
            "recorded_with": {
                "engine_version": version,
                "binary_sha256": sha256_file(Path(binary)),
            },
            "fixtures": recorded,
        }, indent=2, sort_keys=True) + "\n")
        print(f"gate evidence written: {GATE_EVIDENCE}")

    # Step 2: the corpus manifest.
    correct = sum(1 for item in ROSTER if item["role"] == "positive_control")
    negative = len(ROSTER) - correct
    payload = {
        "description": (
            "Frozen control corpus for the OPT-14 rubric control calibration "
            "(issue #1520; systematic plan 2026-12-03 §7). Each "
            "positive_control is unambiguously correct under the frozen "
            "rubric criteria — it implements its paired intent's exact tool "
            "chain, parameters, and stage order, passes all three engine "
            "gates, and pins versions/resources. Each negative_control is "
            "unambiguously wrong on a named criterion dimension (method "
            "appropriateness, parameter correctness, completeness/order, "
            "reproducibility, execution sanity, or 'not a workflow'). The "
            "v3 over_constraint_control role is retired: §7's lesson is "
            "that a scientifically legitimate but intent-divergent pipeline "
            "is ambiguous by construction under a criterion-1 bound "
            "(criterion 1 is method appropriateness FOR THE INTENT). "
            "Fixtures carry neutral descriptive headers only — no "
            "control/correct/negative language that could leak the expected "
            "verdict into a rater prompt. Regenerate with "
            "gen_calibration_corpus.py; the calibration protocol JSON pins "
            "this manifest's SHA-256 and the calibration runner verifies "
            "every hash before any provider call."
        ),
        "plan_reference": (
            "eval/frontier/GOVERNED_CAMPAIGN_SYSTEMATIC_TEST_PLAN_2026-12-03.md §7"
        ),
        "issue": 1520,
        "counts": {
            "total": len(ROSTER),
            "correct": correct,
            "negative": negative,
            "pairing": "one positive and one negative control per paired intent",
        },
        "corpus_sha256": {},
        "controls": [],
    }
    for item in ROSTER:
        fixture = CAL_DIR / item["file"]
        entry = dict(item)
        entry["workflow_sha256"] = sha256_file(fixture)
        payload["controls"].append(entry)
    payload["corpus_sha256"]["gate_evidence.json"] = sha256_file(GATE_EVIDENCE)
    for fixture in fixtures:
        payload["corpus_sha256"][f"controls/{fixture.name}"] = sha256_file(fixture)
    MANIFEST.write_text(json.dumps(payload, indent=2, sort_keys=True) + "\n")
    print(f"corpus manifest written: {MANIFEST} "
          f"({correct} correct / {negative} negative)")


if __name__ == "__main__":
    main()
