# 中国网络镜像源 {#china-network-mirrors}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/china-mirrors/)

中国大陆网络用户依赖的软件包和镜像仓库可达性发现：conda/bioconda 通道、PyPI、Rust 工具链索引和 Docker 镜像仓库。

这些结果是**快照，不是契约**——镜像策略可能在数小时内变化（见下方 TUNA 行：同一天两次探测一次 302 委派，下一次 403）。编写镜像配置前，请在目标机器重新运行探测脚本：

```bash
bash scripts/mirror-probe.sh
```

## 快照（2026-08-14，开发机器） {#snapshot-2026-08-14-dev-machine}

方法：两轮 `curl` 检查（状态 + 延迟；跟随重定向）。Docker 端点使用 `/v2/` challenge——**401 = 可达**（需要认证），`000` = 不可达，`403` = 被阻止。

| 端点 | 上午探测 | 下午探测 | 判定 |
|---|---|---|---|
| USTC bioconda | 200 | 200 | ✅ 可用 |
| TUNA bioconda | 302 → 委派至 `cmcc.mirrors.ustc.edu.cn` | 403 | ⚠️ 今日不稳定 |
| Aliyun bioconda | 403 | 403 | ❌ 此出口被地域封锁 |
| Tencent bioconda | 404（通道根目录） | 404 | ❌ 路径已停止 |
| USTC conda-forge | 200 | 200 | ✅ 可用（冷启动慢） |
| TUNA conda-forge | 302 → 委派至 USTC | 403 | ⚠️ 今日不稳定 |
| TUNA PyPI | 200 | 403 | ⚠️ 今日不稳定 |
| USTC PyPI | 301 → `/pypi/simple/` 200 | 301 → 200 | ✅ 可用 |
| Aliyun PyPI | 403 | 403 | ❌ 此出口被地域封锁 |
| rsproxy.cn | 200 | 200 | ✅ 可用（稀疏索引已验证） |
| crates.io | 403 | 403 | ❌ Cloudflare 阻止此出口——需要 rsproxy |
| USTC / TUNA / Tencent docker mirrors | unreachable | unreachable | ❌ 三者均已停止 |
| `docker.1ms.run` | 401 challenge | 401 challenge | ✅ 唯一发现的可用镜像源 |
| docker hub（对照） | 401 challenge | 401 challenge | ✅ 直连可达 |

## 推荐技术栈（针对此环境） {#recommended-stack-for-this-environment}

- **conda / bioconda / conda-forge**（包括 pixi `[mirrors]`）：**USTC**（`https://mirrors.ustc.edu.cn/anaconda/cloud/{bioconda,conda-forge}`）——TUNA 可用时也委派至 USTC。
- **PyPI**（包括 pixi `[pypi-config]`）：可达时用 **TUNA**，否则用 **USTC**（`https://mirrors.ustc.edu.cn/pypi/simple/`）。
- **Rust 工具链 / crates**：**rsproxy.cn**（此出口无法访问 crates.io；稀疏索引必须指向 rsproxy）。
- **Docker**：`https://docker.1ms.run`——三个大学镜像源均已停止；不要复制引用它们的旧教程。

## 容器镜像仓库镜像（`OXO_REGISTRY_MIRRORS`） {#container-registry-mirrors-oxo_registry_mirrors}

工作流容器镜像引用上游仓库（`docker://uhrigs/arriba:2.4.0`、`ghcr.io/…`、`quay.io/…`）——这保持工作流文件可移植。在无法访问这些仓库的网络上，将它们映射到本地镜像端点，**无需修改工作流文件**：

```bash
export OXO_REGISTRY_MIRRORS="docker.io=mirror.example.com;registry-1.docker.io=mirror.example.com;ghcr.io=mirror-ghcr.example.com;quay.io=mirror-quay.example.com"
```

- 分号分隔的 `host=mirror` 对；主机匹配不区分大小写且忽略端口——匹配前去除仓库端口。不含点或冒号的第一路径段（例如 `localhost:5000/…` → `localhost`，或 `uhrigs/arriba`）是 docker.io *命名空间*：它遵循 **`docker.io`** 映射并保留完整路径，因此使用 `docker.io=mirror.example.com` 可重写此类规范——`localhost=…` 键绝不匹配任何内容。
- 适用于 singularity/apptainer 后端（拉取目标和 `exec` URI）、带仓库限定的 docker 规范，以及 **Kubernetes 后端任务清单**。在 Kubernetes 上，可渲染容器环境成为 Pod 自身镜像：渲染清单 `image:` 字段时发生重写，同时适用于 `docker = "<spec>"` 环境和 `singularity = "docker://<spec>"` 环境（Pod 拉取的是底层镜像）。`ubuntu:22.04` 等裸库名称直接通过——请为它们配置容器运行时自身的 `registry-mirrors`。Docker 后端的裸名称仍通过守护进程自身 `registry-mirrors` 解析。
- **重写发生时机**：仅在构建执行产物时（拉取/存在命令、`exec` URI 或 Job 清单 `image:` 字段）。工作流文件、环境缓存键、环境身份 / `env_lock_identity` 或 Job 的 `oxoflow.io/environment-image` 注解均不重写——它们保留原始规范，因此无论是否经过镜像源，镜像身份始终唯一。因此更改 `OXO_REGISTRY_MIRRORS` 只改变下次拉取来源，绝不改变运行声称执行的内容。
- 派生的本地 SIF 名称（最后路径段，`:` → `_`）和环境缓存键也保留**原始**规范。不要重写派生 SIF 名称：镜像源主机会派生出与先前 `singularity pull` 所产文件不同的名称，存在性门禁永远无法匹配，每条规则都会重新拉取镜像。
- 这是机器本地传输配置——镜像主机绝不应出现在提交的工作流文件中。

```yaml
# .oxoflow rule fragment — unchanged on mirrored boxes
[[rules]]
name = "arriba_fusion"
environment = { singularity = "docker://uhrigs/arriba:2.4.0" }
shell = "arriba ..."
```

## 注意事项 {#caveats}

- 探测从开发机器运行，其 DNS 解析到 `198.18.0.0/16` 范围（RFC 2544）——流量通过 fake-ip 模式的 TUN 风格代理出口。因此结果反映*此环境*中的真实可用性，而非裸运营商出口；地域受限镜像源（Aliyun）在此报告 403 并不能证明它从大陆 IP 无法访问。
- 单机、单日快照：延迟和可用性会漂移。
