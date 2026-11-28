#!/usr/bin/env python3
"""Path-hygiene gate for committed audit evidence (epic #1445 L2b-1).

Committed evidence under `docs/superpowers/audits/data/**` must not carry
absolute host paths: `/Users/<name>/…` and `/home/<name>/…` leak operator
identities and make the evidence non-portable. Where provenance matters,
neutral placeholders are used instead (`<REPO_ROOT>`, `<ARM_DIR>`,
`<WORK_DIR>`), and commit / binary SHA-256 fields are retained.

Runs under `make eval-tests`. The scan is deliberately cheap: text files are
read as UTF-8 with replacement, so an unexpected binary blob cannot crash the
gate. `ALLOWLIST` exists for a genuinely necessary exemption; it is keyed by
the evidence-relative path and holds exact stripped lines. Today it is empty.
"""

import re
import tempfile
import unittest
from pathlib import Path

REPO = Path(__file__).resolve().parents[2]
EVIDENCE_ROOT = REPO / "docs" / "superpowers" / "audits" / "data"
ABSOLUTE_HOST_PATH = re.compile(r"/(?:Users|home)/")
ALLOWLIST = {}


def scan_tree(root):
    """Return findings for absolute host paths under `root`."""
    root = Path(root)
    findings = []
    for path in sorted(candidate for candidate in root.rglob("*") if candidate.is_file()):
        relative = path.relative_to(root).as_posix()
        try:
            text = path.read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            findings.append("%s: unreadable: %s" % (relative, exc))
            continue
        allowed_lines = ALLOWLIST.get(relative, frozenset())
        for number, line in enumerate(text.splitlines(), 1):
            if line.strip() in allowed_lines:
                continue
            if ABSOLUTE_HOST_PATH.search(line):
                findings.append(
                    "%s:%d: absolute host path %r"
                    % (relative, number, ABSOLUTE_HOST_PATH.search(line).group(0))
                )
    return findings


class CommittedEvidenceTest(unittest.TestCase):
    def test_committed_evidence_has_no_absolute_host_paths(self):
        findings = scan_tree(EVIDENCE_ROOT)
        self.assertEqual(findings, [], "\n".join(findings))


class ScannerTest(unittest.TestCase):
    def test_scanner_detects_both_host_prefixes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "evidence.json").write_text(
                '{"binary": "/Users/alice/repo/target/debug/oxo-flow",\n'
                ' "workdir": "/home/bob/run/work"}\n',
                encoding="utf-8",
            )
            findings = scan_tree(root)
        self.assertEqual(len(findings), 2)
        self.assertTrue(any("/Users/" in finding for finding in findings))
        self.assertTrue(any("/home/" in finding for finding in findings))

    def test_scanner_accepts_relative_and_placeholder_paths(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "evidence.json").write_text(
                '{"binary": "target/debug/oxo-flow",\n'
                ' "workdir": "<WORK_DIR>/run",\n'
                ' "root": "<REPO_ROOT>/docs"}\n',
                encoding="utf-8",
            )
            self.assertEqual(scan_tree(root), [])


if __name__ == "__main__":
    unittest.main()
