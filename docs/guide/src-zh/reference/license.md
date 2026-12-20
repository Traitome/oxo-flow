# 许可证模型 {#license-model}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/license/)

oxo-flow 采用按 crate 划分的许可证模型，Web 服务器使用双许可。

## 各 Crate 许可证 {#license-by-crate}

| Crate | 许可证 | 用途 |
|-------|---------|-------|
| `oxo-flow-core` | Apache 2.0 | 所有用途免费 |
| `oxo-flow-cli` | Apache 2.0 | 所有用途免费 |
| `oxo-flow-ai` | Apache 2.0 | 所有用途免费 |
| `oxo-flow-web` | 双许可 | 学术：免费/商业：付费 |

## oxo-flow-web 双许可 {#oxo-flow-web-dual-license}

### 学术使用（LICENSE-ACADEMIC） {#academic-use-license-academic}

以下用途免费：

- 大学和非营利研究机构的学术研究
- 教学和教育用途
- 非商业政府研究

在学术许可证下，你可以：

- 自由使用、修改和分发软件
- 向项目回馈修改
- 为学术研究组运行 Web 服务器

### 商业使用（LICENSE-COMMERCIAL） {#commercial-use-license-commercial}

以下用途需要付费许可证：

- 制药和生物技术公司
- 临床诊断实验室
- 商业生物信息学服务提供商
- 在创收活动中使用软件的任何营利实体

联系方式：**Shixiang Wang <w_shixiang@163.com>**

## 许可证验证 {#license-verification}

许可证状态由 `check_license()` 按以下顺序解析：

1. 检查 `OXO_FLOW_LICENSE` 环境变量
2. 检查平台配置目录（`io.traitome.oxo-flow/license.oxo.json`）
3. 检查旧路径（`~/.config/oxo-flow/license.oxo.json`）
4. 回退到内嵌学术许可证（默认）

CLI 提供相同验证：`oxo-flow license` 报告当前状态，`oxo-flow license <path>` 验证特定许可证文件（通过 `oxo_license` 进行 Ed25519 签名）。

```bash
# Set commercial license
export OXO_FLOW_LICENSE=/path/to/license.oxo.json

# Upload via API
curl -X POST http://localhost:8080/api/license/upload \
  -H "Content-Type: application/json" \
  -d '{"license_data": "..."}'

# Check status
curl http://localhost:8080/api/license
```

## 许可证可见性 {#license-visibility}

许可证在三个位置显著显示：

1. **启动横幅**——服务器启动时打印到 stderr
2. **Web 页脚**——每页持久显示
3. **API 响应头**——所有 HTTP 响应上的 `X-OxoFlow-License`

```
X-OxoFlow-License: oxo-flow v0.37.0 — oxo-flow-core, oxo-flow-cli: Apache 2.0. oxo-flow-web: Dual license (LICENSE-ACADEMIC / LICENSE-COMMERCIAL). Free for academic use. Commercial use requires authorization. Contact: Shixiang Wang <w_shixiang@163.com>.
X-OxoFlow-Version: 0.37.0
```

## 关键原则 {#key-principles}

- **软约束**：软件功能**不**受许可证状态限制（无 DRM、无功能锁）
- **显著告知**：许可证始终可见——横幅、页脚、响应头
- **不强制执行**：许可证验证是信息性的，不是限制性的。学术社区应自觉遵守。

## 贡献 {#contributing}

参与 oxo-flow 贡献即表示你同意你的贡献按所贡献 crate 的相同条款授权：

- `oxo-flow-core`、`oxo-flow-cli` 和 `oxo-flow-ai`：Apache 2.0
- `oxo-flow-web`：双许可（学术 + 商业）
