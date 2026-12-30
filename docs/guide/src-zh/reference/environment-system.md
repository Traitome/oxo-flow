# 环境系统 {#environment-system}

!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://oxo-flow-docs.invalid/latest/reference/environment-system/)

环境系统管理工作流中每个规则的软件环境解析、激活和停用。

---

## 概览 {#overview}

每个规则可声明环境规格。规则 shell 命令运行前，oxo-flow：

1. 将环境规格解析为具体后端。
2. 确保环境就绪（创建、拉取等）。
3. 激活环境。
4. 运行 shell 命令。
5. 停用环境。

---

## 架构 {#architecture}

```mermaid
graph TD
    Rule["Rule (environment spec)"] --> Resolver["EnvironmentResolver"]
    Resolver --> Conda["CondaBackend"]
    Resolver --> Mamba["MambaBackend"]
    Resolver --> Pixi["PixiBackend"]
    Resolver --> Docker["DockerBackend"]
    Resolver --> Singularity["SingularityBackend"]
    Resolver --> Venv["VenvBackend"]
    Resolver --> Modules["ModulesBackend"]
    Resolver --> System["SystemBackend"]
    Resolver --> Cache["EnvironmentCache"]
    Cache --> File["Cache File (JSON)"]
```

### EnvironmentResolver {#environmentresolver}

中央协调器：

- 检测系统可用后端。
- 验证环境规格。
- 分派到相应后端。
- 通过 EnvironmentCache 跟踪环境安装状态。

```rust
let resolver = EnvironmentResolver::new();
let available = resolver.available_backends(); // e.g. ["system", "mamba", "conda", "pixi", "docker", "singularity", "venv", "modules"] — installed backends only
resolver.validate_spec(&rule.environment)?;
```

### EnvironmentCache {#environmentcache}

跟踪已成功安装的环境：

- **内存缓存**：执行期间跟踪就绪环境。
- **持久缓存**：可选保存状态到 JSON，跨运行复用。

```rust
// Create resolver with persistent cache
let resolver = EnvironmentResolver::with_cache_dir(Path::new(".oxo-flow/cache"));
```

使用 `--cache-dir` 时，每次运行后保存环境安装状态；后续运行跳过已就绪环境的安装，减少启动时间。

---

## 环境安装过程 {#environment-setup-process}

执行带环境规格的规则前：

1. **检查缓存**：环境已标记就绪则跳过安装。
2. **运行安装命令**：执行后端安装命令（如 `conda env create -f env.yaml`）。
3. **标记就绪**：缓存成功安装状态。

### 各后端安装命令 {#setup-commands-by-backend}

| 后端 | 安装命令 |
|---|---|
| Conda | `conda env create -n <env> -f <yaml_file>`（环境已存在时回退为 `conda env update -n <env> -f <yaml_file>`） |
| Mamba | `<mamba\|micromamba\|conda> env create -n <env> -f <yaml_file>`（回退 `env update`；自动检测 mamba、micromamba 或 conda） |
| Pixi | `pixi install --manifest-path <pixi.toml>`（manifest 必须存在——预先验证） |
| Docker | `docker image inspect <image> \|\| docker pull <image>`——仅在缺失时拉取；Docker Hub 404 的裸名称重试一次 quay.io/biocontainers，并重新标记为原名 |
| Singularity | 需要时拉取：URI（`docker://…`）拉取为派生 `.sif` 名；本地 `.sif` 路径直接使用 |
| Venv | `python3 -m venv <path> && . <path>/bin/activate && pip install -r <requirements>`——requirements 文件不存在时跳过 `pip install`，并警告预期路径 |
| Modules | 无（不安装；环境报告就绪前通过主机模块系统解析/验证声明模块；执行时加载） |
| System | 无（命令直接在当前 shell 运行） |

内联 conda 包列表（`conda = "bioconda::fastp=1.3.6"`，`mamba` 同理）使用 `conda create -n <env> -y -c conda-forge --override-channels <packages>` 创建，并回退为同一命令的 `install` 形式：`--override-channels` 使 `-c conda-forge` 成为唯一被查询的通道，因此只含 conda-forge 的内联规范绝不会访问 Anaconda 默认通道。YAML 路径无法传递该标志（`conda env create` 没有 `--override-channels` 选项）且总是查询默认通道，因此较新的 Anaconda conda（26.1+）在接受服务条款前可能以 `CondaToSNonInteractiveError` 拒绝执行——参见 [Conda 环境创建失败并报 Anaconda 服务条款（ToS）错误](../how-to/troubleshooting.md#conda-environment-creation-fails-with-anaconda-terms-of-service-tos-error)。

### 安装使用运营者环境（已接受风险） {#setup-runs-with-the-operators-environment-accepted-risk}

上述安装命令及其拆除、重试、验证形式，在 `oxo-flow` 进程的**完整环境**下运行。这与规则执行刻意不同：规则 shell、`pre_exec` 钩子及规则/工作流钩子在清空环境加固定白名单下运行，因此自身进程环境读不到环境秘密。环境安装保留代理、镜像和证书配置（`HTTP_PROXY`、`HTTPS_PROXY`、`NO_PROXY`、`PIP_INDEX_URL`、`PIP_TRUSTED_HOST`、`SSL_CERT_FILE`、`CONDA_*`、企业镜像），conda、pip、pixi 安装需要它们。

这是明确接受的风险，不是隔离保证。安装输入是工作流作者提供的可执行内容：固定 sdist 的构建后端（`setup.py`、`pyproject.toml`）在 `pip install` 期间运行，conda 安装运行包 post-link 脚本。代码以运营者身份和普通文件系统权限运行，因此无论环境是否清空，都能读取 `~/.aws/credentials`、`~/.docker/config.json` 或 `$HOME/.oxo-flow/ai_config.json`。真正边界是工作流信任决策：**不要在不信任工作流的机器上运行它**，尤其不能把运营者凭据交给工作流作者。同一注意事项见[工作流格式参考](workflow-format.md#environment-specification)和 [run 参考](../commands/run.md#rule-execution-environment)。

### 跳过安装 {#skipping-setup}

环境已预构建时使用 `--skip-env-setup`：

```bash
# Environments already exist on the system
oxo-flow run pipeline.oxoflow --skip-env-setup
```

设置后引擎不创建任何内容——环境缺失的规则会在 conda 内失败。因此文件型 conda 规格会预先检查 `conda env list`，并在运行前指出预期 `<name>-<hash8>` 环境：若纯 `<name>` 环境存在，可能是内容哈希后缀前从同一规格构建；可符号链接或重命名它、构建带后缀环境，或去掉 `--skip-env-setup`。

---

## 后端实现 {#backend-implementations}

### Conda {#conda}

- **检测**：检查 `$PATH` 上的 `conda`。
- **解析**：解析 YAML 环境文件。
- **命名**：文件型规格解析为 `<name>-<hash8>`，`<name>` 来自 YAML `name:`（回退文件 stem），`<hash8>` 是规格 SHA-256 前 4 字节的 8 位十六进制。两个工作流同名但 YAML 不同会构建不同环境，不静默共享。内容相同则名称相同，相同规格去重。预创建须使用精确名称（`conda env create -n <name>-<hash8> -f envs/spec.yaml`）；`--skip-env-setup` 检测缺失时引擎打印预期名。
- **激活**：`conda run --no-capture-output -n <env_name> bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; <command>'`——`--no-capture-output`（conda ≥ 4.13）保持 stdout/stderr 实时，`PATH` 前缀使规则优先看到环境工具。
- **缓存**：环境创建一次，共享同一 YAML 的规则复用。
- **空依赖集**：文件型 YAML 的 `dependencies:` 为空（或缺失）在验证时拒绝——`env check` 和运行后端预检在任何 solve 前指出文件。否则 `conda env create` 完整 solve 后退出 0，却留下无 `bin/` 的 prefix，验证失败看似创建中断。至少添加一个包或移除环境声明。Mamba 格式和检查相同。

内联包列表（`conda = "bioconda::fastp=1.3.6"`）跳过 YAML 路径，使用 `conda create -n <env> -y -c conda-forge --override-channels <packages>`，因此绝不访问 Anaconda 默认通道（issue #1890）；YAML 路径总是会访问，其服务条款拒绝会被 `env_setup_hint` 归类为可操作的提示。

### Mamba {#mamba}

- **检测**：依次检查 `mamba`、`micromamba`，回退 `$PATH` 上的 `conda`。
- **解析**：解析 YAML（与 conda 同格式）。
- **激活**：`<mamba|micromamba|conda> run -n <env_name> bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; <command>'`——混合主机上 `PATH` 前缀使规则优先看到环境工具。检测到 `conda` 回退时加 `--no-capture-output`；原生 mamba/micromamba 拒绝该标志，因此仅 conda 添加。
- **缓存**：环境创建一次，共享同一 YAML 的规则复用。
- **用法**：规则中设置 `environment.mamba = "envs/qc.yaml"`。YAML 格式同 conda，但用 mamba/micromamba 更快求解。

### Pixi {#pixi}

- **检测**：检查 `$PATH` 上的 `pixi`。
- **解析**：解析规则指定的 `pixi.toml` manifest。
- **激活**：`pixi run --manifest-path <pixi.toml> bash -c '<command>'`——**整条**规则命令进入环境。`pixi run` 是子进程环境（类似 docker），不是修改 PATH（类似 modules/venv）：裸前缀封装会让 shell 操作符（`&&`、`|`）和执行器前置 `mkdir -p` 逃到主机 PATH（在 SLURM 集群实测发现）。规格是 **manifest 路径**，不是环境名（`-e` 只在当前目录查找可发现 manifest）。
- **锁文件**：Pixi 原生锁文件确保可复现解析，并属于环境身份：缓存键为 manifest 规格**加 manifest 及兄弟 `pixi.lock` 的内容哈希**（`pixi:<path>:<hash8>:<hash8>`），任一原地编辑（如提交可复现 pin）都会使缓存失效，下次运行重建。规则指纹携带相同摘要，引用该规格的已完成规则也失效（见 [run——配置变更与精确失效](../commands/run.md#config-changes-and-precise-invalidation)）。
- **站点特性（实测）**：手写 manifest 必须声明 `platforms`（如 `platforms = ["linux-64"]`）——现代 pixi 拒绝无平台工作区；批处理作业从清洁环境启动，`pixi` 须在其 `$PATH` 上。

### Docker {#docker}

- **检测**：检查 `$PATH` 上的 `docker`，选择/预检期间探测守护进程（`docker info`）——守护进程不可达的 CLI 视为不可用，因此采用显式回退（如 `system`），而非安装时失败。
- **解析**：解析镜像引用（registry/image:tag）。
- **执行**：封装为 `docker run --rm --user $(id -u):$(id -g) -v <workdir>:<workdir> -w <workdir> <image> sh -c '<bash shim>' sh '<command>'`；规则引用但位于工作目录外的绝对主机路径添加额外**只读**绑定（`-v /data/ref:/data/ref:ro`）。
- **拉取策略**：本地无镜像时首次使用拉取。

### Singularity / Apptainer {#singularity-apptainer}

- **检测**：优先 `apptainer`，否则 `singularity`，按 `$PATH` 顺序。
- **解析**：解析镜像引用（`docker://`、`.sif` 文件或 library URI）。
- **执行**：`<apptainer|singularity> exec --bind <workdir>:<workdir> <image> sh -c '<bash shim>' sh '<command>'`。
- **绑定**：工作目录以**绝对路径**绑定（`--bind` 拒绝相对源），规则引用的主机路径另加只读绑定。
- **集群解析（SLURM、PBS、SGE、LSF）**：集群路径在写任何作业脚本前于**提交主机**将拉取 URI 解析为本地 SIF——镜像感知拉取（`OXO_REGISTRY_MIRRORS`，同本地拉取重写）到 `<env-cache>/<derived>.sif`、接受已暂存 SIF，或用 `[cluster.singularity_sifs]` URI→绝对路径映射服务隔离站点——并将本地 SIF 路径写入脚本，使计算节点无需 registry。拉取 SIF 带 `.source.json` 旁车（声明 URI、大小、SHA-256），缓存命中时每个唯一 SIF/规格每次提交验证一次；无记录的预暂存 SIF 接受，来源/摘要不匹配 fail-closed。一次提交中不同声明 URI 解析到同一 SIF 路径（含映射路径与缓存派生路径）fail-closed；映射目标由操作员显式指定，不做来源记录验证。缓存目录和映射 SIF 路径须位于计算节点共享文件系统；`--skip-env-setup` 禁用提交主机拉取。本地 SIF 路径提交时检查存在；解析失败在提交前中止。Kubernetes 渲染 pod 镜像（#1388）；云批后端不变。见[集群运行](../how-to/run-on-cluster.md#environment-wrapping)。

!!! note "容器 `<bash shim>`"
    两个容器后端都将规则命令交给镜像 shell：
    `sh -c 'if command -v bash >/dev/null 2>&1; then exec bash -c "$1"; else
    exec sh -c "$1"; fi' sh '<command>'`。镜像入口 shell 先运行，常为无法执行多行或 `pipefail` 脚本的最小 `sh`；镜像带 bash 时 shim 重新 exec bash，否则回退 `sh`。

### Python venv {#python-venv}

- **检测**：检查 `$PATH` 上的 `python3`（可导入 `ensurepip`/`venv`）。
- **解析**：`environment.venv` 指定要创建/复用的 **venv 目录**（如 `.venv`）；`environment.venv_requirements` 指定 requirements 文件（默认 `requirements.txt`，与其他文件型规格一样相对工作流目录解析）。在 `venv` 本身声明 requirements 路径会失败——后端会在该路径创建目录。
- **激活**：按需创建 venv，命令前激活。requirements 不存在时仍创建/复用 venv，但**跳过 `pip install`**，日志警告预期路径——在已有环境声明 venv 不会因 pip “Could not open requirements file” 失败。显式 `venv_requirements` 指向缺失文件行为相同。
- **缓存**：venv 缓存键为声明规格**加 requirements 内容哈希**（`venv:<path>:<hash8>`），原地编辑 `requirements.txt` 使缓存失效，下次运行重建。文件缺失或不可读（含默认 `requirements.txt` 不存在）降级为 `venv:<path>`；文件随后出现会改变键，下次运行执行此前跳过的安装。

### HPC Modules {#hpc-modules}

- **检测**：按序 source 所有匹配的模块初始化脚本——默认链 `/etc/profile.d/modules.sh`、`/etc/profile.d/lmod.sh`、`/etc/profile.d/z00_lmod.sh`（Lmod 最后，两系统并存时优先），无 `module` 命令时再试 `$MODULESHOME/init/bash` 和常见 `/usr/share/modules`、`/usr/share/Modules`、`/opt/Modules/default` bash 初始化脚本；`OXO_FLOW_MODULE_INIT_PATHS` 覆盖列表（相对条目相对引擎 cwd），空值禁用 source。优先 `command -v module`（source 函数或 PATH 可执行文件），再绝对路径的 `$LMOD_CMD`（相对值会被忽略并回退），再 `modulecmd`（shell 优先或直接调用；shell 优先探测的退出状态和版本形状选择模式）。要求版本形状响应（`Modules Release`、`VERSION=`、Lmod/Lua 或版本关键词配数字如 `Modules 5.0`；裸数字拒绝），拒绝 `error`、`failed`、`cannot`、`invalid`、`broken` 等裸错误词；`modulecmd bash --version` 的非版本错误体转为直接调用，而非版本输出。旧 Environment Modules 3.x 的 `module --version` 虽退出 1 但打印有效 `VERSION=...`，可接受。找到但损坏的 wrapper 与未安装诊断区分。
- **解析**：解析 `environment.modules` 模块列表（逗号/空白分隔；名称限 `[A-Za-z0-9._/-]`，不得以 `-` 开头）。
- **验证**：`env check` 和运行预检/bootstrap 在规则 shell 环境策略下运行——`env_clear` 加 `PATH`/`HOME`/`LANG`/`LC_*`、`OXO_FLOW_ENV_PASSTHROUGH` 和规则 `envvars`——因此环境 `MODULEPATH` 仅在透传或声明时读取。引擎注入变量（`TMPDIR`/`TMP`/`TEMP`、GPU 固定、敏感引用）不属于探测环境。模块在一个 shell 中按声明顺序加载，后续模块可见先前加载。检查退出状态和捕获 stdout/stderr 的已知失败诊断——旧 Environment Modules/安静 Lmod wrapper 可能退出 0 却打印 `Unable to locate a modulefile ...`、`ERROR:150` 冲突、`ERROR:102` Tcl 失败、前置依赖、模块系统损坏或规范 wrapper 诊断（`command not found`、`not found`、`no such`、`bad shell`、`bad option`、`not loaded`、`missing`、`unavailable`）。退出 0 时仅显式/错误形状特征失败；良性 banner（`Loaded gcc/11.2 (requires glibc/2.28)`、无失败上下文的成功标记 `depends on glibc/2.28`、`no error`、`conflict resolved`/`conflicts have been resolved`、`fail-safe`、两侧零计数 `0 errors`/`errors: 0`、`0 failures`/`failures: 0`）通过；裸 `conflicts with`/`depends on` 诊断失败。不可解析模块 fail-closed，并在环境标记就绪前指出原因。探测按规则环境 + 初始化选择 + 模块列表缓存，默认超时 30 秒（`OXO_FLOW_MODULE_PROBE_TIMEOUT_SECS`，上限 86400 秒；异步调用走 blocking pool）。dry-run 和全局 `env list`/`env check` 可用性探测也走 blocking pool。引用构建环境每次构建验证模块，包括热环境缓存命中。`validate` 和静态规格检查保持离线、主机无关。
- **激活**：source 同一初始化链，命令前 `module load <modules>`；优先 PATH 上或初始化脚本定义的 `module`。无初始化脚本时从绝对 `$LMOD_CMD` 或 `modulecmd` 合成 `module`；命令为 `module load <modules> && <command>`。无模块命令时清晰报错。
- **用法**：规则设置 `environment.modules = ["gcc/11.2", "cuda/11.7"]`。仅单独声明 `environment.modules` 时使用；与其他后端组合会大声失败，不静默丢弃模块加载。站点变量如 `MODULEPATH` 声明在 `rules.envvars`（或经 `OXO_FLOW_ENV_PASSTHROUGH` 重新准入环境变量），使验证器和规则 shell 都能看到。相对 `OXO_FLOW_MODULE_INIT_PATHS` 相对引擎 cwd；`$LMOD_CMD` 须绝对路径，因为规则 shell 从规则工作目录使用。Web Landlock 沙箱下用 `OXO_FLOW_SANDBOX_READ_PATHS` 授予自定义初始化脚本目录。
- **站点特性（实测）**：封装在规则 shell 内修改 `$PATH`，用户级工具管理器（如 `~/.pixi/bin`、`~/.local/bin`、conda base）的同名二进制会**遮蔽**模块版本——诊断时用 `command -v <tool>`。初始化回退链覆盖 `/usr/share/modules` 和 `/usr/share/Modules` 下的 Environment Modules 及 Lmod 脚本。

### System {#system}

- **检测**：始终可用。
- **解析**：无需环境规格。
- **激活**：无操作——命令直接在当前 shell 环境运行。
- **用法**：无 `environment` 字段规则的默认后端。

---

## 环境身份与工作流锁 {#environment-identity-and-the-workflow-lock}

每次运行在检查点记录每规则**环境身份**（`env_lock_identity`），由工作流锁使用的同一解析器完全离线计算——归因于解析器在本机按工作流 `prefer` 顺序、操作员偏好（`OXO_FLOW_ENV_PREFER` > `[cluster] environment_prefer`）和主机能力实际选择的后端，因此切换后端（含能力回退）也会改变身份。规则 `envvars` 参与选择（如规则 `PATH` 或 `MODULEPATH` 可决定 `modules`/`system` 回退），改变它们可能改变身份。`run --locked` 将本机当前选择与固定身份比较，若主机会执行不同于锁的后端则 fail-closed：

- **容器**（`docker`/`singularity`）：本地运行时可报告则记录解析镜像摘要（`repo@sha256:…`），否则显式哨兵 `unresolved`——绝不伪造摘要，也不拉取。离线解析器目前仅查询 Docker（`docker image inspect`）；Singularity/Apptainer 记录为 `<backend>|unresolved`，因为未实现离线镜像检查。需要该证据时在规格中按摘要固定镜像：字面规格仍属工作流内容，即使每规则身份保持 `unresolved`。
- **环境后端**（`pixi`/`conda`/`mamba`/`venv`）：对解析后的环境规格文件（manifest、环境 YAML、存在的兄弟 `pixi.lock`）计算键排序 SHA-256 **锁哈希**。文件集排序，跨主机稳定。
- **`system`**（或无锁able环境内容的规则）：显式哨兵 `unavailable`。空指纹的恒定哈希会被误读为相等证据。

`oxo-flow lock` 将该映射与每规则声明的软件（镜像 tag、环境文件路径和内容摘要、模块列表）存入 `oxo-flow.lock`。`lock --check` 和 `run --locked` 比较当前身份与固定身份：

- `unresolved` 绝不相等——包括与自身（`LOCK-006`）。在有意固定镜像本地可用处生成锁。
- `unavailable` 仅与 `unavailable` 相等。
- 规格文件、模块列表或镜像摘要变化为 `LOCK-004`。

文档格式和漂移码见 [`lock`](../commands/lock.md)，强制执行见 [run——工作流锁](../commands/run.md#workflow-lock-locked)。

**运行时包证明不在范围内。** 上述身份记录声明/锁定环境，不是每规则已安装包清单。完整 `conda list`/`pip freeze` 探测会重复锁定后端的规格和镜像摘要证据；需要更强证据的 `system` 和 `modules` 用户应使用锁定环境或摘要固定容器。见[可复现性级别](https://github.com/Traitome/oxo-flow/blob/main/REPRODUCIBILITY.md#reproducibility-levels)。

## 解析顺序 {#resolver-order}

规则解析为恰好**一个**后端（issue #1605）。

- **单声明后端**无 `prefer` 是默认且最严格形式：直接选择，不回退其他后端；在 `prefer` 加 `system` 是主机 shell 回退的显式 opt-in。
- **多声明后端**要求显式 `prefer = [...]` 顺序，如 `environment = { pixi = "envs/pixi.toml", conda = "envs/tools.yaml", prefer = ["pixi", "conda"] }`。候选按 `prefer` 尝试，首个可用者胜出；本地运行在 execution host 探测，集群脚本使用提交主机解析视图（不探测计算节点能力）。多后端无 `prefer` 是验证错误 `E026`（也是 `run`/`dry-run`/`cluster submit` 和锁路径计划期门禁），绝不按源码顺序静默解析。
- **无声明后端**表示 `system`（主机 shell）。`system` 也可作为作者显式回退出现在 `prefer`，且始终可用。
- **操作员覆盖：** `OXO_FLOW_ENV_PREFER`（逗号分隔）优先于 `[cluster] environment_prefer`。覆盖替换作者 `prefer`，将资格限制为其中命名的声明后端（列出时加 `system`）。若排除所有声明后端，选择 fail-closed 并给出可操作诊断。

静态规格检查（conda/mamba YAML 存在且 `dependencies:` 非空、pixi manifest 存在）仅适用于实际竞争选择的候选（issue #1649）：解析顺序下首个主机可用候选，或均不可用时的每个合格候选。选中候选规格缺失/无效则 fail-closed；未用回退的规格绝不使 `run`、`env check`、`validate` 或 `dry-run` 失败（后两者预检共享选择逻辑）。

`modules` 与其他后端并存是硬错误而非静默丢弃——容器无模块系统，`module load` 只会丢失。因此 `modules` 仅单独声明时选择。

---

## 环境规格 {#environment-specification}

`EnvironmentSpec` struct 声明规则后端：

```rust
pub struct EnvironmentSpec {
    pub conda: Option<String>,
    pub mamba: Option<String>,
    pub pixi: Option<String>,
    pub docker: Option<String>,
    pub singularity: Option<String>,
    pub venv: Option<String>,
    pub modules: Vec<String>,
    pub conda_prefix: Option<String>,
    pub mamba_prefix: Option<String>,
    pub venv_requirements: Option<String>,
    /// GPU passthrough for docker — `--gpus <value>` (e.g. `"all"`);
    /// rejected at validate time unless a docker image is set.
    pub gpus: Option<String>,
    /// Explicit backend priority order when several backends are declared
    /// (issue #1605); entries are backend names in try order.
    pub prefer: Vec<String>,
}
```

TOML：

```toml
# One backend per rule by default — uncomment the one you need:
environment = { conda = "envs/tools.yaml" }
# environment = { docker = "biocontainers/bwa:0.7.17" }
# environment = { venv = ".venv/", venv_requirements = "envs/dev-requirements.txt" }
# environment = { modules = ["gcc/11.2", "cuda/11.7"] }

# Several backends require an explicit priority order (first usable wins):
# environment = { pixi = "envs/pixi.toml", conda = "envs/tools.yaml", prefer = ["pixi", "conda"] }
```

多后端无 `prefer` 验证失败（`E026`）。`system` 不通过字段声明；无环境规格或显式作为 `prefer` 条目时使用。

---

## 默认环境 {#default-environments}

在 `[defaults]` 设置：

```toml
[defaults]
environment = { conda = "envs/base.yaml" }
```

无显式 `environment` 的规则继承默认；显式 `environment` 完全覆盖默认。

---

## 验证 {#validation}

```bash
# Check that all backends are available
oxo-flow env list

# Validate all environments in a workflow
oxo-flow env check pipeline.oxoflow
```

`env check` 对每规则环境调用解析器 `validate_spec`（相对文件规格 `conda`/`mamba`/`pixi`/`venv_requirements` 先相对工作流目录解析），验证**当前系统后端可用性**（如 conda/pixi/docker/singularity 二进制存在且可运行；pixi 规格须指向 `pixi.toml` manifest）。不重新检查规格文件或镜像引用语法——`validate` 和 `lint` 覆盖声明级检查。`env check` 是**静态检查**：不会创建、求解或安装环境；环境创建（求解器解析、包下载以及 Anaconda 服务条款接受）只在运行期由首次 `run` 验证，文本输出和 `--json` 文档都会携带说明这一点的 `note`。

`oxo-flow env list pipeline.oxoflow` 应用共享 E026 配置门禁（多后端歧义、无效 `prefer`、modules 冲突、规则和 `[[references]]` 环境的操作员偏好排除），对不可运行规格 fail-closed，而非报告选中后端。

## 共享环境仓库（可选） {#shared-environment-store-opt-in}

默认每工作流**自包含**：pixi 和 venv 环境物化在工作流树内（manifest 旁 `.pixi`、venv 目录），与其他产物一样。将 `OXO_FLOW_ENV_STORE` 设为非空路径即**激活**共享仓库（位置即激活）：环境按内容键在仓库根下物化一次，树内位置变为符号链接，因此 `pixi run --manifest-path` 和 `source .venv/bin/activate` 不变。变量按进程生效——多用户服务端每个 opt-in 用户各有仓库，除非操作员刻意让所有人共享路径。维护用 `oxo-flow env gc`（检查点引用 + 年龄门控，先 `--dry-run`）；下次运行检测断链，分离悬空树内符号链接并自动重建。内容键变化（编辑 `requirements.txt` 或 `pixi.toml`）获得新仓库条目：下次运行分离陈旧树内链接，在树内构建新环境，再按新键归位。旧仓库目录保留给其他工作流和 `env gc`。仓库刻意仅覆盖 **pixi 和 venv**：conda/mamba 基于名称的环境已在共享中央 prefix，conda prefix 环境不可重定位（环境内烘焙绝对路径），容器镜像拉入各自 registry，HPC 模块由集群提供——均不受内容键仓库益。详情见 [`env` 命令](../commands/env.md#env-gc)。

---

## conda 家族共享生命周期（创建 → 使用 → 退役） {#shared-conda-family-lifecycle-create-use-decommission}

conda 和 mamba 是**一个生命周期实现**，不是两份复制：规则生命周期每条命令均由 `crates/oxo-flow-core/src/environment.rs` 的单一 `conda_family_*` builder 家族生成（`conda_family_target`、`conda_family_setup`、`conda_family_verify`、`conda_family_wrap`、`conda_family_teardown`、`conda_family_cache_key`）。两个刻意例外：独立 `oxo-flow env create` bootstrap（`commands/infra.rs`）在规则生命周期外创建用户命名环境（名称是文档契约），生成的容器 Dockerfile 发出自己的 `conda env create` 行（`container.rs`），但共享名称推导。`CondaBackend` 和 `MambaBackend` 仅贡献二进制 token（加文档记载的 conda-only `--no-capture-output` wrap 标志）；`EnvironmentResolver` 是执行器对所有后端的唯一分派点。

引擎驱动的生命周期：

1. **create**——`EnvironmentResolver::setup_command`：conda/mamba 共享 `create || update` builder，pixi 为 `pixi install --manifest-path`；执行器在工作目录经 `sh -c` 运行。
2. **verify**——仅 conda/mamba：共享 `run … test -d "$CONDA_PREFIX/bin"` 探测。失败时通过共享 teardown builder 拆除环境，并重试同一 create 命令一次。
3. **use**——`EnvironmentResolver::wrap_command` 封装规则：共享 `conda run … bash -c 'export PATH="$CONDA_PREFIX/bin:$PATH"; …'` 或 `pixi run --manifest-path … bash -c …`。
4. **decommission**——conda/mamba 通过共享 `env remove -n <name> -y` teardown 移除；pixi（和 venv）由仓库管理，生命周期终点为 `oxo-flow env gc`（检查点引用 + 年龄门控；见[共享环境仓库](#shared-environment-store-opt-in)）。

仓库不管理 conda/mamba，因此 `env gc` 不是其退役路径——生命周期结束于共享 teardown builder。

`batch -e "conda: <spec>"` 复用同一 wrap builder，条目运行在与 `oxo-flow run` 规则相同的环境中——文件型规格包括 `<yaml name|stem>-<hash8>` 名称。

### 证据：跨后端生命周期测试 {#evidence-cross-backend-lifecycle-test}

`crates/oxo-flow-cli/tests/conda_family_lifecycle.rs` 在临时 `PATH` 上用假 `conda`/`mamba`/`pixi` 可执行文件启动真实 CLI——无网络、无真实工具链。每个假工具记录 argv 并物化解析器检查的 prefix/marker，闭合生产代码的 generate → execute → verify → use。测试：

- `conda_lifecycle_create_use_teardown_and_reuse_share_one_path`
- `mamba_lifecycle_create_use_teardown_and_reuse_share_one_path`
- `conda_and_mamba_execute_one_shared_command_shape`——两者 create/verify argv 除二进制 token 外相同，wrap argv 除 conda-only `--no-capture-output` 外相同。
- `pixi_lifecycle_create_use_store_rehome_and_env_gc`——创建 → 使用 → 仓库归位 → `env gc`（检查点引用时保留，无引用且超过 `--min-age-days` 删除）→ 文档化断链重建。
- `batch_conda_environment_wraps_with_the_engine_created_env`——issue #1155 修复的 `batch -e "conda: …"` 分叉回归测试。

进程内 builder 等价测试 `environment::tests::conda_and_mamba_share_one_lifecycle_command_builder`（`cargo test -p oxo-flow-core`）在命令字符串层固定同一性质，并确认解析器原样发出后端命令。

证据证明：命令构建是同一共享路径（除文档记载的每二进制标志），创建 → 使用 → teardown/gc 经生产解析器、执行器、环境仓库和 `env gc` 端到端执行。证据**不**证明：真实 conda/pixi 求解器或网络行为、超出模拟契约的真实工具链 CLI 兼容性、容器/模块后端、集群执行路径，或 conda/mamba 的 `env gc`（它们不由仓库管理）。

---

## 敏感值可恢复性契约 {#sensitive-value-recoverability-contract}

路由敏感值（`{config.<key>}`，其值位于运行敏感集——见 `[config]` 敏感键机制）的规则，绝不把值放入调度器、同租户或后续进程可读回的产物。引擎将值物化一次到规则私有作业目录的 `0o600` 环境文件 `secrets.env`，作业 shell 在 `env -i` wrapper 内 source。其他内容只携带**引用**名（`OXO_FLOW_SENSITIVE_0`）。

保证无值（每项由整棵运行树逐字节读取测试断言）：

- 调度器可见作业脚本及每 array 命令文件——值替换为 `${OXO_FLOW_SENSITIVE_0}`、环境文件路径和 `env -i` wrapper。
- 模拟调度器状态目录（调度器自己的脚本副本）。
- `status.json`、`events.jsonl` 和所有其他运行目录产物。
- 容器 wrapper 命令（docker/singularity）：引用**按名称**转发（`-e OXO_FLOW_SENSITIVE_0`，singularity 另加 `APPTAINERENV_`/`SINGULARITYENV_` 别名），绝不按值。
- 云 dispatch 请求体（k8s/aws/gcp）：作业只见路由的 `OXO_FLOW_SENSITIVE_<n>` 引用，操作员侧映射到 secret store（`OXO_FLOW_SECRET_REFS`）。

驱动观察到作业终止即删除环境文件；启动/退出兜底清扫被杀前任遗留文件——因此**重启**（resume）不留下可恢复值，**取消**（interrupt）退出时清扫。两路径均由整树测试覆盖。

**Docker 绑定挂载注意事项。** 字面 Docker bind mount 的*源路径*含值时，无法在不让容器运行时看到该路径的情况下表达——运行时必须接收展开源以挂载。这是字面绑定的刻意文档化限制，不是路由机制泄漏；敏感值支持路径为引用路由（环境文件 + `env -i`）。敏感数据优先经路由引用传递，不经 bind mount 源路径。

真实调度器和云后端端到端活动单独跟踪；上述渲染器和运行树保证在 `crates/oxo-flow-core/src/backend/` 经单元和集成验证。

---

## 另见 {#see-also}

- [环境管理教程](../tutorials/environment-management.md)——入门
- [使用环境 how-to](../how-to/use-environments.md)——实用配方
- [`env` 命令](../commands/env.md)——CLI 参考
- [`run` 命令](../commands/run.md)——`--skip-env-setup` 和 `--cache-dir`
- [共享环境仓库（可选）](#shared-environment-store-opt-in)——`OXO_FLOW_ENV_STORE` 语义与 GC
- [中国网络镜像](china-mirrors.md)——conda/bioconda、PyPI、Rust、Docker 镜像实测可达性（含可重跑探测脚本）。
