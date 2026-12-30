# 贡献指南 {#contributing}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/development/contributing/)

感谢你考虑为 oxo-flow 做贡献！本指南涵盖入门所需的一切。一页速览请见根目录的 [`CONTRIBUTING.md`](https://github.com/Traitome/oxo-flow/blob/main/CONTRIBUTING.md)；本页是详细参考。

---

## 开发设置 {#development-setup}

### 前置条件 {#prerequisites}

- **Rust 1.98**（edition 2024，`rust-version = "1.98.0"`，由 `rust-toolchain.toml` 固定）——[rustup.rs](https://rustup.rs)
- **Git 2.x+**
- **Node.js + npm**（CI 固定 Node 22；`docs-lint` 会调用 `npx`）——`frontend-lint` 与 `extension-test` 需要
- **Python 3**（CI 使用 3.12）——`scripts/translate_docs.py`、`docs-i18n-check` 与 `claims-check` 仅需标准库
- **`cargo audit` 与 `cargo deny`**——`cargo install cargo-audit cargo-deny`
- **`gitleaks`**——`secrets` 门禁需要（[releases](https://github.com/gitleaks/gitleaks/releases)）
- **MkDocs Material 工具链**（可选，用于文档构建）——`pip install -r docs/guide/requirements.txt` 安装固定版本的 `mkdocs-material`、`mike` 和 `jieba`（中文构建中 `hooks/search_guard.py` 要求的中文搜索分词器）

### 克隆与构建 {#clone-and-build}

```bash
git clone https://github.com/Traitome/oxo-flow.git
cd oxo-flow
cargo build --workspace
```

### 运行测试 {#run-tests}

```bash
make test
```

`make test` 执行 `PATH="$(pwd)/target/debug:$PATH" cargo test --workspace -- --test-threads=1`。`PATH` 前缀使每个裸 `oxo-flow` 查找都解析到最新的 debug 构建，而不是过期的 `cargo install` 副本；单线程执行使本地运行结果确定（CI 以默认并行度运行同一套件，并对失败测试单独重跑一次——见下文的不稳定测试策略）。手动运行完整套件时请使用同一命令：`PATH="$PWD/target/debug:$PATH" cargo test --workspace -- --test-threads=1`。

聚焦测试：

```bash
cargo test -p oxo-flow-core <module_or_test_name>              # unit + integration tests in one crate
cargo test --test web_role_matrix                              # deployment + 3-role simulation matrix (auth, RBAC, persistence, base-path)
cargo test --test web_integration                              # web API integration tests
cargo test --test preview_parity <test_name> -- --nocapture    # one integration test with output shown
```

当测试会启动 `oxo-flow` 或 `oxo-flow-web` 时，请先构建二进制（`cargo build --workspace`）；`tests/common/mod.rs` 会在 `target/debug` 中测试二进制旁定位它们。

#### 不稳定测试策略 {#flaky-test-policy}

CI 将完整套件运行一次；失败时，**仅**将失败测试单独重跑一次——重跑通过则将失败归类为负载时序波动（任务保持绿色并附警告注释），再次失败则为真实回归（任务变红）。重跑次数严格上限为一次：持续破坏绝不会被掩盖。

编写时间敏感测试时，不要断言只在空闲机器上成立的墙钟余量——在测试本身中给予宽松窗口（例如信号处理使用显式长宽限期），使断言测量的是被测属性，而不是机器负载。CI 负载下首次运行即波动的测试是测试缺陷，而不是引擎缺陷；先修复窗口，再考虑增加重试。

### 本地运行全部 CI 检查 {#run-all-ci-checks-locally}

```bash
make ci
# Runs 27 gates, in Makefile order:
#   fmt, clippy, unwrap-tripwire, build, test, schema-drift, skill-drift,
#   version-check, audit, deny, aws-legacy-tripwire, issue-id-tripwire,
#   npmmirror-tripwire, truthset-stamp, claims-check, docs-diagrams-check,
#   secrets, docs, docs-lint, docs-i18n-check, frontend-lint, eval-tests,
#   eval-lint, provenance-check, reports-regen, bench-docs-check, extension-test
```

`Makefile` 中的 `ci:` 目标是该列表的唯一事实来源；`tests/agents_md_coverage.rs` 会解析它，并在 `AGENTS.md` 或任一贡献指南遗漏门禁或其清单行时失败。`make ci` 与 CI 有意并不完全相同：`npmmirror-tripwire`、`truthset-stamp`、`provenance-check` 和 `reports-regen` 仅在本地运行（没有工作流调用它们），而 CI 额外运行特性组合 `cargo check`、PostgreSQL 存储冒烟测试以及失败测试单次重跑。在 pull request 与分支 push 上，CI 通过 `changes` 任务按路径过滤任务（以 `.github/workflows/ci.yml` 中的 `filters:` 块为准）：`frontend-assets` 与 Playwright `frontend` e2e 在 `frontend/**` 或 `crates/oxo-flow-web/**` 变化时运行，`extension` 在 `editors/vscode/**`、`docs/schema/**`、`scripts/bump-version.sh` 或 CLI/core crate（`crates/oxo-flow-cli/**`、`crates/oxo-flow-core/**`）变化时运行，`desktop` 在 `crates/oxo-flow-desktop/**`、`crates/oxo-flow-web/**`、`scripts/desktop-smoke.sh` 或 `Makefile` 变化时运行，`docker-build` 在 Dockerfile、`crates/**`、`frontend/**`、`src/**`、`Cargo.toml` 或 `Cargo.lock` 变化时运行，`build-linux`/`build-macos` 发布构建在 `crates/**`、`src/**`、`Cargo.toml`、`Cargo.lock`、`rust-toolchain.toml`、`Cross.toml` 或 `.cargo/**` 变化时运行，`eval-tests`/`eval-lint` 在 `eval/**` 或 `crates/oxo-flow-ai/src/knowledge/**` 变化时运行。tag push、手动触发以及过滤任务失败会绕过这些过滤。调用方式也不同：`make test` 运行 `--test-threads=1`，CI 使用默认并行度（两者都会将 `target/debug` 前置到 `PATH`），`frontend-lint` 用 `npm install` 而 CI 用 `npm ci`。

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
├── editors/vscode/      # First-party VS Code extension
├── examples/            # Example workflows (.oxoflow files)
├── tests/               # Integration tests
└── docs/                # Documentation (MkDocs; English `src/`, Chinese `src-zh/`, `i18n/`)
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
git checkout -b feat/short-slug-2026-12-30
```

使用 `<type>/<short-slug>[-YYYY-MM-DD]`（日期后缀可选），例如 `fix/wildcard-nested-2026-12-30`。切勿直接提交到 `main`；修改通过 pull request 合入。需要并行检出时可使用 `git worktree add`。

### 2. 修改代码 {#2-make-your-changes}

- 保持修改聚焦——每个 PR 一个功能或修复
- 为新功能添加测试
- 行为变化时更新文档（包括中文孪生页 + `docs/guide/i18n/state.json`）
- 重新生成修改所影响的任何生成产物（见[重新生成生成产物](#regenerating-generated-artifacts)）

### 3. 运行 CI 检查 {#3-run-ci-checks}

```bash
make ci
```

所有必需检查必须通过（与 `Makefile` 的 `ci:` 目标顺序一致）：

- [x] `fmt`——`cargo fmt -- --check`（格式化）
- [x] `clippy`——`cargo clippy --workspace --all-targets -- -D warnings`（所有警告均为错误）
- [x] `unwrap-tripwire`——生产 `--lib --bins` 目标不带裸 `.unwrap()`；使用带原因的 `.expect("...")`
- [x] `build`——`cargo build --workspace`
- [x] `test`——`make test`（完整工作区套件，`target/debug` 在 `PATH` 上，`--test-threads=1`）
- [x] `schema-drift`——工作流 JSON schema：CLI 副本与文档规范副本一致（`docs/schema/oxoflow-v1.schema.json`）
- [x] `skill-drift`——嵌入式 SKILL.md 与文档规范副本一致
- [x] `version-check`——每个版本位置与 Cargo.toml 一致
- [x] `audit`——`cargo audit`
- [x] `deny`——`cargo deny --workspace check` 以及独立桌面 lockfile 检查（均由 `make deny` 运行）
- [x] `aws-legacy-tripwire`——旧 AWS TLS 栈不进入 s3-storage 图
- [x] `issue-id-tripwire`——面向用户页面不含内部 issue ID
- [x] `npmmirror-tripwire`——package-lock 解析 URL 使用规范 npm 仓库
- [x] `truthset-stamp`——BioType truth-set 证据可从其标记提交复现
- [x] `claims-check`——定量与成熟度声明（包括受治理 BioType、跨架构、AI 消融和导入主要结果）与其机器可读来源一致；注册表位于 `docs/claims.json`
- [x] `docs-diagrams-check`——画廊与教程页面中的每个流水线 Mermaid 图示都与已构建 CLI 打印的 DAG 一致（`oxo-flow graph -f mermaid`，或在页面展示展开运行时 DAG 时使用 `--expanded`）
- [x] `secrets`——gitleaks 扫描
- [x] `docs`——rustdoc 构建（拒绝警告）
- [x] `docs-lint`——对 `docs/guide/src/**/*.md`、`docs/guide/src-zh/**/*.md` 以及根 `README.md`/`ROADMAP.md`/`AGENTS.md`/`CONTRIBUTING.md` 执行 MD032（列表前空行）+ MD056（表格列数）门禁；固定 markdownlint-cli2，规则配置 `docs/md032-md056.jsonc`
- [x] `docs-i18n-check`——翻译单元测试加离线源/目标新鲜度门禁（`docs/guide/src-zh/` 与 `docs/guide/i18n/state.json` 与 `docs/guide/src/` 保持同步）
- [x] `frontend-lint`——eslint + `tsc -b` SPA 类型检查
- [x] `eval-tests`——确定性裁判/统计契约、从已提交结果重算受治理决策、导入摘要一致性、证据路径卫生
- [x] `eval-lint`——gold-set 一致性
- [x] `provenance-check`——发布产物带来源证明
- [x] `reports-regen`——已提交报告可由其评测框架重新生成
- [x] `bench-docs-check`——`BENCHMARKS.md` 清单与 `[[bench]]` 目标及其 `criterion_group!` 注册一致
- [x] `extension-test`——VS Code 扩展快速门禁（`npm ci`、编译、单元测试、`vsce package`）

### 4. 使用 Conventional Commits 提交 {#4-commit-with-conventional-commits}

提交主题与 PR 标题遵循 [Conventional Commits](https://www.conventionalcommits.org/) `<type>(<scope>): <summary>`。`cliff.toml` 中的 git-cliff 配置按类型将条目分组到 `CHANGELOG.md`：`feat`、`fix`、`perf`、`refactor`、`docs`、`style`、`ci`、`chore`、`test` 和 `build`。PR 以 squash 方式合并，因此 **PR 标题会成为提交主题与变更日志条目**；切勿手工编辑 `CHANGELOG.md`（CI 在发布时用 git-cliff 重新生成，并过滤 `chore: bump version` / `docs: update CHANGELOG` 提交）。在类型或作用域后加 `!` 标记破坏性变更（例如 `feat(cli)!: drop legacy --flag`），并在 PR 正文说明迁移方式。

```
feat(cli): add SLURM job array support
fix(core): correct wildcard expansion for nested patterns
perf(scheduler): avoid re-hashing unchanged inputs
docs(reference): update CLI reference for new subcommands
test(web): add integration tests for web API
refactor(core): simplify DAG cycle detection
style(web): format SPA components
ci: pin the gitleaks release checksum
build: bump MSRV to 1.98
chore(deps): update dependencies
```

### 5. 提交 Pull Request {#5-submit-a-pull-request}

- 从名为 `<type>/<short-slug>[-YYYY-MM-DD]` 的主题分支向 `main` 发起（切勿直接提交到 `main`）
- 填写 [`.github/PULL_REQUEST_TEMPLATE.md`](https://github.com/Traitome/oxo-flow/blob/main/.github/PULL_REQUEST_TEMPLATE.md)；PR 标题必须是 Conventional Commit，因为 squash 合并时它将成为变更日志条目
- 清楚说明修改内容、原因以及测试方式
- 在 PR 正文中用 `Fixes #N`（PR 合并时关闭 issue）或 `Refs #N`（仅关联不关闭）引用 issue
- 将生成产物包含在同一个 PR 中——见[重新生成生成产物](#regenerating-generated-artifacts)
- 确保 `make ci` 通过且没有未解决的评审意见
- 评审预期由 [GOVERNANCE.md](https://github.com/Traitome/oxo-flow/blob/main/GOVERNANCE.md) 规定：日常 PR 需要维护者或指定评审者的一名批准；重大变更（公共 API、架构、项目方向）需要 issue 或 discussion、至少两名维护者批准、5 个工作日的评论期，且维护者没有未解决的反对意见；大变更（新执行后端、破坏性 API 变更、新文件格式）通过带 `rfc` 标签的 issue 走 RFC 流程
- 按 [SECURITY.md](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md) 私下报告安全漏洞——绝不在公开 issue 或 PR 中报告

---

## 重新生成生成产物 {#regenerating-generated-artifacts}

若干文件由工具生成并受 `make ci` 检查。请在需要它们的源修改所在的同一个 PR 中重新生成：

| 产物 | 重新生成命令 | 门禁 / CI 检查 |
|---|---|---|
| 中文页面 + `docs/guide/i18n/state.json` | 对变化的页面运行 `python3 -I scripts/translate_docs.py translate --workers 2`，或用 `python3 -I scripts/translate_docs.py record-direct <source-relative paths>` 登记手工撰写的译文 | `docs-i18n-check`，CI `docs-strict` |
| `crates/oxo-flow-web/static/` 中的 SPA 资源 | 运行 `cd frontend && npm run build`，然后提交 `crates/oxo-flow-web/static/` 下变化的文件 | CI `frontend-assets` 任务将已提交树与全新构建做 diff |
| `editors/vscode/src/generated/` 中的 VS Code 补全数据（`oxoflow-completions.json`、`graph-formats.ts`） | 运行 `cd editors/vscode && npm run generate`（仅检查漂移：`npm run generate:check`） | CI `extension` 任务运行 `generate:check` |
| 嵌入式代理文档 `crates/oxo-flow-cli/assets/SKILL.md` | 运行 `make sync-skill`（从规范源 `docs/guide/src/SKILL.md` 复制） | `skill-drift` |
| CLI schema 副本 `crates/oxo-flow-cli/schema/oxoflow-v1.schema.json` | 运行 `cp docs/schema/oxoflow-v1.schema.json crates/oxo-flow-cli/schema/oxoflow-v1.schema.json`（`docs/schema/oxoflow-v1.schema.json` 是规范源） | `schema-drift` |
| `docs/claims.json` | 当被声明的数字确实变化时编辑注册表；`make claims-check` 会从已构建二进制、源码和生成的 OpenAPI 规范重新推导每项声明 | `claims-check` |
| `CHANGELOG.md` | 不要手工编辑——git-cliff 在发布时根据 Conventional Commit 主题重新生成（`cliff.toml`） | CI `sync-version` / `release` |
| `README.md` 中的贡献者列表 | 运行 `make contributors` 打印来自 git 历史的当前人类贡献者；手工编辑 `README.md` | 手动 |

---

## 新增 CLI 子命令 {#adding-a-new-cli-subcommand}

1. 在 `crates/oxo-flow-cli/src/main.rs` 添加 Clap 子命令变体
2. 实现处理函数
3. 添加集成测试
4. 更新 `docs/guide/src/commands/` 中的 CLI 文档并重新生成中文孪生页
5. 运行 `make claims-check`（它会断言 `README.md`、`AGENTS.md`、`docs/guide/src/vision.md`、`docs/guide/src/reference/architecture.md` 与 `docs/index.html` 中的子命令计数）；`tests/docs_cli_drift.rs`（在 `make test` 中运行）还会断言 `CONTRIBUTING.md`、`docs/guide/src/index.md` 与 `docs/superpowers/plans/linux-server-validation-protocol.md` 中的计数。若计数变化，请同步更新所有列出的位置。
6. 若该命令面向代理，更新 `docs/guide/src/SKILL.md` 并运行 `make sync-skill`
7. 若工作流格式发生变化，编辑 `docs/schema/oxoflow-v1.schema.json`（规范源），将其复制到 `crates/oxo-flow-cli/schema/`，并运行 `cd editors/vscode && npm run generate`

---

## 新增核心功能 {#adding-a-new-core-feature}

1. 在 `crates/oxo-flow-core/src/` 添加或修改相关模块
2. 更新 `lib.rs` 导出新公共类型
3. 在同一文件添加单元测试
4. 更新 API 文档
5. 若工作流格式、CLI 行为或被声明的数字发生变化，按[重新生成生成产物](#regenerating-generated-artifacts)中的步骤操作并更新 `docs/claims.json`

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
make test
```

`make test` 与 `cargo test --workspace` 是同一套件，只是将 `target/debug` 前置到 `PATH` 并加 `--test-threads=1`（见[运行测试](#run-tests)）。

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
- 翻译维护：[`docs/guide/i18n/README.md`](https://github.com/Traitome/oxo-flow/blob/main/docs/guide/i18n/README.md)（中文文件，顶部有英文摘要）；`make docs-i18n-check` 运行单元测试和离线新鲜度门禁。用 `python3 -I scripts/translate_docs.py translate --workers 2` 重新生成变化页面，或手工撰写译文后用 `python3 -I scripts/translate_docs.py record-direct <source-relative paths>` 登记
- 简要贡献者入口：[`CONTRIBUTING.md`](https://github.com/Traitome/oxo-flow/blob/main/CONTRIBUTING.md)；评审与决策规则：[`GOVERNANCE.md`](https://github.com/Traitome/oxo-flow/blob/main/GOVERNANCE.md)；漏洞报告：[`SECURITY.md`](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md)
- API 文档：`cargo doc --workspace --open`
- CLI 行为变化时，更新相应命令参考页

文档构建是硬门禁（issue #1520 OPT-16）：`mkdocs.yml` 设置 `strict: true`，因此相对链接损坏、锚点失效和错误导航条目会使所有地方构建中止——本地、PR CI `docs-strict` 任务（`mkdocs build --strict`，使用与 `deploy-pages` mike 任务相同的固定 `docs/guide/requirements.txt` 工具链）以及主分支部署本身。Markdown 结构由 `make docs-lint` 单独门禁（对 `docs/guide/src/**/*.md`、`docs/guide/src-zh/**/*.md` 以及根 `README.md`/`ROADMAP.md`/`AGENTS.md`/`CONTRIBUTING.md` 执行 MD032 + MD056）：合并的 `||` 表格行会在所有渲染器中静默丢失多余单元格，曾导致整行 ROADMAP 成熟度停止渲染。

中文文档是完整、独立构建的版本，而非英文构建中的语言插件。初版由 coding agent 直接编写；后续更新可使用 `docs/guide/i18n/config.json` 中配置的 OpenAI 兼容提供方，且最多使用两个 worker。PR `docs-strict` 任务构建两种配置；`make ci` 运行翻译单元测试以及离线源/目标哈希和受保护内容门禁。英文仍是规范来源。修改英文页面的文档 PR 必须同时包含从 `python3 -I scripts/translate_docs.py translate --workers 2` 重新生成的中文页面和 `docs/guide/i18n/state.json`——若中文页面为手工撰写，则用 `python3 -I scripts/translate_docs.py record-direct <source-relative paths>` 重新登记（它会重新校验受保护片段并记录新的目标哈希）——并与同一修改一起审查。`docs/guide/i18n/config.json` 的 `exclude` 列表（当前为 `development/changelog.md`）中的页面没有翻译孪生页。推送到 `main` 且涉及英文源文的变更也会触发 `docs-translate.yml` 工作流，它在 `codex/chinese-docs-auto` 分支上打开刷新 PR。发布版本变基是确定性的，不调用模型。部署作业使用 mike `--deploy-prefix zh`，保留英文 URL，并在 `/zh/<version>/` 下发布相同版本。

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

请通过[模板选择器](https://github.com/Traitome/oxo-flow/issues/new/choose)提交 issue——空白 issue 已禁用。模板会预填标题前缀和标签：

- `[BUG]`——错误报告：包含 `oxo-flow --version`、操作系统、安装方式、最小工作流，以及 `oxo-flow validate <workflow>` / `oxo-flow lint <workflow>` 的输出（或诊断码，例如 `E005`、`W029`、`META-001`）
- `[FEATURE]`——功能请求：问题、建议方案与考虑过的替代方案
- `[Real-World Testing]`——来自真实集群、环境和数据集的部署报告（成功或失败）
- `[RFC]`——遵循 [GOVERNANCE.md](https://github.com/Traitome/oxo-flow/blob/main/GOVERNANCE.md) 中 RFC 流程的重大变更（新执行后端、破坏性 API 变更、新文件格式）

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

**切勿将安全漏洞作为公开 issue 提交**——请遵循 [SECURITY.md](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md)。

你的反馈直接影响路线图。感谢你帮助 oxo-flow 变得更好！

---

## 有问题？ {#questions}

请通过[模板选择器](https://github.com/Traitome/oxo-flow/issues/new/choose)提交错误报告、功能需求、真实世界部署报告和 RFC。使用问题请先查阅[文档](https://oxo-flow-docs.invalid/latest/)或 [Ask DeepWiki](https://deepwiki.com/Traitome/oxo-flow)；安全报告请遵循 [SECURITY.md](https://github.com/Traitome/oxo-flow/blob/main/SECURITY.md)，绝不进入公开 issue。
