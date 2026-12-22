import importlib.util
import re
import sys
import tempfile
import unittest
from collections import UserDict
from pathlib import Path
from types import SimpleNamespace

try:
    import jinja2
except ImportError:
    jinja2 = None


ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "check_docs_zh_site", ROOT / "scripts/check_docs_zh_site.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)

GUIDE = ROOT / "docs/guide"
HOOK_PATH = GUIDE / "hooks/docs_links.py"
HOOK_SPEC = importlib.util.spec_from_file_location("docs_links_hook", HOOK_PATH)
HOOK = importlib.util.module_from_spec(HOOK_SPEC)
sys.modules[HOOK_SPEC.name] = HOOK
HOOK_SPEC.loader.exec_module(HOOK)

ALTERNATE_TEMPLATES = (
    GUIDE / "overrides/partials/alternate.html",
    GUIDE / "overrides-zh/partials/alternate.html",
)
NOT_FOUND_TEMPLATE = GUIDE / "overrides-zh/404.html"
PORTABLE_DOCS_BASE = "https://oxo-flow-docs.invalid/"
PRODUCTION_ALTERNATES = [
    {
        "name": "English",
        "link": "https://traitome.github.io/oxo-flow/latest/",
        "lang": "en",
    },
    {
        "name": "简体中文",
        "link": "https://traitome.github.io/oxo-flow/zh/latest/",
        "lang": "zh",
    },
]


class SiteTests(unittest.TestCase):
    def test_complete_site_and_missing_anchor(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            english = root / "en"
            chinese = root / "zh"
            source = root / "docs/guide/src"
            (source / "gallery").mkdir(parents=True)
            (source / "index.md").write_text("# Home\n", encoding="utf-8")
            (source / "run.md").write_text("# Run\n", encoding="utf-8")
            (source / "gallery/index.md").write_text("# Gallery\n", encoding="utf-8")
            for site in (english, chinese):
                (site / "search").mkdir(parents=True)
                (site / "search" / "search_index.json").write_text("{}", encoding="utf-8")
                (site / "404.html").write_text('<html lang="zh">', encoding="utf-8")
                (site / "gallery").mkdir(parents=True)
            (english / "index.html").write_text(
                '<html lang="en"><a class="md-nav__link" href="#usage">Usage</a> '
                'https://traitome.github.io/oxo-flow/zh/latest/',
                encoding="utf-8",
            )
            (english / "run").mkdir(parents=True)
            (english / "run/index.html").write_text(
                '<html lang="en">https://traitome.github.io/oxo-flow/zh/latest/run/',
                encoding="utf-8",
            )
            (english / "gallery/index.html").write_text(
                '<html lang="en">https://traitome.github.io/oxo-flow/zh/latest/gallery/',
                encoding="utf-8",
            )
            (chinese / "run").mkdir(parents=True)
            (chinese / "index.html").write_text(
                '<html lang="zh"><h2 id="usage">用法</h2>'
                '中文翻译说明 '
                '<a href="https://traitome.github.io/oxo-flow/latest/">阅读英文原文</a> '
                'https://traitome.github.io/oxo-flow/latest/ '
                'https://traitome.github.io/oxo-flow/zh/latest/',
                encoding="utf-8",
            )
            (chinese / "run/index.html").write_text(
                '<html lang="zh">中文翻译说明 '
                '<a href="https://traitome.github.io/oxo-flow/latest/run/">阅读英文原文</a> '
                'https://traitome.github.io/oxo-flow/zh/latest/run/',
                encoding="utf-8",
            )
            (chinese / "gallery/index.html").write_text(
                '<html lang="zh">中文翻译说明 '
                '<a href="https://traitome.github.io/oxo-flow/latest/gallery/">阅读英文原文</a> '
                'https://traitome.github.io/oxo-flow/zh/latest/gallery/',
                encoding="utf-8",
            )
            self.assertEqual(
                MODULE.check_site(english, chinese, "latest", source), []
            )
            (chinese / "index.html").write_text(
                (chinese / "index.html").read_text(encoding="utf-8").replace(
                    'href="https://traitome.github.io/oxo-flow/latest/">阅读',
                    'href="https://traitome.github.io/oxo-flow/latest/run/">阅读',
                ),
                encoding="utf-8",
            )
            self.assertIn(
                "wrong versioned original-document link: index.html",
                MODULE.check_site(english, chinese, "latest", source),
            )
            (chinese / "index.html").write_text(
                (chinese / "index.html").read_text(encoding="utf-8").replace(
                    'href="https://traitome.github.io/oxo-flow/latest/run/">阅读',
                    'href="https://traitome.github.io/oxo-flow/latest/">阅读',
                ),
                encoding="utf-8",
            )
            (chinese / "gallery/index.html").write_text(
                (chinese / "gallery/index.html").read_text(encoding="utf-8").replace(
                    'href="https://traitome.github.io/oxo-flow/latest/gallery/">阅读',
                    'href="https://traitome.github.io/oxo-flow/latest/gallery/index/">阅读',
                ),
                encoding="utf-8",
            )
            self.assertIn(
                "wrong versioned original-document link: gallery/index.html",
                MODULE.check_site(english, chinese, "latest", source),
            )
            (chinese / "gallery/index.html").write_text(
                (chinese / "gallery/index.html").read_text(encoding="utf-8").replace(
                    'href="https://traitome.github.io/oxo-flow/latest/gallery/index/">阅读',
                    'href="https://traitome.github.io/oxo-flow/latest/gallery/">阅读',
                ),
                encoding="utf-8",
            )
            (english / "index.html").write_text(
                (english / "index.html").read_text(encoding="utf-8").replace(
                    "https://traitome.github.io/oxo-flow/zh/latest/", ""
                ),
                encoding="utf-8",
            )
            self.assertIn(
                "missing Chinese language switcher on English page: index.html",
                MODULE.check_site(english, chinese, "latest", source),
            )
            (chinese / "search" / "search_index.json").write_text(
                '{"text": "https://oxo-flow-docs.invalid/latest/"}',
                encoding="utf-8",
            )
            self.assertIn(
                "placeholder leaked into Chinese built site: search/search_index.json",
                MODULE.check_site(english, chinese, "latest", source),
            )


class UnversionedSiteTests(unittest.TestCase):
    def test_local_pages_validate_unversioned(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            english = root / "en"
            chinese = root / "zh"
            source = root / "docs/guide/src"
            source.mkdir(parents=True)
            (source / "index.md").write_text("# Home\n", encoding="utf-8")
            (source / "run.md").write_text("# Run\n", encoding="utf-8")
            for site in (english, chinese):
                (site / "search").mkdir(parents=True)
                (site / "search" / "search_index.json").write_text(
                    "{}", encoding="utf-8"
                )
                (site / "404.html").write_text('<html lang="zh">', encoding="utf-8")
            en_base = "http://127.0.0.1:8000"
            zh_base = "http://127.0.0.1:8001"
            (english / "index.html").write_text(
                '<html lang="en"><a class="md-nav__link" href="#usage">Usage</a> '
                f"{zh_base}/",
                encoding="utf-8",
            )
            (english / "run").mkdir(parents=True)
            (english / "run" / "index.html").write_text(
                f'<html lang="en">{zh_base}/run/', encoding="utf-8"
            )
            (chinese / "index.html").write_text(
                '<html lang="zh"><h2 id="usage">用法</h2>中文翻译说明 '
                f'<a href="{en_base}/">阅读英文原文</a> '
                f"{en_base}/ {zh_base}/",
                encoding="utf-8",
            )
            (chinese / "run").mkdir(parents=True)
            run_page = chinese / "run" / "index.html"
            run_page.write_text(
                '<html lang="zh">中文翻译说明 '
                f'<a href="{en_base}/run/">阅读英文原文</a> '
                f"{en_base}/run/ {zh_base}/run/",
                encoding="utf-8",
            )
            kwargs = {
                "english_base": en_base,
                "chinese_base": zh_base,
                "forbidden_hosts": ("traitome.github.io/oxo-flow",),
                "unversioned": True,
            }
            self.assertEqual(
                MODULE.check_site(english, chinese, "latest", source, **kwargs), []
            )
            run_page.write_text(
                run_page.read_text(encoding="utf-8").replace(
                    f'href="{en_base}/run/"', f'href="{en_base}/latest/run/"'
                ),
                encoding="utf-8",
            )
            self.assertIn(
                "wrong versioned original-document link: run/index.html",
                MODULE.check_site(english, chinese, "latest", source, **kwargs),
            )


class SiteScanTests(unittest.TestCase):
    def test_built_site_scan_flags_placeholder_tokens_and_forbidden_hosts(self):
        with tempfile.TemporaryDirectory() as temporary:
            site = Path(temporary)
            (site / "search.json").write_text(
                '{"text": "https://oxo-flow-docs.invalid/latest/"}',
                encoding="utf-8",
            )
            errors = MODULE.scan_built_site(site, "Chinese")
            self.assertIn(
                "placeholder leaked into Chinese built site: search.json", errors
            )
            (site / "search.json").write_text('{"ok": true}', encoding="utf-8")
            (site / "page.html").write_text(
                '<link rel="alternate" href="http://127.0.0.1:8000/{page}">',
                encoding="utf-8",
            )
            errors = MODULE.scan_built_site(site, "Chinese")
            self.assertIn(
                "unresolved alternate placeholder {page} in Chinese built site: page.html",
                errors,
            )
            (site / "page.html").write_text(
                '<a href="https://traitome.github.io/oxo-flow/latest/">x</a>',
                encoding="utf-8",
            )
            errors = MODULE.scan_built_site(
                site, "Chinese", ("traitome.github.io/oxo-flow",)
            )
            self.assertIn(
                "forbidden host traitome.github.io/oxo-flow in Chinese built site: page.html",
                errors,
            )


class AlternateTemplateTests(unittest.TestCase):
    def test_templates_and_hook_do_not_hardcode_production_host(self):
        for path in (*ALTERNATE_TEMPLATES, NOT_FOUND_TEMPLATE, HOOK_PATH):
            with self.subTest(template=path.relative_to(ROOT).as_posix()):
                text = path.read_text(encoding="utf-8")
                self.assertNotIn("traitome.github.io", text)
        for path in ALTERNATE_TEMPLATES:
            self.assertIn("item.link", path.read_text(encoding="utf-8"))
        self.assertIn("english.link", NOT_FOUND_TEMPLATE.read_text(encoding="utf-8"))
        hook_text = HOOK_PATH.read_text(encoding="utf-8")
        self.assertIn("oxo-flow-docs.invalid", hook_text)
        self.assertIn("on_page_content", hook_text)
        self.assertIn("on_page_context", hook_text)

    def test_translated_sources_are_host_independent(self):
        sources = sorted((GUIDE / "src-zh").rglob("*.md"))
        self.assertTrue(sources)
        for path in sources:
            with self.subTest(source=path.relative_to(GUIDE).as_posix()):
                text = path.read_text(encoding="utf-8")
                self.assertNotIn("https://traitome.github.io/oxo-flow", text)
                if "阅读英文原文" in text:
                    self.assertIn(f"({PORTABLE_DOCS_BASE}latest/", text)


def make_config(
    alternate,
    version,
    site_url="https://traitome.github.io/oxo-flow/",
    source_docs_base=None,
):
    extra = {
        "alternate": [dict(item) for item in alternate],
        "source": {"version": version},
    }
    if source_docs_base is not None:
        extra["source_docs_base"] = source_docs_base
    return {
        "extra": extra,
        "site_url": site_url,
        "theme": {"icon": {"alternate": "material/translate"}},
    }


@unittest.skipUnless(jinja2 is not None, "jinja2 is not installed")
class AlternateTemplateRenderTests(unittest.TestCase):
    def render_links(self, template_path, version, page_url, alternate=None):
        alternate = PRODUCTION_ALTERNATES if alternate is None else alternate
        loader = jinja2.ChoiceLoader(
            [
                jinja2.DictLoader({".icons/material/translate.svg": ""}),
                jinja2.FileSystemLoader(str(template_path.parent.parent)),
            ]
        )
        # MkDocs builds templates with autoescape disabled; config values are
        # trusted build input (documented in mkdocs.yml).
        environment = jinja2.Environment(loader=loader)
        template = environment.get_template("partials/alternate.html")
        config = make_config(alternate, version)
        HOOK.on_config(config)
        page = None if page_url is None else SimpleNamespace(url=page_url)
        context = HOOK.on_page_context(
            {"config": config, "page": page}, page=page, config=config, nav=None
        )
        rendered = template.render(**context)
        return re.findall(r'href="([^"]+)"', rendered)

    def test_production_links_for_latest_root(self):
        for template_path in ALTERNATE_TEMPLATES:
            with self.subTest(template=template_path.parent.parent.name):
                self.assertEqual(
                    self.render_links(template_path, "", ""),
                    [
                        "https://traitome.github.io/oxo-flow/latest/",
                        "https://traitome.github.io/oxo-flow/zh/latest/",
                    ],
                )

    def test_production_links_keep_version_and_page_path(self):
        for template_path in ALTERNATE_TEMPLATES:
            with self.subTest(template=template_path.parent.parent.name):
                self.assertEqual(
                    self.render_links(
                        template_path, "0.39.0", "reference/web-api/"
                    ),
                    [
                        "https://traitome.github.io/oxo-flow/0.39.0/reference/web-api/",
                        "https://traitome.github.io/oxo-flow/zh/0.39.0/reference/web-api/",
                    ],
                )
                self.assertEqual(
                    self.render_links(template_path, "dev", "404.html"),
                    [
                        "https://traitome.github.io/oxo-flow/dev/",
                        "https://traitome.github.io/oxo-flow/zh/dev/",
                    ],
                )
                self.assertEqual(
                    self.render_links(template_path, "latest", None),
                    [
                        "https://traitome.github.io/oxo-flow/latest/",
                        "https://traitome.github.io/oxo-flow/zh/latest/",
                    ],
                )

    def test_configured_host_and_prefix_are_used(self):
        custom = [
            {
                "name": "English",
                "link": "https://docs.example.org/guide/latest/",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "https://docs.example.org/guide/zh/latest",
                "lang": "zh",
            },
        ]
        for template_path in ALTERNATE_TEMPLATES:
            with self.subTest(template=template_path.parent.parent.name):
                links = self.render_links(
                    template_path, "1.2.3", "how-to/run/", custom
                )
                self.assertEqual(
                    links,
                    [
                        "https://docs.example.org/guide/1.2.3/how-to/run/",
                        "https://docs.example.org/guide/zh/1.2.3/how-to/run/",
                    ],
                )
                self.assertTrue(all("traitome.github.io" not in link for link in links))

    def test_base_only_urls_keep_host_and_prefix(self):
        base_only = [
            {
                "name": "Local",
                "link": "http://127.0.0.1:8000/",
                "lang": "en",
            },
            {
                "name": "Fork",
                "link": "https://docs.example.org/guide/",
                "lang": "zh",
            },
        ]
        for template_path in ALTERNATE_TEMPLATES:
            with self.subTest(template=template_path.parent.parent.name):
                self.assertEqual(
                    self.render_links(
                        template_path, "0.39.0", "reference/web-api/", base_only
                    ),
                    [
                        "http://127.0.0.1:8000/0.39.0/reference/web-api/",
                        "https://docs.example.org/guide/0.39.0/reference/web-api/",
                    ],
                )

    def test_placeholder_urls_support_explicit_version_and_local_pages(self):
        placeholders = [
            {
                "name": "English",
                "link": "https://docs.example.org/guide/{version}/",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "https://docs.example.org/guide/zh/{version}/",
                "lang": "zh",
            },
        ]
        local = [
            {
                "name": "English",
                "link": "http://127.0.0.1:8000/{page}",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "http://127.0.0.1:8001/{page}",
                "lang": "zh",
            },
        ]
        for template_path in ALTERNATE_TEMPLATES:
            with self.subTest(template=template_path.parent.parent.name):
                self.assertEqual(
                    self.render_links(
                        template_path, "0.39.0", "reference/web-api/", placeholders
                    ),
                    [
                        "https://docs.example.org/guide/0.39.0/reference/web-api/",
                        "https://docs.example.org/guide/zh/0.39.0/reference/web-api/",
                    ],
                )
                self.assertEqual(
                    self.render_links(
                        template_path, "0.39.0", "reference/web-api/", local
                    ),
                    [
                        "http://127.0.0.1:8000/reference/web-api/",
                        "http://127.0.0.1:8001/reference/web-api/",
                    ],
                )
                self.assertEqual(
                    self.render_links(template_path, "0.39.0", "", local),
                    ["http://127.0.0.1:8000/", "http://127.0.0.1:8001/"],
                )

    def test_head_alternate_links_are_resolved_per_page(self):
        config = make_config(PRODUCTION_ALTERNATES, "dev")
        HOOK.on_config(config)
        page = SimpleNamespace(url="reference/web-api/")
        context = HOOK.on_page_context(
            {}, page=page, config=config, nav=None
        )
        expected = [
            "https://traitome.github.io/oxo-flow/dev/reference/web-api/",
            "https://traitome.github.io/oxo-flow/zh/dev/reference/web-api/",
        ]
        self.assertEqual(
            [item["link"] for item in config["extra"]["alternate"]], expected
        )
        self.assertEqual(
            [item["link"] for item in context["docs_links"]["alternate"]], expected
        )
        local = [
            {"name": "English", "link": "http://127.0.0.1:8000/{page}", "lang": "en"}
        ]
        config = make_config(local, "dev")
        HOOK.on_config(config)
        HOOK.on_page_context({}, page=page, config=config, nav=None)
        self.assertEqual(
            [item["link"] for item in config["extra"]["alternate"]],
            ["http://127.0.0.1:8000/reference/web-api/"],
        )


class DocsLinksHookTests(unittest.TestCase):
    def resolve_content(
        self,
        version,
        content,
        alternate=None,
        site_url="https://traitome.github.io/oxo-flow/",
        source_docs_base=None,
    ):
        alternate = PRODUCTION_ALTERNATES if alternate is None else alternate
        config = make_config(
            alternate,
            version,
            site_url=site_url,
            source_docs_base=source_docs_base,
        )
        HOOK.on_config(config)
        page = SimpleNamespace(url="reference/web-api/")
        return HOOK.on_page_content(
            content, page=page, config=config, files=None
        )

    def test_english_canonical_links_follow_configured_base(self):
        content = (
            '<a href="https://traitome.github.io/oxo-flow/latest/reference/ai-cli/">'
            "AI CLI</a>\n"
            '<a href="https://traitome.github.io/oxo-flow/">home</a>\n'
            '<a href="https://traitome.github.io/oxo-flow/schema/oxoflow-v1.schema.json">'
            "schema</a>\n"
        )
        rendered = self.resolve_content(
            "dev",
            content,
            source_docs_base="https://traitome.github.io/oxo-flow",
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/dev/reference/ai-cli/"',
            rendered,
        )
        self.assertIn('href="https://traitome.github.io/oxo-flow/"', rendered)
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        custom = [
            {
                "name": "English",
                "link": "https://docs.example.org/guide/latest/",
                "lang": "en",
            }
        ]
        rendered = self.resolve_content(
            "dev",
            content,
            custom,
            site_url="https://docs.example.org/guide/",
            source_docs_base="https://traitome.github.io/oxo-flow",
        )
        self.assertIn(
            'href="https://docs.example.org/guide/dev/reference/ai-cli/"', rendered
        )
        self.assertIn('href="https://docs.example.org/guide/"', rendered)
        self.assertIn(
            'href="https://docs.example.org/guide/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        self.assertNotIn("traitome.github.io", rendered)

    def test_production_links_follow_build_version(self):
        content = (
            '<a href="https://oxo-flow-docs.invalid/latest/reference/web-api/">'
            "阅读英文原文</a>\n"
            '<a href="https://oxo-flow-docs.invalid/latest/reference/ai-cli/">'
            "AI CLI</a>\n"
            '<a href="https://oxo-flow-docs.invalid/">home</a>\n'
            '<a href="https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json">'
            "schema</a>\n"
            '<a href="https://example.com/other/">other</a>\n'
        )
        rendered = self.resolve_content("0.39.0", content)
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/0.39.0/reference/web-api/"',
            rendered,
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/0.39.0/reference/ai-cli/"',
            rendered,
        )
        self.assertIn('href="https://traitome.github.io/oxo-flow/"', rendered)
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        self.assertIn('href="https://example.com/other/"', rendered)
        self.assertNotIn("oxo-flow-docs.invalid", rendered)
        self.assertNotIn("/latest/", rendered)

    def test_latest_build_uses_production_latest_links(self):
        content = (
            '<a href="https://oxo-flow-docs.invalid/latest/reference/web-api/">'
            "阅读英文原文</a>"
        )
        rendered = self.resolve_content("", content)
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/latest/reference/web-api/"',
            rendered,
        )
        self.assertNotIn("oxo-flow-docs.invalid", rendered)

    def test_configured_host_and_prefix_are_used(self):
        custom = [
            {
                "name": "English",
                "link": "https://docs.example.org/guide/latest/",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "https://docs.example.org/guide/zh/latest",
                "lang": "zh",
            },
        ]
        content = (
            '<a href="https://oxo-flow-docs.invalid/latest/how-to/run/">'
            "阅读英文原文</a>\n"
            '<a href="https://oxo-flow-docs.invalid/latest/reference/web-api/">'
            "Web API</a>\n"
            '<a href="https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json">'
            "schema</a>\n"
        )
        rendered = self.resolve_content("dev", content, custom)
        self.assertIn(
            'href="https://docs.example.org/guide/dev/how-to/run/"', rendered
        )
        self.assertIn(
            'href="https://docs.example.org/guide/dev/reference/web-api/"',
            rendered,
        )
        self.assertIn(
            'href="https://docs.example.org/guide/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        self.assertNotIn("traitome.github.io", rendered)
        self.assertNotIn("oxo-flow-docs.invalid", rendered)
        self.assertNotIn("/latest/", rendered)

    def test_base_only_and_local_placeholders_are_resolved(self):
        base_only = [
            {
                "name": "English",
                "link": "https://docs.example.org/guide/",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "https://docs.example.org/guide/zh/",
                "lang": "zh",
            },
        ]
        local = [
            {
                "name": "English",
                "link": "http://127.0.0.1:8000/{page}",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "http://127.0.0.1:8001/{page}",
                "lang": "zh",
            },
        ]
        content = (
            '<a href="https://oxo-flow-docs.invalid/latest/reference/ai-cli/">'
            "AI CLI</a>\n"
            '<a href="https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json">'
            "schema</a>\n"
        )
        rendered = self.resolve_content("dev", content, base_only)
        self.assertIn(
            'href="https://docs.example.org/guide/dev/reference/ai-cli/"', rendered
        )
        self.assertIn(
            'href="https://docs.example.org/guide/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        rendered = self.resolve_content("dev", content, local)
        self.assertIn(
            'href="http://127.0.0.1:8000/reference/ai-cli/"', rendered
        )
        self.assertIn(
            'href="http://127.0.0.1:8000/schema/oxoflow-v1.schema.json"', rendered
        )
        self.assertNotIn("/dev/", rendered)
        self.assertNotIn("traitome.github.io", rendered)
        self.assertNotIn("oxo-flow-docs.invalid", rendered)

    def test_missing_english_alternate_falls_back_to_site_url(self):
        zh_only = [
            {
                "name": "简体中文",
                "link": "https://example.org/docs/zh/latest/",
                "lang": "zh",
            }
        ]
        content = (
            '<a href="https://oxo-flow-docs.invalid/latest/reference/ai-cli/">'
            "AI CLI</a>\n"
            '<a href="https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json">'
            "schema</a>\n"
        )
        rendered = self.resolve_content(
            "dev", content, zh_only, site_url="https://example.org/docs/zh/"
        )
        self.assertIn(
            'href="https://example.org/docs/zh/dev/reference/ai-cli/"', rendered
        )
        self.assertIn(
            'href="https://example.org/docs/zh/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        self.assertNotIn("oxo-flow-docs.invalid", rendered)
        with self.assertRaises(ValueError):
            self.resolve_content("dev", content, zh_only, site_url="")
        self.assertEqual(
            self.resolve_content("dev", "<p>plain</p>", zh_only, site_url=""),
            "<p>plain</p>",
        )

    def test_no_english_fallback_under_source_base_does_not_double_rewrite(self):
        zh_only = [
            {
                "name": "简体中文",
                "link": "https://traitome.github.io/oxo-flow/zh/latest/",
                "lang": "zh",
            }
        ]
        content = (
            '<a href="https://oxo-flow-docs.invalid/latest/reference/web-api/">'
            "notice</a>\n"
            '<a href="https://oxo-flow-docs.invalid/latest/reference/ai-cli/">'
            "AI CLI</a>\n"
            '<a href="https://oxo-flow-docs.invalid/">home</a>\n'
            '<a href="https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json">'
            "schema</a>\n"
        )
        rendered = self.resolve_content(
            "dev",
            content,
            zh_only,
            site_url="https://traitome.github.io/oxo-flow/zh/",
            source_docs_base="https://traitome.github.io/oxo-flow",
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/zh/dev/reference/web-api/"',
            rendered,
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/zh/dev/reference/ai-cli/"',
            rendered,
        )
        self.assertIn('href="https://traitome.github.io/oxo-flow/zh/"', rendered)
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/zh/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        self.assertNotIn("zh/zh", rendered)
        self.assertNotIn("oxo-flow-docs.invalid", rendered)

    def test_same_host_prefix_fork_does_not_corrupt_urls(self):
        fork = [
            {
                "name": "English",
                "link": "https://traitome.github.io/oxo-flow-fork/latest/",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "https://traitome.github.io/oxo-flow-fork/zh/latest/",
                "lang": "zh",
            },
        ]
        content = (
            '<a href="https://traitome.github.io/oxo-flow/latest/reference/ai-cli/">'
            "AI CLI</a>\n"
            '<a href="https://traitome.github.io/oxo-flow/">home</a>\n'
            '<a href="https://traitome.github.io/oxo-flow-fork/latest/already/">'
            "already</a>\n"
            '<a href="https://oxo-flow-docs.invalid/latest/reference/web-api/">'
            "notice</a>\n"
        )
        rendered = self.resolve_content(
            "dev",
            content,
            fork,
            site_url="https://traitome.github.io/oxo-flow-fork/",
            source_docs_base="https://traitome.github.io/oxo-flow",
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow-fork/dev/reference/ai-cli/"',
            rendered,
        )
        self.assertIn('href="https://traitome.github.io/oxo-flow-fork/"', rendered)
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow-fork/latest/already/"',
            rendered,
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow-fork/dev/reference/web-api/"',
            rendered,
        )
        self.assertNotIn("fork-fork", rendered)

    def test_on_config_is_idempotent_for_page_placeholders(self):
        local = [
            {
                "name": "English",
                "link": "http://127.0.0.1:8000/{page}",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "http://127.0.0.1:8001/{page}",
                "lang": "zh",
            },
        ]
        config = make_config(local, "dev")
        HOOK.on_config(config)
        first = [item["link"] for item in config["extra"]["alternate"]]
        raw_first = [item["link"] for item in config["extra"]["alternate_raw"]]
        self.assertEqual(
            first, ["http://127.0.0.1:8000/", "http://127.0.0.1:8001/"]
        )
        self.assertEqual(
            raw_first,
            ["http://127.0.0.1:8000/{page}", "http://127.0.0.1:8001/{page}"],
        )
        HOOK.on_config(config)
        self.assertEqual(
            [item["link"] for item in config["extra"]["alternate"]], first
        )
        self.assertEqual(
            [item["link"] for item in config["extra"]["alternate_raw"]], raw_first
        )

    def test_mkdocs_non_dict_mapping_config_is_supported(self):
        extra = UserDict(
            {
                "alternate": [dict(item) for item in PRODUCTION_ALTERNATES],
                "source": {"version": "dev"},
            }
        )
        config = UserDict({"extra": extra, "site_url": "https://example.org/"})
        HOOK.on_config(config)
        page = SimpleNamespace(url="reference/web-api/")
        rendered = HOOK.on_page_content(
            '<a href="https://oxo-flow-docs.invalid/latest/reference/web-api/">x</a>',
            page=page,
            config=config,
            files=None,
        )
        self.assertIn(
            'href="https://traitome.github.io/oxo-flow/dev/reference/web-api/"',
            rendered,
        )
        self.assertNotIn("oxo-flow-docs.invalid", rendered)


@unittest.skipUnless(jinja2 is not None, "jinja2 is not installed")
class NotFoundTemplateRenderTests(unittest.TestCase):
    def render_hrefs(self, version, alternate):
        config = {
            "extra": {
                "alternate": [dict(item) for item in alternate],
                "source": {"version": version},
            }
        }
        HOOK.on_config(config)
        loader = jinja2.ChoiceLoader(
            [
                jinja2.DictLoader(
                    {"base.html": "{% block content %}{% endblock %}"}
                ),
                jinja2.FileSystemLoader(str(NOT_FOUND_TEMPLATE.parent)),
            ]
        )
        environment = jinja2.Environment(loader=loader)
        environment.filters["url"] = lambda value: value
        template = environment.get_template("404.html")
        rendered = template.render(config=config, page=None)
        return re.findall(r'href="([^"]+)"', rendered)

    def test_english_link_follows_configured_alternate_and_version(self):
        hrefs = self.render_hrefs("0.39.0", PRODUCTION_ALTERNATES)
        self.assertIn("index.html", hrefs)
        self.assertIn("https://traitome.github.io/oxo-flow/0.39.0/", hrefs)
        self.assertIn("https://github.com/Traitome/oxo-flow", hrefs)

    def test_english_link_uses_custom_host_and_local_page_links(self):
        custom = [
            {
                "name": "English",
                "link": "https://docs.example.org/guide/latest/",
                "lang": "en",
            },
            {
                "name": "简体中文",
                "link": "https://docs.example.org/guide/zh/latest/",
                "lang": "zh",
            },
        ]
        hrefs = self.render_hrefs("dev", custom)
        self.assertIn("https://docs.example.org/guide/dev/", hrefs)
        self.assertNotIn("traitome.github.io", "\n".join(hrefs))
        local = [
            {
                "name": "English",
                "link": "http://127.0.0.1:8000/{page}",
                "lang": "en",
            }
        ]
        hrefs = self.render_hrefs("dev", local)
        self.assertIn("http://127.0.0.1:8000/", hrefs)
        self.assertNotIn("traitome.github.io", "\n".join(hrefs))

    def test_missing_english_alternate_omits_english_link(self):
        zh_only = [
            {
                "name": "简体中文",
                "link": "https://example.org/docs/zh/latest/",
                "lang": "zh",
            }
        ]
        hrefs = self.render_hrefs("dev", zh_only)
        self.assertIn("index.html", hrefs)
        self.assertIn("https://github.com/Traitome/oxo-flow", hrefs)
        self.assertFalse(any("example.org" in href for href in hrefs))


if __name__ == "__main__":
    unittest.main()
