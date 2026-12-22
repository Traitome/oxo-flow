# 中文文档翻译流水线

英文 Markdown 是唯一事实来源。中文页面存放在独立的 `docs/guide/src-zh/`，
由 `mkdocs.zh.yml` 构建，并通过 mike 的 `--deploy-prefix zh` 发布到
`/zh/<version>/`；英文站点结构保持不变。首批页面由 coding agent 直接撰写；
后续更新使用 OpenAI 兼容协议，默认模型为 `qwen3.8-flash-next`，通过
`OPENAI_BASE_URL` 和 `OPENAI_API_KEY` 配置，并发上限为 2。

## 使用

```bash
make docs-i18n-check
python3 -I scripts/translate_docs.py check
python3 -I scripts/translate_docs.py translate --workers 2
python3 -I scripts/translate_docs.py nav
cd docs/guide && mkdocs build --strict
mkdocs build --strict --config-file mkdocs.zh.yml
python3 -I ../../scripts/check_docs_zh_site.py --version latest
```

`translate` 只请求源文、提示词、术语表或配置发生变化的页面；成功页面原子
替换，失败页面保留旧译文。`check` 是无网络的 CI 门禁，验证覆盖完整性、
源文哈希、译文哈希、保护片段多重集、完整代码块、代码围栏、诊断码序列和
片段引用。状态记录在 `state.json`，不含凭据或完整模型响应。

修改英文页、`prompt.md`、`glossary.yml` 或 `config.json` 后，翻译器会重新
翻译受影响页面。人工修改译文必须同步更新状态中的 `target_sha256`，否则
门禁会明确失败；这避免未经登记的译文覆盖。

发布版本更新时，`scripts/bump-version.sh` 只对
明确的版本引用做确定性重写，然后调用 `rebase-version` 重基线，不会调用
模型，也不会把版本重写标记成新翻译。重基线要求重写前的源文和译文哈希都
与状态一致，并重新验证保护内容；任何非版本漂移都会使发布失败。

导航由 `generate_nav.py` 从英文 `nav` 和中文 H1 生成，避免手工复制导航
结构；仅有 snippet 的页面使用显式导航标签。所有自动译文均标记为未经人工
审校，并提供与当前构建版本一致的英文原文入口。自动校验证明结构、代码和
新鲜度，不证明专业语义完全等价；安全性、限制和成熟度声明仍需人工审校。

## 语言切换与链接解析

`mkdocs.yml` / `mkdocs.zh.yml` 的 `extra.alternate[].link` 由
`hooks/docs_links.py` 解析（可见语言切换器、Material 的
`<link rel="alternate">` 头标签与 `overrides-zh/404.html` 共用同一结果）：

- 版本根（以 `/latest/`、`/dev/` 或 `/<x.y.z>/` 结尾）：替换末尾版本段为
  当前 mike 构建版本，并追加当前页面路径；
- 纯基址（如 `https://docs.example.org/guide/`）：保留主机与前缀，追加
  `<version>/<页面路径>`；
- `{version}` 占位符：显式替换版本并追加页面路径；
- `{page}` 占位符：仅替换页面路径、不插入版本段，用于本地 `mkdocs serve`
  （例如 `http://127.0.0.1:8001/{page}`）。

翻译后的中文 Markdown 把所有文档站点链接（英文原文入口与正文内联链接）
保存为与主机无关的 `https://oxo-flow-docs.invalid/`（版本化链接带
`/latest/`）。`translate_docs.py` 在生成和规范化时执行这一转换，`check`
会拒绝仍含生产域名的译文；构建时 `hooks/docs_links.py` 在
`on_page_content` 阶段（早于搜索索引）按英文 `alternate` 与当前构建版本
解析页面内容，并在 `on_page_context` 中把当前页解析后的链接写入
`config.extra.alternate`，使 Material 的 `<link rel="alternate">` 头标签
与切换器一致；`on_config` 为静态 404 页面预解析站点根链接。因此 fork、
自定义域名、本地预览和 `search_index.json` 都不会泄漏生产域名或
`.invalid` 占位符。`overrides-zh/404.html` 的英文入口同样指向当前构建版本
的英文首页。

若 `extra.alternate` 没有 `lang=en` 条目，占位符链接回退到
`config.site_url`（不会把 `.invalid` 原文写入页面）；若 `site_url` 也未设置
则构建失败并给出明确错误。404 页面在缺少英文条目时省略英文链接。

`extra.alternate`、`OXO_FLOW_DOCS_SOURCE_VERSION` 等构建配置以及译文
Markdown 被视为可信输入：MkDocs 的 Jinja 环境不启用自动转义。默认的
`extra.alternate` 指向已部署的 mike 站点。`mkdocs serve` 按 `site_url` 的
路径前缀挂载站点（默认分别是 `/oxo-flow/` 与 `/oxo-flow/zh/`），只改
`{page}` 链接会使页面链接指向 `/reference/...` 而 404；本地预览请在本地
配置中同时把 `site_url` 覆盖为回环根，并把 `extra.alternate` 改为
`{page}` 链接，例如英文本地配置（中文构建同理继承 `mkdocs.zh.yml`，使用
`site_url: http://127.0.0.1:8001/` 并在 `:8001` 端口服务）：

```yaml
INHERIT: mkdocs.yml
site_url: http://127.0.0.1:8000/
extra:
  alternate:
    - name: English
      link: http://127.0.0.1:8000/{page}
      lang: en
    - name: 简体中文
      link: http://127.0.0.1:8001/{page}
      lang: zh
```

在 `docs/guide/` 下分别以两个端口运行 `mkdocs serve --config-file <英文本地配置>`
和 `mkdocs serve --config-file <中文本地配置>`。未版本化的本地构建可用
`python3 -I scripts/check_docs_zh_site.py --unversioned --english-base http://127.0.0.1:8000 --chinese-base http://127.0.0.1:8001 --forbid-host traitome.github.io/oxo-flow`
验证。

英文规范源文档（`SKILL.md`、`commands/ai.md`、`reference/workflow-format.md`
等）保留生产文档站点 URL，以保证 `make sync-skill` 同步到 CLI 资源的内容
仍是可用的规范链接。构建时 `hooks/docs_links.py` 按 `extra.source_docs_base`
（`mkdocs.yml` 中的规范生产基址）把正文中的该基址重写为当前英文
`alternate` 与构建版本或站点根，因此自定义域名的英文构建也不会泄漏生产
链接；fork 若源文档使用其他规范基址，需覆盖 `source_docs_base`。

## 编码代理直接撰写

维护者或编码代理也可以直接撰写中文页面。完成后逐个登记，命令会重新验证
保护片段、代码块、Markdown 结构和标题锚点，并记录
`provider: coding_agent`、`model: codex-direct`，不会把它标记成 API 翻译：

```bash
python3 -I scripts/translate_docs.py record-direct commands/run.md reference/glossary.md
```

`record-direct` 要求列出源文相对路径；未列出的页面不会改变状态。直接撰写
同样需要提交源文、译文和状态清单，不能绕过新鲜度门禁。

直接撰写页面的说明明确记录 `coding agent`；以后 API 生成的页面仍标记为
机器翻译。两者都保留英文原文入口，且使用相同的代码、结构和新鲜度门禁。

## 排除页面（exclude）

机器生成的源文页面不参与翻译管线：`config.json` 的 `exclude` 列表（当前只有
`development/changelog.md`）使这些页面没有孪生一致性要求、不登记状态记录、
不会成为翻译任务，`record-direct` 也会拒绝它们。排除页允许存在静态中文页
（不参与任何校验）——changelog 保留一个稳定的指路页，让中文站链接与导航
继续有效；状态清单若残留排除页记录，`check` 仍会以 orphaned translation
报错，删除操作是强制的。这样每个发布版本的 changelog 自动提交（仅更新英文
根 `CHANGELOG.md`）不会再破坏中文新鲜度门禁。

## 自动更新边界

翻译需要模型凭据，因此不会在普通文档 PR 中静默联网调用。维护者可手动运行
`docs-translate.yml`；`main` 上的英文文档、提示词、术语表或翻译器变更也会自动
触发它。维护者也可在本地运行 `translate`，把源文、译文和状态作为同一个 PR
提交。工作流在翻译后同时执行 `docs-i18n-check` 和 `docs-lint`。工作流只写入
专用分支，不直接修改受保护分支；API 密钥从 GitHub Secret
`OXO_DOCS_TRANSLATION_API_KEY` 读取，模型地址从仓库变量
`OXO_DOCS_TRANSLATION_BASE_URL` 读取，绝不提交凭据。

为本仓库配置自动翻译时：

- `OXO_DOCS_TRANSLATION_API_KEY`：本地 OpenAI 兼容服务的密钥。
- `OXO_DOCS_TRANSLATION_BASE_URL`：`http://biotree.top:38123/labapi/v1`。
- 默认模型已在 `config.json` 中固定为 `qwen3.8-flash-next`；可用
  `OXO_DOCS_TRANSLATION_MODEL` 覆盖。
- 工作流始终使用 `--workers 2`，脚本也会拒绝大于 2 的并发。
