# oxo-flow pull {#oxo-flow-pull}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/commands/pull/)

从远程源获取 oxo-flow 工作流。支持两种模式：

- **捆绑包模式** — 下载已发布的捆绑包，验证清单中列出的每个文件的 SHA-256 校验和，可供 `oxo-flow run --bundle` 使用。
- **仓库模式** — 直接 `git clone` 一个工作流仓库。发布端无需打包步骤：任何根目录下带有 `.oxoflow` 文件的 git 仓库均可使用。

## 用法 {#usage}

```
oxo-flow pull [OPTIONS] <URL>
```

## 说明 {#description}

### 支持的 URL 方案 {#supported-url-schemes}

| 方案 | 模式 | 示例 |
|---|---|---|
| GitHub Release | 捆绑包 | `gh:owner/repo@tag` — 首个 `.tar.zst`/`.tar.gz` 资产 |
| HTTPS 归档 | 捆绑包 | `https://example.com/bundle.tar.zst` |
| 本地捆绑包 | 捆绑包 | `file:///data/bundles/pipeline.tar.zst` |
| GitHub 仓库 | **仓库** | `gh:owner/repo` — 克隆默认分支 |
| Git URL | **仓库** | `https://example.com/team/pipeline.git` |
| 本地仓库 | **仓库** | `file:///path/to/repo`（目录） |

这种区分是确定性的：`@tag` 选择 GitHub Release 命名空间（捆绑包）；没有 `@`（或 `.git` URL / 目录路径）时，则克隆仓库。此表之外的 `scheme://` 前缀（`foo://bar`、`ftp://…`）会在一开始就被拒绝，并给出列出受支持形式的错误——绝不会将其视为本地路径。仓库模式会自动发现工作流（优先 `main.oxoflow`，否则按字母顺序选择第一个 `*.oxoflow`），使用引擎对其进行基本解析检查，并打印要使用的 `oxo-flow run` 命令。私有仓库可通过常规 git 凭据使用。

### 中国镜像回退 {#china-mirror-fallback}

对于 `github.com` 克隆，会先尝试官方 URL；如果失败，则按顺序自动尝试 `ghfast.top` 和 `gh-proxy.com` 镜像。每次失败都会报告，并附上指向[中国镜像指南](../how-to/china-mirrors.md)的提示。

---

## 选项 {#options}

| 选项 | 短选项 | 描述 |
|---|---|---|
| `--output` | `-o` | 下载的捆绑包 / 克隆目录的输出路径（默认：由 URL 推导）。见[输出路径与捆绑包扩展名](#output-path-and-bundle-extension) |

### 输出路径与捆绑包扩展名 {#output-path-and-bundle-extension}

在捆绑包模式下，`-o` 接受带或不带捆绑包扩展名的路径：

- 可识别的捆绑包扩展名（`.tar.zst`、`.tar.gz`、`.tgz`）会按原样保留，且下载的载荷必须与之匹配：gzip 捆绑包保存为 `.tar.zst`（或 zstd 捆绑包保存为 `.tar.gz`）会在写入任何文件之前以扩展名不匹配错误失败。
- 不带可识别扩展名的路径会追加与下载载荷匹配的扩展名——`-o mybundle` 对 zstd 捆绑包保存为 `mybundle.tar.zst`，对 gzip 捆绑包保存为 `mybundle.tar.gz`——最终路径会显示在 `✓ Pulled and verified` 行中。
- 既不是 zstd 也不是 gzip 的载荷（魔数 `28 B5 2F FD` / `1F 8B`）会以指出期望格式的可操作错误失败，且不会留下输出文件。

省略 `-o` 时，由 URL 推导的名称同样会追加与下载载荷匹配的扩展名。

## 示例 {#examples}

```bash
# Pull from a GitHub release (bundle mode)
oxo-flow pull gh:WangLabCSU/oxo-flow-circrna@v0.39.0

# Pull from an HTTPS URL (.tar.zst format)
oxo-flow pull https://example.com/pipelines/circrna-bundle.tar.zst

# Pull from an HTTPS URL (.tar.gz format)
oxo-flow pull https://example.com/pipelines/align-bundle.tar.gz

# Pull to a custom path
oxo-flow pull gh:user/repo@v2 -o my-pipeline.tar.zst

# -o without a bundle extension: the extension is appended from the payload format
oxo-flow pull gh:user/repo@v2 -o my-pipeline
# ✓ Pulled and verified my-pipeline.tar.zst (501 B)

# Pull and execute in one step (bundle)
oxo-flow pull gh:user/repo@v1 -o repo-bundle.tar.zst && oxo-flow run --bundle repo-bundle.tar.zst -j 16 --yes

# Repository mode — no bundle required: clone + auto-discover the workflow
oxo-flow pull gh:WangLabCSU/oxo-flow-circrna
# ✓ Cloned into ./oxo-flow-circrna (workflow: main.oxoflow, 12 rules)
#   Run with: oxo-flow run ./oxo-flow-circrna/main.oxoflow
```

### 发布时选择格式 {#publishing-with-format-selection}

```bash
# Publish with zstd compression (default, smaller files)
oxo-flow publish pipeline.oxoflow

# Publish with gzip compression (universal compatibility)
oxo-flow publish pipeline.oxoflow --format tar.gz
```

## 验证 {#verification}

每个下载的捆绑包在保存前都会根据其 `manifest.json` 进行验证。如果任何文件的 SHA-256 校验和与清单不匹配，下载会被拒绝，并显示清晰的错误消息，指出哪个文件失败。归档的魔数字节还必须与其文件扩展名一致——矛盾的扩展名会在写入任何文件之前被拒绝（见[输出路径与捆绑包扩展名](#output-path-and-bundle-extension)）。

捆绑包解压使用与 Web 远程结果拉取相同的已验证归档读取器：绝对/`..` 成员路径以及绝对/`..` 符号链接或硬链接目标会按名称被拒绝，并附带策略与修复建议，而不含 `..` 的相对树内符号链接目标会按原样解压。参见[符号链接输出策略](../how-to/run-on-cluster.md#symlink-outputs-policy)。

### 大小限制 {#size-limit}

捆绑包在验证前会缓冲在内存中，因此每个来源——GitHub 发布、HTTP(S) URL 和本地文件（`pull <file>.tar.zst`）——的上限为 `OXO_FLOW_PULL_MAX_BYTES` 字节（默认 1 GiB）。更大的来源会在读取前被拒绝；对于确实更大的捆绑包，请调高该变量：

```bash
OXO_FLOW_PULL_MAX_BYTES=4294967296 oxo-flow pull ./big-bundle.tar.zst
```

## 另请参阅 {#see-also}

- [oxo-flow publish](publish.md) — 创建捆绑包
- [oxo-flow run](run.md) — 用于执行捆绑包的 `--bundle` 标志
