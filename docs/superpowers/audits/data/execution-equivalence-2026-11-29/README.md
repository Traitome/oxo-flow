# Execution-equivalence as-run evidence — 2026-11-29 (#1445 L2b-2b)

This directory commits the raw evidence for a re-run of the #1304
execution-equivalence triplet on the `tx-ubuntu` measurement host. It closes
two gaps recorded in the 2026-11-28 foundation-remediation audit: the 2026-11-21
campaign's raw records were ephemeral and its as-run runner/wrapper hashes were
not in the tree, and an all-SKIPPED run (a host without Nextflow/Snakemake)
exited 0, so a green tally could be mistaken for a pass.

> **Not confirmatory.** This is operational evidence for 3 POSIX-shell
> fixtures on one host, written by one author. It is not a Gate-3 pass and not
> publication-ready; see the audit report's honesty boundary.

## What was run

The same three intents as the 2026-11-21 campaign (`rnaseq_chain`, `qc_stats`,
`expand_filter`), each written natively in oxo-flow, Nextflow DSL2 and
Snakemake, executed on one host over the same inputs and one pinned container
digest, comparing the SHA-256 of the content of every declared output plus a
restart-into-cache probe. The engine versions are the repository reference
pins set by `docs/superpowers/preregistration/AMENDMENTS.md` amendment 12
(Nextflow 26.10.6 / Snakemake 9.27.2).

The source tree is the commit recorded in `evidence.json` (`source_commit`),
built as `target/debug/oxo-flow`; its SHA-256 is in `identity.json`. Host
identity is recorded without account paths, IP addresses or the machine's
hostname: only the campaign alias, kernel, architecture, OS, CPU model/count,
engine versions and container identities.

## Result

Both the report-only and the `--strict --require-executed` invocations
exited 0 with **MATCHED 3 / DRIFTED 0 / SKIPPED 0**: all 9 arm-runs executed
to exit 0 with byte-identical declared outputs across the three engines, and
all 9 restart-into-cache probes reproduced the same bytes. The measured
declared-output digests match the historical 2026-11-21 campaign; the audit
report's §10.2 records two truncated 2026-11-21 abbreviations that do not
match the measured full digests (the full values here are authoritative).

Source commit `c7b51448a877f3487ea7460ea2eda885d5430b47`, debug binary
SHA-256
`0a49130edf2f4e56c6c89a294d8edcca0cab04d5622a5e3a9586d888ef24b7e5`,
measured 2026-11-29 (UTC timestamp in `identity.json`). See
[`execution-equivalence-2026-11-21.md` §10](../../execution-equivalence-2026-11-21.md#10-as-run-evidence-closure-and-the-non-vacuity-gate-2026-11-29-1445-l2b-2b)
for the full report.

## Files

| File | Content |
| :--- | :--- |
| `identity.json` | Host/kernel/CPU/OS, engine versions, container IDs, oxo-flow commit and binary SHA-256, as-run instrument SHA-256s, exact commands |
| `records-report-only.json` | Runner raw records from the default report-only invocation |
| `records-strict-require-executed.json` | Runner raw records from `--strict --require-executed` |
| `run-report-only.log` / `.rc` | Console transcript and true exit code (0) |
| `run-strict-require-executed.log` / `.rc` | Console transcript and true exit code (0) |
| `evidence.json` | Machine-derived summary: instrument hashes, fixture/input hashes, per-run record/transcript hashes, tallies, verdicts |

The tooling lives outside this data directory, in `scripts/` (a data tree
that the evidence-path-hygiene gate scans stays pure data):
`scripts/execution_equivalence_identity.py` captured the host identity, and
`scripts/execution_equivalence_evidence.py` derives `evidence.json`.

## Reproduce

Run from the repository root on a host with the reference engines, the pinned
container image, and Docker + Singularity/Apptainer:

```bash
export EQ_NEXTFLOW_BIN=<nextflow-26.10.6>
export EQ_SNAKEMAKE_BIN=<snakemake-9.27.2>
export EQ_SNAKEMAKE_CONTAINER=<python-3.12-slim.sif>
export EQ_SNAKEMAKE_EXTRA="--singularity-args '-B /tmp'"

EQ_RECORDS_PATH=<evidence>/records-report-only.json \
  scripts/execution-equivalence.sh --bin target/debug/oxo-flow
EQ_RECORDS_PATH=<evidence>/records-strict-require-executed.json \
  scripts/execution-equivalence.sh --strict --require-executed \
  --bin target/debug/oxo-flow

EQ_CAMPAIGN_DATE=2026-11-29 \
  python3 scripts/execution_equivalence_identity.py <repo_root> <evidence> \
  "$EQ_NEXTFLOW_BIN" "$EQ_SNAKEMAKE_BIN" "$EQ_SNAKEMAKE_CONTAINER"
python3 scripts/execution_equivalence_evidence.py --write <repo_root> <evidence>
```

`make eval-tests` runs `scripts/execution_equivalence_evidence.py --check`
through `eval/scripts/test_execution_evidence.py`, so a changed record file,
fixture, input, or hand-edited `evidence.json` fails the gate.

## Non-vacuity mode

`--require-executed` is a separate gate from `--strict`:

- `--strict` fails (exit 1) when an executed fixture **DRIFTED**; an
  all-SKIPPED run still exits 0, because a host without the reference engines
  is not a measurement and not a failure.
- `--require-executed` fails (exit 3) when **NO fixture executed** (every
  fixture SKIPPED). It is explicit and applies in report-only and `--strict`
  invocations; the default stays report-only.
- Passing both demands "runs happened AND nothing drifted".

The campaign above was run with `--strict --require-executed` and exited 0,
which means three fixtures executed, all three engines ran to exit 0 with
identical declared-output bytes, and no fixture drifted. The exit contract
scores the pre-registered declared-output criterion only: the restart probe
is recorded per arm (`restart_exit`/`restart_same`) but is **not** part of
the MATCHED verdict. The committed raw records and `evidence.json` do show
all nine restart probes exited 0 and reproduced the same bytes — the
evidence builder (`scripts/execution_equivalence_evidence.py`) refuses to
build `evidence.json` unless every arm restarted cleanly, so restart
cleanliness is proven by the evidence, not by the exit code alone.

## Honesty boundary

- N=3 POSIX-shell fixtures (no aligner, no reference genome), one host, one
  author, no independent sign-off. Not a Gate-3 pass.
- The host run is campaign evidence, not a CI gate; `make ci` runs the
  provider-free harness tests only.
- Wall-clock spread is an off-criterion observation, not an equivalence
  endpoint.
- The runner's per-arm `engine_version` takes the first line of the engine's
  version output; Nextflow prints a banner first, so the authoritative
  version strings are the campaign-level values in `identity.json`.
- `peak_rss_rusage_maxrss` is a `RUSAGE_CHILDREN` high-water mark across
  reaped children, not a per-run exact peak; block-I/O deltas are exact for
  the sequential child tree.
