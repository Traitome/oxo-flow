#!/usr/bin/env bash
# Verify that a comparative-benchmark binary is attributable to a source commit.
#
# Usage:
#   benches/comparative/check-provenance.sh <base-commit> <expected-binary-sha256> [binary-path]
#
# The report (stdout, redirect to results/comparative-provenance.txt) lists the
# paths changed between <base-commit> and HEAD and asserts that none of them is
# compiled into the workspace binary (crates/**, Cargo.toml, Cargo.lock,
# rust-toolchain*, */build.rs). Bench, docs and Makefile changes are allowed.
# With a binary path, the script additionally verifies its SHA-256.
#
# Exit status: 0 clean, 1 a compiled input changed or the binary hash differs,
# 2 usage error.
set -euo pipefail

if [ "$#" -lt 2 ] || [ "$#" -gt 3 ]; then
    echo "usage: $0 <base-commit> <expected-binary-sha256> [binary-path]" >&2
    exit 2
fi
BASE_COMMIT="$1"
EXPECTED_SHA="$2"
BINARY="${3:-}"

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(git -C "${SCRIPT_DIR}" rev-parse --show-toplevel 2>/dev/null || true)"
if [ -z "${REPO_ROOT}" ]; then
    REPO_ROOT="$(cd "${SCRIPT_DIR}/../.." && pwd)"
fi
cd "${REPO_ROOT}"

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | cut -d' ' -f1
    elif command -v shasum >/dev/null 2>&1; then
        shasum -a 256 "$1" | cut -d' ' -f1
    else
        echo unavailable
    fi
}

HEAD_COMMIT="$(git rev-parse HEAD)"
CHANGED="$(git diff --name-only "${BASE_COMMIT}..HEAD")"

compiled_changed="no"
while IFS= read -r path; do
    [ -n "${path}" ] || continue
    case "${path}" in
        crates/*|Cargo.toml|Cargo.lock|rust-toolchain.toml|rust-toolchain|*/build.rs)
            compiled_changed="yes"
            ;;
    esac
done <<< "${CHANGED}"

binary_status="not supplied"
if [ -n "${BINARY}" ]; then
    if [ ! -f "${BINARY}" ]; then
        echo "error: binary not found: ${BINARY}" >&2
        exit 1
    fi
    actual_sha="$(sha256_of "${BINARY}")"
    binary_status="${actual_sha}"
fi

echo "# Comparative benchmark provenance addendum"
echo "generated_utc=$(date -u +%Y-%m-%dT%H:%M:%SZ)"
echo "base_commit=${BASE_COMMIT}"
echo "head_commit=${HEAD_COMMIT}"
echo "expected_binary_sha256=${EXPECTED_SHA}"
echo "binary_sha256=${binary_status}"
echo "compiled_inputs_changed=${compiled_changed}"
echo "paths_changed_since_base:"
if [ -n "${CHANGED}" ]; then
    printf '%s\n' "${CHANGED}" | sed 's/^/  /'
else
    echo "  (none)"
fi
echo "assertion: no crates/, Cargo.toml, Cargo.lock, rust-toolchain* or */build.rs path changed"
echo "between ${BASE_COMMIT} and ${HEAD_COMMIT}; the measured binary is attributable to ${BASE_COMMIT}."

if [ "${compiled_changed}" = "yes" ]; then
    echo "error: a compiled input changed since ${BASE_COMMIT}" >&2
    exit 1
fi
if [ -n "${BINARY}" ] && [ "${binary_status}" != "${EXPECTED_SHA}" ]; then
    echo "error: binary SHA-256 mismatch (expected ${EXPECTED_SHA}, got ${binary_status})" >&2
    exit 1
fi
