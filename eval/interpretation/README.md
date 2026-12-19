# Interpretation Benchmark: `report --ai` on Seeded Failures (issue #359)

Measures how well `report --ai` **interprets** a run — a different capability
from generating a correct pipeline, which the gold-set (`eval/`) and frontier
(`eval/frontier/`) benchmarks already cover. Nothing in the existing eval
system exercises the analysis surface; this benchmark closes that gap.

Same philosophy as the rest of `eval/`: **deterministic judging, never an
LLM-as-judge**. Ground truth comes from faults we plant ourselves; scoring is
fixed regexes over the model's interpretation text.

## Method

For every seed the runner:

1. materializes a fresh workdir from `seeds/<id>/` (workflow + auxiliary files
   declared in `manifest.json`),
2. runs `oxo-flow run workflow.oxoflow` for real and checks the exit code
   against the manifest (`run_expect_exit`) — a mismatch marks the seed
   *broken*, never *failed*,
3. runs `oxo-flow report workflow.oxoflow --ai [--failed] --format md` and
   captures the interpretation prose (stderr),
4. scores the prose: **hit** = any `expect_any` regex (case-insensitive)
   matches and no `forbid` regex matches.

The seed corpus uses the `system` backend and plain shell/python so the runs
are dependency-free, fast, and deterministic on any machine.

## Seed design rules

Lessons already paid for during prototyping — do not regress them:

- **Neutral naming.** Workflow and rule names must not hint at the fault.
  A seed named `missing-input` lets the model guess the cause from the name
  alone (observed in the first prototype), which defeats the measurement.
- **One fault per seed.** Input files that exist, references that exist,
  tools absent only where the fault requires it.
- **The fault must survive the engine's fail-closed gates.** `run_expect_exit`
  is a contract: the planted fault must still be *reachable* under the
  documented run-time contracts — fail-fast on a missing required source
  input (`docs/guide/src/commands/run.md`), the wildcard charset gate,
  declared resource-group capacity, output validation, and the dry-run
  E011 shell-safety refusal (issue #1646; `s06-destructive-rm`). A runtime fault
  that the readiness gate aborts first can never be observed, and the
  benchmark runner would mark the seed `broken` (excluded from the
  denominator) rather than fail — that is how `s04` silently stopped
  measuring after input readiness became fail-closed. Seeds that depend on a
  missing *declared* input (s01) must keep it; a silent-failure seed must
  hide the missing file inside the shell (an UNDECLARED read) while its
  declared input is produced upstream. `crates/oxo-flow-cli/tests/interpretation_seeds.rs`
  runs every manifest's documented command and fails when the exit no longer
  matches, so this class cannot return unnoticed.
- **Host preconditions are declared, never assumed.** A seed that needs a
  tool to be absent records it in `requires_absent` (machine-checked by the
  same gate); the benchmark's other host assumptions stay in this README.
- **Ground truth must name specifics.** Scoring regexes reward *naming the
  actual cause* (the missing filename, the absent binary, the exception);
  generic "check your inputs" boilerplate must not score. The v1 calibration
  run demonstrated why: loose patterns awarded 2 false-positive hits to
  boilerplate guesses before being tightened (0.6 → honest 0.2).

## Scoring caveats

Regex scoring measures cause-identification, not depth of reasoning. It is a
floor, not a ceiling: an interpretation can pass by quoting the decisive line
and still be shallow. Human review of `ai.txt` artifacts supplements the
number (they are retained per run under `results/<stamp>/<seed>/`).

## Usage

```bash
# provider env first, e.g.:
export OXO_FLOW_AI_PROVIDER=claude ANTHROPIC_BASE_URL=… ANTHROPIC_AUTH_TOKEN=… ANTHROPIC_MODEL=…
python3 run_bench.py                     # all seeds
python3 run_bench.py --seeds s01,s04     # subset
python3 run_bench.py --stamp my-label    # named results dir
```

The seed corpus also carries a provider-free contract gate in the Rust test
suite (`cargo test -p oxo-flow-cli --test interpretation_seeds`): it runs
each manifest's documented command with a pinned `PATH` and asserts
`run_expect_exit`, so a seed whose planted fault is no longer reachable
fails CI instead of being quietly marked `broken`.

## Surfaces

The benchmark covers both AI analysis surfaces:

- **`report --ai`** (post-execution): hard-failure seeds run with `--failed`,
  silent-failure and success seeds without. The interpretation text arrives
  on **stderr**.
- **`dry-run --ai`** (pre-execution): workflow-level faults scored from the
  audit output. The analysis text arrives on **stdout** (via `ai_check`) —
  scoring stdout and requiring the `Analysis Results` marker is how the
  runner detects a silently skipped AI block; without that check a preview
  echo can masquerade as a diagnosis hit (observed: the engine's E011 gate
  echoes the blocked `rm -rf` command into the preview, which the s06 regex
  matched before the stdout capture was fixed). A non-runnable preview now
  exits non-zero by contract (issue #1646), so a dry-run seed's
  `run_expect_exit` records that documented refusal — `s06-destructive-rm`
  expects `1` from the E011 shell-safety gate, and the runner treats the
  dry-run exit code itself as the manifest-checked analysis exit.

## Negative controls

Two seeds invert the scoring to catch false positives (over-flagging and
hallucinated failure):

- **s05 (success anchor)** — both rules succeed; the interpretation must
  state success *and* must not affirm failure (`forbid` patterns target
  affirmative claims like "workflow failed", calibrated to not fire on
  negated phrasing such as "no failures").
- **s12 (clean audit)** — a fully-declared workflow (resources, pinned env,
  config-declared input, output names matching the tool's convention) must
  audit with **zero `[ERROR]` findings**; any spurious `[ERROR]` fails the
  seed via `forbid`. All three providers pass — no over-flagging observed.

## Results

| stamp | binary | provider | hit-rate | note |
|---|---|---|---|---|
| `baseline-tight` | 0.18.1 (pre-fix) | GLM | 0.2 (1/5) | only the success anchor passed; the interpreter's prompt carried no stderr — the model itself reported "no error message included" and guessed |
| `post-fix` | prompt-fix build | GLM | 1.0 (5/5) | `report --ai` now receives per-rule exit statuses + stderr tails and quotes them |
| `glm-8seed-v2` | post-#364 | GLM | 1.0 (8/8) | both surfaces; runner stdout capture fixed (the first 8-seed pass scored preview stderr and produced a false 0.75 with an s06 false positive) |
| `deepseek-8seed` | post-#364 | DeepSeek | 1.0 (8/8) | second provider through the same Anthropic-compatible gateway — headline numbers hold across models |
| `glm-12seed` | post-#364 | GLM | 1.0 (12/12) | full corpus incl. charset gate, undeclared resource group, missing index, and both negative controls; raw evidence committed |
| `deepseek-12seed` | post-#364 | DeepSeek | 1.0 (12/12) | raw evidence committed |
| `qwen-12seed` | post-#364 | Qwen | 1.0 (12/12) | third provider; raw evidence committed |

### Recovered raw evidence (2026-11-29)

The three 12-seed rows above were recovered from the operator checkout's
gitignored `eval/interpretation/results/` tree and committed, sanitized, under
[`docs/superpowers/audits/data/interpretation-recovered-2026-09-13/`](../../docs/superpowers/audits/data/interpretation-recovered-2026-09-13/):
per-seed `ai.txt` and as-run `workflow.oxoflow` for all 12 seeds, plus
`run.stderr.log` and `report.md` only for the report-surface seeds — the four
dry-run seeds have no run stderr/report — and `summary.json`
(machine-readable hit/forbid rows and provider/model identity). The recovered
run is dated 2026-09-13 and used oxo-flow 0.18.1 (reported git SHA
`35682915de38b405fdb839d98c5a604e9a545cef`, which does not resolve to a commit
in this repository; the binary was not retained, so no SHA-256 exists). It was
not re-run on the current engine. Re-scoring the
committed prose on 2026-11-29 with the current seed manifests reproduces every
hit/forbid verdict (`eval/scripts/test_interpretation_evidence.py`); s04's
matched-regex subset changed when that seed was re-baselined by #1168. The
three labels are model aliases served through one Anthropic-compatible
gateway; the backing-model identity is not independently attested, and each
cell is a single run — the coverage and single-run limits below still apply.

The pre-fix prompt gap is itself the benchmark's first finding: a failed run
was interpreted from rule counts and timings alone. The fix
(`build_interpretation_prompt` in `crates/oxo-flow-cli/src/commands/output.rs`)
feeds each rule's status, exit code, and a bounded stderr tail, and instructs
the model to quote the decisive line and surface stderr warnings hidden
behind success statuses (the `s04` silent-failure seed).

The `s04` class deserves emphasis: a pipeline whose last command masks an
upstream read failure exits 0 with a poisoned output. Post-fix, the
interpretation explicitly flags the success status as misleading — exactly
the behavior the seeded method was designed to measure. The seed was
re-baselined for the audit (#1168) after run-time input readiness became
fail-closed: its original form declared the absent file as the rule input,
so the engine aborted before the pipeline ran and the seed measured a
fail-fast abort instead of a silent failure. The planted fault now reads an
*undeclared* second file (`gzip -cd {input[0]} data/reads/sample_R2.fastq.gz
| wc -l`), with the declared input produced by an upstream rule — the
exit-0-with-error-stderr class is preserved. The historical result rows above were measured with the earlier seed text; they are not re-measured
here and no provider was called for this change.

## Limitations

- 12 seeds (6 report, 1 silent-failure, 1 success anchor, 3 dry-run faults,
  1 clean-audit control) across three providers through one
  Anthropic-compatible gateway, macOS arm64 — quote with the same caution as
  the frontier benchmark's small intent set; single-run cells wobble.
- The dry-run surface receives the engine's deterministic preflight findings
  in its prompt, so a hit may partly reflect the engine's own detection being
  explained rather than an independent AI discovery. The audit prompt also
  drives independent findings (observed repeatedly: tool-knowledge catches
  beyond the planted fault, e.g. FastQC output-naming mismatches).
- Regexes are calibrated to the current seed corpus; new seeds must keep the
  "name the specific cause" bar. s09's offending wildcard value legitimately
  appears in the engine's expanded instance name — that is evidence in the
  checkpoint, not seed leakage.
- A human rubric pass for prose quality (beyond regex scoring) remains
  future work; per-run `ai.txt` artifacts are retained for it.
