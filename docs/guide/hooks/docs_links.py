"""MkDocs hook: resolve portable docs links and per-page alternate URLs.

Translated Markdown stores docs-site links under the host-independent
``https://oxo-flow-docs.invalid/`` base. Resolving them in ``on_page_content``
happens before Material's search plugin indexes ``page.content``, so neither
page HTML nor ``search_index.json`` leaks the placeholder. Per-page alternate
links are installed into ``config.extra.alternate`` in ``on_page_context`` so
Material's ``<link rel="alternate">`` head tags use the same resolved URLs as
the visible language switcher. ``config.extra.alternate`` is resolved for the
site root in ``on_config`` because static templates (notably ``404.html``) are
rendered without a page-context event.

Build configuration and translated Markdown are trusted inputs: MkDocs' Jinja
environment does not autoescape.
"""

from __future__ import annotations

import re
from collections.abc import Mapping

PORTABLE_DOCS_BASE = "https://oxo-flow-docs.invalid"
PORTABLE_VERSION_PREFIX = PORTABLE_DOCS_BASE + "/latest/"
PORTABLE_ROOT_PREFIX = PORTABLE_DOCS_BASE + "/"
_URL_BOUNDARY = r"(?![A-Za-z0-9._~%-])"


def _extra(config):
    extra = config.get("extra") if hasattr(config, "get") else None
    return extra if isinstance(extra, Mapping) else {}


def _version(config) -> str:
    source = _extra(config).get("source") or {}
    return source.get("version") or "latest"


def _page_rel(page) -> str:
    if page is None:
        return ""
    url = getattr(page, "url", "") or ""
    return "" if url.endswith(".html") else url


def _raw_alternates(config) -> list[dict]:
    extra = _extra(config)
    raw = extra.get("alternate_raw")
    if raw is None:
        raw = [dict(item) for item in (extra.get("alternate") or [])]
    return raw


def _english(alternates: list[dict]):
    for item in alternates:
        if item.get("lang") == "en":
            return item
    return None


def _split_link(link: str) -> tuple[str, str]:
    if "://" in link:
        scheme, rest = link.split("://", 1)
        prefix = scheme + "://"
        if "/" in rest:
            host, path = rest.split("/", 1)
            return prefix + host, "/" + path
        return prefix + rest, ""
    return "", link if link.startswith("/") else "/" + link


def _is_version_segment(segment: str, version: str) -> bool:
    first = segment[:1]
    return (
        segment in ("latest", "dev")
        or segment == version
        or (first.isdigit() and "." in segment)
        or (first == "v" and segment[1:2].isdigit() and "." in segment)
    )


def resolve_link(link: str, version: str, rel: str, mode: str = "link") -> str:
    """Resolve an extra.alternate[].link entry for one page.

    Supported forms: version roots (trailing latest/dev/semver is replaced),
    base-only roots (version and page appended), ``{version}`` placeholders,
    and unversioned ``{page}`` targets for local ``mkdocs serve``.
    """
    if not link:
        return link
    if "{page}" in link:
        has_version = "{version}" in link
        if mode == "site_root":
            resolved = (
                link.split("{version}")[0]
                if has_version
                else link.replace("{page}", "")
            )
        elif mode == "version_root":
            resolved = link.replace("{version}", version).replace("{page}", "")
        else:
            resolved = link.replace("{version}", version).replace("{page}", rel)
        if mode == "link":
            return resolved
        return resolved if resolved.endswith("/") else resolved + "/"
    if "{version}" in link:
        if mode == "site_root":
            return link.split("{version}")[0].rstrip("/") + "/"
        resolved = link.replace("{version}", version).rstrip("/") + "/"
        return resolved + rel if mode == "link" else resolved
    origin, path = _split_link(link)
    trimmed = path.rstrip("/")
    segment = trimmed.rsplit("/", 1)[-1] if trimmed else ""
    base_path = (
        trimmed.rsplit("/", 1)[0]
        if _is_version_segment(segment, version)
        else trimmed
    )
    if mode == "site_root":
        return f"{origin}{base_path}/"
    prefix = f"{origin}{base_path}/{version}/"
    return prefix + rel if mode == "link" else prefix


def _resolved_entry(item: dict, version: str, rel: str) -> dict:
    resolved = dict(item)
    link = resolved.get("link")
    if link:
        resolved["link"] = resolve_link(link, version, rel, "link")
    return resolved


def _content_roots(config) -> tuple[str, str]:
    version = _version(config)
    english = _english(_raw_alternates(config))
    base = (english.get("link") if english else None) or (
        config.get("site_url") if hasattr(config, "get") else ""
    )
    base = (base or "").strip()
    if not base:
        raise ValueError(
            "docs_links: portable docs links require a lang=en extra.alternate "
            "entry or site_url"
        )
    return (
        resolve_link(base, version, "", "version_root"),
        resolve_link(base, version, "", "site_root"),
    )


def _source_docs_base(config) -> str:
    value = _extra(config).get("source_docs_base") or ""
    return str(value).strip().rstrip("/")


def _rewrite_docs_links(html: str, source_base: str, version_root: str, site_root: str) -> str:
    """Rewrite portable and canonical docs-site URLs in one pass.

    A single regex pass over the original HTML prevents replacements from
    being rewritten again when the target base overlaps the source base (for
    example the no-English fallback under the production host or a same-host
    fork prefix), and the explicit boundary stops a base from matching a
    longer sibling prefix such as ``oxo-flow-fork``.
    """
    bases = [base for base in (source_base, PORTABLE_DOCS_BASE) if base]
    if not bases:
        return html
    bases.sort(key=len, reverse=True)
    base_pattern = "|".join(re.escape(base) for base in bases)
    pattern = re.compile(
        rf"(?P<base>{base_pattern})(?P<kind>/latest/|/|{_URL_BOUNDARY})"
    )

    def replace(match: re.Match[str]) -> str:
        kind = match.group("kind")
        if kind == "/latest/":
            return version_root
        if kind == "/":
            return site_root
        return site_root.rstrip("/")

    return pattern.sub(replace, html)


def on_config(config):
    extra = config.get("extra")
    if extra is None:
        extra = {}
        config["extra"] = extra
    raw = extra.get("alternate_raw")
    if raw is None:
        raw = [dict(item) for item in (extra.get("alternate") or [])]
        extra["alternate_raw"] = raw
    version = _version(config)
    extra["alternate"] = [_resolved_entry(item, version, "") for item in raw]
    return config


def on_page_content(html, *, page, config, files):
    source_base = _source_docs_base(config)
    has_portable = PORTABLE_DOCS_BASE in html
    if not has_portable and not source_base:
        return html
    version_root, site_root = _content_roots(config)
    return _rewrite_docs_links(html, source_base, version_root, site_root)


def on_page_context(context, *, page, config, nav):
    extra = config.get("extra") or {}
    raw = extra.get("alternate_raw")
    if raw is None:
        raw = [dict(item) for item in (extra.get("alternate") or [])]
        extra["alternate_raw"] = raw
    version = _version(config)
    resolved = [_resolved_entry(item, version, _page_rel(page)) for item in raw]
    extra["alternate"] = resolved
    context["docs_links"] = {"alternate": resolved}
    return context
