import importlib.util
import re
import sys
import tempfile
import unittest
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
ALTERNATE_TEMPLATES = (
    GUIDE / "overrides/partials/alternate.html",
    GUIDE / "overrides-zh/partials/alternate.html",
)
DOCS_LINKS_TEMPLATES = (
    GUIDE / "overrides/partials/docs_links.html",
    GUIDE / "overrides-zh/partials/docs_links.html",
)
CONTENT_TEMPLATE = GUIDE / "overrides-zh/partials/content.html"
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


class AlternateTemplateTests(unittest.TestCase):
    def test_templates_do_not_hardcode_production_host(self):
        for path in (
            *ALTERNATE_TEMPLATES,
            *DOCS_LINKS_TEMPLATES,
            CONTENT_TEMPLATE,
            NOT_FOUND_TEMPLATE,
        ):
            with self.subTest(template=path.relative_to(ROOT).as_posix()):
                text = path.read_text(encoding="utf-8")
                self.assertNotIn("traitome.github.io", text)
        for path in ALTERNATE_TEMPLATES:
            self.assertIn("item.link", path.read_text(encoding="utf-8"))
        self.assertIn("english.link", NOT_FOUND_TEMPLATE.read_text(encoding="utf-8"))

    def test_override_docs_links_macros_stay_identical(self):
        self.assertEqual(
            DOCS_LINKS_TEMPLATES[0].read_bytes(),
            DOCS_LINKS_TEMPLATES[1].read_bytes(),
        )

    def test_content_template_derives_base_from_configured_alternates(self):
        text = CONTENT_TEMPLATE.read_text(encoding="utf-8")
        self.assertIn("config.extra.alternate", text)
        self.assertIn("page.content", text)
        self.assertIn("oxo-flow-docs.invalid", text)
        self.assertNotIn("traitome.github.io", text)

    def test_translated_sources_are_host_independent(self):
        sources = sorted((GUIDE / "src-zh").rglob("*.md"))
        self.assertTrue(sources)
        for path in sources:
            with self.subTest(source=path.relative_to(GUIDE).as_posix()):
                text = path.read_text(encoding="utf-8")
                self.assertNotIn("https://traitome.github.io/oxo-flow", text)
                if "阅读英文原文" in text:
                    self.assertIn(f"({PORTABLE_DOCS_BASE}latest/", text)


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
        config = {
            "extra": {
                "alternate": alternate,
                "source": {"version": version},
            },
            "theme": {"icon": {"alternate": "material/translate"}},
        }
        page = None if page_url is None else SimpleNamespace(url=page_url)
        rendered = template.render(config=config, page=page)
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


@unittest.skipUnless(jinja2 is not None, "jinja2 is not installed")
class ContentTemplateRenderTests(unittest.TestCase):
    def render_content(self, version, content, alternate=None):
        alternate = PRODUCTION_ALTERNATES if alternate is None else alternate
        loader = jinja2.FileSystemLoader(str(CONTENT_TEMPLATE.parent.parent))
        environment = jinja2.Environment(loader=loader)
        template = environment.get_template("partials/content.html")
        config = {
            "extra": {
                "alternate": alternate,
                "source": {"version": version},
            }
        }
        page = SimpleNamespace(content=content, url="reference/web-api/")
        return template.render(config=config, page=page)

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
        rendered = self.render_content("0.39.0", content)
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
        rendered = self.render_content("", content)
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
        rendered = self.render_content("dev", content, custom)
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
        rendered = self.render_content("dev", content, base_only)
        self.assertIn(
            'href="https://docs.example.org/guide/dev/reference/ai-cli/"', rendered
        )
        self.assertIn(
            'href="https://docs.example.org/guide/schema/oxoflow-v1.schema.json"',
            rendered,
        )
        rendered = self.render_content("dev", content, local)
        self.assertIn(
            'href="http://127.0.0.1:8000/reference/ai-cli/"', rendered
        )
        self.assertIn(
            'href="http://127.0.0.1:8000/schema/oxoflow-v1.schema.json"', rendered
        )
        self.assertNotIn("/dev/", rendered)
        self.assertNotIn("traitome.github.io", rendered)
        self.assertNotIn("oxo-flow-docs.invalid", rendered)

    def test_missing_english_alternate_passes_content_through(self):
        content = '<a href="https://example.com/">home</a>'
        rendered = self.render_content(
            "dev",
            content,
            [
                {
                    "name": "简体中文",
                    "link": "https://example.com/zh/latest/",
                    "lang": "zh",
                }
            ],
        )
        self.assertEqual(rendered.strip(), content)


@unittest.skipUnless(jinja2 is not None, "jinja2 is not installed")
class NotFoundTemplateRenderTests(unittest.TestCase):
    def render_hrefs(self, version, alternate):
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
        config = {
            "extra": {
                "alternate": alternate,
                "source": {"version": version},
            }
        }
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


if __name__ == "__main__":
    unittest.main()
