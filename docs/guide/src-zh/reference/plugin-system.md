# 插件系统 {#plugin-system}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/plugin-system/)

oxo-flow 支持编译时 + 配置驱动的插件架构。插件是实现标准 trait 的 Rust crate，通过 TOML 配置文件注册。插件清单使用带密钥 SHA-256 签名（`SHA256(key ‖ message)`）进行完整性检查。注意：这不是真正的 HMAC（RFC 2104），不提供密码学身份验证——仅防止意外损坏。

## 快速开始 {#quick-start}

> **截至 v0.37.0 尚未激活**：`[plugins]` 部分、注册表 API 和清单发现会被解析，但尚不会从中执行任何内容——见本页末尾警告。下文 API 是引擎侧接线的编译时契约。

### 1. 实现插件 trait {#1-implement-a-plugin-trait}

```rust
use oxo_flow_core::plugin::RulePlugin;
use oxo_flow_core::rule::Rule;
use oxo_flow_core::error::Result;
use std::collections::HashMap;

struct MyPlugin;
impl RulePlugin for MyPlugin {
    fn rule_type(&self) -> &str { "my-custom-type" }
    fn build_command(&self, rule: &Rule, values: &HashMap<String, String>) -> Result<String> {
        Ok(format!("custom_tool --input {}", rule.input[0]))
    }
    fn validate(&self, rule: &Rule) -> Result<()> { Ok(()) }
}
```

### 2. 注册到注册表 {#2-register-with-the-registry}

```rust
use oxo_flow_core::plugin::PluginRegistry;

let mut registry = PluginRegistry::default();
registry.register_rule(Box::new(MyPlugin));
registry.trusted_keys.insert("key-001".into(), "your-secret-key".into());
```

### 3. 在工作流中声明 {#3-declare-in-your-workflow}

```toml
[plugins]
rules = ["my-custom-type"]
executor = "slurm-custom"
reports = ["native-pdf"]
trusted_keys_file = ".oxo-flow/trusted_keys.toml"
```

## 可用 Trait {#available-traits}

| Trait | 用途 | 关键方法 |
|-------|---------|------------|
| `RulePlugin` | 自定义规则类型 | `build_command()` |
| `ExecutorPlugin` | 自定义执行器 | `submit()` |
| `ReportPlugin` | 自定义报告渲染器 | `render()` |

## 插件发现 {#plugin-discovery}

插件从以下位置的 `.plugin.toml` 文件发现：

- `~/.oxo-flow/plugins/`——用户级（跨项目共享）
- `<project>/.oxo-flow/plugins/`——项目级

```toml
# my-plugin.plugin.toml
name = "my-custom-type"
version = "1.0.0"
plugin_type = "rule"
description = "Custom rule for specialized analysis"
author = "Your Name"
command_template = "custom_tool {input} > {output}"
environment = "bioconda::custom-tool=1.0"

[signature]
key_id = "key-001"
value = "a1b2c3d4..."
```

## 签名验证 {#signature-verification}

每个插件清单可包含带密钥 SHA-256 摘要的 `[signature]` 部分。发现期间，只要配置了可信密钥，注册表就会验证签名；签名无效的插件被跳过，未签名插件和有签名但未配置可信密钥的插件带警告加载：

```rust
registry.trusted_keys.insert("key-001".into(), "shared-secret-key".into());
registry.discover(Some(project_dir))?; // invalid signatures are skipped
```

签名覆盖**除 `[signature]` 自身外**的所有清单字段——name、version、plugin_type、description、author、command_template 和 environment——编码为长度前缀负载（每字段 `<len>:<value>`），因此被篡改的 `command_template`（规则插件将执行的字段）绝不可能保留有效签名。使用旧 `name:version:type:description` 负载签名的旧清单不再能验证。

## API 参考 {#api-reference}

### `PluginRegistry` {#pluginregistry}

```rust
impl PluginRegistry {
    pub fn register_rule(&mut self, plugin: Box<dyn RulePlugin>);
    pub fn register_executor(&mut self, plugin: Box<dyn ExecutorPlugin>);
    pub fn register_report(&mut self, plugin: Box<dyn ReportPlugin>);
    pub fn discover(&mut self, project_dir: Option<&Path>) -> Result<usize>;
    pub fn find_rule(&self, rule_type: &str) -> Option<&dyn RulePlugin>;
    pub fn find_executor(&self, backend: &str) -> Option<&dyn ExecutorPlugin>;
    pub fn find_report(&self, renderer: &str) -> Option<&dyn ReportPlugin>;
}

// Public fields (constructed via PluginRegistry::default()):
pub struct PluginRegistry {
    pub rule_plugins: HashMap<String, Box<dyn RulePlugin>>,
    pub executor_plugins: HashMap<String, Box<dyn ExecutorPlugin>>,
    pub report_plugins: HashMap<String, Box<dyn ReportPlugin>>,
    pub manifests: Vec<PluginManifest>,
    pub trusted_keys: HashMap<String, String>,
}
```

### `PluginsConfig`（TOML `[plugins]` 部分） {#pluginsconfig-toml-plugins-section}

```rust
pub struct PluginsConfig {
    pub rules: Vec<String>,        // Rule plugin types to enable
    pub executor: Option<String>,  // Executor plugin to use
    pub reports: Vec<String>,      // Report plugins to enable
    pub trusted_keys_file: Option<String>, // Path to keys file
}
```

## 子进程输出契约 {#subprocess-output-contract}

oxo-flow 避免共享库加载（无 unsafe 代码）。`PluginOutput` 结构定义插件可执行文件在 stdout 输出的 JSON 形状，使清单最终能将命令构建交给外部进程——任何语言编写的插件都能生成它：

```json
{
  "success": true,
  "command": "custom_tool --input raw/sample.fq --threads 8 > results/output.txt",
  "errors": [],
  "logs": ["Processing sample..."],
  "exit_code": 0
}
```

```rust
use oxo_flow_core::plugin::PluginOutput;
```

`success` 和 `command` 是引擎将据以行动的字段；`errors`、`logs` 和 `exit_code` 携带诊断。注意截至 v0.37.0，整个插件表面已定义但未激活：工作流 `[plugins]` 部分会被解析，并记录一次性警告（"parsed but not executed by this version"），尚无引擎侧运行器调用插件可执行文件或消费 `command_template`——注册表 API 仅限编译时。

## 另请参阅 {#see-also}

- [插件模块源码](https://github.com/Traitome/oxo-flow/blob/main/crates/oxo-flow-core/src/plugin.rs)
- [规则参考](workflow-format.md)
- [ROADMAP.md](https://github.com/Traitome/oxo-flow/blob/main/ROADMAP.md)
