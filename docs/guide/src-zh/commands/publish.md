# oxo-flow publish {#oxo-flow-publish}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/publish/)

将工作流及其环境文件打包为可验证、自包含的归档，用于共享、归档或远程执行。

## 用法 {#usage}

```
oxo-flow publish [OPTIONS] <WORKFLOW>
```

## 说明 {#description}

读取 `.oxoflow` 工作流文件，递归跟随 `[[include]]` 引用以发现所有环境规范文件，收集 `scripts/` 和 `bin/` 目录，并生成单个 `.tar.zst` 归档，其中包含：

- 工作流文件
- 每个被包含的子工作流 `.oxoflow` 文件（位于相对于包含文件的路径，因此消费端的 include 解析保持不变），以及每个子工作流自身的环境规范文件、`[workflow]` 数据文件和容器引用——仅限本地 `path` include；`repo`/URL include 由消费端重新获取，不会随包提供
- 所有引用的环境文件（conda、mamba、pixi、venv）
- 工作流解析所必需的 `[workflow]` 数据文件——`metadata_file`、`pairs_file` 和 `sample_groups_file`（保留在包内声明的相对路径）
- `scripts/` 和 `bin/` 目录（Nextflow 风格的自动 PATH 约定）
- `manifest.json`，包含每个文件的 SHA-256 校验和及容器镜像引用

该归档自包含并通过校验和验证——消费端可在执行前验证每个文件的完整性。

使用 `--with-lockfiles` 时，还会为每个环境 YAML 生成确定性的 conda 锁文件，确保跨时间的精确可复现性。

---

## 选项 {#options}

| 选项 | 短选项 | 说明 |
|---|---|---|
| `--output` | `-o` | 包归档的输出路径（默认：`<name>-bundle.<ext>`） |
| `--with-lockfiles` | | 为可复现环境生成 `conda-lock` 锁文件 |
| `--format` | | 归档格式：`tar.zst`（默认，压缩效果更好）或 `tar.gz`（通用兼容性） |
| `--sign-key` | | Ed25519 签名密钥（64 个十六进制字符或 32 个原始字节）——对清单签名，以便 `run --bundle` 验证 |
| `--verbose` | `-v` | 启用详细（调试级别）日志记录 |
| `--quiet` | | 抑制信息性输出——省略版本横幅；`✓ Published to …` 报告、错误和警告不受影响（已验证：输出与 `--quiet` 逐字节相同） |
| `--no-color` | | 禁用彩色输出 |

> 此命令**不支持**全局 `--json` 标志——传入该标志会快速失败，而不是被静默忽略。机器可读输出可从 [`init`](init.md#options) 中列出的命令获取，这是权威的 `--json` 支持列表（CLI 从单一注册表生成该列表，因此不会发生漂移）。

## 示例 {#examples}

```bash
# Publish a workflow (zstd compression, default)
oxo-flow publish my_pipeline.oxoflow
# → my_pipeline-bundle.tar.zst

# Publish with gzip compression (universal compatibility)
oxo-flow publish my_pipeline.oxoflow --format tar.gz
# → my_pipeline-bundle.tar.gz

# Publish with custom output path
oxo-flow publish my_pipeline.oxoflow -o /path/to/bundle.tar.zst

# Publish with deterministic lockfiles
oxo-flow publish my_pipeline.oxoflow --with-lockfiles

# Publish a signed bundle (ed25519; key = 64 hex chars or 32 raw bytes)
oxo-flow publish my_pipeline.oxoflow --sign-key ~/.oxo-flow/bundle-signing.key

# Run a published bundle (extract → verify → confirm → execute)
oxo-flow run --bundle my_pipeline-bundle.tar.zst -j 16

# Run with --yes to skip confirmation (CI/scripts)
oxo-flow run --bundle my_pipeline-bundle.tar.zst -j 16 --yes

# Pull a remote bundle and run it
oxo-flow pull gh:user/repo@v0.37.0
oxo-flow run --bundle repo-bundle.tar.zst --yes
```

## 清单格式 {#manifest-format}

包成员保留工作流自身的相对路径（声明为 `envs/fastp.yaml` 的环境会落在包内的 `envs/fastp.yaml`，而不是归档根目录），因此打包后的工作流引用可保持不变地解析。

每个包内的 `manifest.json`：

```json
{
  "format": "oxoflow-bundle-v1",
  "workflow": "my_pipeline.oxoflow",
  "oxo_flow_version": "0.37.0",
  "created_at_epoch": 1234567890,
  "entrypoint": "my_pipeline.oxoflow",
  "files": [
    {
      "path": "my_pipeline.oxoflow",
      "sha256": "sha256:abcdef...",
      "size": 1024
    },
    {
      "path": "envs/fastp.yaml",
      "sha256": "sha256:123456...",
      "size": 256
    }
  ],
  "containers": [
    {
      "type": "docker",
      "image": "biocontainers/bwa:0.7.17"
    }
  ],
  "resources": {
    "rules": [
      {
        "rule": "bwa_align",
        "threads": 16
      }
    ],
    "recommendations": {
      "min_threads": 16
    }
  },
  "signatures": []
}
```

`signatures` 为清单上的每个 ed25519 签名携带一个条目。对于未签名的包，它为空，并保持为数组，以便旧清单仍然有效。

## 包签名 {#bundle-signing}

`publish --sign-key <file>` 使用 ed25519 对清单签名：密钥文件保存 32 字节种子，可以是原始字节或 64 个十六进制字符。签名覆盖移除 `signatures` 字段后的清单 JSON——并且由于清单为每个归档文件携带 SHA-256 校验和，一个签名即可传递性地证明整个包。

在消费端，`oxo-flow run --bundle`（以及将下载的包交给同一验证器的 `pull`）先检查校验和，再验证每个签名条目：

- 空的 `signatures` 数组保持旧行为——仅校验和，视为有效；
- 声称有签名的包必须通过签名验证——存在但错误、格式错误或算法不支持的签名会在执行前中止运行，即使每个文件的校验和都匹配。

为每个发布者身份生成一次密钥并重复使用（清单中的公钥可供消费端固定）：

```bash
openssl genpkey -algorithm ed25519 -outform DER -out seed.der 2>/dev/null
# or any 32 random bytes:
head -c 32 /dev/urandom > ~/.oxo-flow/bundle-signing.key
oxo-flow publish my_pipeline.oxoflow --sign-key ~/.oxo-flow/bundle-signing.key
```

## 可复现性注意事项 {#reproducibility-caveats}

包捕获工作流、其环境规范以及每个文件的校验和。这使包*可验证*——你可以证明收到的内容与发布内容完全一致。它并不会使执行在所有地方都*完全相同*，因此有必要明确说明这些限制：

- **环境规范在消费端机器上解析。** `publish` 打包的是 `environment.yaml` / `pixi.toml` 规范文件，而不是已求解的环境。数月后或针对不同通道运行求解，可能选择不同的包版本。使用 `--with-lockfiles` 固定解析结果。
- **工作流锁文件不会打包。** `oxo-flow lock` 会为源码树运行和 CI 门禁在工作流旁写入 `oxo-flow.lock`；包自身的 `manifest.json` 则固定包内文件。因此，带有 `[engine] locked = true` 的工作流从包解压目录运行时将失败关闭（锁文件不在那里），除非在解压目录内重新生成。要么为源码树运行保留锁强制检查，要么将重新生成锁作为包执行方案的一部分——参见 [`lock`](lock.md)。
- **锁文件仍然不是二进制文件。** 即使包集合完全一致，也可能因 glibc 版本、CPU 特性或文件系统布局不同而表现不同。针对较新 glibc 构建的工具无法在较旧主机上运行。
- **容器镜像仅被引用，不会随包提供。** 清单记录镜像类型和标签。镜像在运行时拉取，因此可变标签之后可能解析为不同内容。在重要场景中，优先使用按摘要固定的引用。
- **容器不会规范化资源。** 在发布者机器上运行正常的镜像，在较小主机上可能因 OOM 被终止，线程数也会随可用 CPU 变化。
- **样本数据不会打包。** 工作流声明的引擎自有数据文件（`metadata_file`、`pairs_file`、`sample_groups_file`）会随包携带；原始分析输入（FASTQ、BAM 等）不会。对于 `--bundle` 运行，工作流从临时解压目录执行，因此通配符发现（`sample_pattern`、`pairs_pattern`）会先扫描解压目录——但当某个模式在那里没有匹配项时，发现会回退到运行工作目录（`--workdir`）重试，因此原始输入可以放在包旁，并通过 `--workdir` 指向它们。放在包**内部**的数据仍然优先：解压目录扫描是主要锚点，工作目录只是回退方案。

这些都不是 oxo-flow 特有的——它们同样适用于 Snakemake 和 Nextflow 包。目标是诚实的可复现性，而不是作出我们无法兑现的保证。

## 另请参阅 {#see-also}

- [oxo-flow run](run.md) — 用于执行包的 `--bundle` 标志
- [oxo-flow pull](../commands/pull.md) — 从远程源下载包
- [环境系统](../reference/environment-system.md) — 支持的环境后端
