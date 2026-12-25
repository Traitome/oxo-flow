#!/usr/bin/env python3
"""check_doc_diagrams.py - fail when a documented pipeline diagram drifts from the engine DAG.

The gallery "Pipeline Overview" Mermaid diagrams and the tutorial overview
diagrams are hand-maintained copies of the workflow DAG. They drifted: the
simple-variant-calling and typed-variant-calling diagrams omitted the
`mark_duplicates -> apply_bqsr` edge, the 16s-qiime2 and cohort-analysis
diagrams omitted a producer (`core_diversity`, `haplotype_caller`), the
paired-experiment-control-pairs diagram hid the template-level cross-branch
edges, and the variant-calling tutorial split one `align` rule into two
boxes. Every one of those was invisible to the markdown/strict-build gates
because the Mermaid renders fine either way.

This gate derives the expected DAG from the only authority that exists: the
built `oxo-flow graph -f mermaid` command.

  * Gallery pages that include an `examples/gallery/*.oxoflow` snapshot are
    compared against the **template** DAG (`oxo-flow graph`), or the
    **expanded** runtime DAG (`oxo-flow graph --expanded`) for the three
    pages whose diagrams deliberately show per-sample / per-chunk instances
    and say so in their prose (`EXPANDED_PAGES`). `transform-operator.md`
    shows only the Mode A transform expansion and states that the isolated
    Mode B `parallel_qc_chr*` rules are omitted for readability
    (`OMITTED_RULE_PREFIXES`); an omitted rule must be truly isolated — if
    it gains an edge the gate fails.
  * Tutorial overview pages compare against their inline workflow TOML
    (`TUTORIAL_PAGES`): the first `toml` fence containing `[workflow]` is
    written to a temporary directory and passed to `graph`. Tutorial box
    labels may carry a tool suffix (`trim_reads (fastp, ...)`); the rule
    name is the label up to the first ` (`.

Node identity is the node label's first line (text before `<br>`); edge
labels (biological types) are ignored — the gate cares about topology.
Non-flowchart Mermaid diagrams elsewhere in the docs are illustrative and
out of scope.

Usage:  python3 -I scripts/check_doc_diagrams.py   (make docs-diagrams-check)
Exit:   0 = every diagram matches the engine DAG; 1 = drift or parse error;
        2 = malformed configuration or missing binary.

The gate is stdlib-only, makes no network calls, never writes inside the
repository, and runs after `make build` because it executes the built CLI.
"""

from __future__ import annotations

import os
import re
import subprocess
import sys
import tempfile
from dataclasses import dataclass
from pathlib import Path
from typing import Callable, NamedTuple

ROOT = Path(__file__).resolve().parent.parent
DOCS_ROOT = Path("docs/guide/src")
BINARY = Path("target/debug/oxo-flow")
BINARY_TIMEOUT_SECONDS = 60

# Pages whose diagram shows the expanded runtime DAG (`graph --expanded`).
EXPANDED_PAGES: tuple[str, ...] = (
    "parallel-samples.md",
    "scatter-gather.md",
    "transform-operator.md",
)
# Isolated expanded rules that a page deliberately leaves out of its diagram.
OMITTED_RULE_PREFIXES: dict[str, tuple[str, ...]] = {
    "transform-operator.md": ("parallel_qc",),
}
# Tutorial pages whose diagram describes the inline `[workflow]` TOML block.
TUTORIAL_PAGES: tuple[str, ...] = ("first-workflow.md", "variant-calling.md")

_ID = r"[A-Za-z_][A-Za-z0-9_]*"
_NODE_RE = re.compile(
    rf"^({_ID})\s*(?:(?P<sub>\[\[.*?\]\])|(?P<sq>\[\".*?\"\])|(?P<rect>\[.*?\])"
    r"|(?P<circ>\(\(.*?\)\))|(?P<rnd>\(\".*?\"\))|(?P<paren>\(.*?\))|(?P<diam>\{.*?\}))?$",
    re.S,
)
_EDGE_RE = re.compile(
    r"""
    (?:
        -->\s*\|(?P<l1>[^|]*)\|
      | -\.->\s*\|(?P<l3>[^|]*)\|
      | ==>\s*\|(?P<l4>[^|]*)\|
      | --\s+(?P<l2>.+?)\s+-->
      | -->| -\.->| ==>
    )
    """,
    re.X,
)
_SKIP_LINE_RE = re.compile(r"^(classDef|class|style|linkStyle|click)\b")
_SUBGRAPH_RE = re.compile(r"^subgraph\s+(.*)$")
_MERMAID_BLOCK_RE = re.compile(r"```mermaid\n(.*?)```", re.S)
_TOML_BLOCK_RE = re.compile(r"```toml\n(.*?)```", re.S)
_INCLUDE_RE = re.compile(r'--8<--\s+"([^"]+)"')


class DiagramParseError(ValueError):
    """A Mermaid block or engine output is outside the supported flowchart subset."""


class Edge(NamedTuple):
    src: str
    dst: str
    label: str


def _split_node(token: str) -> tuple[str, str | None]:
    token = token.strip()
    match = _NODE_RE.match(token)
    if not match:
        raise DiagramParseError(f"cannot parse node reference: {token!r}")
    node_id = match.group(1)
    for shape in ("sub", "sq", "rect", "circ", "rnd", "paren", "diam"):
        raw = match.group(shape)
        if raw is not None:
            break
    else:
        return node_id, None
    inner = raw[2:-2] if shape in ("sub", "circ") else raw[1:-1]
    if len(inner) >= 2 and inner[0] == inner[-1] and inner[0] in "\"'":
        inner = inner[1:-1]
    return node_id, inner.strip()


def parse_flowchart(source: str) -> tuple[dict[str, str], list[Edge]]:
    """Parse a Mermaid flowchart into ({node id: label}, [edges]).

    Supports the subset the docs use: node shapes (`[]`, `[""]`, `[[]]`,
    `(())`, `()`, `{}`), edge operators (`-->`, `-->|label|`, `-.->`, `==>`,
    `-- text -->`), chained edges, subgraph blocks, and standalone node
    declarations. Comments and class/style directives are skipped.
    """
    nodes: dict[str, str] = {}
    edges: list[Edge] = []
    header = None
    for lineno, raw_line in enumerate(source.splitlines(), 1):
        line = raw_line.strip()
        if not line or line.startswith("%%"):
            continue
        if header is None:
            header = line
            if not re.match(r"^(graph|flowchart)\b", header):
                raise DiagramParseError(f"not a flowchart: {header!r}")
            continue
        if line.startswith("direction ") or line == "end":
            continue
        if _SUBGRAPH_RE.match(line) or _SKIP_LINE_RE.match(line):
            continue
        for stmt in (part.strip() for part in line.split(";") if part.strip()):
            _parse_statement(stmt, nodes, edges, lineno)
    if header is None:
        raise DiagramParseError("empty diagram")
    return nodes, edges


def _parse_statement(
    stmt: str, nodes: dict[str, str], edges: list[Edge], lineno: int
) -> None:
    tokens: list[tuple[str, str]] = []
    index = 0
    for match in _EDGE_RE.finditer(stmt):
        chunk = stmt[index : match.start()].strip()
        if not chunk:
            raise DiagramParseError(f"edge operator without a left node at line {lineno}: {stmt!r}")
        tokens.append(("node", chunk))
        label = next((group for group in match.groups() if group is not None), "")
        tokens.append(("op", label.strip()))
        index = match.end()
    tail = stmt[index:].strip()
    if tail:
        tokens.append(("node", tail))
    elif tokens and tokens[-1][0] == "op":
        raise DiagramParseError(f"dangling edge at line {lineno}: {stmt!r}")
    if not tokens:
        return
    ids: list[str] = []
    for kind, value in tokens:
        if kind != "node":
            continue
        node_id, text = _split_node(value)
        if text is not None:
            previous = nodes.get(node_id)
            if previous is not None and previous != text:
                raise DiagramParseError(
                    f"node {node_id} re-labelled at line {lineno}: {previous!r} vs {text!r}"
                )
            nodes[node_id] = text
        elif node_id not in nodes:
            nodes[node_id] = node_id
        ids.append(node_id)
    labels = [value for kind, value in tokens if kind == "op"]
    for src, dst, label in zip(ids, ids[1:], labels):
        edges.append(Edge(src, dst, label))


def first_label(text: str) -> str:
    """The node label's identifying first line: text before any `<br>`."""
    text = text.strip()
    if len(text) >= 2 and text[0] == text[-1] and text[0] in "\"'":
        text = text[1:-1]
    return re.split(r"<br\s*/?>|\n", text, maxsplit=1)[0].strip()


def tutorial_rule_name(label: str) -> str:
    """Tutorial boxes read `rule_name (tool, ...)`; the engine knows the rule name."""
    return first_label(label).split(" (", 1)[0].strip()


def compare_diagram(
    page_source: str,
    engine_source: str,
    *,
    omitted_prefixes: tuple[str, ...] = (),
    label_normalizer: Callable[[str], str] | None = None,
) -> list[str]:
    """Return a list of topology differences between the page and engine diagrams.

    Node identity is the first line of the label (normalized by
    `label_normalizer`); edge labels are ignored. Isolated engine rules whose
    name starts with one of `omitted_prefixes` may be left out of the page
    diagram, but only while they stay isolated — an omitted rule that gains
    an edge is reported.
    """
    page_nodes, page_edges = parse_flowchart(page_source)
    engine_nodes, engine_edges = parse_flowchart(engine_source)
    normalize = label_normalizer or first_label
    page_name = {node_id: normalize(text) for node_id, text in page_nodes.items()}
    engine_name = {node_id: first_label(text) for node_id, text in engine_nodes.items()}

    page_edge_set = {
        (page_name[edge.src], page_name[edge.dst]) for edge in page_edges
    }
    engine_edge_set = {
        (engine_name[edge.src], engine_name[edge.dst]) for edge in engine_edges
    }

    def is_omitted(name: str) -> bool:
        return any(name.startswith(prefix) for prefix in omitted_prefixes)

    page_names = set(page_name.values())
    engine_names = set(engine_name.values())
    engine_connected = {name for edge in engine_edge_set for name in edge}
    page_connected = {name for edge in page_edge_set for name in edge}

    problems: list[str] = []
    for name in sorted(engine_names - page_names):
        if is_omitted(name):
            if name in engine_connected or name in page_connected:
                problems.append(
                    f"omitted rule {name} is not isolated in the engine DAG; "
                    "draw it or drop it from OMITTED_RULE_PREFIXES"
                )
            continue
        problems.append(f"missing node {name}")
    for name in sorted(page_names - engine_names):
        problems.append(f"unknown node {name} (not a rule in the workflow)")
    for src, dst in sorted(engine_edge_set - page_edge_set):
        problems.append(f"missing edge {src} -> {dst}")
    for src, dst in sorted(page_edge_set - engine_edge_set):
        problems.append(f"unexpected edge {src} -> {dst}")
    return problems


def engine_graph(workflow: Path, *, expanded: bool, env: dict[str, str]) -> str:
    command = [str(ROOT / BINARY), "graph", "-f", "mermaid"]
    if expanded:
        command.append("--expanded")
    command.append(str(workflow))
    try:
        proc = subprocess.run(
            command,
            cwd=ROOT,
            env=env,
            capture_output=True,
            text=True,
            timeout=BINARY_TIMEOUT_SECONDS,
            check=False,
        )
    except (OSError, subprocess.TimeoutExpired) as exc:
        raise DiagramParseError(f"cannot run {' '.join(command)}: {exc}") from exc
    if proc.returncode != 0:
        stderr = proc.stderr.strip() or "<no stderr>"
        raise DiagramParseError(
            f"`oxo-flow graph` exited {proc.returncode} for {workflow}: {stderr}"
        )
    return proc.stdout


def _base_env(tmp: Path) -> dict[str, str]:
    env = dict(os.environ)
    env["NO_COLOR"] = "1"
    env["OXO_FLOW_AI_CONFIG"] = str(tmp / "ai_config.json")
    return env


@dataclass(frozen=True)
class Target:
    page: Path
    diagram: str
    engine: str
    expanded: bool


def discover_targets(env: dict[str, str], tmp: Path) -> list[Target]:
    """Collect every comparable (page diagram, engine output) pair."""
    gallery_dir = ROOT / DOCS_ROOT / "gallery"
    tutorial_dir = ROOT / DOCS_ROOT / "tutorials"
    targets: list[Target] = []
    seen_config: set[str] = set()
    for page in sorted(gallery_dir.glob("*.md")):
        diagrams = _MERMAID_BLOCK_RE.findall(page.read_text(encoding="utf-8"))
        includes = [
            entry
            for entry in _INCLUDE_RE.findall(page.read_text(encoding="utf-8"))
            if entry.startswith("examples/gallery/")
        ]
        configured = page.name in EXPANDED_PAGES or page.name in OMITTED_RULE_PREFIXES
        if configured:
            seen_config.add(page.name)
            if not diagrams:
                raise DiagramParseError(f"{page.name} is configured for the diagram gate but has no mermaid block")
            if not includes:
                raise DiagramParseError(
                    f"{page.name} is configured for the diagram gate but has no examples/gallery include"
                )
        if not includes or not diagrams:
            continue
        expanded = page.name in EXPANDED_PAGES
        engine = engine_graph(ROOT / includes[0], expanded=expanded, env=env)
        for diagram in diagrams:
            targets.append(Target(page, diagram, engine, expanded))
    for page_name in TUTORIAL_PAGES:
        page = tutorial_dir / page_name
        if not page.is_file():
            raise DiagramParseError(f"configured tutorial page is missing: {page_name}")
        text = page.read_text(encoding="utf-8")
        diagrams = _MERMAID_BLOCK_RE.findall(text)
        if not diagrams:
            raise DiagramParseError(f"{page_name} is configured for the diagram gate but has no mermaid block")
        workflow_text = next(
            (block for block in _TOML_BLOCK_RE.findall(text) if "[workflow]" in block),
            None,
        )
        if workflow_text is None:
            raise DiagramParseError(f"{page_name} has no `[workflow]` toml block for its diagram")
        workflow = tmp / f"{page.stem}.oxoflow"
        workflow.write_text(workflow_text, encoding="utf-8")
        engine = engine_graph(workflow, expanded=False, env=env)
        for diagram in diagrams:
            targets.append(Target(page, diagram, engine, False))
    missing_config = (
        set(EXPANDED_PAGES) | set(OMITTED_RULE_PREFIXES)
    ) - seen_config
    for page_name in sorted(missing_config):
        raise DiagramParseError(f"configured gallery page not found: {page_name}")
    return targets


def check_all() -> tuple[int, list[str]]:
    """Run the gate; return (diagram count, failure messages)."""
    binary = ROOT / BINARY
    if not binary.is_file():
        raise DiagramParseError(
            f"missing binary {BINARY} - run `make docs-diagrams-check` (its prerequisite builds target/debug/oxo-flow)"
        )
    failures: list[str] = []
    count = 0
    with tempfile.TemporaryDirectory(prefix="oxoflow-doc-diagrams-") as raw_tmp:
        tmp = Path(raw_tmp)
        env = _base_env(tmp)
        for target in discover_targets(env, tmp):
            count += 1
            relative = target.page.relative_to(ROOT)
            try:
                problems = compare_diagram(
                    target.diagram,
                    target.engine,
                    omitted_prefixes=OMITTED_RULE_PREFIXES.get(target.page.name, ()),
                    label_normalizer=(
                        tutorial_rule_name
                        if target.page.parent.name == "tutorials"
                        else None
                    ),
                )
            except DiagramParseError as exc:
                problems = [f"cannot parse diagram: {exc}"]
            mode = "expanded" if target.expanded else "template"
            if problems:
                failures.append(f"[DRIFT] {relative} ({mode} DAG)")
                failures.extend(f"    {problem}" for problem in problems)
            else:
                print(f"[ok] {relative} ({mode} DAG)")
    return count, failures


def main() -> int:
    try:
        count, failures = check_all()
    except DiagramParseError as exc:
        print(f"docs-diagrams-check: FAIL - {exc}", file=sys.stderr)
        return 2
    if failures:
        print("\n".join(failures))
        print(
            f"\ndocs-diagrams-check: FAIL - {len(failures)} problem(s) across the diagrams above; "
            "update the Mermaid diagram to match `oxo-flow graph -f mermaid` "
            "(or `--expanded` where the page documents the expanded DAG)"
        )
        return 1
    print(f"\ndocs-diagrams-check: PASS - {count} pipeline diagrams match the engine DAG")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
