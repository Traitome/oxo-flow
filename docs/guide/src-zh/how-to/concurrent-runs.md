# 并发运行 {#concurrent-runs}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/concurrent-runs/)

本指南介绍同一工作流被多次运行时的行为——无论同时运行还是先后运行——以及多个分析共享同一工作流的推荐模式。

---

## 保证 {#the-guarantee}

单个工作流文件可以安全地以三种方式复用：

- **多个工作目录并发运行** — 任意数量的 `oxo-flow run` 调用可以同时执行同一工作流文件，每个调用使用自己的工作目录（`-d`）。每次运行都有独立的检查点、日志、数据块和输出；工作流文件本身始终只读。
- **多个用户并发运行** — 不同 `HOME` 下的运行在配置和用户状态方面完全隔离。工作目录之外唯一共享的状态是 git 固定版本 `[[include]]` 所使用的模块缓存；缓存通过克隆锁保护，因此两个进程同时获取同一模块时会串行执行，而非相互竞争（一个克隆，另一个等待并复用）。
- **单个工作目录独占运行** — 指向*同一*工作目录的两次运行会被拒绝：第二次会立即失败并返回 `Error: workdir is locked by another oxo-flow process`；第一次运行退出时锁自动释放（即使崩溃也会释放）。

之后从新的工作目录重新运行同一工作流，会从全新检查点开始；先前运行写入的任何内容都不会泄漏到新运行中。

---

## 共享内容与工作目录内容 {#what-is-shared-vs-per-workdir}

| | 并发运行间共享 | 每个工作目录独立（`-d` / workdir） |
|---|---|---|
| 工作流文件（`.oxoflow`） | 只读，从不写入 | — |
| git 固定版本的 `[[include]]` 模块缓存（`~/.cache/oxo-flow/modules`，或 `$OXO_FLOW_MODULE_CACHE`） | 克隆锁保护，可安全共享 | — |
| 配置档（工作流旁的 `profiles/*.toml`） | 只读、共享 | — |
| 检查点（`.oxo-flow/checkpoint.json`） | — | 每个工作目录独立 |
| 日志（`.oxo-flow/logs/`） | — | 每个工作目录独立 |
| 转换数据块（`.oxo-flow/chunks/`） | — | 每个工作目录独立 |
| 输出/中间文件 | — | 写入工作目录 |
| 环境准备（`.oxo-flow/env-cache`） | — | 按工作目录分别解析 |

工作目录锁位于每个工作目录内的 `.oxo-flow/lock`。因此不同工作目录不会竞争，而同一工作目录会在任何规则启动前拒绝第二次并发运行。

---

## 推荐模式 {#the-recommended-pattern}

将工作流保存在一个只读位置，并为每次分析使用独立工作目录：

```bash
# One shared workflow file, e.g. in a central repo directory
ls /share/pipelines/rnaseq.oxoflow

# Each analysis gets its own workdir — these run concurrently and safely
oxo-flow run /share/pipelines/rnaseq.oxoflow -d analyses/sample-A
oxo-flow run /share/pipelines/rnaseq.oxoflow -d analyses/sample-B
```

工作流目录只需可读：中央目录使用 `chmod 555`（或只读挂载）即可；引擎绝不会在工作流文件旁写入。每个分析的 `-d` 目录保存所有可变内容：检查点、日志、数据块和输出。

---

## 故障排查 {#troubleshooting}

**`Error: workdir is locked by another oxo-flow process: <path>`**

另一次运行正在该工作目录中执行（或先前运行中途崩溃；锁会自动释放，因此此状态是暂时的）。等待它完成，或通过 `-d` 将新运行指向新的工作目录。
