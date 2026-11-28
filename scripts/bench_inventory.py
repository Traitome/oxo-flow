#!/usr/bin/env python3
"""bench_inventory.py - generate/check the criterion bench inventory.

`crates/oxo-flow-core/benches/BENCHMARKS.md` used to carry a hand-written
inventory of the criterion suite. It silently drifted from the source: the
`header_inspect_bench` target was missing from the table and per-file
function/measurement counts were wrong. This script derives the inventory
from the only two authorities that exist:

  * `crates/oxo-flow-core/Cargo.toml` — the `[[bench]] harness = false`
    targets. A bench file without an entry compiles against libtest and
    reports "0 tests", so the target list is part of the contract.
  * each `crates/oxo-flow-core/benches/*.rs` file — the functions passed to
    `criterion_group!` and the `.bench_function` / `.bench_with_input`
    registration sites. A registration site inside a `for` loop over an
    array literal expands to one runtime criterion ID per element
    (`dag_scale_bench.rs`: 3 sites x 4 sizes = 12 IDs); the estimator
    follows those literal loops.

The managed Markdown block in BENCHMARKS.md is delimited by the markers
below. `--check` fails when the committed block differs from generated
output, when a target has no file, or when a bench file has no target.
`--write` regenerates the block.

Usage:
    python3 scripts/bench_inventory.py --check   (make bench-docs-check)
    python3 scripts/bench_inventory.py --write   (make bench-docs-write)
    python3 scripts/bench_inventory.py --print

Exit: 0 = in sync; 1 = drift or an unusable bench tree.
"""

from __future__ import annotations

import argparse
import difflib
import re
import sys
from dataclasses import dataclass
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
CORE_CRATE = Path("crates") / "oxo-flow-core"
CARGO_TOML = CORE_CRATE / "Cargo.toml"
BENCH_DIR = CORE_CRATE / "benches"
DOC = BENCH_DIR / "BENCHMARKS.md"

BEGIN_MARKER = "<!-- BEGIN GENERATED BENCH INVENTORY (scripts/bench_inventory.py) -->"
END_MARKER = "<!-- END GENERATED BENCH INVENTORY -->"

_REGISTRATION_RE = re.compile(r"\.\s*bench_(?:function|with_input)\s*\(")
# A `for` header that iterates an array literal, e.g.
#   for (name, wf) in [("10_rules", &wf_10), ...] {
# The header itself may not contain braces; the body brace is found after
# the matching `]`.
_FOR_ARRAY_RE = re.compile(r"\bfor\b[^{}]*?\bin\s*\[", re.S)
_FOR_ANY_RE = re.compile(r"\bfor\b[^{}]*\{", re.S)
_GROUP_RE = re.compile(r"criterion_group!\s*\(")
_IDENTIFIER_RE = re.compile(r"^[A-Za-z_][A-Za-z0-9_:]*$")


class InventoryError(Exception):
    """The bench tree cannot be inventoried."""


@dataclass(frozen=True)
class BenchRow:
    target: str
    functions: int
    sites: int
    runtime_ids: int
    scope: str


@dataclass(frozen=True)
class Inventory:
    rows: tuple[BenchRow, ...]

    @property
    def totals(self) -> tuple[int, int, int, int]:
        return (
            len(self.rows),
            sum(row.functions for row in self.rows),
            sum(row.sites for row in self.rows),
            sum(row.runtime_ids for row in self.rows),
        )


def strip_comments(source: str) -> str:
    """Remove Rust line/block comments while preserving string literals."""
    out: list[str] = []
    index = 0
    length = len(source)
    in_line = False
    in_block = False
    in_string = False
    while index < length:
        char = source[index]
        nxt = source[index + 1] if index + 1 < length else ""
        if in_line:
            if char == "\n":
                in_line = False
                out.append(char)
            index += 1
            continue
        if in_block:
            if char == "*" and nxt == "/":
                in_block = False
                index += 2
            else:
                if char == "\n":
                    out.append(char)
                index += 1
            continue
        if in_string:
            out.append(char)
            if char == "\\" and index + 1 < length:
                out.append(source[index + 1])
                index += 2
                continue
            if char == '"':
                in_string = False
            index += 1
            continue
        if char == "/" and nxt == "/":
            in_line = True
            index += 2
            continue
        if char == "/" and nxt == "*":
            in_block = True
            index += 2
            continue
        if char == '"':
            in_string = True
        out.append(char)
        index += 1
    return "".join(out)


def _find_matching(text: str, start: int, open_char: str, close_char: str) -> int:
    """Return the index of the bracket matching `text[start]`, or raise."""
    if start >= len(text) or text[start] != open_char:
        raise InventoryError(f"expected {open_char!r} at offset {start}")
    depth = 0
    in_string = False
    index = start
    while index < len(text):
        char = text[index]
        if in_string:
            if char == "\\":
                index += 2
                continue
            if char == '"':
                in_string = False
            index += 1
            continue
        if char == '"':
            in_string = True
        elif char == open_char:
            depth += 1
        elif char == close_char:
            depth -= 1
            if depth == 0:
                return index
        index += 1
    raise InventoryError(f"unbalanced {open_char!r} starting at offset {start}")


def split_top_level(text: str) -> list[str]:
    """Split on commas that are not nested in brackets or string literals."""
    parts: list[str] = []
    start = 0
    depth = 0
    in_string = False
    index = 0
    while index < len(text):
        char = text[index]
        if in_string:
            if char == "\\":
                index += 2
                continue
            if char == '"':
                in_string = False
            index += 1
            continue
        if char == '"':
            in_string = True
        elif char in "([{":
            depth += 1
        elif char in ")]}":
            depth -= 1
        elif char == "," and depth == 0:
            parts.append(text[start:index])
            start = index + 1
        index += 1
    tail = text[start:]
    if tail.strip():
        parts.append(tail)
    return parts


def _literal_element(element: str) -> bool:
    element = element.strip()
    if not element:
        return False
    if element.startswith("(") and element.endswith(")"):
        return True
    if re.fullmatch(r'"(?:\\.|[^"\\])*"', element):
        return True
    if re.fullmatch(r"-?\d+(?:\.\d+)?", element):
        return True
    return element in {"true", "false"}


def _literal_iterations(elements: list[str]) -> int | None:
    if not elements or not all(_literal_element(element) for element in elements):
        return None
    return len(elements)


def _has_dynamic_registration_loop(text: str) -> bool:
    """True when a non-array-literal loop contains a bench registration."""
    position = 0
    for match in _FOR_ANY_RE.finditer(text):
        if match.start() < position:
            continue
        body_start = match.end() - 1
        header = text[match.start() : body_start]
        if re.search(r"\bin\s*\[", header):
            # Array-literal loops are expanded by estimate_runtime_ids.
            body_end = _find_matching(text, body_start, "{", "}")
            position = body_end + 1
            continue
        body_end = _find_matching(text, body_start, "{", "}")
        if _REGISTRATION_RE.search(text[body_start : body_end]):
            return True
        position = body_end + 1
    return False


def estimate_runtime_ids(text: str) -> tuple[int, int, bool]:
    """Return (registration sites, runtime IDs, saw_dynamic_loop).

    `text` must already have comments stripped. Array-literal `for` loops
    multiply the runtime IDs of their body; any other loop is counted once
    (and reported as dynamic so the caller can disclose the limitation).
    """
    sites = 0
    runtime = 0
    dynamic = False
    position = 0
    while True:
        match = _FOR_ARRAY_RE.search(text, position)
        if match is None:
            tail_sites = len(_REGISTRATION_RE.findall(text[position:]))
            return (
                sites + tail_sites,
                runtime + tail_sites,
                dynamic or _has_dynamic_registration_loop(text),
            )
        outside = text[position : match.start()]
        outside_sites = len(_REGISTRATION_RE.findall(outside))
        sites += outside_sites
        runtime += outside_sites
        bracket_start = match.end() - 1
        bracket_end = _find_matching(text, bracket_start, "[", "]")
        iterations = _literal_iterations(
            split_top_level(text[bracket_start + 1 : bracket_end])
        )
        body_start = text.find("{", bracket_end)
        if body_start < 0:
            raise InventoryError("loop over an array literal has no body")
        body_end = _find_matching(text, body_start, "{", "}")
        body_sites, body_runtime, body_dynamic = estimate_runtime_ids(
            text[body_start + 1 : body_end]
        )
        sites += body_sites
        dynamic = dynamic or body_dynamic
        if iterations is None:
            dynamic = True
            runtime += body_runtime
        else:
            runtime += iterations * body_runtime
        position = body_end + 1


def parse_criterion_functions(source: str) -> list[str]:
    """Return the benchmark function names registered in `criterion_group!`."""
    match = _GROUP_RE.search(source)
    if match is None:
        raise InventoryError("no criterion_group! invocation found")
    open_index = match.end() - 1
    close_index = _find_matching(source, open_index, "(", ")")
    items = split_top_level(source[open_index + 1 : close_index])
    if len(items) < 2:
        raise InventoryError("criterion_group! registers no benchmark functions")
    functions: list[str] = []
    for item in items[1:]:
        name = item.strip()
        if not name:
            continue
        if not _IDENTIFIER_RE.fullmatch(name):
            raise InventoryError(
                f"criterion_group! entry is not a function name: {name!r}"
            )
        functions.append(name)
    if not functions:
        raise InventoryError("criterion_group! registers no benchmark functions")
    return functions


def module_summary(source: str) -> str:
    """Use the first module-doc line as the inventory scope summary."""
    for line in source.splitlines():
        stripped = line.strip()
        if not stripped.startswith("//!"):
            continue
        text = stripped[3:].strip()
        if not text:
            continue
        lower = text.lower()
        if lower.startswith("benchmark:"):
            text = text[len("benchmark:") :].strip()
        return text.rstrip(".")
    return "(no module summary)"


def analyze_source(source: str) -> tuple[list[str], int, int, bool]:
    stripped = strip_comments(source)
    functions = parse_criterion_functions(stripped)
    sites, runtime_ids, dynamic = estimate_runtime_ids(stripped)
    return functions, sites, runtime_ids, dynamic


def parse_bench_targets(cargo_toml: str) -> list[str]:
    targets: list[str] = []
    for block in re.findall(r"\[\[bench\]\](.*?)(?=\n\s*\[|\Z)", cargo_toml, re.S):
        match = re.search(r'^\s*name\s*=\s*"([^"]+)"', block, re.M)
        if match is None:
            raise InventoryError("a [[bench]] block has no name")
        name = match.group(1)
        if not re.search(r"^\s*harness\s*=\s*false\s*$", block, re.M):
            raise InventoryError(
                f"[[bench]] target {name!r} must set harness = false; a "
                "libtest-harness bench reports 0 tests and rejects criterion "
                "flags, so it cannot be part of this inventory or gate"
            )
        if name in targets:
            raise InventoryError(f"duplicate [[bench]] target: {name}")
        targets.append(name)
    if not targets:
        raise InventoryError("no [[bench]] targets found in Cargo.toml")
    return targets


def collect_inventory(repo_root: Path = ROOT) -> Inventory:
    cargo_path = repo_root / CARGO_TOML
    bench_dir = repo_root / BENCH_DIR
    try:
        cargo_toml = cargo_path.read_text(encoding="utf-8")
    except OSError as exc:
        raise InventoryError(f"cannot read {CARGO_TOML}: {exc}") from exc
    targets = parse_bench_targets(cargo_toml)
    source_files = sorted(path.name for path in bench_dir.glob("*.rs"))

    problems: list[str] = []
    for target in targets:
        if f"{target}.rs" not in source_files:
            problems.append(
                f"[[bench]] target {target!r} has no benches/{target}.rs file"
            )
    for filename in source_files:
        if filename.removesuffix(".rs") not in targets:
            problems.append(
                f"benches/{filename} has no [[bench]] entry in Cargo.toml "
                "(it would report 0 tests instead of running)"
            )
    rows: list[BenchRow] = []
    for target in targets:
        path = bench_dir / f"{target}.rs"
        if not path.exists():
            continue
        source = path.read_text(encoding="utf-8")
        try:
            functions, sites, runtime_ids, dynamic = analyze_source(source)
        except InventoryError as exc:
            problems.append(f"benches/{target}.rs: {exc}")
            continue
        if dynamic:
            problems.append(
                f"benches/{target}.rs registers benchmarks inside a loop whose "
                "iteration count cannot be derived from an array literal; the "
                "runtime ID count would be wrong"
            )
        rows.append(
            BenchRow(
                target=target,
                functions=len(functions),
                sites=sites,
                runtime_ids=runtime_ids,
                scope=module_summary(source),
            )
        )
    if problems:
        raise InventoryError("\n".join(problems))
    return Inventory(rows=tuple(rows))


def render_block(inventory: Inventory) -> str:
    targets, functions, sites, runtime_ids = inventory.totals
    lines = [
        BEGIN_MARKER,
        "",
        "Generated from `crates/oxo-flow-core/Cargo.toml` (`[[bench]]`",
        "`harness = false` targets) and each bench source (`criterion_group!` entry",
        "functions, benchmark registration sites, and array-literal loop expansion).",
        "Do not edit by hand: run `python3 scripts/bench_inventory.py --write`",
        "(`make bench-docs-write`) and commit the result. `make bench-docs-check`",
        "fails when this block drifts from the source or when a `benches/*.rs` file",
        "and a `[[bench]]` entry disagree.",
        "",
        "| Bench target | Criterion entry functions | Registration sites | Runtime criterion IDs | Scope |",
        "|---|---:|---:|---:|---|",
    ]
    for row in inventory.rows:
        lines.append(
            f"| `{row.target}.rs` | {row.functions} | {row.sites} | "
            f"{row.runtime_ids} | {row.scope} |"
        )
    expanded = [row for row in inventory.rows if row.runtime_ids != row.sites]
    if expanded:
        details = []
        for row in expanded:
            factor = (
                row.runtime_ids // row.sites if row.sites and row.runtime_ids % row.sites == 0 else None
            )
            if factor is not None:
                details.append(f"`{row.target}.rs`: {row.sites} sites x {factor} = {row.runtime_ids} IDs")
            else:
                details.append(f"`{row.target}.rs`: {row.sites} -> {row.runtime_ids} IDs")
        expansion_note = "Runtime IDs expand array-literal `for` loops: " + "; ".join(details) + "."
    else:
        expansion_note = "No bench currently registers inside a loop."
    lines.extend(
        [
            "",
            f"**Totals: {targets} binary targets, {functions} criterion entry "
            f"functions, {sites} registration sites, {runtime_ids} runtime "
            "criterion IDs.**",
            "",
            expansion_note,
            "",
            "`cargo bench --locked -p oxo-flow-core -- --list` enumerates the IDs",
            "criterion will execute.",
            "",
            END_MARKER,
        ]
    )
    return "\n".join(lines) + "\n"


def extract_block(document: str) -> tuple[int, int]:
    begin = document.find(BEGIN_MARKER)
    end = document.find(END_MARKER)
    if begin < 0 or end < 0 or end < begin:
        raise InventoryError(
            f"{DOC} is missing the generated inventory markers "
            f"({BEGIN_MARKER!r} / {END_MARKER!r})"
        )
    return begin, end + len(END_MARKER)


def check(repo_root: Path = ROOT) -> str | None:
    """Return a unified diff when the document drifts, else None."""
    inventory = collect_inventory(repo_root)
    generated = render_block(inventory)
    doc_path = repo_root / DOC
    try:
        document = doc_path.read_text(encoding="utf-8")
    except OSError as exc:
        raise InventoryError(f"cannot read {DOC}: {exc}") from exc
    begin, end = extract_block(document)
    committed = document[begin:end]
    if committed == generated.rstrip("\n"):
        return None
    diff = difflib.unified_diff(
        committed.splitlines(),
        generated.rstrip("\n").splitlines(),
        fromfile=f"{DOC} (committed)",
        tofile=f"{DOC} (generated)",
        lineterm="",
    )
    return "\n".join(diff) + "\n"


def write(repo_root: Path = ROOT) -> None:
    inventory = collect_inventory(repo_root)
    generated = render_block(inventory)
    doc_path = repo_root / DOC
    document = doc_path.read_text(encoding="utf-8")
    begin, end = extract_block(document)
    updated = document[:begin] + generated.rstrip("\n") + document[end:]
    if updated == document:
        print(f"{doc_path.relative_to(repo_root).as_posix()} is already up to date")
        return
    doc_path.write_text(updated, encoding="utf-8")
    print(f"updated {doc_path.relative_to(repo_root).as_posix()}")


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    action = parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--check", action="store_true", help="fail on drift")
    action.add_argument("--write", action="store_true", help="regenerate the block")
    action.add_argument("--print", action="store_true", help="print the block")
    action.add_argument(
        "--list-targets",
        action="store_true",
        help="print the [[bench]] target names, one per line",
    )
    parser.add_argument(
        "--repo-root",
        type=Path,
        default=ROOT,
        help="repository root (defaults to this script's parent)",
    )
    parser.add_argument(
        "--cargo-toml",
        type=Path,
        help="Cargo.toml read by --list-targets (default: <repo-root>/crates/oxo-flow-core/Cargo.toml)",
    )
    args = parser.parse_args(argv)
    try:
        if args.print:
            print(render_block(collect_inventory(args.repo_root)), end="")
        elif args.list_targets:
            cargo_path = args.cargo_toml or (args.repo_root / CARGO_TOML)
            try:
                cargo_toml = cargo_path.read_text(encoding="utf-8")
            except OSError as exc:
                raise InventoryError(f"cannot read {cargo_path}: {exc}") from exc
            targets = parse_bench_targets(cargo_toml)
            print("\n".join(targets))
        elif args.write:
            write(args.repo_root)
        else:
            diff = check(args.repo_root)
            if diff is not None:
                sys.stderr.write(diff)
                sys.stderr.write(
                    "\nbench inventory drift: regenerate with "
                    "`make bench-docs-write` and review the diff\n"
                )
                return 1
            print("bench inventory in sync")
    except InventoryError as exc:
        sys.stderr.write(f"bench inventory error: {exc}\n")
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
