#!/usr/bin/env python3
"""Generate the complete Chinese navigation from English config and H1 headings."""

from __future__ import annotations

import re
from pathlib import Path

import yaml


SECTION_LABELS = {
    "Tutorials": "教程",
    "Workflow Gallery": "工作流示例库",
    "How-to Guides": "操作指南",
    "Command Reference": "命令参考",
    "Architecture & Design": "架构与设计",
    "Deployment": "部署",
    "Development": "开发",
    "Project": "项目",
    "Authoring Workflows": "编写工作流",
    "Running & Operating": "运行与运维",
    "Core Execution": "核心执行",
    "Authoring & Validation": "编写与校验",
    "Environments & Cluster": "环境与集群",
    "Analysis & Reporting": "分析与报告",
    "Data & Graph": "数据与图结构",
    "Platform & Web": "平台与 Web",
    "Workflow Language": "工作流语言",
    "Execution Engine": "执行引擎",
    "Web, API & Editors": "Web、API 与编辑器",
    "AI Companion": "AI 助手",
    "Security & Reference": "安全与参考资料",
}

PAGE_LABELS = {
    "development/changelog.md": "更新日志",
}


def first_heading(path: Path) -> str | None:
    if not path.exists():
        return None
    fenced = False
    marker = ""
    for line in path.read_text(encoding="utf-8").splitlines():
        match = re.match(r"^\s*(`{3,}|~{3,})", line)
        if not fenced and match:
            marker = match.group(1)
            fenced = True
            continue
        if fenced:
            if match and match.group(1)[0] == marker[0] and len(match.group(1)) >= len(marker):
                fenced = False
            continue
        if line.startswith("# "):
            return line[2:].split("{#", 1)[0].strip()
    return None


def generate_nav(source: Path, target: Path, check: bool = False) -> None:
    config_path = source.parent / "mkdocs.yml"
    nav = yaml.load(config_path.read_text(encoding="utf-8"), Loader=yaml.BaseLoader)["nav"]

    def translate(item):
        if isinstance(item, str):
            if item.endswith(".md"):
                heading = first_heading(target / item)
                if not heading:
                    heading = PAGE_LABELS.get(item)
                if not heading:
                    raise ValueError(f"No Chinese heading for navigation page {item}")
                return item
            return item
        if isinstance(item, list):
            return [translate(value) for value in item]
        label, value = next(iter(item.items()))
        if isinstance(value, str) and value.endswith(".md"):
            heading = first_heading(target / value) or PAGE_LABELS.get(value)
            if not heading:
                raise ValueError(f"No Chinese heading for navigation page {value}")
            return {heading: value}
        return {SECTION_LABELS.get(label, label): translate(value)}

    localized = [translate(item) for item in nav]
    output = target.parent / "mkdocs.zh.yml"
    config = output.read_text(encoding="utf-8").split("\nnav:\n", 1)[0]
    if not config.endswith("\n"):
        config += "\n"
    nav_yaml = yaml.safe_dump(localized, allow_unicode=True, sort_keys=False)
    rendered = config + "\nnav:\n" + nav_yaml
    if check:
        if output.read_text(encoding="utf-8") != rendered:
            raise ValueError(f"Chinese navigation is stale: {output}")
    else:
        output.write_text(rendered, encoding="utf-8")
    print(f"Generated Chinese navigation: {output}")


if __name__ == "__main__":
    root = Path(__file__).resolve().parents[1]
    generate_nav(root / "src", root / "src-zh")
