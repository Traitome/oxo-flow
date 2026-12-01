#!/usr/bin/env python3
"""check-doc-claims.py - fail when documented claims drift from their sources.

The repository makes quantitative and maturity claims in README.md,
ROADMAP.md, AGENTS.md, and docs/guide/src/**. Those numbers used to be
maintained by hand, so they silently rotted (vision.md still said "3/10"
repairs after the 13-case campaign landed; a cloud-maturity row still said
Kubernetes had only mock tests). Every machine-checkable claim now lives in
docs/claims.json: a claim names a deterministic source (the built CLI's
help/JSON output, a Rust constant table, a checked-in evidence JSON
— including named, formatted fields of committed governed-result JSONs —
the generated OpenAPI spec via a small example binary, or a directory
listing) and the exact assertions the user-facing docs must satisfy.

The gate is stdlib-only, makes no network calls, and never hardcodes an
absolute path: paths are relative to the repository root, which is derived
from this script's location. It runs after `make build` because it executes
the built `oxo-flow` binary and the `openapi_counts` example.

Usage:  python3 scripts/check-doc-claims.py        (make claims-check)
Exit:   0 = every claim matches; 1 = claim drift; 2 = malformed registry or
        a source could not be read.
"""

from __future__ import annotations

import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
REGISTRY = ROOT / "docs" / "claims.json"
BINARY_TIMEOUT_SECONDS = 120


class ClaimError(Exception):
    """A registry entry or one of its sources is unusable."""


def read_text(relative_path: str) -> str:
    path = ROOT / relative_path
    try:
        return path.read_text(encoding="utf-8")
    except FileNotFoundError as exc:
        raise ClaimError(f"missing file: {relative_path}") from exc
    except OSError as exc:
        raise ClaimError(f"cannot read {relative_path}: {exc}") from exc


def run_binary(relative_path: str, args: list[str]) -> str:
    path = ROOT / relative_path
    if not path.is_file():
        raise ClaimError(
            f"missing binary {relative_path} - run `make claims-check` "
            "(its prerequisites build target/debug/oxo-flow and the "
            "openapi_counts example)"
        )
    try:
        proc = subprocess.run(
            [str(path), *args],
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=BINARY_TIMEOUT_SECONDS,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise ClaimError(f"cannot run {relative_path} {' '.join(args)}: {exc}") from exc
    if proc.returncode != 0:
        stderr = proc.stderr.strip() or "<no stderr>"
        raise ClaimError(
            f"{relative_path} {' '.join(args)} exited {proc.returncode}: {stderr}"
        )
    return proc.stdout


def source_cli_help_subcommands(spec: dict) -> dict[str, int]:
    output = run_binary(spec["binary"], ["--help"])
    match = re.search(r"^Commands:\n(.*?)(?:\n\n|\Z)", output, re.MULTILINE | re.DOTALL)
    if not match:
        raise ClaimError("`--help` output has no Commands: block")
    names = re.findall(r"^  ([a-z][a-z0-9-]*)\s{2,}", match.group(1), re.MULTILINE)
    # clap's implicit `help` subcommand is not part of the product surface.
    names = sorted({name for name in names if name != "help"})
    if not names:
        raise ClaimError("`--help` Commands: block parsed to zero subcommands")
    return {"value": len(names)}


def source_cli_script_fingerprint_probe(spec: dict) -> dict[str, str]:
    """Run a two-run script-edit probe against the built binary (issue #1486).

    The probe is the deterministic source for the documented
    "editing a script file in place re-executes the rule" guarantee: it
    creates a one-rule workflow whose rule runs `scripts/gen.sh`, runs it
    (the output must be V1), runs it again (the completed rule must be
    reused), pins and clean-checks the workflow lock, edits the script body
    in place, and then requires BOTH:
      - `lock --check` exits 2 and names `LOCK-008`; and
      - the next `run` re-executes the rule and the output follows the edit.
    Any regression turns into a ClaimError, so the claim fails closed.
    """
    binary = ROOT / spec["binary"]
    if not binary.is_file():
        raise ClaimError(
            f"missing binary {spec['binary']} - run `make claims-check` "
            "(its prerequisites build target/debug/oxo-flow)"
        )
    workflow = (
        '[workflow]\nname = "script-fingerprint-probe"\nversion = "1.0.0"\n\n'
        '[[rules]]\nname = "gen"\noutput = ["out.txt"]\n'
        # Interpreter-led on purpose: the probe locks the review fix that
        # `script = "bash scripts/gen.sh"` fingerprints/pins the SCRIPT, not
        # the interpreter token.
        'script = "bash scripts/gen.sh"\n'
    )
    with tempfile.TemporaryDirectory(prefix="oxoflow-claim-script-") as tmp:
        work = Path(tmp)
        (work / "scripts").mkdir()
        script = work / "scripts" / "gen.sh"
        script.write_text("#!/bin/sh\necho V1 > out.txt\n", encoding="utf-8")
        (work / "wf.oxoflow").write_text(workflow, encoding="utf-8")
        env = {
            **os.environ,
            "OXO_FLOW_AI_CONFIG": str(work / "ai_config.json"),
            "NO_COLOR": "1",
        }

        def probe(*args: str) -> subprocess.CompletedProcess[str]:
            try:
                return subprocess.run(
                    [str(binary), *args],
                    cwd=work,
                    capture_output=True,
                    text=True,
                    timeout=BINARY_TIMEOUT_SECONDS,
                    check=False,
                    env=env,
                )
            except (OSError, subprocess.TimeoutExpired) as exc:
                raise ClaimError(
                    f"probe `oxo-flow {' '.join(args)}` could not run: {exc}"
                ) from exc

        first = probe("run", "wf.oxoflow")
        if first.returncode != 0:
            raise ClaimError(
                f"probe run 1 failed ({first.returncode}): {first.stderr.strip()}"
            )
        if (work / "out.txt").read_text(encoding="utf-8").strip() != "V1":
            raise ClaimError("probe run 1 did not produce the script's V1 output")

        second = probe("run", "wf.oxoflow")
        if second.returncode != 0 or "already completed" not in second.stderr:
            raise ClaimError(
                "an unchanged script must keep the rule completed, got: "
                f"rc={second.returncode} {second.stderr.strip()!r}"
            )

        locked = probe("lock", "wf.oxoflow")
        if locked.returncode != 0:
            raise ClaimError(
                f"probe `lock` failed ({locked.returncode}): {locked.stderr.strip()}"
            )
        lock_text = (work / "oxo-flow.lock").read_text(encoding="utf-8")
        if '"script"' not in lock_text or "content_sha256" not in lock_text:
            raise ClaimError(
                "the workflow lock does not pin the declared script content"
            )
        if '"declared": "scripts/gen.sh"' not in lock_text:
            raise ClaimError(
                "the lock pinned the interpreter token instead of the script "
                "file its declaration executes"
            )
        if "unresolved" in lock_text:
            raise ClaimError(
                "a readable interpreter-led script must never pin an "
                "unresolved sentinel"
            )
        clean = probe("lock", "--check", "wf.oxoflow")
        if clean.returncode != 0:
            raise ClaimError(
                "an unchanged script must check clean, got: "
                f"rc={clean.returncode} {clean.stderr.strip()!r}"
            )

        script.write_text("#!/bin/sh\necho V2-EDITED > out.txt\n", encoding="utf-8")
        drift = probe("lock", "--check", "wf.oxoflow")
        if drift.returncode != 2 or "LOCK-008" not in drift.stderr:
            raise ClaimError(
                "an in-place script edit must fail `lock --check` with "
                f"LOCK-008 (rc=2), got: rc={drift.returncode} "
                f"{drift.stderr.strip()!r}"
            )

        third = probe("run", "wf.oxoflow")
        if third.returncode != 0:
            raise ClaimError(
                f"probe run after the edit failed ({third.returncode}): "
                f"{third.stderr.strip()}"
            )
        if "rule definition changed" not in third.stderr:
            raise ClaimError(
                "an in-place script edit must be reported as a rule-definition "
                f"change, got: {third.stderr.strip()!r}"
            )
        output = (work / "out.txt").read_text(encoding="utf-8").strip()
        if output != "V2-EDITED":
            raise ClaimError(
                "the edited script must re-execute the rule; output stayed "
                f"{output!r}"
            )
    return {"value": "re-executes"}


def source_cli_diagnostics_count(spec: dict) -> dict[str, int]:
    catalog = spec["catalog"]
    output = run_binary(spec["binary"], ["diagnostics", "list", catalog, "--json"])
    try:
        payload = json.loads(output)
        node = payload[catalog]
        count = int(node["count"])
        rows = node.get("patterns") or node.get("rules") or []
    except (KeyError, TypeError, ValueError) as exc:
        raise ClaimError(
            f"`diagnostics list {catalog} --json` has an unexpected shape: {exc}"
        ) from exc
    if count != len(rows):
        raise ClaimError(
            f"`diagnostics list {catalog} --json` reports count={count} "
            f"but lists {len(rows)} entries"
        )
    return {"value": count}


def source_rust_const_strings(spec: dict) -> dict[str, str]:
    text = read_text(spec["path"])
    values = sorted(set(re.findall(spec["regex"], text)))
    if not values:
        raise ClaimError(f"regex found no values in {spec['path']}: {spec['regex']}")
    return {"value": len(values), "first": values[0], "last": values[-1]}


def source_regex_unique(spec: dict) -> dict[str, str]:
    text = read_text(spec["path"])
    values = sorted(set(re.findall(spec["regex"], text)))
    if not values:
        raise ClaimError(f"regex found no values in {spec['path']}: {spec['regex']}")
    return {"value": len(values), "first": values[0], "last": values[-1]}


def source_json_number(spec: dict) -> dict[str, int]:
    try:
        payload = json.loads(read_text(spec["path"]))
    except json.JSONDecodeError as exc:
        raise ClaimError(f"{spec['path']} is not valid JSON: {exc}") from exc
    key = spec["key"]
    if key not in payload:
        raise ClaimError(f"{spec['path']} has no `{key}` field")
    value = payload[key]
    if not isinstance(value, int):
        raise ClaimError(f"{spec['path']}#{key} is not an integer: {value!r}")
    row_key = spec.get("must_equal_len_of")
    if row_key is not None:
        rows = payload.get(row_key)
        if not isinstance(rows, list) or len(rows) != value:
            raise ClaimError(
                f"{spec['path']} is internally inconsistent: {key}={value} "
                f"but {row_key} has {0 if not isinstance(rows, list) else len(rows)} rows"
            )
    return {"value": value}


def source_openapi_counts(spec: dict) -> dict[str, int]:
    output = run_binary(spec["binary"], [])
    try:
        payload = json.loads(output)
        paths = int(payload["paths"])
        operations = int(payload["operations"])
    except (KeyError, TypeError, ValueError) as exc:
        raise ClaimError(
            f"{spec['binary']} did not print paths/operations JSON: {exc}"
        ) from exc
    return {"paths": paths, "operations": operations}


def source_cli_gpu_capacity_probe(spec: dict) -> dict[str, int]:
    """Prove capacity-level local GPU enforcement with a marker-overlap run.

    Issue #1486 D1: `--max-gpus N` must serialize GPU-demanding rules. The
    probe writes a throwaway workflow of independent `gpu = 1` rules whose
    shells refuse to overlap (each creates a marker, settles briefly, and
    requires that exactly one marker exists), runs it with capacity 1, and
    asserts success. This proves the POSITIVE contract: under correct strict
    serialization a rule never observes a peer marker, so the pass is
    deterministic. It is not a negative oracle — a broken cap can still pass
    if its concurrently dispatched rules happen not to overlap within the
    short settle window. The `ResourcePool` unit matrix and the CLI/executor
    marker tests are the authoritative negative locks.
    """
    binary = ROOT / spec["binary"]
    if not binary.is_file():
        raise ClaimError(
            f"missing binary {spec['binary']} - run `make claims-check` "
            "(its prerequisites build target/debug/oxo-flow)"
        )
    capacity = int(spec.get("capacity", 1))
    rules = int(spec.get("rules", 3))
    if capacity < 1 or rules < 1:
        raise ClaimError("the GPU-capacity probe needs capacity >= 1 and rules >= 1")
    markers = [f"running_gpu_{index}" for index in range(rules)]
    all_markers = " ".join(markers)
    rule_blocks = []
    for index, own in enumerate(markers):
        # Peer-only: the rule's own marker does not exist yet, but excluding
        # it keeps the check honest if the generation order ever changes.
        peer_check = "".join(
            f"if [ -e {marker} ]; then exit 41; fi; "
            for marker in markers
            if marker != own
        )
        shell = (
            f"set -eu; {peer_check}: > {own}; sleep 0.05; "
            f"count=$(ls {all_markers} 2>/dev/null | wc -l); "
            f'if [ "$count" -ne 1 ]; then exit 42; fi; '
            f"rm -f {own}; echo done > out_{index}.txt"
        )
        rule_blocks.append(
            f'[[rules]]\nname = "gpu_{index}"\noutput = ["out_{index}.txt"]\n'
            f"shell = '{shell}'\n\n[rules.resources]\ngpu = 1\n"
        )
    workflow = '[workflow]\nname = "claims-gpu-capacity"\n\n' + "\n".join(rule_blocks)

    with tempfile.TemporaryDirectory(prefix="oxo-claims-gpu-") as tmp:
        workflow_path = Path(tmp) / "wf.oxoflow"
        workflow_path.write_text(workflow, encoding="utf-8")
        env = dict(os.environ)
        env["NO_COLOR"] = "1"
        env["OXO_FLOW_AI_CONFIG"] = str(Path(tmp) / "ai-config.json")
        env.pop("OXO_FLOW_MAX_GPUS", None)
        try:
            proc = subprocess.run(
                [
                    str(binary),
                    "run",
                    str(workflow_path),
                    "-j",
                    str(rules),
                    "--max-gpus",
                    str(capacity),
                    "--no-report-snapshot",
                ],
                cwd=tmp,
                env=env,
                capture_output=True,
                text=True,
                timeout=BINARY_TIMEOUT_SECONDS,
                check=False,
            )
        except (OSError, subprocess.TimeoutExpired) as exc:
            raise ClaimError(f"cannot run the GPU-capacity probe: {exc}") from exc
        if proc.returncode != 0:
            detail = (proc.stderr or proc.stdout).strip().splitlines()
            tail = " | ".join(detail[-3:]) or "<no output>"
            raise ClaimError(
                f"the marker-overlap probe failed at capacity {capacity} "
                f"(exit {proc.returncode}): {tail}"
            )
    return {"capacity": capacity, "rules": rules}


def source_directory_count(spec: dict) -> dict[str, int]:
    path = ROOT / spec["path"]
    try:
        count = sum(1 for entry in path.iterdir() if entry.is_dir())
    except OSError as exc:
        raise ClaimError(f"cannot list {spec['path']}: {exc}") from exc
    if count == 0:
        raise ClaimError(f"{spec['path']} contains no directories")
    return {"value": count}


def source_file_regex_count(spec: dict) -> dict[str, int]:
    """Count matches of ``regex`` in ``path`` (unique matches when asked).

    Used to bind a hand-written page label to the entries the same page
    actually presents — e.g. the landing page's gallery count must equal
    the number of gallery cards it links, so the two cannot drift apart.
    """
    text = read_text(spec["path"])
    matches = re.findall(spec["regex"], text, re.MULTILINE)
    if spec.get("unique"):
        matches = list(dict.fromkeys(matches))
    if not matches:
        raise ClaimError(f"{spec['path']}: regex {spec['regex']!r} matched nothing")
    return {"value": len(matches)}


def lookup_json_key(payload: object, dotted_key: str, path: str):
    node = payload
    for part in dotted_key.split("."):
        if not isinstance(node, dict) or part not in node:
            raise ClaimError(f"{path} has no `{dotted_key}` field")
        node = node[part]
    return node


def select_json_row(rows: object, select: dict, path: str, key: str):
    """Pick exactly one dict from a resolved array by a named field.

    The hyperfine JSON stores every timed arm in one `results` array, so a
    positional index would silently retarget the claim when the harness
    reorders arms. Selection by the arm's own command string is
    order-independent and fails closed on zero or duplicate matches.
    """
    if not isinstance(rows, list):
        raise ClaimError(f"{path}#{key}: `select` needs an array")
    field = select.get("field")
    expected = select.get("equals")
    if not field or expected is None:
        raise ClaimError("`select` needs `field` and `equals`")
    matches = [
        row for row in rows if isinstance(row, dict) and row.get(field) == expected
    ]
    if len(matches) != 1:
        raise ClaimError(
            f"{path}#{key}: expected exactly one row with {field}={expected!r}, "
            f"found {len(matches)}"
        )
    return matches[0]


def format_json_value(value: object, fmt: str | None, path: str, key: str) -> str:
    """Render one evidence value as the exact text the docs must carry.

    Formatting is derivation, not transcription: the percentage / scientific
    notation / seconds-millisecond spellings are computed from the committed
    JSON value, so a changed source value changes the required doc string.
    """
    if fmt is None or fmt == "str":
        if isinstance(value, bool):
            return "true" if value else "false"
        if value is None:
            return "null"
        return str(value)
    try:
        number = float(value)
    except (TypeError, ValueError) as exc:
        raise ClaimError(
            f"{path}#{key}: format {fmt!r} needs a number, got {value!r}"
        ) from exc
    if fmt == "percent0":
        return f"{100.0 * number:.0f}%"
    if fmt == "percent2":
        return f"{100.0 * number:.2f}%"
    if fmt == "percent4":
        return f"{100.0 * number:.4f}%"
    if fmt == "fixed3":
        return f"{number:.3f}"
    if fmt == "fixed2":
        return f"{number:.2f}"
    if fmt == "fixed4":
        return f"{number:.4f}"
    if fmt == "fixed6":
        return f"{number:.6f}"
    if fmt == "s2":
        return f"{number:.2f} s"
    if fmt == "s3":
        return f"{number:.3f} s"
    if fmt == "ms0":
        return f"{number * 1000:.0f} ms"
    if fmt == "ms1":
        return f"{number * 1000:.1f} ms"
    if fmt == "e1":
        return f"{number:.1e}"
    if fmt == "e2":
        return f"{number:.2e}"
    if fmt == "e4":
        return f"{number:.4e}"
    if fmt == "holm":
        # The instrument rounds Holm values to six decimal places, so a p that
        # rounds to zero (about <5e-7; [5e-7,1e-6) rounds to 0.000001) is
        # recorded as 0.0. Render that sentinel as the conservative <1e-6
        # bound, never as an exact zero.
        return "< 1e-6" if number == 0.0 else f"{number:.4e}"
    raise ClaimError(f"{path}#{key}: unknown format {fmt!r}")


def source_json_fields(spec: dict) -> dict[str, str]:
    """Read named values (optionally formatted) from committed evidence JSON.

    Each field names its own source file and dotted key so one claim can
    combine, for example, a governed decision JSON with its sensitivity
    companion without copying either number into the registry. An optional
    ``select`` {field, equals} picks exactly one row from a resolved array
    (the shape hyperfine writes under ``results``), and an optional ``value``
    names the subfield to format from the resolved dict or selected row.
    """
    fields = spec.get("fields")
    if not isinstance(fields, list) or not fields:
        raise ClaimError("json_fields needs a non-empty `fields` list")
    payloads: dict[str, object] = {}
    values: dict[str, str] = {}
    for field in fields:
        if not isinstance(field, dict):
            raise ClaimError(f"json_fields entries must be objects, got {field!r}")
        name = field.get("name")
        path = field.get("path")
        key = field.get("key")
        if not name or not path or not key:
            raise ClaimError("each json_fields entry needs name/path/key")
        if name in values:
            raise ClaimError(f"duplicate json_fields name {name!r}")
        if path not in payloads:
            try:
                payloads[path] = json.loads(read_text(path))
            except json.JSONDecodeError as exc:
                raise ClaimError(f"{path} is not valid JSON: {exc}") from exc
        raw = lookup_json_key(payloads[path], key, path)
        select = field.get("select")
        if select is not None:
            if not isinstance(select, dict):
                raise ClaimError(f"{path}#{key}: `select` must be an object")
            raw = select_json_row(raw, select, path, key)
        value_key = field.get("value")
        if value_key is not None:
            if not isinstance(value_key, str):
                raise ClaimError(f"{path}#{key}: `value` must be a string")
            if not isinstance(raw, dict) or value_key not in raw:
                raise ClaimError(f"{path}#{key}: no `{value_key}` field to read")
            raw = raw[value_key]
        values[name] = format_json_value(raw, field.get("format"), path, key)
    return values


SOURCES = {
    "cli_help_subcommands": source_cli_help_subcommands,
    "cli_script_fingerprint_probe": source_cli_script_fingerprint_probe,
    "cli_diagnostics_count": source_cli_diagnostics_count,
    "rust_const_strings": source_rust_const_strings,
    "regex_unique": source_regex_unique,
    "json_number": source_json_number,
    "openapi_counts": source_openapi_counts,
    "directory_count": source_directory_count,
    "file_regex_count": source_file_regex_count,
    "json_fields": source_json_fields,
    "cli_gpu_capacity_probe": source_cli_gpu_capacity_probe,
}


def render(template: str, values: dict[str, object]) -> str:
    rendered = template
    for key, value in values.items():
        rendered = rendered.replace("{" + key + "}", str(value))
    unresolved = re.findall(r"\{[a-z_]+\}", rendered)
    if unresolved:
        raise ClaimError(
            f"unresolved placeholder(s) {sorted(set(unresolved))} in {template!r}"
        )
    return rendered


def as_list(value: object) -> list[str]:
    if value is None:
        return []
    if isinstance(value, str):
        return [value]
    if isinstance(value, list) and all(isinstance(item, str) for item in value):
        return value
    raise ClaimError(f"expected a string or list of strings, got {value!r}")


def check_claim(claim: dict) -> tuple[list[str], dict[str, object]]:
    """Return (failure strings, computed source values) for one claim."""
    failures: list[str] = []
    source = claim.get("source")
    values: dict[str, object] = {}
    if source is not None:
        kind = source.get("kind")
        handler = SOURCES.get(kind)
        if handler is None:
            raise ClaimError(f"{claim['id']}: unknown source kind {kind!r}")
        try:
            values = handler(source)
        except ClaimError as exc:
            return [f"source: {exc}"], values
        for key, minimum in (source.get("min") or {}).items():
            if not isinstance(values.get(key), int) or values[key] < minimum:
                failures.append(
                    f"source: {key}={values.get(key)!r} is below the documented "
                    f"floor {minimum}"
                )
        for key, maximum in (source.get("max") or {}).items():
            if not isinstance(values.get(key), int) or values[key] > maximum:
                failures.append(
                    f"source: {key}={values.get(key)!r} exceeds the documented "
                    f"ceiling {maximum}"
                )

    for check in claim.get("checks", []):
        path = check.get("path")
        if not path:
            raise ClaimError(f"{claim['id']}: a check has no path")
        text = read_text(path)
        lines = text.splitlines()

        for needle in as_list(check.get("contains")):
            rendered = render(needle, values)
            if rendered not in text:
                failures.append(f"{path}: missing {rendered!r}")

        for pattern in as_list(check.get("regex")):
            rendered = render(pattern, values)
            if re.search(rendered, text, re.MULTILINE) is None:
                failures.append(f"{path}: regex did not match {rendered!r}")

        for needle in as_list(check.get("not_contains")):
            rendered = render(needle, values)
            if rendered in text:
                failures.append(f"{path}: forbidden stale text {rendered!r}")

        row_prefix = check.get("row_starts_with")
        if row_prefix is not None:
            prefix = render(row_prefix, values)
            row = next((line for line in lines if line.startswith(prefix)), None)
            if row is None:
                failures.append(f"{path}: no row starts with {prefix!r}")
            else:
                for needle in as_list(check.get("row_contains")):
                    rendered = render(needle, values)
                    if rendered not in row:
                        failures.append(
                            f"{path}: row {prefix!r} is missing {rendered!r}"
                        )
                for needle in as_list(check.get("row_not_contains")):
                    rendered = render(needle, values)
                    if rendered in row:
                        failures.append(
                            f"{path}: row {prefix!r} carries forbidden stale text "
                            f"{rendered!r}"
                        )

    return failures, values


def main() -> int:
    try:
        registry = json.loads(read_text("docs/claims.json"))
    except json.JSONDecodeError as exc:
        print(f"claims-check: FAIL - docs/claims.json is not valid JSON: {exc}", file=sys.stderr)
        return 2

    claims = registry.get("claims")
    if not isinstance(claims, list) or not claims:
        print("claims-check: FAIL - docs/claims.json defines no claims", file=sys.stderr)
        return 2

    failures: list[tuple[str, list[str]]] = []
    assertion_count = 0
    for claim in claims:
        claim_id = claim.get("id")
        if not claim_id:
            print("claims-check: FAIL - a claim has no id", file=sys.stderr)
            return 2
        assertion_count += len(claim.get("checks", []))
        try:
            claim_failures, values = check_claim(claim)
        except ClaimError as exc:
            claim_failures, values = [str(exc)], {}
        if claim_failures:
            failures.append((claim_id, claim_failures))
        else:
            print(f"[ok] {claim_id}" + (f" = {values}" if values else ""))

    if failures:
        for claim_id, claim_failures in failures:
            print(f"[FAIL] {claim_id}")
            for failure in claim_failures:
                print(f"  - {failure}")
        print(
            f"claims-check: FAIL - {len(failures)} of {len(claims)} claim(s) drifted "
            f"across {assertion_count} assertion(s); fix the docs or the claim registry"
        )
        return 1

    print(
        f"claims-check: PASS - {len(claims)} claims / {assertion_count} assertions "
        "match their machine-readable sources"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
