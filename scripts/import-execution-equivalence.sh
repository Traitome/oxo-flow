#!/usr/bin/env bash
# Execution-equivalence harness for the import corpus (#1300) -- the honest
# EXECUTION half of the #1165 transpiler ask. For each SUPPORTED fixture it
# runs the SOURCE workflow and the IMPORTED workflow on identical inputs and
# compares the produced output-artifact sets (checksums).
#
# HARD RULE: a fixture is MATCHED only when BOTH arms genuinely executed AND
# produced artifacts. Any missing runtime / container / conda backend makes
# its verdict SKIPPED with the reason; two arms that exit 0 while writing
# nothing make it NO_ARTIFACTS -- never MATCHED (issue #1349). Requires
# Python >= 3.11 (tomllib): an older interpreter exits 2 with an explicit
# message, and report-only mode warns instead of swallowing it silently.
# Report-only by default; --strict fails on drift for fixtures that actually
# executed.
#
# --require-executed is a separate NON-VACUITY gate: it exits 3 when NO fixture
# executed (every fixture SKIPPED, e.g. no runtime/backend on the host), so an
# all-SKIPPED report with a green-looking tally cannot be mistaken for a pass.
# --strict fails on DRIFT (exit 1); --require-executed fails on VACUITY
# (exit 3). Pass both to demand "runs happened AND nothing drifted". The mode
# is explicit and takes effect in both report-only and --strict invocations.
# With the flag set, a runner that did not produce a completed report
# (anything other than 0 completed / 1 drift / 3 vacuity) is surfaced with
# its own exit status instead of being swallowed by report-only mode.
# Exit codes: 0 completed, 1 drift under --strict, 2 usage (including a
# missing --bin value), 3 --require-executed with no executed fixture.
#
# Usage: scripts/import-execution-equivalence.sh [--strict]
#          [--require-executed] [--bin <path>]
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
STRICT=0
REQUIRE_EXECUTED=0
BIN=""
while [ $# -gt 0 ]; do
  case "$1" in
    --strict) STRICT=1; shift ;;
    --require-executed) REQUIRE_EXECUTED=1; shift ;;
    --bin)
      if [ $# -lt 2 ]; then
        echo "usage: scripts/import-execution-equivalence.sh [--strict] [--require-executed] --bin <path>" >&2
        exit 2
      fi
      BIN="$2"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

if [ -z "$BIN" ]; then
  if [ -n "${OXO_FLOW_BIN:-}" ]; then
    BIN="$OXO_FLOW_BIN"
  elif [ -x "$ROOT/target/debug/oxo-flow" ]; then
    BIN="$ROOT/target/debug/oxo-flow"
  else
    BIN="$(command -v oxo-flow || true)"
  fi
fi
if [ -z "$BIN" ] || [ ! -x "$BIN" ]; then
  echo "no oxo-flow binary found (build it or set OXO_FLOW_BIN/--bin)" >&2
  exit 2
fi
# Arms run with cwd set to their staged directory, so a relative --bin would be
# resolved against that directory and fail with ENOENT (issue #1398 campaign
# finding). Anchor it to this invocation's working directory.
if [ "${BIN#/}" = "$BIN" ]; then
  BIN="$(cd "$(dirname "$BIN")" && pwd)/$(basename "$BIN")"
fi

echo "# import-execution-equivalence corpus run"
echo "# binary:       $BIN"
echo "# fixture root: $ROOT/tests/fixtures/import"
echo "# date:         $(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "# (report-only; pass --strict to fail on drift for executed fixtures,"
echo "#  or --require-executed to fail on an all-SKIPPED run)"
echo

# Template form (not bare `mktemp -d`): BSD mktemp ignores $TMPDIR for the
# no-argument -d form (measured on the 2026-12-06 macOS campaign — the OPT-19
# docker-backed arms staged under /var/folders, which Docker Desktop does not
# share, and every -with-docker mount failed empty). With the template the
# harness tmp honors $TMPDIR, so a campaign can stage the arms on a
# container-shared path (TMPDIR=$HOME/... on macOS Docker Desktop).
tmp="$(mktemp -d "${TMPDIR:-/tmp}/import-execution.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT

runner_args=("$ROOT" "$BIN" "$tmp")
if [ "$REQUIRE_EXECUTED" -eq 1 ]; then
  runner_args+=("--require-executed")
fi
rc=0
python3 "$ROOT/scripts/import_execution_equivalence_run.py" "${runner_args[@]}" || rc=$?

# Non-vacuity gate first: a 3 from the runner means "nothing executed" and
# must fail in every mode, with its own exit code (distinct from drift = 1).
if [ "$REQUIRE_EXECUTED" -eq 1 ] && [ "$rc" -eq 3 ]; then
  echo "REQUIRE-EXECUTED: no fixture executed (all SKIPPED); refusing the vacuous green tally (exit 3)" >&2
  exit 3
fi

# Fail closed on a runner that did not produce a completed report (anything
# other than 0 = completed, 1 = drift, 3 = vacuity). Without this, a harness
# error under --require-executed in report-only mode would look green. Drift
# (1) keeps its report-only behavior; --strict handles it below.
if [ "$REQUIRE_EXECUTED" -eq 1 ] && [ "$rc" -ne 0 ] && [ "$rc" -ne 1 ] && [ "$rc" -ne 3 ]; then
  echo "REQUIRE-EXECUTED: harness did not complete (runner exit $rc); refusing to report success" >&2
  exit "$rc"
fi

if [ "$rc" -ne 0 ]; then
  if [ "$STRICT" -eq 1 ]; then
    exit "$rc"
  fi
  # Report-only mode still never fails the build, but a runner failure
  # (drift, or an interpreter below the 3.11 floor) must not stay silent
  # behind exit 0 (issue #1349).
  echo "warning: runner exited rc=$rc in report-only mode -- see messages above; use --strict to fail" >&2
fi
exit 0
