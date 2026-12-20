# 云存储 {#cloud-storage}





!!! info "中文翻译说明"
    本页由 coding agent 直接依据英文原文逐页翻译；命令、代码、路径和诊断标识符保持不变。如语义存在疑问，请以英文原文为准；欢迎提交术语或译文修正。

    [阅读英文原文](https://traitome.github.io/oxo-flow/latest/reference/cloud-storage/)

oxo-flow 通过可插拔存储后端系统透明解析 `s3://`、`gs://` 和 `az://` URI，支持从云对象存储读写工作流输入和输出。

## 概述 {#overview}

工作流可使用标准 URI 方案引用远程文件：

```toml
[[rules]]
name = "fetch_data"
input = ["s3://my-bucket/raw/{sample}.fastq.gz"]
output = ["local/{sample}.fastq.gz"]
shell = "cp {input[0]} {output[0]}"
```

流水线引擎遇到 `s3://`、`gs://` 或 `az://` URI 时，会检测远程方案，在规则运行前将文件暂存到工作目录；规则成功后，将远程 URI 输出上传回存储桶（见[远程暂存与上传](#remote-staging-and-upload)）。存储模块也可作为库 API 使用：调用者可通过 [`StorageBackend`](#storage-backend-api) trait 以编程方式解析 URI 并读取、写入、暂存或上传对象。

### 前置条件 {#prerequisites}

所有云后端均为特性门控，默认**不包含**。请在构建时启用——特性位于 `oxo-flow-cli` crate（工作区根包未定义任何特性，因此 `--features` 必须与 `-p oxo-flow-cli` 组合）：

```bash
cargo build --release -p oxo-flow-cli --features "s3-storage,gcs-storage,azure-storage"
```

## AWS S3 {#aws-s3}

S3 后端使用官方 `aws-sdk-s3` Rust SDK。凭据**仅从环境变量**解析——不咨询 SDK 更广泛的链（共享凭据文件、Web 身份令牌、实例元数据）。

### 大对象与超时 {#large-objects-and-timeouts}

- **超过 5 GiB 使用分段上传**——S3 单次 `PutObject` 上限为 5 GiB，因此 `upload` 会对更大文件自动切换为分段上传：默认每部分 64 MiB，必要时部分大小翻倍（最高为每部分 5 GiB），以遵守 S3 的 10,000 部分上限（约 48.8 TiB，硬对象上限）。各部分通过范围读取从磁盘流式传输——绝不将整个文件缓冲在内存——失败传输会在服务端中止，避免残留部分计费。
- **超时**——客户端使用 30 秒连接超时和每次尝试 30 分钟超时（与 GCS 后端一致），因此数 GiB 慢速传输不会被 SDK 默认值中途终止。
- **错误携带上下文**——失败通过 `DisplayErrorContext` 呈现（服务消息 + 请求 ID，而非裸 "service error" 行），404 通过类型化错误检测（`HeadObjectError::is_not_found`），绝不字符串匹配。

测试本地 S3 兼容服务时，设置 `AWS_ENDPOINT_URL` 指向它。注意 MinIO 社区服务器已不再分发（上游已归档二进制/镜像）；任何 S3 兼容端点均可——例如 [RustFS](https://rustfs.com)，本项目自身 E2E 套件已针对它验证：

```bash
# RustFS example (same defaults as MinIO: minioadmin/minioadmin)
rustfs server --address :9000
export AWS_ENDPOINT_URL=http://localhost:9000
export AWS_ACCESS_KEY_ID=minioadmin
export AWS_SECRET_ACCESS_KEY=minioadmin
```

### 示例工作流 {#example-workflow}

```toml
[workflow]
name = "s3-example"
version = "1.0.0"

[[rules]]
name = "align"
input = ["s3://genomics-bucket/raw/{sample}.fastq.gz"]
output = ["s3://genomics-bucket/aligned/{sample}.bam"]
shell = "bwa mem reference.fa {input[0]} | samtools sort -o {output[0]}"

[rules.resources]
threads = 8
```

## Google Cloud Storage {#google-cloud-storage}

GCS 后端使用 GCS XML API 和 HMAC-SHA1 认证。HMAC 密钥可在 GCP 控制台 **Cloud Storage → Settings → Interoperability** 下创建。

### 凭据设置 {#credential-setup}

设置以下环境变量：

```bash
export GCS_ACCESS_KEY="GOOG1ABCDEF..."
export GCS_SECRET_KEY="your-secret-key"
```

为兼容使用 S3 风格凭据的工具，也接受 `STORAGE_ACCESS_KEY` 和 `STORAGE_SECRET_KEY`。

### 示例工作流 {#example-workflow_1}

```toml
[workflow]
name = "gcs-example"
version = "1.0.0"

[[rules]]
name = "qc"
input = ["gs://my-bucket/raw/{sample}.fastq.gz"]
output = ["gs://my-bucket/qc/{sample}_report.html"]
shell = "fastqc {input[0]} -o {output[0]}"

[rules.resources]
threads = 2
```

## Azure Blob Storage {#azure-blob-storage}

Azure 后端通过 `reqwest` 直接调用 Azure Blob Storage REST API，使用 HMAC-SHA256 请求签名——无 Azure SDK 依赖。所有凭据**仅从环境变量**解析。

### 凭据设置 {#credential-setup_1}

三种互斥选项，按此顺序尝试：

```bash
# Option 1: SharedKey — account name + access key
export AZURE_STORAGE_ACCOUNT_NAME="myaccount"
export AZURE_STORAGE_ACCOUNT_KEY="base64-account-key=="

# Option 2: SAS — account name + shared access signature token
# (scoped and time-limited; good for least-privilege access)
export AZURE_STORAGE_ACCOUNT_NAME="myaccount"
export AZURE_STORAGE_SAS_TOKEN="?sv=2022-11-02&ss=b&srt=o&sp=rwdlaciytf..."

# Option 3: Connection string (parsed into account + key)
export AZURE_STORAGE_CONNECTION_STRING="DefaultEndpointsProtocol=https;AccountName=myaccount;AccountKey=...;EndpointSuffix=core.windows.net"
```

### 示例工作流 {#example-workflow_2}

```toml
[workflow]
name = "azure-example"
version = "1.0.0"

[[rules]]
name = "qc"
input = ["az://my-container/raw/{sample}.fastq.gz"]
output = ["az://my-container/qc/{sample}_report.html"]
shell = "fastqc {input[0]} -o {output[0]}"

[rules.resources]
threads = 2
```

## 存储后端 API {#storage-backend-api}

`oxo_flow_core::storage` 中的 `StorageBackend` trait 定义所有后端实现的接口：

| 方法 | 说明 |
|---|---|
| `exists` | 检查路径是否存在 |
| `read_to_string` | 将远程文件读取为 UTF-8 字符串 |
| `write` | 将字节写入远程位置 |
| `stage` | 将远程文件下载到本地目录 |
| `upload` | 将本地文件上传到远程位置 |
| `head` | 用于失效的对象元数据：大小 + 内容身份（S3 ETag / GCS `md5Hash` / Azure `content-md5`） |
| `name` | 用于诊断的人类可读后端名称 |

`StorageResolver` 维护按 URI 方案索引的后端注册表。可在运行时注册自定义后端：

```rust
use oxo_flow_core::storage::{StorageResolver, StorageScheme};
use std::sync::Arc;

let mut resolver = StorageResolver::with_local();
resolver.add_backend(StorageScheme::S3, Arc::new(s3_backend));
```

## 内容寻址失效 {#content-addressed-invalidation}

输入清单同时记录远程和本地输入。当规则输入包含 `s3://` / `gs://` / `az://` URI 且该方案已注册后端时，检查点输入清单存储远程条目——`(scheme, key, size, etag)`——并由 `manifests_match` 比较：

- S3：`HeadObject` 返回的原始 `ETag`。分段上传产生的复合 `"hash-N"` ETag 被原样记录并比较相等性——绝不在本地重新计算。相同内容以不同部分边界重新上传会产生不同 ETag（保守的伪失效）。
- GCS：`x-goog-hash` 头中的 `md5Hash`（base64）——GCS 没有原生 ETag；md5 哈希是更强的纯内容哈希。
- Azure：响应头中的 `Content-MD5`（base64）——作为 etag 等价身份呈现，与 GCS md5 哈希角色相同。

etag 变化的等大小远程重写会像本地内容变化一样使规则失效；etag 不变 → 跳过。两侧均无 etag 时，匹配退化为仅大小（已记录的保守可用性回退）。未注册后端时，条目带警告跳过——运行完成，剩余本地条目仍照常失效。只有精确对象引用参与：远程 glob 和目录引用会被拒绝（与暂存执行的边界相同）。

## 远程暂存与上传 {#remote-staging-and-upload}

某方案注册后端后，本地执行器会在运行规则前暂存远程输入，并在成功后上传远程输出：

- **输入**在执行前下载到 `.oxo-flow/staged/in/<scheme>/<bucket>/<key>`。下载针对伴随元数据文件缓存（`<file>.meta.json` 保存大小 + etag）：对象不变时绝不重新下载，缓存文件保留原始 mtime，使执行器新鲜度门禁继续有效。etag 变化时原子重新下载（`.part` → 重命名），新 mtime 正确标记规则陈旧。
- **输出**声明为远程 URI 时，本地写入 `.oxo-flow/staged/out/<scheme>/<bucket>/<key>`——在 shell 中通过 `{output[n]}` / `{output.name}` 引用。输出验证后引擎上传；上传失败会使规则失败（声明的远程输出未落地就是契约破坏）。只要上传对象仍存在，远程输出才为“最新”（每次新鲜度检查用 `head()` 验证），因此删除云结果会重新运行并重新上传规则。
- **Shell 仅通过占位符看到暂存路径**——替换发生在规则副本上，因此 `{input[n]}` 渲染暂存本地路径。直接写入 shell 文本的原始 `s3://…` URI 不会重写（引擎会警告）。检查点清单继续记录原始远程 URI，因此失效仍由 etag 驱动。
- **范围**——暂存是本地执行器特性。集群运行（`BackendDriver`）原样提交脚本：节点使用自身共享存储。`dry-run` 绝不暂存或下载。远程 glob、目录引用和远程 `temp_output` 条目会在暂存时以验证错误拒绝——未实现远程临时清理，因此 `temp_output` 路径必须保持本地（工作目录内）。`temporary = true` 成功路径删除同样仅限本地：记录为临时的远程输出绝不会从存储桶删除。

删除 `.oxo-flow/staged/` 是安全的——后续运行会重新下载（并可能重新执行），而不是使用缓存。

## 当前限制 {#current-limitations}

- **特性门控**——所有云后端均在编译时可选：启用 `oxo-flow-cli` 的 `s3-storage` / `gcs-storage` / `azure-storage` 特性，以在共享运行/dry-run 存储解析器中注册。默认构建仅包含本地文件系统后端。`s3-storage` 特性已编译并测试（单元 fixtures + 真实 S3 兼容 E2E 套件，见 `crates/oxo-flow-cli/tests/remote_staging.rs`；已针对 RustFS 验证）。`aws-sdk-s3` 依赖以 `default-features = false` 声明（减去 `rustls` 特性），因此旧 hyper-0.14 / rustls-0.21 / h2-0.3 TLS 栈绝不进入依赖图——TLS 仅由现代 rustls 0.23 + aws-lc-rs 路径提供。
- **S3 凭据来自环境**——`AWS_ACCESS_KEY_ID` / `AWS_SECRET_ACCESS_KEY` / `AWS_SESSION_TOKEN`（以及 `AWS_REGION`）；刻意不加载 SDK 的 profile 文件/IMDS 链，它位于 aws_config 异步加载器中——与 GCS 后端相同的仅环境契约。S3 兼容服务器（RustFS、LocalStack）还需要 `AWS_ENDPOINT_URL` 和 `OXO_S3_FORCE_PATH_STYLE=1`（路径样式寻址）。
- **仅 UTF-8**——`read_to_string` 要求内容为有效 UTF-8。二进制文件应改用 `stage`。
