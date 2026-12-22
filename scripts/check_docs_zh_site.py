#!/usr/bin/env python3
"""Validate the rendered Chinese documentation against the English build."""

from __future__ import annotations

import argparse
import re
import sys
from pathlib import Path


ROOT = Path(__file__).resolve().parent.parent
ENGLISH = ROOT / "docs/guide/site"
CHINESE = ROOT / "docs/guide/site-zh"
DEFAULT_ENGLISH_BASE = "https://traitome.github.io/oxo-flow"
DEFAULT_CHINESE_BASE = "https://traitome.github.io/oxo-flow/zh"
PLACEHOLDER_HOST = "oxo-flow-docs.invalid"
UNRESOLVED_TOKENS = ("{page}", "{version}")


def html_pages(site: Path) -> set[str]:
    return {
        path.relative_to(site).as_posix()
        for path in site.rglob("*.html")
        if "assets/" not in path.relative_to(site).as_posix()
    }


def scan_built_site(
    site: Path, label: str, forbidden_hosts: tuple[str, ...] = ()
) -> list[str]:
    """Scan every text file in a built site for leaked placeholders/hosts."""
    errors = []
    for path in sorted(site.rglob("*")):
        if not path.is_file():
            continue
        relative = path.relative_to(site).as_posix()
        try:
            text = path.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        if PLACEHOLDER_HOST in text:
            errors.append(f"placeholder leaked into {label} built site: {relative}")
        if path.suffix in {".html", ".json"}:
            for token in UNRESOLVED_TOKENS:
                if token in text:
                    errors.append(
                        f"unresolved alternate placeholder {token} in {label} built site: {relative}"
                    )
        for host in forbidden_hosts:
            if host and host in text:
                errors.append(f"forbidden host {host} in {label} built site: {relative}")
    return errors


def check_site(
    english: Path,
    chinese: Path,
    version: str,
    source_root: Path = ROOT / "docs/guide/src",
    english_base: str = DEFAULT_ENGLISH_BASE,
    chinese_base: str = DEFAULT_CHINESE_BASE,
    forbidden_hosts: tuple[str, ...] = (),
    unversioned: bool = False,
) -> list[str]:
    errors = []
    english_pages = html_pages(english)
    chinese_pages = html_pages(chinese)
    for relative in sorted(english_pages - chinese_pages):
        errors.append(f"missing Chinese page: {relative}")
    for relative in sorted(chinese_pages - english_pages):
        errors.append(f"unexpected Chinese page: {relative}")
    suffix = "/" if unversioned else f"/{version}/"
    original_prefix = f"{english_base.rstrip('/')}{suffix}"
    chinese_prefix = f"{chinese_base.rstrip('/')}{suffix}"

    def original_relative(relative: str) -> str:
        page = relative.removesuffix("index.html")
        if not page:
            candidates = ["index.md"]
        else:
            directory = page.rstrip("/")
            candidates = [directory + "/index.md", directory + ".md"]
        if not any((source_root / candidate).is_file() for candidate in candidates):
            raise ValueError(f"no English source for rendered page {relative}")
        return page

    for relative in sorted(english_pages & chinese_pages):
        text = (chinese / relative).read_text(encoding="utf-8")
        english_text = (english / relative).read_text(encoding="utf-8")
        if '<html lang="zh"' not in text:
            errors.append(f"missing Chinese language marker: {relative}")
        if relative != "404.html" and chinese_prefix not in english_text:
            errors.append(f"missing Chinese language switcher on English page: {relative}")
        if relative != "404.html" and "中文翻译说明" not in text:
            errors.append(f"missing translation notice: {relative}")
        if relative != "404.html" and original_prefix not in text:
            errors.append(f"missing versioned English link: {relative}")
        if relative != "404.html" and chinese_prefix not in text:
            errors.append(f"missing versioned language switcher: {relative}")
        if relative != "404.html":
            original_notice = re.search(
                r'<a\b[^>]*href="([^"]+)"[^>]*>阅读英文原文</a>', text
            )
            if original_notice is None:
                errors.append(f"missing original-document link: {relative}")
            else:
                try:
                    expected_link = original_prefix + original_relative(relative)
                except ValueError as error:
                    errors.append(str(error))
                    continue
                if original_notice.group(1) != expected_link:
                    errors.append(f"wrong versioned original-document link: {relative}")
        if "__OXO_FLOW_PROTECTED_ORIGINAL_URL" in text:
            errors.append(f"unresolved original-URL marker: {relative}")
        if relative != "404.html":
            anchors = re.findall(
                r'<a\b[^>]*class="md-nav__link"[^>]*href="#([^"]+)"',
                english_text,
            )
            for anchor in sorted(set(anchors)):
                if f'id="{anchor}"' not in text:
                    errors.append(f"missing English anchor #{anchor}: {relative}")
    if not (chinese / "search" / "search_index.json").exists():
        errors.append("missing Chinese search index")
    if not (english / "search" / "search_index.json").exists():
        errors.append("missing English search index")
    if not (chinese / "404.html").exists():
        errors.append("missing Chinese 404 page")
    errors.extend(scan_built_site(english, "English", forbidden_hosts))
    errors.extend(scan_built_site(chinese, "Chinese", forbidden_hosts))
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--english", type=Path, default=ENGLISH)
    parser.add_argument("--chinese", type=Path, default=CHINESE)
    parser.add_argument("--version", default="latest")
    parser.add_argument("--english-base", default=DEFAULT_ENGLISH_BASE)
    parser.add_argument("--chinese-base", default=DEFAULT_CHINESE_BASE)
    parser.add_argument(
        "--forbid-host",
        action="append",
        default=[],
        help="substring that must not appear anywhere in either built site (repeatable)",
    )
    parser.add_argument(
        "--unversioned",
        action="store_true",
        help="validate unversioned base-root links (local {page} previews)",
    )
    args = parser.parse_args()
    errors = check_site(
        args.english,
        args.chinese,
        args.version,
        english_base=args.english_base,
        chinese_base=args.chinese_base,
        forbidden_hosts=tuple(args.forbid_host),
        unversioned=args.unversioned,
    )
    for error in errors:
        print(f"ERROR: {error}", file=sys.stderr)
    if not errors:
        print(f"Validated {len(html_pages(args.chinese))} rendered Chinese pages.")
    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
