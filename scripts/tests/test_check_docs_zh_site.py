import importlib.util
import sys
import tempfile
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "check_docs_zh_site", ROOT / "scripts/check_docs_zh_site.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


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


if __name__ == "__main__":
    unittest.main()
