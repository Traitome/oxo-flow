#!/usr/bin/env bash
# Execution-equivalence measurement for oxo-flow issue #1304 (Bet-3 / Gate-3).
#
# Runs the SAME intent natively in three engines -- oxo-flow, Nextflow DSL2,
# Snakemake -- over the same inputs and the SAME pinned container digest, then
# compares the SHA-256 of the CONTENT of every declared output path
# (scripts/execution_equivalence_expectations.py defines the fixtures).
#
# This measures EXECUTION equivalence, the runtime sibling of the static
# declared-artifact check in scripts/import-equivalence.sh (#1165).
#
# Usage:
#   scripts/execution-equivalence.sh [--strict] [--require-executed] [--bin <oxo-flow>]
#
# Report-only by default: prints the per-arm table, always exits 0.
# --strict: exits non-zero (1) if any fixture DRIFTED. An engine that did not
#           run is SKIPPED, never MATCHED (honesty rule) -- and SKIPPED alone
#           does not fail --strict.
# --require-executed: exits 3 when NO fixture executed (every fixture
#           SKIPPED, e.g. no Nextflow/Snakemake on the host). This is a
#           NON-VACUITY gate, independent of --strict: --strict fails on
#           DRIFT (exit 1), --require-executed fails on VACUITY (exit 3).
#           Pass both to demand "runs happened AND nothing drifted". The
#           default stays report-only; --require-executed is explicit and
#           takes effect in both report-only and --strict invocations.
#           With the flag set, a runner that did not produce a completed
#           report (anything other than 0 completed / 1 drift / 3 vacuity)
#           is surfaced with its own exit status instead of being swallowed
#           by report-only mode.
# Exit codes: 0 completed (report-only, or strict with no drift), 1 drift
#           under --strict, 2 usage (including a missing --bin value),
#           3 --require-executed with no executed fixture.
#
# Env knobs (absent engine => that arm is SKIPPED with the reason recorded):
#   EQ_NEXTFLOW_BIN, EQ_NEXTFLOW_PROFILE (-with-docker | -profile apptainer)
#   EQ_SNAKEMAKE_BIN, EQ_SNAKEMAKE_CONTAINER (a .sif path or docker://...)
#   EQ_SNAKEMAKE_EXTRA
#   EQ_RECORDS_PATH — copy the raw per-run records JSON here (ledger §8 raw
#     run-level data). Unset keeps them ephemeral (the scratch dir is removed
#     on exit); a measured campaign must set it to a committed location.
#
# OXO_FLOW_BIN overrides --bin; default resolves target/debug then PATH.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STRICT=0
REQUIRE_EXECUTED=0
BIN="${OXO_FLOW_BIN:-}"
while [ $# -gt 0 ]; do
  case "$1" in
    --strict) STRICT=1 ;;
    --require-executed) REQUIRE_EXECUTED=1 ;;
    --bin)
      if [ $# -lt 2 ]; then
        echo "usage: scripts/execution-equivalence.sh [--strict] [--require-executed] --bin <oxo-flow>" >&2
        exit 2
      fi
      shift; BIN="$1" ;;
    -h|--help)
      awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$0"
      exit 0 ;;
    *) echo "unknown arg: $1" >&2; exit 2 ;;
  esac
  shift
done
if [ -z "$BIN" ]; then
  if [ -x "$ROOT/target/debug/oxo-flow" ]; then BIN="$ROOT/target/debug/oxo-flow"
  else BIN="$(command -v oxo-flow || true)"; fi
fi
[ -x "$BIN" ] || { echo "no oxo-flow binary (set OXO_FLOW_BIN / --bin)" >&2; exit 2; }

echo "# execution-equivalence run"
echo "# binary: $BIN ($("$BIN" --version 2>/dev/null | head -1))"
echo "# fixture root: $ROOT/tests/fixtures/execution-equivalence"
echo "# $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
runner_args=("$ROOT" "$BIN" "$tmp")
if [ "$REQUIRE_EXECUTED" = 1 ]; then
  runner_args+=("--require-executed")
fi
# Capture the runner's status without tripping `set -e`: a bare `python3 ...`
# that exits non-zero would abort the script before the STRICT check below,
# making the report-only (default) contract exit non-zero on drift.
rc=0
python3 "$ROOT/scripts/execution_equivalence_run.py" "${runner_args[@]}" || rc=$?
# --require-executed is its own explicit gate: a vacuous (all-SKIPPED) run
# must fail with its own exit code, distinct from drift, regardless of
# --strict. The runner uses 3 only for this condition.
if [ "$REQUIRE_EXECUTED" = 1 ] && [ "$rc" -eq 3 ]; then
  echo; echo "REQUIRE-EXECUTED: no fixture executed (all SKIPPED); refusing the vacuous green tally (exit 3)" >&2
  exit 3
fi
# Fail closed on a runner that did not produce a completed report (anything
# other than 0 = completed, 1 = drift, 3 = vacuity). Without this, a harness
# error under --require-executed in report-only mode would look green. Drift
# (1) keeps its report-only behavior; --strict handles it below.
if [ "$REQUIRE_EXECUTED" = 1 ] && [ "$rc" -ne 0 ] && [ "$rc" -ne 1 ] && [ "$rc" -ne 3 ]; then
  echo; echo "REQUIRE-EXECUTED: harness did not complete (runner exit $rc); refusing to report success" >&2
  exit "$rc"
fi
if [ "$STRICT" = 1 ] && [ "$rc" != 0 ]; then
  echo; echo "STRICT: drift detected (exit $rc)" >&2; exit "$rc"
fi
exit 0
