# `oxo-flow license` {#oxo-flow-license}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/license/)

验证或显示许可证状态。

---

## 用法 {#usage}

```
oxo-flow license [OPTIONS] [LICENSE_PATH]
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `[LICENSE_PATH]` | 要验证的商业许可证文件路径。如果省略，则显示当前许可证状态。 |

---

## 示例 {#examples}

### 检查当前许可证状态 {#check-current-license-status}

```bash
oxo-flow license
# Output:
# License status:
#   Status:  Valid (academic)
#   Issued:  Public Academic Test License (any academic user)
#   Message: Academic license active - free for non-commercial use. Commercial use requires a paid license file.
```

### 验证商业许可证文件 {#verify-a-commercial-license-file}

```bash
oxo-flow license /path/to/license.key
```

---

## 选项 {#options}

| 选项 | 描述 |
|--------|-------------|
| `--json` | 将机器可读的 JSON 输出到 stdout（人类可读日志保留在 stderr） |
| `-v, --verbose` | 启用详细（调试级别）日志记录 |
| `--quiet` | 抑制信息性输出——省略版本横幅；许可证状态报告、错误和警告不受影响（已验证：输出与 `--quiet` 逐字节相同） |
| `--no-color` | 禁用彩色输出 |

## 说明 {#notes}

- oxo-flow 随附默认学术许可证，供非商业用途使用。
- 商业用途需要付费许可证文件。请联系 Traitome 了解详情。
- Web 服务器还通过 `GET /api/license` 公开许可证状态（参见 [oxo-flow serve](serve.md)）。
