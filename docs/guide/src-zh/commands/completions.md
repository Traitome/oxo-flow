# `oxo-flow completions` {#oxo-flow-completions}







!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/commands/completions/)

为 oxo-flow 生成 shell 补全。补全为子命令、选项和文件参数提供 Tab 补全。

---

## 用法 {#usage}

```
oxo-flow completions <SHELL>
```

---

## 参数 {#arguments}

| 参数 | 描述 |
|---|---|
| `<SHELL>` | 目标 shell：`bash`、`zsh`、`fish`、`elvish` 或 `powershell` |

---

## 示例 {#examples}

=== "Bash"

    ```bash
    oxo-flow completions bash > ~/.local/share/bash-completion/completions/oxo-flow
    source ~/.local/share/bash-completion/completions/oxo-flow
    ```

=== "Zsh"

    ```bash
    # Create completions directory if needed
    mkdir -p ~/.zfunc

    # Generate completions
    oxo-flow completions zsh > ~/.zfunc/_oxo-flow

    # Add to .zshrc (if not already present)
    # fpath+=~/.zfunc
    # autoload -Uz compinit && compinit
    ```

=== "Fish"

    ```bash
    oxo-flow completions fish > ~/.config/fish/completions/oxo-flow.fish
    ```

=== "Elvish"

    ```bash
    oxo-flow completions elvish > ~/.config/elvish/lib/oxo-flow.elv
    ```

=== "PowerShell"

    ```powershell
    oxo-flow completions powershell > $PROFILE\..\Completions\oxo-flow.ps1
    # Add to $PROFILE: . $PROFILE\..\Completions\oxo-flow.ps1
    ```

---

## 说明 {#notes}

- 补全由 [clap_complete](https://docs.rs/clap_complete/) 根据 CLI 定义生成
- 通常只需在安装后或升级到包含新子命令的版本后运行一次
- 输出会写入 stdout——请将其重定向到适用于你的 shell 的相应补全文件
- 重启 shell 或加载补全文件以使更改生效
