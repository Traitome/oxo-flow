import importlib.util
import io
import json
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SPEC = importlib.util.spec_from_file_location(
    "translate_docs", ROOT / "scripts/translate_docs.py"
)
MODULE = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = MODULE
SPEC.loader.exec_module(MODULE)


class ProtectionTests(unittest.TestCase):
    def test_round_trip_preserves_technical_constructs(self):
        source = (
            '# Run\n\n```bash\noxo-flow run {input}\n```\n\n'
            'Use `--locked`, see [run](run.md), and E005 {config.value}.\n'
            '--8<-- "examples/demo.oxoflow"\n'
            'Audit rows use `ON DELETE\nCASCADE` semantics.\n'
        )
        protector = MODULE.Protector()
        masked = protector.mask(source)
        translated = masked.replace("# Run", "# 运行").replace(
            "Use", "使用"
        ).replace("and", "以及")
        restored = protector.restore(translated)
        self.assertEqual(restored.count("```"), 2)
        self.assertIn("oxo-flow run {input}", restored)
        self.assertIn("[run](run.md)", restored)
        self.assertIn("E005", restored)
        self.assertIn('--8<-- "examples/demo.oxoflow"', restored)
        self.assertIn("`ON DELETE\nCASCADE`", restored)

    def test_missing_token_is_rejected(self):
        protector = MODULE.Protector()
        masked = protector.mask("Use `--locked` and `--verify-outputs`.")
        translated = masked.replace(MODULE.TOKEN + "00001__", "")
        with self.assertRaises(MODULE.TranslationError):
            protector.restore(translated)

    def test_duplicate_token_is_rejected(self):
        protector = MODULE.Protector()
        masked = protector.mask("Use `--locked`.")
        with self.assertRaises(MODULE.TranslationError):
            protector.restore(masked + masked)


class ChunkTests(unittest.TestCase):
    def test_chunking_is_lossless(self):
        source = "".join(f"Paragraph {index}.\n\n" for index in range(15000))
        chunks = MODULE.split_chunks(source)
        self.assertGreater(len(chunks), 1)
        self.assertEqual("".join(chunks), source)

    def test_code_table_and_list_are_atomic(self):
        source = "Intro\n\n" + "```bash\n" + "echo data\n" * 2000 + "```\n\n"
        source += "| A | B |\n|---|---|\n" + "| one | two |\n" * 100 + "\n"
        source += "- item\n" * 30 + "\nAfter\n"
        masked = MODULE.Protector().mask(source)
        chunks = MODULE.split_chunks(masked)
        self.assertGreater(len(chunks), 1)
        self.assertIn(MODULE.TOKEN + "00000__", chunks[0])
        self.assertIn(MODULE.TOKEN + "02001__", chunks[0])
        self.assertIn("| one | two |\n" * 50, chunks[1])
        self.assertIn("- item\n" * 30, chunks[2])
        self.assertEqual("".join(chunks), masked)

    def test_real_large_table_splits_and_rejoins_without_duplicate_headers(self):
        source = MODULE.read(MODULE.SOURCE / "reference/environment-variables.md")
        masked = MODULE.Protector().mask(source)
        chunks = MODULE.split_chunks(masked)
        translated = [chunk.replace("Variable", "变量") for chunk in chunks]
        joined = MODULE.join_translation_chunks(chunks, translated)
        self.assertGreater(len(chunks), 2)
        self.assertEqual(joined.count("| 变量 |"), 1)
        self.assertIn("## Docker Compose", joined)

    def test_all_source_pages_survive_identity_chunk_round_trip(self):
        for source_path in MODULE.source_files():
            with self.subTest(page=source_path.relative_to(MODULE.SOURCE)):
                source = MODULE.read(source_path)
                protector = MODULE.Protector()
                chunks = MODULE.split_chunks(protector.mask(source))
                joined = protector.restore(
                    MODULE.join_translation_chunks(chunks, chunks)
                )
                MODULE.validate(source, joined, source_path, translated=False)


class ValidationTests(unittest.TestCase):
    def test_diagnostic_drift_is_rejected(self):
        with self.assertRaises(MODULE.TranslationError):
            MODULE.validate("Fails with E005.", "因 E006 失败。", Path("demo.md"))

    def test_code_drift_is_rejected(self):
        with self.assertRaises(MODULE.TranslationError):
            MODULE.validate("```bash\nrun\n```", "运行", Path("demo.md"))

    def test_translated_headings_keep_source_anchors(self):
        source = "# Run a Workflow\n\n## Disk Pressure\n"
        translated = add = MODULE.add_anchors_and_notice(
            source, "# 运行工作流\n\n## 磁盘压力\n", "run.md"
        )
        self.assertIn("{#run-a-workflow}", translated)
        self.assertIn("{#disk-pressure}", translated)
        self.assertIn(
            "[阅读英文原文](https://oxo-flow-docs.invalid/latest/run/)",
            translated,
        )

    def test_original_page_url_drops_index_segment(self):
        source = "# Home\n\nBody.\n"
        home = MODULE.add_anchors_and_notice(source, "# 首页\n\n正文。\n", "index.md")
        self.assertIn(
            "[阅读英文原文](https://oxo-flow-docs.invalid/latest/)", home
        )
        self.assertNotIn("/latest/index/", home)
        gallery = MODULE.add_anchors_and_notice(
            source, "# 画廊\n\n正文。\n", "gallery/index.md"
        )
        self.assertIn(
            "[阅读英文原文](https://oxo-flow-docs.invalid/latest/gallery/)",
            gallery,
        )
        self.assertNotIn("/latest/gallery/index/", gallery)

    def test_heading_anchors_cover_duplicates_braces_and_fences(self):
        source = (
            "# Architecture & Design\n\n## Usage\n\n## Usage\n\n"
            "## The `{input}` placeholder\n\n```bash\n# not a heading\n```\n"
        )
        target = (
            "# 架构与设计\n\n## 用法\n\n## 用法\n\n"
            "## `{input}` 占位符\n\n```bash\n# 不是标题\n```\n"
        )
        translated = MODULE.add_anchors_and_notice(source, target, "demo.md")
        self.assertIn("{#architecture-design}", translated)
        self.assertIn("{#usage}", translated)
        self.assertIn("{#usage_1}", translated)
        self.assertIn("{#the-input-placeholder}", translated)
        self.assertNotIn("{#not-a-heading}", translated)

    def test_existing_notice_and_duplicate_anchors_are_normalized(self):
        translated = MODULE.add_anchors_and_notice(
            "# Run\n",
            '# 运行 {#run} {#run}\n\n!!! info "中文翻译说明"\n    旧说明\n\n'
            '!!! info "中文翻译说明"\n    重复说明\n\n正文\n',
            "run.md",
        )
        self.assertEqual(translated.count("中文翻译说明"), 1)
        self.assertEqual(translated.count("{#run}"), 1)
        self.assertIn("正文", translated)
        self.assertNotIn("重复说明", translated)

    def test_stale_heading_anchors_are_rebuilt_from_source(self):
        translated = MODULE.add_anchors_and_notice(
            "# Usage\n\n## Next Step\n",
            "# 用法 {#wrong}\n\n## 下一步 {#also-wrong}\n",
            "demo.md",
        )
        self.assertIn("{#usage}", translated)
        self.assertIn("{#next-step}", translated)
        self.assertNotIn("{#wrong}", translated)
        self.assertNotIn("{#also-wrong}", translated)

    def test_target_anchors_preserve_source_order_and_duplicates(self):
        source = "# One\n\n## Repeat\n\n## Repeat\n"
        translated = MODULE.add_anchors_and_notice(
            source, "# 一\n\n## 重复\n\n## 重复\n", "demo.md"
        )
        self.assertEqual(
            MODULE.target_anchors(translated),
            MODULE.heading_slugs(MODULE.markdown_headings(source)),
        )

    def test_protected_values_must_remain_ordered(self):
        protector = MODULE.Protector()
        masked = protector.mask("Use `first` then `second`.")
        reordered = masked.replace(
            MODULE.TOKEN + "00000__", "TEMP"
        ).replace(
            MODULE.TOKEN + "00001__", MODULE.TOKEN + "00000__"
        ).replace("TEMP", MODULE.TOKEN + "00001__")
        with self.assertRaises(MODULE.TranslationError):
            protector.restore(reordered)

    def test_existing_original_link_is_rebound_to_the_build_version(self):
        target = MODULE.add_anchors_and_notice(
            "# Run\n",
            '# 运行\n\n!!! info "中文翻译说明"\n'
            '    [阅读英文原文](https://traitome.github.io/oxo-flow/9.9.9/run/)\n\n正文\n',
            "run.md",
        )
        self.assertIn(
            "[阅读英文原文](https://oxo-flow-docs.invalid/latest/run/)",
            target,
        )

    def test_production_docs_links_are_normalized_to_portable(self):
        source = (
            "# Docs\n\nSee [AI CLI](https://traitome.github.io/oxo-flow/latest/reference/ai-cli/) "
            "and the schema https://traitome.github.io/oxo-flow/schema/oxoflow-v1.schema.json.\n"
        )
        translated = MODULE.add_anchors_and_notice(
            source,
            "# 文档\n\n见 [AI CLI](https://traitome.github.io/oxo-flow/latest/reference/ai-cli/) "
            "和 schema https://traitome.github.io/oxo-flow/schema/oxoflow-v1.schema.json。\n",
            "docs.md",
        )
        self.assertIn(
            "[AI CLI](https://oxo-flow-docs.invalid/latest/reference/ai-cli/)",
            translated,
        )
        self.assertIn(
            "https://oxo-flow-docs.invalid/schema/oxoflow-v1.schema.json",
            translated,
        )
        self.assertIn(
            "[阅读英文原文](https://oxo-flow-docs.invalid/latest/docs/)", translated
        )
        self.assertNotIn("traitome.github.io", translated)
        MODULE.validate(source, translated, Path("docs.md"))

    def test_validation_accepts_production_links_before_normalization(self):
        source = (
            "# Docs\n\nSee [AI CLI](https://traitome.github.io/oxo-flow/latest/reference/ai-cli/).\n"
        )
        target = (
            "# 文档\n\n见 [AI CLI](https://traitome.github.io/oxo-flow/latest/reference/ai-cli/)。\n"
        )
        MODULE.validate(source, target, Path("docs.md"))

    def test_validate_page_rejects_production_docs_host(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source_dir = root / "src"
            target_dir = root / "src-zh"
            source_dir.mkdir()
            target_dir.mkdir()
            source_path = source_dir / "demo.md"
            target_path = target_dir / "demo.md"
            source_path.write_text("# Demo\n\nBody.\n", encoding="utf-8")
            target_header = (
                '# 演示\n\n正文。\n\n!!! info "中文翻译说明"\n'
                "    本页由 AI 生成中文译文。\n\n"
            )
            target_path.write_text(
                target_header
                + "    [阅读英文原文](https://oxo-flow-docs.invalid/latest/demo/)\n",
                encoding="utf-8",
            )
            with mock.patch.multiple(
                MODULE, SOURCE=source_dir, TARGET=target_dir
            ):
                MODULE.validate_page(source_path, target_path)
                target_path.write_text(
                    target_header
                    + "    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/demo/)\n",
                    encoding="utf-8",
                )
                with self.assertRaises(MODULE.TranslationError):
                    MODULE.validate_page(source_path, target_path)

    def test_list_spacing_after_headings_is_normalized(self):
        target = MODULE.add_anchors_and_notice(
            "# Changelog\n\n## Fixes\n- First\n- Second\n",
            "# 更新日志\n\n## 修复\n- 第一项\n- 第二项\n",
            "changelog.md",
        )
        self.assertIn("## 修复 {#fixes}\n\n- 第一项", target)

    def test_trailing_blank_lines_are_normalized(self):
        target = MODULE.add_anchors_and_notice(
            "# Run\n", "# 运行\n\n\n", "run.md"
        )
        self.assertTrue(target.endswith("\n"))
        self.assertFalse(target.endswith("\n\n"))

    def test_code_content_must_remain_exact(self):
        with self.assertRaises(MODULE.TranslationError):
            MODULE.validate(
                "```bash\nrun first\nrun second\n```",
                "```bash\nrun second\nrun first\n```",
                Path("demo.md"),
                translated=False,
            )

    def test_duplicate_inline_value_is_allowed(self):
        MODULE.validate(
            "Use `--locked`.",
            "使用 `--locked` 和 `--locked`。",
            Path("demo.md"),
            translated=False,
        )


class ClientTests(unittest.TestCase):
    def response(self, text="译文", stop_reason="end_turn"):
        return mock.MagicMock(
            __enter__=mock.MagicMock(
                return_value=io.BytesIO(
                    json.dumps(
                        {
                            "content": [{"type": "text", "text": text}],
                            "stop_reason": stop_reason,
                            "usage": {"input_tokens": 10, "output_tokens": 5},
                        }
                    ).encode()
                )
            ),
            __exit__=mock.MagicMock(return_value=False),
        )

    def client(self):
        with mock.patch.dict(
            "os.environ",
            {"ANTHROPIC_AUTH_TOKEN": "test-only"},
            clear=True,
        ):
            return MODULE.Client()

    def test_success_and_usage(self):
        client = self.client()
        with mock.patch("urllib.request.urlopen", return_value=self.response()):
            text, usage = client.request("Hello")
        self.assertEqual(text, "译文")
        self.assertEqual(usage["input_tokens"], 10)

    def test_empty_response_and_truncation_fail_closed(self):
        for response in (self.response(""), self.response(stop_reason="max_tokens")):
            client = self.client()
            client.retries = 1
            with mock.patch("urllib.request.urlopen", return_value=response):
                with self.assertRaises(MODULE.TranslationError):
                    client.request("Hello")

    def test_retryable_server_error(self):
        import urllib.error

        client = self.client()
        client.retries = 2
        error = urllib.error.HTTPError("https://example.test", 503, "busy", {}, None)
        with mock.patch("urllib.request.urlopen", side_effect=[error, self.response()]):
            with mock.patch("time.sleep"):
                self.assertEqual(client.request("Hello")[0], "译文")

    def test_openai_compatible_protocol(self):
        response = mock.MagicMock(
            __enter__=mock.MagicMock(
                return_value=io.BytesIO(
                    json.dumps(
                        {
                            "choices": [
                                {
                                    "message": {"content": "译文"},
                                    "finish_reason": "stop",
                                }
                            ],
                            "usage": {"prompt_tokens": 12, "completion_tokens": 7},
                        }
                    ).encode()
                )
            ),
            __exit__=mock.MagicMock(return_value=False),
        )
        with mock.patch.dict(
            "os.environ",
            {
                "OPENAI_BASE_URL": "http://localhost:1234/labapi",
                "OPENAI_API_KEY": "test-only",
            },
            clear=True,
        ):
            client = MODULE.OpenAIClient()
        with mock.patch("urllib.request.urlopen", return_value=response) as request:
            text, usage = client.request("Hello")
        self.assertEqual(text, "译文")
        self.assertEqual(usage, {"input_tokens": 12, "output_tokens": 7})
        self.assertEqual(request.call_args.args[0].full_url, "http://localhost:1234/labapi/v1/chat/completions")

    def test_workers_never_exceed_two(self):
        with mock.patch("sys.argv", ["translate_docs.py", "translate", "--workers", "3"]):
            with redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                MODULE.main()

class PipelineTests(unittest.TestCase):
    def test_included_source_tracks_the_real_document(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            (source / "development").mkdir(parents=True)
            (target / "development").mkdir(parents=True)
            wrapper = source / "development/changelog.md"
            original = root / "CHANGELOG.md"
            translated = target / "development/changelog.md"
            wrapper.write_text('--8<-- "CHANGELOG.md"\n', encoding="utf-8")
            original.write_text("# Changelog\n\n- Fixed `run` (#1).\n", encoding="utf-8")
            translated.write_text(
                "# 更新日志 {#changelog}\n\n- 修复 `run` (#1)。\n",
                encoding="utf-8",
            )
            state = root / "state.json"
            config = root / "config.json"
            config.write_text('{"schema_version": 1, "exclude": []}', encoding="utf-8")
            with mock.patch.multiple(
                MODULE, ROOT=root, SOURCE=source, TARGET=target, STATE=state, CONFIG=config
            ):
                state.write_text(
                    json.dumps(
                        {
                            "version": 1,
                            "pages": {},
                            "included_sources": {
                                "development/changelog.md": {
                                    "source_sha256": MODULE.sha256(original.read_text()),
                                    "target_sha256": MODULE.sha256(translated.read_text()),
                                    "fingerprint": MODULE.fingerprint(),
                                }
                            },
                        }
                    ),
                    encoding="utf-8",
                )
                self.assertEqual(MODULE.translation_jobs(False), [])
                self.assertEqual(MODULE.check(), 0)
                translated.write_text(
                    translated.read_text(encoding="utf-8").replace("{#changelog}", ""),
                    encoding="utf-8",
                )
                record = json.loads(state.read_text())["included_sources"][
                    "development/changelog.md"
                ]
                record["target_sha256"] = MODULE.sha256(translated.read_text())
                state.write_text(json.dumps(json.loads(state.read_text())), encoding="utf-8")
                with redirect_stderr(io.StringIO()):
                    self.assertEqual(MODULE.check(), 1)
                original.write_text(
                    original.read_text() + "- Added `lock` (#2).\n",
                    encoding="utf-8",
                )
                self.assertEqual(len(MODULE.translation_jobs(False)), 1)
                with redirect_stderr(io.StringIO()):
                    self.assertEqual(MODULE.check(), 1)

    def test_record_direct_registers_translated_include(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            (source / "development").mkdir(parents=True)
            (target / "development").mkdir(parents=True)
            wrapper = source / "development/changelog.md"
            original = root / "CHANGELOG.md"
            translated = target / "development/changelog.md"
            wrapper.write_text('--8<-- "CHANGELOG.md"\n', encoding="utf-8")
            original.write_text("# Changelog\n\n- Fixed `run` (#1).\n", encoding="utf-8")
            translated.write_text(
                "# 更新日志\n\n- 修复 `run` (#1)。\n", encoding="utf-8"
            )
            state = root / "state.json"
            config = root / "config.json"
            config.write_text('{"schema_version": 1, "exclude": []}', encoding="utf-8")
            with mock.patch.multiple(
                MODULE, ROOT=root, SOURCE=source, TARGET=target, STATE=state, CONFIG=config
            ):
                self.assertEqual(MODULE.record_direct(["development/changelog.md"]), 0)
                self.assertEqual(MODULE.check(), 0)
                record = json.loads(state.read_text())["included_sources"][
                    "development/changelog.md"
                ]
                self.assertEqual(record["provider"], "coding_agent")
                self.assertEqual(record["model"], "codex-direct")

    def test_rebase_leaves_included_source_and_review_status_untouched(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            (source / "development").mkdir(parents=True)
            (target / "development").mkdir(parents=True)
            wrapper = source / "development/changelog.md"
            original = root / "CHANGELOG.md"
            translated = target / "development/changelog.md"
            wrapper_text = '--8<-- "CHANGELOG.md"\n'
            changelog_text = "# Changelog\n\n- Fixed `run` (#1).\n"
            target_text = "# 更新日志 {#changelog}\n- 修复 `run` (#1)。\n"
            wrapper.write_text(wrapper_text, encoding="utf-8")
            original.write_text(changelog_text, encoding="utf-8")
            translated.write_text(target_text, encoding="utf-8")
            state = root / "state.json"
            config = root / "config.json"
            config.write_text('{"schema_version": 1, "exclude": []}', encoding="utf-8")
            with mock.patch.multiple(
                MODULE, ROOT=root, SOURCE=source, TARGET=target, STATE=state, CONFIG=config
            ):
                state.write_text(
                    json.dumps(
                        {
                            "version": 1,
                            "pages": {},
                            "included_sources": {
                                "development/changelog.md": {
                                    "source_sha256": MODULE.sha256(changelog_text),
                                    "target_sha256": MODULE.sha256(target_text),
                                    "fingerprint": MODULE.fingerprint(),
                                    "review_status": "agent_authored_unreviewed",
                                }
                            },
                        }
                    ),
                    encoding="utf-8",
                )
                self.assertEqual(MODULE.rebase_version("1.2.3", "1.2.4"), 0)
                self.assertEqual(MODULE.check(), 0)
                self.assertEqual(translated.read_text(), target_text)
                self.assertEqual(original.read_text(), changelog_text)
                self.assertEqual(wrapper.read_text(), wrapper_text)
                record = json.loads(state.read_text())["included_sources"][
                    "development/changelog.md"
                ]
                self.assertEqual(record["review_status"], "agent_authored_unreviewed")
                self.assertEqual(record["target_sha256"], MODULE.sha256(target_text))

    def test_rebase_notice_rendering_is_idempotent(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            target.mkdir()
            source_text = "# oxo-flow v1.2.3\n\nBody.\n"
            rendered = MODULE.add_anchors_and_notice(
                source_text, "# oxo-flow v1.2.3\n\n正文。\n", "demo.md", direct=True
            )
            self.assertEqual(
                MODULE.add_anchors_and_notice(
                    source_text, rendered, "demo.md", direct=True
                ),
                rendered,
            )
            (source / "demo.md").write_text(
                MODULE.version_rebase(source_text, "1.2.3", "1.2.4"),
                encoding="utf-8",
            )
            (target / "demo.md").write_text(rendered, encoding="utf-8")
            state = root / "state.json"
            config = root / "config.json"
            config.write_text('{"schema_version": 1, "exclude": []}', encoding="utf-8")
            with mock.patch.multiple(
                MODULE, ROOT=root, SOURCE=source, TARGET=target, STATE=state, CONFIG=config
            ):
                state.write_text(
                    json.dumps(
                        {
                            "version": 1,
                            "pages": {
                                "demo.md": {
                                    "source_sha256": MODULE.sha256(source_text),
                                    "target_sha256": MODULE.sha256(rendered),
                                    "fingerprint": MODULE.fingerprint(),
                                    "provider": "coding_agent",
                                    "review_status": "agent_authored_unreviewed",
                                }
                            },
                        }
                    ),
                    encoding="utf-8",
                )
                self.assertEqual(MODULE.rebase_version("1.2.3", "1.2.4"), 0)
                self.assertEqual(MODULE.check(), 0)
                once = (target / "demo.md").read_text(encoding="utf-8")
                record_once = json.loads(state.read_text())["pages"]["demo.md"]
                self.assertEqual(record_once["review_status"], "version_rebased_agent_authored")
                self.assertEqual(MODULE.rebase_version("1.2.4", "1.2.4"), 0)
                self.assertEqual((target / "demo.md").read_text(encoding="utf-8"), once)
                record_twice = json.loads(state.read_text())["pages"]["demo.md"]
                self.assertEqual(record_twice["review_status"], "version_rebased_agent_authored")
                self.assertEqual(record_twice["target_sha256"], record_once["target_sha256"])

    def test_navigation_reads_real_mkdocs_python_tags(self):
        sys.path.insert(0, str(ROOT / "docs/guide/i18n"))
        from generate_nav import generate_nav

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            target.mkdir()
            (source.parent / "mkdocs.yml").write_text(
                "markdown_extensions:\n"
                "  - pymdownx.superfences:\n"
                "      format: !!python/name:pymdownx.superfences.fence_code_format\n"
                "nav:\n  - Home: index.md\n",
                encoding="utf-8",
            )
            (target / "index.md").write_text("# 首页\n", encoding="utf-8")
            (target.parent / "mkdocs.zh.yml").write_text(
                "INHERIT: mkdocs.yml\n", encoding="utf-8"
            )
            with redirect_stdout(io.StringIO()):
                generate_nav(source, target)
            navigation = (target.parent / "mkdocs.zh.yml").read_text(encoding="utf-8")
            self.assertIn("首页", navigation)
            self.assertIn("index.md", navigation)

    def test_navigation_supports_snippet_only_pages(self):
        sys.path.insert(0, str(ROOT / "docs/guide/i18n"))
        from generate_nav import generate_nav

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            target.mkdir()
            (source.parent / "mkdocs.yml").write_text(
                "nav:\n  - Development:\n    - 更新日志: development/changelog.md\n",
                encoding="utf-8",
            )
            (target / "development").mkdir(parents=True)
            (target / "development/changelog.md").write_text(
                '--8<-- "CHANGELOG.md"\n', encoding="utf-8"
            )
            (target.parent / "mkdocs.zh.yml").write_text("INHERIT: mkdocs.yml\n", encoding="utf-8")
            with redirect_stdout(io.StringIO()):
                generate_nav(source, target)
            self.assertIn("更新日志", (target.parent / "mkdocs.zh.yml").read_text(encoding="utf-8"))

    def test_translate_check_rejects_edits_and_orphans(self):
        class FakeClient:
            model = "fake-model"
            provider = "fake"

            def request(self, content):
                return content.replace("Hello", "你好"), {
                    "input_tokens": 1,
                    "output_tokens": 1,
                }

        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            (source / "demo.md").write_text("# Hello\n\nUse `--locked`.\n", encoding="utf-8")
            overrides = {
                "SOURCE": source,
                "TARGET": target,
                "STATE": root / "state.json",
                "PROMPT": MODULE.PROMPT,
                "GLOSSARY": MODULE.GLOSSARY,
            }
            config = root / "config.json"
            config.write_text('{"provider": "anthropic"}', encoding="utf-8")
            overrides["CONFIG"] = config
            with mock.patch.multiple(MODULE, **overrides), mock.patch.object(
                MODULE, "Client", return_value=FakeClient()
            ), mock.patch.object(MODULE, "sync_assets"), mock.patch.object(
                MODULE, "navigation"
            ), redirect_stdout(io.StringIO()):
                self.assertEqual(MODULE.translate(False, 1), 0)
                self.assertEqual(MODULE.check(), 0)
                translated = target / "demo.md"
                translated.write_text(
                    translated.read_text(encoding="utf-8").replace("你好", "您好"),
                    encoding="utf-8",
                )
                self.assertEqual(MODULE.check(), 1)
                MODULE.translate(True, 1)
                (target / "orphan.md").write_text("# 孤立页面\n", encoding="utf-8")
                with redirect_stderr(io.StringIO()):
                    self.assertEqual(MODULE.check(), 1)

    def test_rebase_rejects_non_version_drift(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            target.mkdir()
            (source / "demo.md").write_text("# Version v1.2.3\n", encoding="utf-8")
            (target / "demo.md").write_text("# 版本 v1.2.3\n", encoding="utf-8")
            state = root / "state.json"
            state.write_text(
                json.dumps(
                    {
                        "version": 1,
                        "pages": {
                            "demo.md": {
                                "source_sha256": MODULE.sha256("# Version v1.2.3\n"),
                                "target_sha256": MODULE.sha256("# 错误内容\n"),
                            }
                        },
                    }
                ),
                encoding="utf-8",
            )
            with mock.patch.multiple(
                MODULE,
                SOURCE=source,
                TARGET=target,
                STATE=state,
            ):
                with self.assertRaises(MODULE.TranslationError):
                    MODULE.rebase_version("1.2.3", "1.2.4")

    def test_rebase_updates_only_version_references(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            target.mkdir()
            source_text = "# oxo-flow v1.2.3\n\nImage `oxo-flow:1.2`\n"
            target_text = MODULE.add_anchors_and_notice(
                source_text, "# oxo-flow v1.2.3\n\n镜像 `oxo-flow:1.2`\n", "demo.md"
            )
            (source / "demo.md").write_text(source_text, encoding="utf-8")
            (target / "demo.md").write_text(target_text, encoding="utf-8")
            state = root / "state.json"
            state.write_text(
                json.dumps(
                    {
                        "version": 1,
                        "pages": {
                            "demo.md": {
                                "source_sha256": MODULE.sha256(source_text),
                                "target_sha256": MODULE.sha256(target_text),
                                "fingerprint": MODULE.fingerprint(),
                                "review_status": "human_reviewed",
                            }
                        },
                    }
                ),
                encoding="utf-8",
            )
            with mock.patch.multiple(
                MODULE,
                SOURCE=source,
                TARGET=target,
                STATE=state,
            ):
                (source / "demo.md").write_text(
                    MODULE.version_rebase(source_text, "1.2.3", "1.2.4"),
                    encoding="utf-8",
                )
                self.assertEqual(MODULE.rebase_version("1.2.3", "1.2.4"), 0)
                self.assertEqual(MODULE.check(), 0)
            self.assertIn("v1.2.4", (target / "demo.md").read_text(encoding="utf-8"))
            self.assertIn("oxo-flow:1.2", (target / "demo.md").read_text(encoding="utf-8"))

    def test_rebase_can_skip_captured_transcripts(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source = root / "src"
            target = root / "src-zh"
            source.mkdir()
            target.mkdir()
            source_text = "Captured third-party output: version v1.2.3\n"
            target_text = MODULE.add_anchors_and_notice(
                source_text,
                "捕获的第三方输出：version v1.2.3\n",
                "demo.md",
            )
            (source / "demo.md").write_text(source_text, encoding="utf-8")
            (target / "demo.md").write_text(target_text, encoding="utf-8")
            state = root / "state.json"
            state.write_text(
                json.dumps(
                    {
                        "version": 1,
                        "pages": {
                            "demo.md": {
                                "source_sha256": MODULE.sha256(source_text),
                                "target_sha256": MODULE.sha256(target_text),
                                "fingerprint": MODULE.fingerprint(),
                            }
                        },
                    }
                ),
                encoding="utf-8",
            )
            with mock.patch.multiple(
                MODULE,
                SOURCE=source,
                TARGET=target,
                STATE=state,
            ):
                (source / "demo.md").write_text(
                    MODULE.version_rebase(source_text, "1.2.3", "1.2.4"),
                    encoding="utf-8",
                )
                self.assertEqual(
                    MODULE.rebase_version("1.2.3", "1.2.4", ["demo.md"]), 0
                )
                self.assertEqual(MODULE.check(), 0)


class ExclusionTests(unittest.TestCase):
    """config.json ``exclude`` opts machine-generated pages out of the pipeline.

    Excluded pages get no jobs and no twin-parity requirements; a static
    (unvalidated) zh page is allowed — the changelog keeps a stable pointer
    stub so zh links and navigation keep working. Leftover state records fail
    closed; record-direct refuses excluded pages.
    """

    CONFIG_WITH_EXCLUDE = '{"schema_version": 1, "exclude": ["development/changelog.md"]}'

    def fixture(self, root: Path) -> tuple[Path, Path, Path, Path, Path]:
        source = root / "src"
        target = root / "src-zh"
        (source / "development").mkdir(parents=True)
        wrapper = source / "development/changelog.md"
        original = root / "CHANGELOG.md"
        wrapper.write_text('--8<-- "CHANGELOG.md"\n', encoding="utf-8")
        original.write_text("# Changelog\n\n- Fixed `run` (#1).\n", encoding="utf-8")
        return source, target, root / "state.json", root / "config.json", original

    def patch_context(self, root: Path, source: Path, target: Path, state: Path, config: Path):
        return mock.patch.multiple(
            MODULE, ROOT=root, SOURCE=source, TARGET=target, STATE=state, CONFIG=config
        )

    def test_excluded_page_is_skipped_by_jobs_and_check(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, target, state, config, _original = self.fixture(root)
            config.write_text(self.CONFIG_WITH_EXCLUDE, encoding="utf-8")
            with self.patch_context(root, source, target, state, config):
                self.assertEqual(MODULE.translation_jobs(False), [])
                self.assertEqual(MODULE.check(), 0)

    def test_excluded_page_allows_static_zh_page(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, target, state, config, _original = self.fixture(root)
            config.write_text(self.CONFIG_WITH_EXCLUDE, encoding="utf-8")
            (target / "development").mkdir(parents=True)
            (target / "development/changelog.md").write_text(
                "# 更新日志\n\n请阅读英文原文。\n", encoding="utf-8"
            )
            with self.patch_context(root, source, target, state, config):
                self.assertEqual(MODULE.translation_jobs(False), [])
                self.assertEqual(MODULE.check(), 0)

    def test_excluded_page_state_leftover_fails_closed(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, target, state, config, _original = self.fixture(root)
            config.write_text(self.CONFIG_WITH_EXCLUDE, encoding="utf-8")
            (target / "development").mkdir(parents=True)
            (target / "development/changelog.md").write_text(
                "# 更新日志\n\n请阅读英文原文。\n", encoding="utf-8"
            )
            state.write_text(
                json.dumps(
                    {
                        "version": 1,
                        "pages": {},
                        "included_sources": {
                            "development/changelog.md": {"source_sha256": "0" * 64}
                        },
                    }
                ),
                encoding="utf-8",
            )
            stderr = io.StringIO()
            with self.patch_context(root, source, target, state, config):
                with redirect_stderr(stderr):
                    self.assertEqual(MODULE.check(), 1)
            output = stderr.getvalue()
            self.assertIn("orphaned included translation: development/changelog.md", output)
            self.assertNotIn("untracked Chinese page", output)

    def test_record_direct_rejects_excluded_page(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, target, state, config, _original = self.fixture(root)
            config.write_text(self.CONFIG_WITH_EXCLUDE, encoding="utf-8")
            (target / "development").mkdir(parents=True)
            (target / "development/changelog.md").write_text("# 更新日志\n", encoding="utf-8")
            with self.patch_context(root, source, target, state, config):
                with self.assertRaises(MODULE.TranslationError) as raised:
                    MODULE.record_direct(["development/changelog.md"])
                self.assertIn("excluded", str(raised.exception))

    def test_excluded_page_is_skipped_by_version_rebase(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            source, target, state, config, _original = self.fixture(root)
            config.write_text(self.CONFIG_WITH_EXCLUDE, encoding="utf-8")
            (target / "development").mkdir(parents=True)
            zh_stub = "# 更新日志\n\n请阅读英文原文。\n"
            (target / "development/changelog.md").write_text(zh_stub, encoding="utf-8")
            source_text = "# Demo v0.38.1\n\nImage `oxo-flow:0.38`\n"
            target_text = MODULE.add_anchors_and_notice(
                source_text, "# 演示 v0.38.1\n\n镜像 `oxo-flow:0.38`\n", "demo.md"
            )
            (source / "demo.md").write_text(source_text, encoding="utf-8")
            (target / "demo.md").write_text(target_text, encoding="utf-8")
            with self.patch_context(root, source, target, state, config):
                state.write_text(
                    json.dumps(
                        {
                            "version": 1,
                            "pages": {
                                "demo.md": {
                                    "source_sha256": MODULE.sha256(source_text),
                                    "target_sha256": MODULE.sha256(target_text),
                                    "fingerprint": MODULE.fingerprint(),
                                }
                            },
                        }
                    ),
                    encoding="utf-8",
                )
                (source / "demo.md").write_text(
                    MODULE.version_rebase(source_text, "0.38.1", "0.38.2"),
                    encoding="utf-8",
                )
                self.assertEqual(MODULE.rebase_version("0.38.1", "0.38.2"), 0)
                self.assertEqual(MODULE.check(), 0)
            self.assertIn("v0.38.2", (target / "demo.md").read_text(encoding="utf-8"))
            self.assertIn("oxo-flow:0.38", (target / "demo.md").read_text(encoding="utf-8"))
            self.assertEqual(
                (target / "development/changelog.md").read_text(encoding="utf-8"), zh_stub
            )
            records = json.loads(state.read_text(encoding="utf-8"))
            self.assertNotIn("development/changelog.md", records.get("included_sources", {}))


if __name__ == "__main__":
    unittest.main()
