# 为 `.oxoflow` 文件配置编辑器 {#editor-setup-for-oxoflow-files}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/how-to/editor-setup/)

工作流文件（`.oxoflow`）是纯 [TOML](https://toml.io/) —— oxo-flow 的声明式工作流格式。多数编辑器尚不识别 `.oxoflow` 扩展名，因此只需配置一个小型文件类型关联，即可获得完整 TOML 支持：语法高亮、括号匹配、折叠和格式化。

## VS Code：官方扩展（推荐） {#vs-code-the-official-extension-recommended}

在 VS Code 中可跳过手动关联，直接安装 **oxo-flow Pipeline** 扩展（`traitome.oxo-flow`）：

| 编辑器 | 安装来源 |
| --- | --- |
| VSCodium / Cursor / Windsurf 及多数衍生版 | 扩展视图 —— 搜索 *oxo-flow*（发布于 [Open VSX](https://open-vsx.org/extension/traitome/oxo-flow)） |
| 官方 VS Code | [VS Code Marketplace](https://marketplace.visualstudio.com/items?itemName=traitome.oxo-flow)，或[发布版 VSIX 离线安装](../reference/vscode-extension.md#install) |

```bash
code --install-extension traitome.oxo-flow    # stock VS Code (Marketplace)
codium --install-extension traitome.oxo-flow  # VSCodium & forks (Open VSX)
```

该扩展提供 TOML+ 语法高亮、模式驱动的补全与悬停文档、后台 `validate`/`lint` 诊断、规范化格式化、一键运行/试运行/查看状态/清理/恢复，以及 AI 流水线生成 —— 参见 [VS Code 扩展](../reference/vscode-extension.md)参考。本页其余部分介绍手动配置及其他编辑器。

## VS Code（不安装扩展） {#vs-code-without-the-extension}

### 工作区（逐仓库） {#workspace-per-repository}

[oxo-flow-community](https://github.com/oxo-flow-community) 工作流仓库随附已提交的 `.vscode/settings.json`。oxo-flow 仓库本身的 `.vscode/` 被 git 忽略，请在工作目录中创建该文件：

```json
{
  "files.associations": {
    "*.oxoflow": "toml"
  }
}
```

在 VS Code 中打开文件夹后，`.oxoflow` 文件会立即按 TOML 高亮 —— 无需安装任何东西。

### 用户级（所有文件夹和项目） {#user-level-all-folders-all-projects}

要全局应用关联，请打开命令面板（`Cmd/Ctrl+Shift+P`）→ *Preferences: Open User Settings (JSON)*，添加相同的 `files.associations` 块。或者：*Settings* → 搜索 `files.associations` → *Add Item*，键为 `*.oxoflow`，值为 `toml`。

## 其他编辑器 {#other-editors}

### Zed {#zed}

添加到 `~/.config/zed/settings.json`：

```json
{
  "file_types": {
    "TOML": ["oxoflow"]
  }
}
```

### Helix {#helix}

在 `~/.config/helix/languages.toml` 的 `toml` 语言 `file-types` 中添加 `"oxoflow"`：

```toml
[[language]]
name = "toml"
file-types = ["toml", "oxoflow"]
```

### Neovim {#neovim}

```lua
vim.filetype.add({ extension = { oxoflow = "toml" } })
```

### JetBrains IDE（IntelliJ / RustRover / PyCharm） {#jetbrains-ides-intellij-rustrover-pycharm}

*Settings* → *Editor* → *File Types*，选择 **TOML**，并在 *File name patterns* 列表中添加 `*.oxoflow` 模式。

### Sublime Text {#sublime-text}

打开 `.oxoflow` 文件 → *View* → *Syntax* → *Open all with current extension as...* → **TOML**。

### Emacs {#emacs}

```elisp
(add-to-list 'auto-mode-alist '("\\.oxoflow\\'" . toml-mode))
```

## 可选：基于模式的验证与补全 {#optional-schema-backed-validation-and-completion}

要在编辑时校验键名并获得补全，请导出 JSON Schema 参考，并在 VS Code 中通过
[Even Better TOML](https://marketplace.visualstudio.com/items?itemName=tamasfe.even-better-toml) 扩展的设置进行关联：

```bash
oxo-flow schema > oxo-flow-schema.json
```

```json
{
  "evenBetterToml.schema.associations": {
    "*.oxoflow": "./oxo-flow-schema.json"
  }
}
```

注意：`oxo-flow schema` 导出的是完整格式的子集 —— 完整参考见[工作流格式](../reference/workflow-format.md)文档。

## 另请参阅 {#see-also}

- [VS Code 扩展](../reference/vscode-extension.md)
- [创建工作流](create-workflow.md)
- [工作流格式](../reference/workflow-format.md)
