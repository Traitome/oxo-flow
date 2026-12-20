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


def html_pages(site: Path) -> set[str]:
    return {
        path.relative_to(site).as_posix()
        for path in site.rglob("*.html")
        if "assets/" not in path.relative_to(site).as_posix()
    }


def check_site(
    english: Path,
    chinese: Path,
    version: str,
    source_root: Path = ROOT / "docs/guide/src",
) -> list[str]:
    errors = []
    english_pages = html_pages(english)
    chinese_pages = html_pages(chinese)
    for relative in sorted(english_pages - chinese_pages):
        errors.append(f"missing Chinese page: {relative}")
    for relative in sorted(chinese_pages - english_pages):
        errors.append(f"unexpected Chinese page: {relative}")
    original_prefix = f"https://traitome.github.io/oxo-flow/{version}/"
    chinese_prefix = f"https://traitome.github.io/oxo-flow/zh/{version}/"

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
    return errors


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--english", type=Path, default=ENGLISH)
    parser.add_argument("--chinese", type=Path, default=CHINESE)
    parser.add_argument("--version", default="latest")
    args = parser.parse_args()
    errors = check_site(args.english, args.chinese, args.version)
    for error in errors:
        print(f"ERROR: {error}", file=sys.stderr)
    if not errors:
        print(f"Validated {len(html_pages(args.chinese))} rendered Chinese pages.")
    return 1 if errors else 0


if __name__ == "__main__":
    raise SystemExit(main())
