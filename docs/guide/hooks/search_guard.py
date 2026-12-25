"""MkDocs hook: keep search indexing faithful to the docs structure.

Two build-time search contracts are enforced here:

* Chinese segmentation. Material's search plugin imports ``jieba``
  defensively and degrades silently when it is missing: the Chinese index is
  then written with whole Han runs as single tokens, and multi-character
  queries stop matching (measured on the 1994-page Chinese site: unique-title
  top-1 recall 0.647 with segmentation vs 0.537 without). This hook turns
  that silent degrade into a build error:

  - ``on_config`` rejects a Chinese search build when ``jieba`` is
    unavailable (``docs/guide/requirements.txt`` pins it).
  - ``on_post_build`` verifies the written ``search/search_index.json``
    actually contains zero-width-space-segmented Han tokens, so a future
    Material release that stops calling jieba also fails the build.

* Changelog demotion. The English changelog page is the full auto-generated
  ``CHANGELOG.md`` (399 section entries, 7.6% of the index text on
  2026-12-24); its repeated section titles ("Testing", "Documentation", ...)
  outrank tutorial and contributing pages on common single-word queries, and
  the Chinese pointer stub likewise outranks log-related reference pages.
  ``on_page_content`` sets Material's per-page ``search.boost`` on the
  changelog page before the search plugin indexes it (``docs_links.py``
  relies on the same event ordering). ``on_post_build`` verifies that the
  written index really carries the boost, so a future Material release that
  stops honoring ``page.meta.search.boost`` also fails the build.

Build configuration and generated search indexes are trusted inputs; the hook
only reads them. Module import stays free of mkdocs/jieba so the pure helpers
can be unit-tested without the docs toolchain.
"""

from __future__ import annotations

import importlib.util
import json
import re
import sys
from collections.abc import Mapping
from pathlib import Path

_HAN = "\u3400-\u4dbf\u4e00-\u9fff\uf900-\ufaff"
_HAN_RUN = re.compile(f"[{_HAN}]+")
_SPLIT_PAIR = re.compile(f"(?<=[{_HAN}])\u200b(?=[{_HAN}])")
# Calibration on the 1994-page Chinese site: jieba segmentation leaves 49.0% of
# adjacent-Han character pairs separated by a zero-width space (145511 split /
# 296955 pairs), while an unsegmented index measures 0.0%. 0.2 sits well
# outside both outcomes.
MIN_SEGMENTED_PAIR_RATIO = 0.2
SEARCH_INDEX_RELATIVE = Path("search") / "search_index.json"

# Both the English docs tree (src/) and the Chinese tree (src-zh/) contain a
# page at this source path: the English page expands the generated CHANGELOG.md
# through a snippet (so it cannot carry front matter), the Chinese page is a
# pointer stub. Material multiplies every term weight of a page's search
# entries by page.meta.search.boost (default 1.0); see docs/guide/i18n/README.md
# for the measured calibration of this value.
CHANGELOG_SOURCE = "development/changelog.md"
CHANGELOG_SEARCH_BOOST = 0.5
_CHANGELOG_URL = CHANGELOG_SOURCE.removesuffix(".md")


class SearchGuardError(RuntimeError):
    """Raised when mkdocs is not importable (unit tests outside the toolchain)."""


def _plugin_error(message: str):
    try:
        from mkdocs.exceptions import PluginError
    except ImportError:
        return SearchGuardError(message)
    return PluginError(message)


def _config_get(config, key):
    getter = getattr(config, "get", None)
    return getter(key) if callable(getter) else None


def _search_plugin(plugins):
    if not hasattr(plugins, "items"):
        return None
    for name, plugin in plugins.items():
        if str(name) == "search" or str(name).endswith("/search"):
            return plugin
    return None


def _search_langs(config) -> list[str]:
    plugin = _search_plugin(_config_get(config, "plugins"))
    lang = getattr(getattr(plugin, "config", None), "lang", None)
    if isinstance(lang, str):
        lang = [lang]
    if isinstance(lang, (list, tuple)) and lang:
        return [str(item) for item in lang]
    return []


def _theme_language(config) -> str | None:
    theme = _config_get(config, "theme")
    getter = getattr(theme, "get", None)
    language = getter("language") if callable(getter) else None
    return str(language) if language else None


def requires_jieba(langs: list[str], theme_language: str | None = None) -> bool:
    """Return whether a build indexes Chinese and therefore needs jieba."""
    languages = set(langs)
    if theme_language:
        languages.add(theme_language)
    return "zh" in languages


def _jieba_available(plugin) -> bool:
    module = sys.modules.get(type(plugin).__module__) if plugin is not None else None
    if module is not None and hasattr(module, "jieba"):
        # What the search plugin actually imported at module load time.
        return module.jieba is not None
    return importlib.util.find_spec("jieba") is not None


def config_problem(
    langs: list[str], theme_language: str | None, jieba_available: bool
) -> str | None:
    """Return an error message when a Chinese build lacks jieba."""
    if not requires_jieba(langs, theme_language) or jieba_available:
        return None
    return (
        "Chinese docs search requires jieba, but it is not installed; "
        "Material's search plugin silently degrades to unsegmented Chinese "
        "indexing without it. Install docs/guide/requirements.txt before "
        "building the Chinese docs."
    )


def han_pair_counts(text: str) -> tuple[int, int]:
    """Count adjacent-Han character pairs split / not split by a zero-width space."""
    split = len(_SPLIT_PAIR.findall(text))
    unsplit = sum(len(run) - 1 for run in _HAN_RUN.findall(text) if len(run) > 1)
    return split, unsplit


def segmented_pair_ratio(index: Mapping) -> float | None:
    """Return the segmented share of adjacent-Han pairs, or None without Han."""
    split = 0
    total = 0
    for entry in index.get("docs", []):
        if not isinstance(entry, Mapping):
            continue
        for field in ("title", "text"):
            doc_split, doc_unsplit = han_pair_counts(str(entry.get(field) or ""))
            split += doc_split
            total += doc_split + doc_unsplit
    if total == 0:
        return None
    return split / total


def check_search_index(
    index: Mapping, minimum_ratio: float = MIN_SEGMENTED_PAIR_RATIO
) -> str | None:
    """Return an error message when a Chinese index is not Han-segmented."""
    if not isinstance(index, Mapping) or not isinstance(index.get("docs"), list):
        return "Chinese search index has no docs list; cannot verify segmentation"
    ratio = segmented_pair_ratio(index)
    if ratio is None:
        return "Chinese search index contains no Han text; cannot verify segmentation"
    if ratio < minimum_ratio:
        return (
            "Chinese search index is not Han-segmented "
            f"({ratio:.1%} of adjacent-Han pairs split, expected >= {minimum_ratio:.0%}); "
            "jieba was unavailable or Material's search plugin stopped segmenting. "
            "Install docs/guide/requirements.txt and rebuild."
        )
    return None


def is_changelog_page(page) -> bool:
    """Return whether a MkDocs page is the changelog page in either docs tree."""
    file = getattr(page, "file", None)
    source = getattr(file, "src_uri", None) or getattr(file, "src_path", None) or ""
    return str(source).replace("\\", "/") == CHANGELOG_SOURCE


def boosted_meta(meta, boost: float) -> dict:
    """Return a copy of page metadata carrying ``search.boost``; never mutates."""
    updated = dict(meta) if isinstance(meta, Mapping) else {}
    current = meta.get("search") if isinstance(meta, Mapping) else None
    search = dict(current) if isinstance(current, Mapping) else {}
    search["boost"] = boost
    updated["search"] = search
    return updated


def changelog_boost_problem(index: Mapping) -> str | None:
    """Return an error message when changelog entries lack the expected boost."""
    if not isinstance(index, Mapping) or not isinstance(index.get("docs"), list):
        return "search index has no docs list; cannot verify changelog boost"
    prefix = _CHANGELOG_URL + "/"
    entries = [
        entry
        for entry in index["docs"]
        if isinstance(entry, Mapping) and str(entry.get("location", "")).startswith(prefix)
    ]
    if not entries:
        return (
            f"search index has no entries under {prefix}; the changelog page "
            "was excluded from search indexing, cannot verify its demotion"
        )
    wrong = sum(1 for entry in entries if entry.get("boost") != CHANGELOG_SEARCH_BOOST)
    if wrong:
        return (
            f"{wrong} of {len(entries)} changelog search entries do not carry "
            f"search.boost={CHANGELOG_SEARCH_BOOST}; Material's search plugin or "
            "hooks/search_guard.py stopped applying the changelog demotion"
        )
    return None


def on_page_content(html, *, page, config, files):
    # Runs before Material's search plugin indexes page.meta on_page_context.
    if is_changelog_page(page):
        page.meta = boosted_meta(getattr(page, "meta", None), CHANGELOG_SEARCH_BOOST)
    return html


def on_config(config):
    problem = config_problem(
        _search_langs(config),
        _theme_language(config),
        _jieba_available(_search_plugin(_config_get(config, "plugins"))),
    )
    if problem:
        raise _plugin_error(problem)


def _load_index(config):
    index_path = Path(config["site_dir"]) / SEARCH_INDEX_RELATIVE
    try:
        return json.loads(index_path.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise _plugin_error(f"cannot verify search index {index_path}: {error}")


def on_post_build(*, config):
    index = _load_index(config)
    if requires_jieba(_search_langs(config), _theme_language(config)):
        problem = check_search_index(index)
        if problem:
            raise _plugin_error(problem)
    problem = changelog_boost_problem(index)
    if problem:
        raise _plugin_error(problem)
