# 贡献指南 {#contributing}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/development/contributing/)

感谢你考虑为 oxo-flow 做贡献！本指南涵盖入门所需的一切。

---

## 开发设置 {#development-setup}

### 前置条件 {#prerequisites}

- **Rust 1.98+**（edition 2024，`rust-version = "1.98.0"`）——[rustup.rs](https://rustup.rs)
- **Git 2.x+**
- **MkDocs 1.5+**（可选，用于文档）——`pip install mkdocs-material`

### 克隆与构建 {#clone-and-build}

```bash
git clone https://github.com/Traitome/oxo-flow.git
cd oxo-flow
cargo build --workspace --verbose
```

### 运行测试 {#run-tests}

```bash
cargo test --workspace --verbose
```

聚焦测试套件（测试启动 Web 服务器时需要先执行 `cargo build --workspace`）：

```bash
cargo test --test web_role_matrix   # deployment + 3-role simulation matrix (auth, RBAC, persistence, base-path)
cargo test --test web_integration   # web API integration tests
```

#### 不稳定测试策略 {#flaky-test-policy}

CI 将完整套件运行一次；失败时，**仅**将失败测试单独重跑一次——重跑通过则将失败归类为负载时序波动（任务保持绿色并附警告注释），再次失败则为真实回归（任务变红）。重跑次数严格上限为一次：持续破坏绝不会被掩盖。

编写时间敏感测试时，不要断言只在空闲机器上成立的墙钟余量——在测试本身中给予宽松窗口（例如信号处理使用显式长宽限期），使断言测量的是被测属性，而不是机器负载。CI 负载下首次运行即波动的测试是测试缺陷，而不是引擎缺陷；先修复窗口，再考虑增加重试。

### 本地运行全部 CI 检查 {#run-all-ci-checks-locally}

```bash
make ci
# Runs: cargo fmt --check, cargo clippy --workspace --all-targets -D warnings,
#       unwrap-tripwire (`-D clippy::unwrap_used` over production `--lib --bins`),
#       cargo build, cargo test, schema-drift, skill-drift, version-check,
#       cargo audit, cargo-deny, aws-legacy-tripwire (fails if the legacy AWS
#       TLS stack re-enters the s3-storage graph), issue-id-tripwire (fails if
#       internal issue IDs leak into user-facing pages), npmmirror-tripwire,
#       truthset-stamp, secrets scan, docs build, docs-lint,
#       frontend-lint (eslint + `tsc -b` SPA typecheck),
#       eval-tests, eval-lint, provenance-check, reports-regen, claims-check,
#       docs-diagrams-check, bench-docs-check, extension-test
```

---

## 项目结构 {#project-structure}

```
oxo-flow/
├── crates/
│   ├── oxo-flow-core/   # Core library: DAG, executor, environments, reporting
│   ├── oxo-flow-ai/     # AI companion — provider abstraction, skill system, agent framework
│   ├── oxo-flow-cli/    # CLI binary (oxo-flow command)
│   ├── oxo-flow-web/    # Web REST API (axum-based)
│   └── oxo-flow-desktop/# Desktop shell (outside the cargo workspace; see licensing)
├── frontend/            # Web UI (embedded SPA)
├── examples/            # Example workflows (.oxoflow files)
├── tests/               # Integration tests
└── docs/                # Documentation (MkDocs)
```

---

## 代码风格 {#code-style}

| 约定 | 规则 |
|---|---|
| **格式化** | `cargo fmt`——CI 强制执行 |
| **Lint** | `cargo clippy --workspace --all-targets -- -D warnings`——所有警告均为错误 |
| **Panic** | 生产代码在不启用 `cfg(test)` 时编译，且不带裸 `.unwrap()`——使用带原因的 `.expect("...")`；`unwrap-tripwire` 门禁强制执行 |
| **错误处理** | 库错误使用 `thiserror`，二进制错误使用 `anyhow` |
| **命名** | 函数使用 `snake_case`，类型使用 `PascalCase` |
| **异步** | 异步运行时使用 `tokio` |
| **日志** | 结构化日志使用 `tracing` |

---

## 进行修改 {#making-changes}

### 1. 创建分支 {#1-create-a-branch}

```bash
git checkout -b feat/my-feature
```

### 2. 修改代码 {#2-make-your-changes}

- 保持修改聚焦——每个 PR 一个功能或修复
- 为新功能添加测试
- 行为变化时更新文档

### 3. 运行 CI 检查 {#3-run-ci-checks}

```bash
make ci
```

所有必需检查必须通过：

- [x] `cargo fmt -- --check`
- [x] `cargo clippy --workspace --all-targets -- -D warnings`
- [x] `unwrap-tripwire`（生产 `--lib --bins` 目标不带裸 `.unwrap()`；使用带原因的 `.expect("...")`）
- [x] `cargo build --workspace`
- [x] `cargo test --workspace`
- [x] `schema-drift`（工作流 JSON schema：CLI 副本与文档规范副本一致）
- [x] `skill-drift`（嵌入式 SKILL.md 与文档规范副本一致）
- [x] `version-check`（每个版本位置与 Cargo.toml 一致）
- [x] `cargo audit`
- [x] `cargo deny --workspace check` 以及独立桌面 lockfile 检查（均由 `make deny` 运行）
- [x] `aws-legacy-tripwire`（旧 AWS TLS 栈不进入 s3-storage 图）
- [x] `issue-id-tripwire`（面向用户页面不含内部 issue ID）
- [x] `npmmirror-tripwire`（package-lock 解析 URL 使用规范 npm 仓库）
- [x] `truthset-stamp`（BioType truth-set 证据可从其标记提交复现）
- [x] `secrets` 扫描
- [x] `docs` 构建（rustdoc 拒绝警告）
- [x] `docs-lint`（对 `docs/guide/src/**/*.md` 和根 `README.md`/`ROADMAP.md`/`AGENTS.md` 执行 MD032 列表前空行 + MD056 表格列数门禁；固定 markdownlint-cli2，规则配置 `docs/md032-md056.jsonc`）
- [x] `frontend-lint`（eslint + `tsc -b` SPA 类型检查）
- [x] `eval-tests`（确定性裁判/统计契约、从已提交结果重算受治理决策、导入摘要一致性、证据路径卫生）
- [x] `eval-lint`
- [x] `provenance-check`（发布产物带来源证明）
- [x] `reports-regen`（已提交报告可由其评测框架重新生成）
- [x] `claims-check`（定量和成熟度声明——包括受治理 BioType、跨架构、AI 消融和导入主要结果——与机器可读来源一致，注册表位于 `docs/claims.json`）
- [x] `docs-diagrams-check`（画廊与教程页面中的每个流水线 Mermaid 图示都与已构建 CLI 打印的 DAG 一致——`oxo-flow graph -f mermaid`，或在页面展示展开运行时 DAG 时使用 `--expanded`）
- [x] `extension-test`（VS Code 扩展快速门禁）

### 4. 使用 Conventional Commits 提交 {#4-commit-with-conventional-commits}

我们使用 [Conventional Commits](https://www.conventionalcommits.org/) 自动生成变更日志：

```
feat: add SLURM job array support
fix: correct wildcard expansion for nested patterns
docs: update CLI reference for new subcommands
test: add integration tests for web API
refactor: simplify DAG cycle detection
chore: update dependencies
```

### 5. 提交 Pull Request {#5-submit-a-pull-request}

- 目标分支为 `main`
- 清楚说明修改内容及原因
- 适用时引用相关 issue
- 确保 CI 通过

---

## 新增 CLI 子命令 {#adding-a-new-cli-subcommand}

1. 在 `crates/oxo-flow-cli/src/main.rs` 添加 Clap 子命令变体
2. 实现处理函数
3. 添加集成测试
4. 更新 `docs/guide/src/commands/` 中的 CLI 文档

---

## 新增核心功能 {#adding-a-new-core-feature}

1. 在 `crates/oxo-flow-core/src/` 添加或修改相关模块
2. 更新 `lib.rs` 导出新公共类型
3. 在同一文件添加单元测试
4. 更新 API 文档

---

## 测试指南 {#testing-guidelines}

| 测试类型 | 位置 |
|---|---|
| 单元测试 | 源文件中的 `#[cfg(test)]` 模块 |
| 集成测试 | 工作区根目录 `tests/` |
| Web API 测试 | `crates/oxo-flow-web/tests/`（以及 `src/` 中的单元测试） |
| CLI 测试 | `crates/oxo-flow-cli/tests/`（以及 `src/` 中的单元测试） |
| 预览一致性契约 | `tests/preview_parity.rs` |

运行全部测试：

```bash
cargo test --workspace --verbose
```

### 一致性契约测试（`tests/preview_parity.rs`） {#parity-contract-tests-testspreview_parityrs}

`run` 和 `dry-run` 必须对**将执行什么**达成一致，而不只是 profile 合并。`tests/preview_parity.rs` 以可执行断言矩阵强制执行：每个场景先用 `dry-run --json` 预测（解析 `checkpoint_preview.plan`），再在相同状态上执行真实 `run`，并断言预测将运行集合等于实际执行规则集合（通过每条规则 shell 追加的执行日志捕获——文件系统事实独立于检查点记账）。

矩阵覆盖每种失效来源：无检查点的新运行、等大小输入重写（内容哈希路径）、大文件大小变化（元数据路径）、配置键变化、profile 填充差异、`when` 条件翻转（两个方向）、删除输出、无清单哈希的旧检查点、`--target` 子集，以及带队列级级联的 `--samples` 子集。

若修改 `run` 的失效或跳过语义（或预览语义），请在此添加或扩展场景。若修改与预览产生分歧，CI 会立即失败，并在消息中给出预测与实际集合——无需人工注意漂移。

开发此领域时，一个有用的自检是变异测试：临时破坏一侧（例如从预览分类中移除 `when`-false 跳过，或让 `run` 忽略配置变化失效），确认对应场景在还原前变红。

---

## 文档 {#documentation}

- MkDocs 英文源：`docs/guide/src/`
- 简体中文源：`docs/guide/src-zh/`（从英文源生成；不要手工复制整棵树）
- 本地构建：`cd docs/guide && mkdocs serve`
- 中文本地构建：`cd docs/guide && mkdocs serve --config-file mkdocs.zh.yml`
- 翻译维护：[`docs/guide/i18n/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/guide/i18n/README.md)；`make docs-i18n-check` 运行单元测试和离线新鲜度门禁
- API 文档：`cargo doc --workspace --open`
- CLI 行为变化时，更新相应命令参考页

文档构建是硬门禁（issue #1520 OPT-16）：`mkdocs.yml` 设置 `strict: true`，因此相对链接损坏、锚点失效和错误导航条目会使所有地方构建中止——本地、PR CI `docs-strict` 任务（`mkdocs build --strict`，使用与 `deploy-pages` mike 任务相同的固定 `docs/guide/requirements.txt` 工具链）以及主分支部署本身。Markdown 结构由 `make docs-lint` 单独门禁（对指南树和根 `README.md`/`ROADMAP.md`/`AGENTS.md` 执行 MD032 + MD056）：合并的 `||` 表格行会在所有渲染器中静默丢失多余单元格，曾导致整行 ROADMAP 成熟度停止渲染。

中文文档是完整、独立构建的版本，而非英文构建中的语言插件。初版由 coding agent 直接编写；后续更新可使用 `docs/guide/i18n/config.json` 中配置的 OpenAI 兼容提供方，且最多使用两个 worker。PR `docs-strict` 任务构建两种配置；`make ci` 运行翻译单元测试以及离线源/目标哈希和受保护内容门禁。英文仍是规范来源。修改英文页面的文档 PR 必须同时包含从 `python3 -I scripts/translate_docs.py translate --workers 2` 重新生成的中文页面和 `docs/guide/i18n/state.json`，并与同一修改一起审查。发布版本变基是确定性的，不调用模型。部署作业使用 mike `--deploy-prefix zh`，保留英文 URL，并在 `/zh/<version>/` 下发布相同版本。

中文站点搜索在构建时由 `jieba` 分词（固定于 `docs/guide/requirements.txt`）；缺少 `jieba` 或生成的搜索索引未分词时，`hooks/search_guard.py` 会使中文构建失败，而不是让 Material 静默降级。同一 hook 还会在两个站点上降低更新日志页的搜索权重（`page.meta.search.boost = 0.5`，在 Material 建立索引前写入），并在写出的 `search_index.json` 不再带有该 boost 时使任一构建失败，因为自动生成的更新日志中反复出现的章节标题会压过教程与贡献指南页。配置、实测效果和阈值见 [`docs/guide/i18n/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/guide/i18n/README.md)。

页头版本/星标组件在**构建时**从 `extra.source` 渲染（见 `overrides/partials/source.html` 和 CI `deploy-pages` 作业中的 `Inject docs
source facts` 步骤），而不是每位访客在浏览器中访问 `api.github.com`。CI 作业导出 `OXO_FLOW_DOCS_SOURCE_VERSION`（mike 正在部署的版本：`dev` 或发布标签）和 `OXO_FLOW_DOCS_SOURCE_STARS`（来自已认证 `gh api` 调用）；`mkdocs.yml` 通过 `!ENV` 读取。本地两者默认为空，组件仅显示图标 + 仓库名。

---

## 许可证 {#licensing}

| Crate | 许可证 |
|---|---|
| oxo-flow-core | Apache 2.0 |
| oxo-flow-ai | Apache 2.0 |
| oxo-flow-cli | Apache 2.0 |
| oxo-flow-desktop | Apache 2.0 |
| oxo-flow-web | 双许可（学术免费/商业付费） |

参与贡献即表示你同意你的贡献按与项目相同的条款授权。

---

## 我们需要真实世界反馈 {#we-need-your-real-world-feedback}

oxo-flow 面向真实生物信息学工作流设计，但我们需要你的帮助，使其在多样部署场景中可靠。

### 为什么反馈重要 {#why-your-feedback-matters}

CI 流水线验证基本功能，但无法复现真实部署的复杂性：

- **集群配置**差异巨大（SLURM 分区、PBS 队列、SGE complexes、LSF 队列）
- **环境设置**不同（conda 通道、模块系统、Singularity 版本）
- **生物信息学工具**具有版本特定怪异行为
- **GPU 调度**行为因集群而异
- **数据规模**从单样本到人群队列
- **工作流模式**包括复杂依赖、条件执行、scatter-gather

### 如何提供反馈 {#how-to-contribute-feedback}

**成功案例**：分享完美运行的工作流——帮助我们记录已验证模式。

**问题报告**：即使“小”问题也很重要——环境检测失败、错误信息不清、意外调度行为。

**功能需求**：缺少功能？告诉我们什么能改善你的使用场景。

### 提交 Issue {#opening-an-issue}

报告真实世界测试结果时，请在 issue 标题中使用 `[Real-World Testing]` 前缀：

```
[Real-World Testing] SLURM GPU job scheduling fails on cluster with multiple partitions
[Real-World Testing] Conda environment detection issue with custom channels
[Real-World Testing] Success: Completed 500-sample WGS pipeline on PBS cluster
```

请提供：

- 集群类型和版本（例如 "SLURM 22.05.3"）
- 运行的工作流或命令
- 实际发生情况与预期情况
- 错误消息或日志（必要时清理敏感信息）

你的反馈直接影响路线图。感谢你帮助 oxo-flow 变得更好！

---

## 有问题？ {#questions}

请在 [github.com/Traitome/oxo-flow/issues](https://github.com/Traitome/oxo-flow/issues) 提交问题、错误报告或功能需求。
