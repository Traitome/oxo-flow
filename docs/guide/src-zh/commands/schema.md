# oxo-flow schema {#oxo-flow-schema}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/schema/)

输出 `.oxoflow` 格式的 JSON Schema。

## 用法 {#usage}

```
oxo-flow schema
```

## 说明 {#description}

打印一份 JSON Schema（Draft-07）文档，描述 `.oxoflow` 工作流文件的结构和验证规则。该 Schema 可用于 IDE 验证、自动化 lint 检查，或将 oxo-flow 集成到更大的工具链中。

## 示例 {#examples}

```bash
# Print the schema to stdout
oxo-flow schema

# Save to a file
oxo-flow schema > oxoflow-schema.json

# Validate a workflow against the saved schema (using a JSON Schema
# validator, e.g. check-jsonschema)
oxo-flow schema > schema.json
check-jsonschema --schemafile schema.json workflow.oxoflow
```

## 另请参阅 {#see-also}

- [oxo-flow validate](validate.md) — 验证工作流文件
- [工作流格式参考](../reference/workflow-format.md)
